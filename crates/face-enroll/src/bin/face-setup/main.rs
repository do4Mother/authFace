//! Registers and tests a face for KDE's System Settings. Started as root by pkexec.
//!
//! Takes a single word, and works for the user who called pkexec. `status` is allowed
//! without a password, so there must never be a way to pass it a path or a name.

mod journal;
mod login;
mod page;
mod prompt;

use anyhow::{Context, Result};
use face_auth_core::error::FaceAuthError;
use face_auth_core::guided::{Failure, Next, Screen, TIME_LIMIT};
use face_auth_core::limit;
use face_auth_core::storage::EmbeddingStore;
use face_auth_core::user::{self, UserInfo};
use face_auth_core::{FaceAuth, FaceAuthConfig, Outcome};
use page::Page;
use std::io::{BufReader, Write};
use std::path::Path;
use std::time::Duration;

const USAGE: &str = "usage: face-setup register|add|test|status\n\
                     Started by the Face Unlock page of KDE's System Settings, through pkexec.";

fn main() {
    let filter = tracing_subscriber::EnvFilter::new("face_auth_core=warn");
    tracing_subscriber::fmt().with_env_filter(filter).with_writer(std::io::stderr).init();

    let args: Vec<_> = std::env::args_os().skip(1).collect();
    let word = match args.as_slice() {
        [word] => word.to_str().unwrap_or(""),
        _ => "",
    };
    if !["register", "add", "test", "status"].contains(&word) {
        eprintln!("{USAGE}");
        std::process::exit(2);
    }
    let user = match caller() {
        Ok(user) => user,
        Err(e) => {
            eprintln!("{e:#}");
            std::process::exit(2);
        }
    };
    if word == "status" {
        println!("status {}", status(&user));
        return;
    }

    let mut page = Page::new(std::io::stdout(), BufReader::new(std::io::stdin()));
    watch(&page, user.uid);
    journal::write(&format!("{word} for user {}: started", user.name));
    let (end, detail) = match session(word, &user, &mut page) {
        Ok(end) => (end, String::new()),
        Err(e) => {
            eprintln!("{e:#}");
            (reason(&e), format!(" ({e:#})"))
        }
    };
    journal::write(&format!("{word} for user {}: {end}{detail}", user.name));
    // The page may be gone. What was saved is saved.
    let _ = page.line(&format!("end {end}"));
    std::process::exit(if ["registered", "match"].contains(&end) { 0 } else { 1 });
}

/// The user who called pkexec, which passes on nobody else's number.
fn caller() -> Result<UserInfo> {
    anyhow::ensure!(unsafe { libc::geteuid() } == 0, "{USAGE}");
    let uid: u32 = std::env::var("PKEXEC_UID").ok().and_then(|uid| uid.parse().ok()).context(USAGE)?;
    anyhow::ensure!(uid != 0, "root cannot be registered here");
    user::lookup_uid(uid)
}

/// Stops when the screen is locked. Also ends the program if it hangs, for example
/// because the page takes no more pictures. The camera must not stay on for that.
fn watch<W: Write>(page: &Page<W>, uid: u32) {
    let stop = page.stopper();
    std::thread::spawn(move || {
        const PATIENCE: Duration = Duration::from_secs(10);
        // The clock goes on while the computer sleeps.
        let start = limit::now().unwrap_or(0);
        let in_time = || limit::now().is_ok_and(|now| now - start < (TIME_LIMIT + PATIENCE).as_secs());
        while !stop.is_gone() && in_time() {
            match login::is_open(uid) {
                Ok(true) => std::thread::sleep(Duration::from_millis(400)),
                Ok(false) => stop.locked(),
                Err(e) => {
                    eprintln!("cannot tell whether the screen is locked: {e:#}");
                    stop.locked();
                }
            }
        }
        std::thread::sleep(PATIENCE);
        journal::write("ended, since it did not stop by itself");
        std::process::exit(1);
    });
}

fn session<W: Write>(word: &str, user: &UserInfo, page: &mut Page<W>) -> Result<&'static str> {
    page.line("start")?;
    if word != "test" && prompt::accepts_face(&prompt::PAM_DIRS.map(Path::new)) {
        return Ok("prompt-accepts-face");
    }
    if !login::is_open(user.uid)? {
        return Ok("screen-locked");
    }
    let config = FaceAuthConfig::load_for_auth(&user.name)?;
    let (window, pause) = (config.scan_duration_ms(), config.scan_interval_ms());
    let mut auth = FaceAuth::for_setup(config)?;
    if word == "test" {
        let outcome = auth.authenticate_scan_until(&user.name, window, pause, &|| page.gone())?;
        return Ok(match outcome {
            Outcome::Match => "match",
            Outcome::NoMatch => "no-match",
            Outcome::NotTurned { .. } => "not-turned",
            Outcome::Stopped => page.why_gone(),
        });
    }
    Ok(match auth.register(&user.name, word == "add", page)? {
        Next::Finished(_) => "registered",
        Next::Failed(Failure::Cancelled) => page.why_gone(),
        Next::Failed(failure) => page::failure(failure),
        Next::Continue => "error",
    })
}

/// Leaves the user's own settings alone, since this needs no password.
fn status(user: &UserInfo) -> &'static str {
    let store = FaceAuthConfig::load_system()
        .and_then(|config| EmbeddingStore::load(&user.name, &config.embeddings_dir()));
    match store {
        Ok(store) if store.embeddings.is_empty() => "none",
        Ok(_) => "registered",
        Err(e) => match e.downcast_ref() {
            Some(FaceAuthError::NoEmbeddings) => "none",
            Some(FaceAuthError::OutdatedEmbeddings { .. }) => "outdated",
            _ => "unreadable",
        },
    }
}

fn reason(error: &anyhow::Error) -> &'static str {
    match error.downcast_ref() {
        Some(FaceAuthError::CameraBusy) => "camera-busy",
        Some(FaceAuthError::NoCamera) => "no-camera",
        Some(FaceAuthError::ExternalCamera { .. } | FaceAuthError::ConfiguredExternalCamera { .. }) => {
            "external-camera"
        }
        Some(FaceAuthError::NoEmbeddings) => "not-registered",
        Some(FaceAuthError::OutdatedEmbeddings { .. }) => "outdated",
        _ => "error",
    }
}
