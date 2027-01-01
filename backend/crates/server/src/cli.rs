//! Interactive parts of the command line. The logic lives in `auth`; this only
//! asks questions and prints.

use std::io::{BufRead, Write};
use std::path::Path;
use std::time::SystemTime;

use anyhow::{Context, bail};
use qrcode::QrCode;
use qrcode::render::unicode::Dense1x2;

use crate::auth::{self, MIN_PASSWORD_LEN, session, totp};
use crate::config::Config;
use crate::{backup, db};

const ATTEMPTS: usize = 3;

/// `incus-ui admin init`: create the user and show the TOTP secret.
pub async fn admin_init(config: &Config) -> anyhow::Result<()> {
    let pool = db::open(&config.data_dir).await?;
    if auth::user_exists(&pool).await? {
        bail!("a user already exists; there is only one user, so nothing to do");
    }

    let username = prompt_username()?;
    let password = prompt_new_password()?;
    let secret = new_confirmed_secret(&username)?;
    auth::create_user(&pool, &username, &password, &secret).await?;
    println!("User '{username}' created.");
    Ok(())
}

/// `incus-ui admin reset-login`: a new password and TOTP secret for the user,
/// for when either is lost or known to someone else. Signs out everywhere.
pub async fn admin_reset_login(config: &Config) -> anyhow::Result<()> {
    let pool = db::open(&config.data_dir).await?;
    let Some(username) = auth::username(&pool).await? else {
        bail!("there is no user yet; make one with `incus-ui admin init`");
    };
    println!("New password and authenticator code for '{username}'. The old ones stop working.");
    let password = prompt_new_password()?;
    let secret = new_confirmed_secret(&username)?;
    auth::reset_login(&pool, &password, &secret).await?;
    println!("Sign-in of '{username}' changed, and signed out everywhere.");
    Ok(())
}

/// `incus-ui admin sign-out-all`: end every session, such as a lost phone's.
pub async fn admin_sign_out_all(config: &Config) -> anyhow::Result<()> {
    let pool = db::open(&config.data_dir).await?;
    let count = session::delete_all(&pool).await?;
    println!("Signed out everywhere ({count} sessions).");
    Ok(())
}

/// `incus-ui admin backup`: copy the database and the hub's identity into a new
/// directory in `to`, and keep the newest `keep`.
pub async fn admin_backup(config: &Config, to: &Path, keep: usize) -> anyhow::Result<()> {
    let made = backup::create(&config.data_dir, to, keep, SystemTime::now()).await?;
    println!("Backed up to {}.", made.display());
    Ok(())
}

/// A new TOTP secret, shown as a QR code and confirmed with a code.
fn new_confirmed_secret(username: &str) -> anyhow::Result<String> {
    let secret = totp::new_secret();
    let uri = totp::otpauth_uri(&secret, username)?;
    println!();
    println!("Scan this with your authenticator app:");
    println!();
    println!("{}", qr_for_terminal(&uri)?);
    println!("Or add it by hand: {uri}");
    println!();

    confirm_code(&secret)?;
    Ok(secret)
}

fn prompt_username() -> anyhow::Result<String> {
    for _ in 0..ATTEMPTS {
        eprint!("Username: ");
        std::io::stderr().flush()?;
        let mut line = String::new();
        if std::io::stdin().lock().read_line(&mut line)? == 0 {
            bail!("no input");
        }
        let name = line.trim();
        match auth::validate_username(name) {
            Ok(()) => return Ok(name.to_owned()),
            Err(e) => eprintln!("{e}"),
        }
    }
    bail!("too many invalid usernames")
}

/// Ask twice without echo; the password is never printed.
fn prompt_new_password() -> anyhow::Result<String> {
    for _ in 0..ATTEMPTS {
        let first = rpassword::prompt_password(format!(
            "Password (at least {MIN_PASSWORD_LEN} characters): "
        ))
        .context("reading password")?;
        if first.chars().count() < MIN_PASSWORD_LEN {
            eprintln!("Too short: use at least {MIN_PASSWORD_LEN} characters.");
            continue;
        }
        let second = rpassword::prompt_password("Password again: ").context("reading password")?;
        if first != second {
            eprintln!("The two passwords differ.");
            continue;
        }
        return Ok(first);
    }
    bail!("no acceptable password after {ATTEMPTS} tries")
}

/// The user must prove the authenticator works before anything is saved.
fn confirm_code(secret: &str) -> anyhow::Result<()> {
    for _ in 0..ATTEMPTS {
        eprint!("Code from the app: ");
        std::io::stderr().flush()?;
        let mut line = String::new();
        if std::io::stdin().lock().read_line(&mut line)? == 0 {
            bail!("no input");
        }
        if totp::verify(secret, line.trim(), SystemTime::now()).is_some() {
            return Ok(());
        }
        eprintln!("That code does not match. Check the app and the clock.");
    }
    bail!("code not confirmed; nothing was saved")
}

/// A QR code made of unicode half blocks, with a quiet zone. Drawn for a dark
/// terminal: the background is filled and the modules are left blank.
fn qr_for_terminal(data: &str) -> anyhow::Result<String> {
    let code = QrCode::new(data.as_bytes()).context("encoding QR code")?;
    Ok(code
        .render::<Dense1x2>()
        .dark_color(Dense1x2::Light)
        .light_color(Dense1x2::Dark)
        .quiet_zone(true)
        .build())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn qr_is_rendered_as_block_characters() {
        let qr = qr_for_terminal("otpauth://totp/HaruIncus:alice?secret=ABC").unwrap();
        assert!(qr.lines().count() > 10, "{qr}");
        assert!(qr.contains('\u{2588}') || qr.contains('\u{2580}'), "{qr}");
        assert!(
            qr.lines()
                .all(|l| l.chars().count() == qr.lines().next().unwrap().chars().count())
        );
    }
}
