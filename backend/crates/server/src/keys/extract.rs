//! Extractors that accept either a person's session or an API key.
//!
//! `Caller` authenticates either a person or a live API key without checking
//! any area or host scope. `Allow<P>` wraps `Caller` and enforces, in the
//! spec's exact order:
//! 1. The key exists, is enabled, and is not expired (`401 unauthorized`).
//! 2. The `{host}` path parameter, when present, is in the key's host scope
//!    (`404 not_found`, identical to an unknown host).
//! 3. The request names no project but `default` (`403 key_forbidden`).
//! 4. The key has `P::AREA` at `P::LEVEL` or higher (`403 key_forbidden`).

use std::marker::PhantomData;
use std::ops::Deref;

use axum::extract::{FromRequestParts, RawPathParams};
use axum::http::request::Parts;
use percent_encoding::percent_decode_str;

use crate::app::AppState;
use crate::auth::extract::{self, AuthUser};
use crate::auth::session::unix;
use crate::error::ApiError;
use crate::keys::access::{Area, KeyGrant, Level};
use crate::keys::activity::{self, KeyUse};
use crate::keys::store::{self, TOKEN_PREFIX};
use crate::projects;

/// Who is making this request: a signed-in person, or a live API key.
#[derive(Debug, Clone)]
pub enum Caller {
    Person(AuthUser),
    Key(KeyGrant),
}

impl Caller {
    /// Whether this caller may see `host`. A person sees every host.
    pub fn sees(&self, host: &str) -> bool {
        match self {
            Self::Person(_) => true,
            Self::Key(grant) => grant.sees(host),
        }
    }

    /// Whether this caller may see the instances of `project` on `host`. A
    /// person sees those of every project.
    pub fn sees_instance(&self, host: &str, project: &str) -> bool {
        match self {
            Self::Person(_) => true,
            Self::Key(grant) => grant.sees_instance(host, project),
        }
    }

    /// Require `area` at `level` (or higher) at `now`. Always succeeds for a person.
    pub fn require(&self, area: Area, level: Level, now: i64) -> Result<(), ApiError> {
        match self {
            Self::Person(_) => Ok(()),
            Self::Key(grant) => {
                if grant.may(area, level, now) {
                    Ok(())
                } else {
                    Err(ApiError::key_forbidden(area, level))
                }
            }
        }
    }

    /// The API key grant if this request used a key; `None` for a person.
    pub fn key(&self) -> Option<&KeyGrant> {
        match self {
            Self::Person(_) => None,
            Self::Key(grant) => Some(grant),
        }
    }

    /// Require host-level access on `host` at `now`: a person needs a fresh
    /// TOTP code (`403 reauth_required`), a key needs `HostShell` on `host`
    /// (`403 key_forbidden`).
    pub fn host_access(&self, host: &str, now: i64) -> Result<(), ApiError> {
        match self {
            Self::Person(user) => {
                if user.fresh {
                    Ok(())
                } else {
                    Err(ApiError::REAUTH_REQUIRED)
                }
            }
            Self::Key(grant) => {
                if grant.sees(host) && grant.may(Area::HostShell, Level::Write, now) {
                    Ok(())
                } else {
                    Err(ApiError::key_forbidden(Area::HostShell, Level::Write))
                }
            }
        }
    }
}

/// Authenticate a bearer `iui_...` API key against the database, enforce its
/// per-minute request limit, and mark [`KeyUse`] on failures (never for unknown
/// tokens). When `always_refused` is `true` (person-only endpoints), a live key
/// is marked refused and rejected with `403 key_forbidden`.
pub(crate) async fn authenticate_key(
    parts: &Parts,
    state: &AppState,
    token: &str,
    area: Option<Area>,
    always_refused: bool,
) -> Result<KeyGrant, ApiError> {
    let Some(grant) = store::find(&state.db, token).await? else {
        return Err(ApiError::UNAUTHORIZED);
    };
    let now = state.clock.now();
    if let Err(err) = state.key_limits.request(grant.id, now) {
        activity::mark(
            &parts.extensions,
            KeyUse {
                id: grant.id,
                area,
                refused: true,
            },
        );
        return Err(err);
    }
    if !grant.live(unix(now)) {
        activity::mark(
            &parts.extensions,
            KeyUse {
                id: grant.id,
                area,
                refused: true,
            },
        );
        return Err(ApiError::UNAUTHORIZED);
    }
    if always_refused {
        activity::mark(
            &parts.extensions,
            KeyUse {
                id: grant.id,
                area: None,
                refused: true,
            },
        );
        return Err(ApiError::KEY_FORBIDDEN);
    }
    Ok(grant)
}

impl FromRequestParts<AppState> for Caller {
    type Rejection = ApiError;

    async fn from_request_parts(parts: &mut Parts, state: &AppState) -> Result<Self, ApiError> {
        let (token, from_cookie) = extract::token(&parts.headers)?;
        if !from_cookie && token.starts_with(TOKEN_PREFIX) {
            let grant = authenticate_key(parts, state, token, None, false).await?;
            activity::mark(
                &parts.extensions,
                KeyUse {
                    id: grant.id,
                    area: None,
                    refused: false,
                },
            );
            return Ok(Self::Key(grant));
        }
        let user = AuthUser::from_request_parts(parts, state).await?;
        Ok(Self::Person(user))
    }
}

/// Marker trait describing the area and level required by an endpoint.
pub trait Permission {
    const AREA: Area;
    const LEVEL: Level;
}

/// Extractor accepting a person or a key with permission `P` (and host scope
/// for `{host}` in the path, if present).
#[derive(Debug, Clone)]
pub struct Allow<P>(pub Caller, pub PhantomData<P>);

impl<P> Deref for Allow<P> {
    type Target = Caller;

    fn deref(&self) -> &Self::Target {
        &self.0
    }
}

impl<P: Permission + Send + Sync> FromRequestParts<AppState> for Allow<P> {
    type Rejection = ApiError;

    async fn from_request_parts(parts: &mut Parts, state: &AppState) -> Result<Self, ApiError> {
        let (token, from_cookie) = extract::token(&parts.headers)?;
        if !from_cookie && token.starts_with(TOKEN_PREFIX) {
            let grant = authenticate_key(parts, state, token, Some(P::AREA), false).await?;
            let id = grant.id;
            if let Ok(params) = RawPathParams::from_request_parts(parts, state).await {
                for (name, raw_value) in &params {
                    if name == "host" {
                        let host = percent_decode_str(raw_value).decode_utf8_lossy();
                        if !grant.sees(&host) {
                            activity::mark(
                                &parts.extensions,
                                KeyUse {
                                    id,
                                    area: Some(P::AREA),
                                    refused: true,
                                },
                            );
                            return Err(ApiError::HOST_NOT_FOUND);
                        }
                    }
                }
            }
            if projects::leaves_default(parts) {
                activity::mark(
                    &parts.extensions,
                    KeyUse {
                        id,
                        area: Some(P::AREA),
                        refused: true,
                    },
                );
                return Err(ApiError::KEY_FORBIDDEN
                    .with_message("API keys may only use the project `default`"));
            }
            if !grant.may(P::AREA, P::LEVEL, unix(state.clock.now())) {
                activity::mark(
                    &parts.extensions,
                    KeyUse {
                        id,
                        area: Some(P::AREA),
                        refused: true,
                    },
                );
                return Err(ApiError::key_forbidden(P::AREA, P::LEVEL));
            }
            activity::mark(
                &parts.extensions,
                KeyUse {
                    id,
                    area: Some(P::AREA),
                    refused: false,
                },
            );
            return Ok(Self(Caller::Key(grant), PhantomData));
        }
        let user = AuthUser::from_request_parts(parts, state).await?;
        Ok(Self(Caller::Person(user), PhantomData))
    }
}

macro_rules! permission {
    ($name:ident, $area:expr, $level:expr) => {
        #[derive(Debug, Clone, Copy)]
        pub struct $name;

        impl Permission for $name {
            const AREA: Area = $area;
            const LEVEL: Level = $level;
        }
    };
}

permission!(ReadHosts, Area::Hosts, Level::Read);
permission!(ReadInstances, Area::Instances, Level::Read);
permission!(WriteInstances, Area::Instances, Level::Write);
permission!(ReadLogs, Area::Logs, Level::Read);
permission!(ReadSystemLogs, Area::SystemLogs, Level::Read);
permission!(ReadSnippets, Area::Snippets, Level::Read);
permission!(WriteSnippets, Area::Snippets, Level::Write);
permission!(ReadUpdates, Area::Updates, Level::Read);
permission!(WriteUpdates, Area::Updates, Level::Write);
permission!(Delete, Area::Delete, Level::Write);
permission!(Shell, Area::Shell, Level::Write);
permission!(HostShell, Area::HostShell, Level::Write);
