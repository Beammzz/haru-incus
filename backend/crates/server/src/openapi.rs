//! The OpenAPI description of the app API. `incus-ui openapi` prints it and
//! `docs/reference/openapi.json` is a committed copy that the Dart client is
//! generated from; a test fails when they differ.

use utoipa::openapi::security::{ApiKey, ApiKeyValue, Http, HttpAuthScheme, SecurityScheme};
use utoipa::{Modify, OpenApi};

use crate::auth::extract::COOKIE;

struct Security;

impl Modify for Security {
    fn modify(&self, openapi: &mut utoipa::openapi::OpenApi) {
        let components = openapi.components.get_or_insert_with(Default::default);
        components.add_security_scheme(
            "bearer",
            SecurityScheme::Http(Http::new(HttpAuthScheme::Bearer)),
        );
        components.add_security_scheme(
            "cookie",
            SecurityScheme::ApiKey(ApiKey::Cookie(ApiKeyValue::new(COOKIE))),
        );
    }
}

#[derive(OpenApi)]
#[openapi(
    info(
        title = "incus-ui hub API",
        description = "The API the app talks to. Cookie requests that write need the \
            `X-Incus-UI: 1` header. Errors are `{\"error\": {\"code\", \"message\"}}`. Event \
            messages on `/api/v1/events` are the `AppEvent` schema.",
    ),
    paths(
        crate::app::healthz,
        crate::auth::api::login,
        crate::auth::api::logout,
        crate::auth::api::me,
        crate::auth::api::reauth,
        crate::hosts::api::list,
        crate::hosts::api::create,
        crate::hosts::api::detail,
        crate::hosts::api::remove,
        crate::host_logs::logs,
        crate::images::list,
        crate::instances::api::list,
        crate::instances::api::action,
        crate::instances::detail::detail,
        crate::instances::edit::api::editable,
        crate::instances::edit::api::update_settings,
        crate::instances::edit::api::set_instance_device,
        crate::instances::edit::api::remove_instance_device,
        crate::instances::edit::api::get_instance_yaml,
        crate::instances::edit::api::set_instance_yaml,
        crate::instances::log::log,
        crate::local_images::list,
        crate::local_images::update,
        crate::local_images::remove,
        crate::local_images::publish::publish,
        crate::local_images::transfer::files,
        crate::local_images::transfer::download,
        crate::local_images::transfer::upload,
        crate::instances::snapshots::remove_instance,
        crate::instances::snapshots::list,
        crate::instances::snapshots::create,
        crate::instances::snapshots::restore,
        crate::instances::snapshots::remove,
        crate::jobs::show,
        crate::metrics::api::hosts,
        crate::metrics::api::instances,
        crate::metrics::api::show,
        crate::metrics::api::update,
        crate::metrics::api::new_token,
        crate::storage::show,
        crate::storage::volumes::create,
        crate::storage::volumes::update,
        crate::storage::volumes::remove,
        crate::storage::volumes::attach,
        crate::storage::volumes::detach_volume,
        crate::storage::isos::download,
        crate::storage::isos::upload,
        crate::storage::buckets::create,
        crate::storage::buckets::update,
        crate::storage::buckets::remove,
        crate::storage::buckets::list_keys,
        crate::storage::buckets::create_key,
        crate::storage::buckets::secret,
        crate::storage::buckets::remove_key,
        crate::storage::s3::set,
        crate::networks::list,
        crate::networks::create,
        crate::networks::update,
        crate::networks::remove,
        crate::profiles::list,
        crate::profiles::show,
        crate::profiles::write::update_profile_settings,
        crate::profiles::write::set_profile_device,
        crate::profiles::write::remove_profile_device,
        crate::profiles::write::get_profile_yaml,
        crate::profiles::write::set_profile_yaml,
        crate::profiles::write::create_profile,
        crate::profiles::write::copy_profile,
        crate::profiles::write::rename_profile,
        crate::profiles::write::delete_profile,
        crate::projects::api::list,
        crate::projects::api::create,
        crate::projects::api::update,
        crate::projects::api::remove,
        crate::projects::limits::show,
        crate::projects::limits::set_project,
        crate::projects::limits::set_instance,
        crate::projects::moving::move_instance,
        crate::tasks::list,
        crate::transfers::rename::rename,
        crate::transfers::copy::copy,
        crate::transfers::pool::move_to_pool,
        crate::transfers::backup::export,
        crate::transfers::backup::import,
        crate::oci::list,
        crate::oci::create::create,
        crate::oci::options::options,
        crate::oci::update::check,
        crate::oci::update::update,
        crate::oci::rollback::rollback,
        crate::packages::list,
        crate::events::events,
        crate::files::list_instance,
        crate::files::remove_instance,
        crate::files::create_folder_instance,
        crate::files::move_instance,
        crate::files::download_instance,
        crate::files::upload_instance,
        crate::files::list_host,
        crate::files::remove_host,
        crate::files::create_folder_host,
        crate::files::move_host,
        crate::files::download_host,
        crate::files::upload_host,
        crate::shells::instance_shell,
        crate::shells::host_shell,
        crate::diag::page,
        crate::diag::headers,
        crate::diag::echo,
        crate::cloud_init::snippets::list,
        crate::cloud_init::snippets::create,
        crate::cloud_init::snippets::show,
        crate::cloud_init::snippets::update,
        crate::cloud_init::snippets::remove,
        crate::updates::api::list,
        crate::updates::api::check,
        crate::updates::api::rollout,
        crate::updates::api::run,
        crate::updates::api::preview,
        crate::updates::api::update,
        crate::updates::api::rollback,
        crate::updates::api::generations,
        crate::updates::api::reboot,
        crate::updates::api::shutdown,
        crate::keys::api::current,
        crate::keys::api::list,
        crate::keys::api::create,
        crate::keys::api::update,
        crate::keys::api::remove,
        crate::keys::api::new_secret,
        crate::keys::api::key_activity,
    ),
    components(schemas(
        crate::events::AppEvent,
        crate::host_logs::LogUnit,
        crate::shells::ShellKind,
    )),
    modifiers(&Security),
    tags(
        (name = "auth", description = "Sign in and out"),
        (name = "hosts", description = "Managed hosts"),
        (name = "instances", description = "Instances across hosts and their actions"),
        (name = "jobs", description = "Background jobs that follow Incus operations"),
        (name = "metrics", description = "Usage over time, and its export"),
        (name = "storage", description = "Volumes, ISOs and buckets of a host"),
        (name = "networks", description = "Networks of a host"),
        (name = "projects", description = "Incus projects of a host"),
        (name = "profiles", description = "Profiles of a host"),
        (name = "images", description = "The images a host keeps"),
        (name = "packages", description = "Whether a distro has a package"),
        (name = "updates", description = "NixOS updates of the hosts"),
        (name = "events", description = "The event stream"),
        (name = "shells", description = "Terminals over WebSockets"),
        (name = "files", description = "Folders and files of instances and hosts"),
        (name = "registries", description = "OCI registries"),
        (name = "cloud-init", description = "Saved cloud-init texts"),
        (name = "keys", description = "API keys for scripts and agents"),
        (name = "diag", description = "Liveness and, when the hub config sets `diag = true`, reverse proxy diagnostics"),
    ),
)]
struct ApiDoc;

/// The spec as pretty-printed JSON with a trailing newline.
pub fn spec_json() -> String {
    let mut json = ApiDoc::openapi()
        .to_pretty_json()
        .expect("the spec serializes");
    json.push('\n');
    json
}
