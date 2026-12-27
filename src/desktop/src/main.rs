//! eterea desktop shell, built on Rune.

use std::fs::{File, TryLockError};
use std::io::{Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};

mod app;
mod images;
mod model;
mod motion;
mod settings;
mod theme;

fn main() {
    // The app icon is window/taskbar metadata on macOS and Windows; Linux
    // packages carry it as a desktop-entry icon. Failure is never fatal.
    let _ = rune::set_app_icon(include_bytes!("../../../docs/assets/brand/icon-256.png").to_vec());
    // Keep the handle: the OS lock lives as long as this variable (or the
    // process) and its `Drop` removes the pid file on a normal exit.
    let _lock = acquire_instance_lock();
    let options = window_options();
    rune::App::new(app::spec())
        .window_options(options)
        .on_close(close_hook)
        .run();
    // The close hook normally joins the store. If a tooling/headless path
    // bypasses it, still drain and join every live store before `main` exits.
    eterea_app::close_all_stores();
}

/// Persist the window, then drain already-queued store work and join the actor
/// thread before the process exits.
///
/// Queued writes (an import, a delete, a bulk edit) would otherwise be lost
/// when `main` returns and kills the detached store thread. `State.store` is
/// private to the shell module, so the app crate keeps a weak registry of live
/// stores for this process-wide hook.
fn close_hook(state: &mut app::State, tx: &mut rune::Tx) {
    app::persist_window_on_close(state, tx);
    eterea_app::close_all_stores();
}

/// Refuse a second window on the same archive/profile.
///
/// The file content is a pid for diagnostics, but the authority is an OS
/// advisory lock held by this process for its lifetime. A pid file left by a
/// crash or an OOM kill therefore does not block the next launch, and a reused
/// pid cannot pretend to be a running instance. Runs with `ETEREA_CONFIG_DIR`,
/// `ETEREA_DB` or `ETEREA_DEMO` set (tests, headless tooling) are isolated and
/// skip the guard.
fn acquire_instance_lock() -> Option<InstanceLock> {
    let path = settings::instance_lock_path()?;
    if let Some(parent) = path.parent() {
        let _ = std::fs::create_dir_all(parent);
    }
    match acquire_lock_at(&path) {
        Ok(lock) => Some(lock),
        Err(LockAttempt::AlreadyRunning) => {
            eprintln!("eterea is already running");
            // A second window is a normal no-op, not an error for the caller.
            std::process::exit(0);
        }
        Err(LockAttempt::Unavailable(error)) => {
            eprintln!("eterea could not use its lock file: {error}");
            None
        }
    }
}

/// One held single-instance lock, removed from disk when dropped.
struct InstanceLock {
    path: PathBuf,
    /// Hold the open file so the advisory lock stays held for the lifetime.
    _file: File,
}

impl Drop for InstanceLock {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.path);
    }
}

/// Why a lock could not be acquired.
#[derive(Debug)]
enum LockAttempt {
    /// Another process holds the lock right now.
    AlreadyRunning,
    /// The lock file itself could not be opened or locked (permissions, IO).
    Unavailable(std::io::Error),
}

/// Try to take the single-instance lock at `path`.
///
/// Opening the file first and then locking it, rather than `create_new`, is
/// what makes a stale pid file harmless: the file may already exist, but the
/// OS lock is released when its owner dies, so this process becomes the new
/// owner and overwrites the stale pid.
fn acquire_lock_at(path: &Path) -> Result<InstanceLock, LockAttempt> {
    let mut file = std::fs::OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .open(path)
        .map_err(LockAttempt::Unavailable)?;
    match file.try_lock() {
        Ok(()) => {}
        Err(TryLockError::WouldBlock) => return Err(LockAttempt::AlreadyRunning),
        Err(TryLockError::Error(error)) => return Err(LockAttempt::Unavailable(error)),
    }
    // We are the owner now. The old content may be a dead process's pid or a
    // reused pid; rewrite it for diagnostics.
    file.set_len(0).map_err(LockAttempt::Unavailable)?;
    file.seek(SeekFrom::Start(0))
        .map_err(LockAttempt::Unavailable)?;
    let _ = write!(file, "{}", std::process::id());
    let _ = file.flush();
    Ok(InstanceLock {
        path: path.to_path_buf(),
        _file: file,
    })
}

/// Restore the last window geometry, except in tooling runs where `--size`
/// (and the harness) own the viewport.
fn window_options() -> rune::WindowOptions {
    let tooling = std::env::args().skip(1).any(|arg| {
        matches!(
            arg.split('=').next().unwrap_or_default(),
            "--snap"
                | "--tree"
                | "--script"
                | "--at"
                | "--size"
                | "--theme"
                | "--scale"
                | "--video"
                | "--strip"
                | "--trace"
                | "--frame"
        )
    });
    if tooling {
        return rune::WindowOptions::default();
    }
    let saved = settings::load().window;
    rune::WindowOptions {
        position: saved.map(|geometry| (geometry.x, geometry.y)),
        physical_size: saved.map(|geometry| (geometry.width as u32, geometry.height as u32)),
        ..Default::default()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A unique lock path per test, under the OS temp directory.
    fn lock_path(tag: &str) -> PathBuf {
        std::env::temp_dir().join(format!("eterea-instance-lock-{}-{tag}", std::process::id()))
    }

    #[test]
    fn a_second_instance_is_refused_and_released_on_drop() {
        let path = lock_path("second");
        let _ = std::fs::remove_file(&path);
        let first = acquire_lock_at(&path).expect("first instance takes the lock");
        assert!(
            matches!(acquire_lock_at(&path), Err(LockAttempt::AlreadyRunning)),
            "a live holder must refuse the second instance"
        );
        drop(first);
        assert!(!path.exists(), "a normal exit removes the pid file");
        let second = acquire_lock_at(&path).expect("the lock is free after drop");
        drop(second);
    }

    #[test]
    fn a_pid_file_left_by_a_crash_is_reclaimed() {
        let path = lock_path("stale");
        // Simulate a crash: a pid file with a dead (and even reused) pid but no
        // live advisory lock.
        let _ = std::fs::remove_file(&path);
        std::fs::write(&path, "999999999").expect("write stale pid file");
        let lock = acquire_lock_at(&path).expect("a stale pid file must not block startup");
        let content = std::fs::read_to_string(&path).expect("read reclaimed pid file");
        assert_eq!(content, std::process::id().to_string());
        let _ = std::fs::remove_file(&path);
        drop(lock);
    }

    #[test]
    fn a_truncated_or_garbage_pid_file_is_reclaimed() {
        let path = lock_path("garbage");
        let _ = std::fs::remove_file(&path);
        std::fs::write(&path, b"\xff\x00not a pid").expect("write garbage lock file");
        let lock = acquire_lock_at(&path).expect("garbage content is not a live instance");
        drop(lock);
    }
}
