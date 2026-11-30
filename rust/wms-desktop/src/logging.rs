//! Where a shipped desktop app says what went wrong.
//!
//! <para>The app is built as a `windows`-subsystem binary, so it has no console:
//! a `println!` or an uncaught panic message goes to a handle nobody can read,
//! and the user's report is "the window vanished". Two things live here, and
//! they cover the two ways a failure becomes invisible:</para>
//!
//! <list type="number">
//! <item><description>a **panic hook** that appends the message, the location and
//! the thread to `desktop.log` before the default hook runs;</description></item>
//! <item><description>a **tracing subscriber** whose events also go to that file,
//! so ordinary failures (a session that cannot be read, a store that will not
//! open) leave a trail without aborting the app.</description></item>
//! </list>
//!
//! <para>Nothing here may panic: a panic inside the panic hook aborts the
//! process and destroys the very evidence this module exists to keep. Every
//! write is best-effort and every error is dropped.</para>

use std::io::Write;
use std::path::PathBuf;

/// Files live beside the local database, under the same `%LOCALAPPDATA%\WMS`
/// folder the SQLite store uses — one place to look on a workshop machine.
pub fn log_directory() -> PathBuf {
    std::env::var_os("LOCALAPPDATA")
        .map(PathBuf::from)
        .unwrap_or_else(std::env::temp_dir)
        .join("WMS")
        .join("logs")
}

pub fn log_file_path() -> PathBuf {
    log_directory().join("desktop.log")
}

/// Appends one line to the log. Used by the panic hook, which cannot rely on the
/// tracing subscriber being installed yet (a panic during startup comes first).
fn append_line(message: &str) {
    append_to(&log_file_path(), message);
}

/// The actual write, with the path as a parameter so a test can point it at a
/// temporary folder instead of the machine's real log.
fn append_to(path: &std::path::Path, message: &str) {
    if let Some(parent) = path.parent() {
        let _ = std::fs::create_dir_all(parent);
    }
    let Ok(mut file) = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(path)
    else {
        return;
    };
    let _ = writeln!(file, "{message}");
    let _ = file.flush();
}

/// Installs the panic hook and the file-backed tracing subscriber.
///
/// <para>Returns the log path so the caller can mention it, and so a test can
/// assert where the record lives without guessing. `None` means the subscriber
/// could not open the file — the panic hook is still installed, because a
/// read-only profile directory is a reason to keep logging elsewhere, not to
/// stop reporting.</para>
pub fn install() -> Option<PathBuf> {
    install_panic_hook();
    let path = log_file_path();
    if let Some(parent) = path.parent() {
        let _ = std::fs::create_dir_all(parent);
    }
    let file = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(&path)
        .ok()?;
    // `try_init` and not `init`: a second call (a re-exec, a test harness that
    // already set a subscriber, Dioxus's own `initialize_default` further down
    // in `launch`) must not panic over logging. Whichever installs first wins,
    // which is why this one runs before `LaunchBuilder`.
    //
    // INFO by default so a workshop machine records ordinary failures without
    // anyone setting a variable; `RUST_LOG` still overrides it for a support
    // session. Keeping `with_target(true)` means the module path is in the line,
    // which is what turns "it broke" into a file to open.
    let filter = tracing_subscriber::EnvFilter::try_from_default_env()
        .unwrap_or_else(|_| tracing_subscriber::EnvFilter::new("info"));
    let installed = tracing_subscriber::fmt()
        .with_writer(std::sync::Mutex::new(file))
        .with_env_filter(filter)
        .with_ansi(false)
        .with_target(true)
        .try_init()
        .is_ok();
    installed.then_some(path)
}

/// The line the panic hook writes, split out so the format is testable without
/// actually panicking (a test that panics inside the hook would recurse).
fn panic_line(thread: &str, location: &str, message: &str) -> String {
    format!(
        "PANIC [{thread}] {location}: {message} (version {})",
        env!("CARGO_PKG_VERSION")
    )
}

/// Writes the panic to the log before the process unwinds or aborts.
///
/// <para>The message is deliberately split from the location: a crash report
/// pasted by a user usually loses one of them, and the pair is what makes it
/// reproducible.</para>
fn install_panic_hook() {
    let previous = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        let location = info
            .location()
            .map(|value| format!("{}:{}:{}", value.file(), value.line(), value.column()))
            .unwrap_or_else(|| "unknown location".into());
        let message = payload_text(info.payload());
        let thread = std::thread::current();
        let name = thread.name().unwrap_or("unnamed");
        append_line(&panic_line(name, &location, &message));
        if std::env::var_os("RUST_BACKTRACE").is_some() {
            // Captured only when asked for: the release profile strips symbols,
            // and the default hook prints one anyway.
            append_line(&format!("{}", std::backtrace::Backtrace::capture()));
        }
        // Keep the default behaviour (abort/unwind message) as well, so a dev
        // running from a terminal still sees it live.
        previous(info);
    }));
}

/// The two payload shapes `panic!` produces. `&str` for a literal,
/// `String` for a formatted one; anything else is a custom payload.
fn payload_text(payload: &(dyn std::any::Any + Send)) -> String {
    if let Some(text) = payload.downcast_ref::<&'static str>() {
        (*text).to_string()
    } else if let Some(text) = payload.downcast_ref::<String>() {
        text.clone()
    } else {
        "non-string panic payload".to_string()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_log_lives_under_the_same_local_app_folder_as_the_database() {
        let path = log_file_path();
        assert!(path.ends_with("desktop.log"), "{path:?}");
        assert_eq!(path.parent(), Some(log_directory().as_path()));
        assert_eq!(
            log_directory().parent().and_then(|p| p.file_name()),
            Some(std::ffi::OsStr::new("WMS"))
        );
    }

    #[test]
    fn both_panic_payload_shapes_keep_their_text() {
        let literal: &(dyn std::any::Any + Send) = &"a literal panic";
        assert_eq!(payload_text(literal), "a literal panic");
        let owned: &(dyn std::any::Any + Send) = &String::from("formatted 42");
        assert_eq!(payload_text(owned), "formatted 42");
        let other: &(dyn std::any::Any + Send) = &7_u8;
        assert_eq!(payload_text(other), "non-string panic payload");
    }

    #[test]
    fn a_panic_line_names_the_thread_the_location_and_the_message() {
        // The three things a workshop report needs to be actionable. If any is
        // missing the log answers "something broke" and nothing more.
        let line = panic_line("main", "src\\main.rs:42:9", "index out of bounds");
        assert!(line.starts_with("PANIC [main] src\\main.rs:42:9: index out of bounds"));
        assert!(line.contains(env!("CARGO_PKG_VERSION")));
    }

    #[test]
    fn appending_never_truncates_an_earlier_crash() {
        // Append, not create: the second crash is usually the interesting one,
        // and overwriting the log would throw away the first.
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("nested").join("desktop.log");
        append_to(&path, "first line");
        append_to(&path, "second line");
        let text = std::fs::read_to_string(&path).unwrap();
        assert_eq!(text, "first line\nsecond line\n");
    }

    #[test]
    fn the_file_subscriber_writes_events_to_the_log() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("desktop.log");
        let file = std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(&path)
            .unwrap();
        let subscriber = tracing_subscriber::fmt()
            .with_writer(std::sync::Mutex::new(file))
            .with_ansi(false)
            .finish();
        tracing::subscriber::with_default(subscriber, || {
            tracing::error!(attempt = 3, "could not open the local store");
        });
        let text = std::fs::read_to_string(&path).unwrap();
        assert!(text.contains("could not open the local store"), "{text}");
        assert!(text.contains("ERROR"), "the level must survive: {text}");
    }
}
