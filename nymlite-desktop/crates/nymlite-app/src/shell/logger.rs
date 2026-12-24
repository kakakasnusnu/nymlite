//! Small rotating file logger under `%APPDATA%/NymLite/logs/nymlite.log`.
//!
//! The logger is intentionally append-only and message-only:
//! - `nymlite.log` is capped at [`MAX_LOG_BYTES`];
//! - crossing the cap rotates the current file to `nymlite.old.log` (old
//!   rotated file is replaced, so at most one backup is kept);
//! - the total on-disk footprint is therefore bounded by
//!   `2 * MAX_LOG_BYTES` (`nymlite.log` + one `nymlite.old.log`);
//! - all appends/rotations take a process-wide mutex so the UI thread and the
//!   panic hook cannot race each other;
//! - messages have line breaks/control characters stripped and are capped in
//!   length;
//! - call sites log lifecycle/tunnel state, authoritative daemon config
//!   summaries, command outcomes, settings changes/rollbacks, Refresh picks,
//!   Locations applies and user-facing notices. Recovery phrases, daemon
//!   account payloads and Locations search queries are never passed here.
//!
//! Tests exercise a standalone [`FileLogger`] on a temp directory, never the
//! real user log.

use std::fs::{self, OpenOptions};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, OnceLock};
use std::time::{SystemTime, UNIX_EPOCH};

pub const LOG_FILE: &str = "nymlite.log";
pub const OLD_LOG_FILE: &str = "nymlite.old.log";
pub const MAX_LOG_BYTES: u64 = 2 * 1024 * 1024;
const MAX_MESSAGE_CHARS: usize = 512;

pub struct FileLogger {
    dir: PathBuf,
    max_bytes: u64,
}

impl FileLogger {
    pub fn new(dir: PathBuf, max_bytes: u64) -> Self {
        Self {
            dir,
            max_bytes: max_bytes.max(64),
        }
    }

    pub fn log_path(&self) -> PathBuf {
        self.dir.join(LOG_FILE)
    }

    pub fn log(&self, level: &str, message: &str) {
        let line = format_log_line(level, message);
        if let Err(err) = append_line_limited(&self.dir, &line, self.max_bytes) {
            // Never log the message itself on failure; keep diagnostics minimal.
            eprintln!("[nymlite] file log write failed: {err}");
        }
    }

    /// Non-blocking variant for the panic hook: if another thread (or this
    /// thread during a panic inside logging) already holds `APPEND_LOCK`, the
    /// line is dropped rather than deadlocking the panic path. Returns true
    /// when the line was written.
    pub fn log_nonblocking(&self, level: &str, message: &str) -> bool {
        let line = format_log_line(level, message);
        match append_line_limited_inner(&self.dir, &line, self.max_bytes, false) {
            Ok(()) => true,
            Err(err) if err.kind() == std::io::ErrorKind::WouldBlock => false,
            Err(err) => {
                eprintln!("[nymlite] file log write failed: {err}");
                false
            }
        }
    }
}

/// Strips CR/LF and other control characters, folds runs of whitespace and
/// caps the message so one log line can never exceed the rotation limit.
pub fn sanitize_message(message: &str) -> String {
    let mut out = String::new();
    let mut last_space = false;
    for ch in message.chars() {
        if ch.is_control() || ch.is_whitespace() {
            if !last_space && !out.is_empty() {
                out.push(' ');
                last_space = true;
            }
            continue;
        }
        last_space = false;
        out.push(ch);
        if out.chars().count() >= MAX_MESSAGE_CHARS {
            break;
        }
    }
    out.trim_end().to_owned()
}

fn epoch_timestamp() -> String {
    match SystemTime::now().duration_since(UNIX_EPOCH) {
        Ok(duration) => format!("{}.{:03}", duration.as_secs(), duration.subsec_millis()),
        Err(_) => "0.000".to_owned(),
    }
}

pub fn format_log_line(level: &str, message: &str) -> String {
    let level: String = level
        .chars()
        .filter(|ch| ch.is_ascii_alphabetic())
        .take(8)
        .collect::<String>()
        .to_ascii_uppercase();
    format!(
        "[{}] {} {}\n",
        epoch_timestamp(),
        if level.is_empty() {
            "INFO"
        } else {
            level.as_str()
        },
        sanitize_message(message)
    )
}

fn truncate_to_bytes(text: &str, max_bytes: usize) -> &str {
    if text.len() <= max_bytes {
        return text;
    }
    let mut end = max_bytes;
    while end > 0 && !text.is_char_boundary(end) {
        end -= 1;
    }
    &text[..end]
}

static APPEND_LOCK: Mutex<()> = Mutex::new(());

/// Appends one line, rotating before the write when it would exceed `max_bytes`.
pub fn append_line_limited(dir: &Path, line: &str, max_bytes: u64) -> std::io::Result<()> {
    append_line_limited_inner(dir, line, max_bytes, true)
}

fn append_line_limited_inner(
    dir: &Path,
    line: &str,
    max_bytes: u64,
    wait_for_lock: bool,
) -> std::io::Result<()> {
    // Serialize append/rotate across all threads (UI thread, panic hook,
    // tests). Recover from poisoning so a panic elsewhere cannot kill logging.
    // The panic path uses try_lock so a panic while this thread already holds
    // the lock drops the line instead of deadlocking.
    let _guard = if wait_for_lock {
        APPEND_LOCK
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    } else {
        match APPEND_LOCK.try_lock() {
            Ok(guard) => guard,
            Err(std::sync::TryLockError::Poisoned(poisoned)) => poisoned.into_inner(),
            Err(std::sync::TryLockError::WouldBlock) => {
                return Err(std::io::Error::new(
                    std::io::ErrorKind::WouldBlock,
                    "log append lock is held",
                ));
            }
        }
    };
    fs::create_dir_all(dir)?;
    let path = dir.join(LOG_FILE);
    let old_path = dir.join(OLD_LOG_FILE);
    let max_bytes = max_bytes.max(1);
    let line = line.strip_suffix('\n').unwrap_or(line);
    let line = truncate_to_bytes(line, max_bytes.saturating_sub(1) as usize);
    let line_len = line.len() as u64 + 1;

    if let Ok(metadata) = fs::metadata(&path)
        && metadata.len().saturating_add(line_len) > max_bytes
    {
        let _ = fs::remove_file(&old_path);
        // A failed rename (e.g. another process holding the file) should not
        // crash the app; fall back to truncating below.
        if fs::rename(&path, &old_path).is_err() {
            let _ = fs::remove_file(&path);
        }
    }

    let mut file = OpenOptions::new().create(true).append(true).open(&path)?;
    let existing = file.metadata().map(|m| m.len()).unwrap_or(0);
    if existing.saturating_add(line_len) > max_bytes {
        // The line itself was larger than the budget, or an old file could
        // not be rotated: keep the log bounded by rewriting from the tail.
        let mut kept = String::new();
        for ch in line.chars().rev() {
            let mut candidate = String::with_capacity(ch.len_utf8() + kept.len());
            candidate.push(ch);
            candidate.push_str(&kept);
            if candidate.len() as u64 + 1 > max_bytes {
                break;
            }
            kept = candidate;
        }
        fs::write(&path, kept.as_bytes())?;
        let mut file = OpenOptions::new().append(true).open(&path)?;
        file.write_all(b"\n")?;
        return Ok(());
    }

    file.write_all(line.as_bytes())?;
    file.write_all(b"\n")?;
    Ok(())
}

static LOGGER: OnceLock<FileLogger> = OnceLock::new();

pub fn log_dir() -> PathBuf {
    crate::shell::window_state::data_dir().join("logs")
}

/// Reads the tail of `<dir>/nymlite.log`: only the last `max_lines` lines and
/// at most `max_bytes` bytes. Missing/unreadable log yields an empty string.
/// Plain read without `APPEND_LOCK` (the file is bounded by construction).
pub fn recent_tail(dir: &Path, max_lines: usize, max_bytes: usize) -> String {
    if max_lines == 0 || max_bytes == 0 {
        return String::new();
    }
    let Ok(bytes) = fs::read(dir.join(LOG_FILE)) else {
        return String::new();
    };
    let text = String::from_utf8_lossy(&bytes);
    let lines: Vec<&str> = text.lines().collect();
    let start = lines.len().saturating_sub(max_lines);
    let mut out = lines[start..].join("\n");
    if text.ends_with('\n') && !out.is_empty() {
        out.push('\n');
    }
    if out.len() > max_bytes {
        let mut cut = out.len() - max_bytes;
        while cut < out.len() && !out.is_char_boundary(cut) {
            cut += 1;
        }
        out = out[cut..].to_owned();
    }
    out
}

/// Returns (current log path, current size or 0, old-log size or 0).
pub fn log_file_info(dir: &Path) -> (PathBuf, u64, u64) {
    let size = |path: &Path| fs::metadata(path).map(|m| m.len()).unwrap_or(0);
    let path = dir.join(LOG_FILE);
    (path.clone(), size(&path), size(&dir.join(OLD_LOG_FILE)))
}

/// Initializes the process-wide logger. Failure is non-fatal (the app keeps
/// running without file logging).
pub fn init() -> Result<PathBuf, String> {
    let dir = log_dir();
    fs::create_dir_all(&dir).map_err(|e| format!("create log dir: {e}"))?;
    let logger = FileLogger::new(dir, MAX_LOG_BYTES);
    let path = logger.log_path();
    let _ = LOGGER.set(logger);
    Ok(path)
}

pub fn log(level: &str, message: &str) {
    if let Some(logger) = LOGGER.get() {
        logger.log(level, message);
    }
}

pub fn info(message: &str) {
    log("INFO", message);
}

pub fn warn(message: &str) {
    log("WARN", message);
}

pub fn error(message: &str) {
    log("ERROR", message);
}

/// Writes a panic-location line without blocking on `APPEND_LOCK`. Returns
/// true when the line was written; a held lock drops the line.
fn log_panic_location_with(logger: Option<&FileLogger>, location: &str) -> bool {
    let Some(logger) = logger else {
        return false;
    };
    logger.log_nonblocking("ERROR", &format!("panic at {location}"))
}

/// Logs panics with location only (not the payload, which could contain
/// user/secret material), then forwards to the previous hook.
pub fn install_panic_hook() {
    let previous = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |panic_info| {
        let location = panic_info
            .location()
            .map(|location| format!("{}:{}", location.file(), location.line()))
            .unwrap_or_else(|| "<unknown>".to_owned());
        let _ = log_panic_location_with(LOGGER.get(), &location);
        previous(panic_info);
    }));
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicU64, Ordering};

    static NEXT_ID: AtomicU64 = AtomicU64::new(0);

    fn temp_dir(label: &str) -> PathBuf {
        let id = NEXT_ID.fetch_add(1, Ordering::Relaxed);
        let dir = std::env::temp_dir().join(format!(
            "nymlite-log-test-{}-{label}-{id}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&dir);
        dir
    }

    #[test]
    fn rotation_caps_current_and_old_logs() {
        let dir = temp_dir("rotation");
        let logger = FileLogger::new(dir.clone(), 180);
        for index in 0..20 {
            logger.log("INFO", &format!("entry number {index} with some payload"));
        }
        let current = fs::read_to_string(dir.join(LOG_FILE)).unwrap();
        let old = fs::read_to_string(dir.join(OLD_LOG_FILE)).unwrap();
        let current_len = fs::metadata(dir.join(LOG_FILE)).unwrap().len();
        let old_len = fs::metadata(dir.join(OLD_LOG_FILE)).unwrap().len();
        assert!(current_len <= 180);
        assert!(old_len <= 180);
        assert!(current_len + old_len <= 360, "2*MAX_LOG_BYTES total cap");
        assert!(current.contains("entry number 19"));
        assert!(!old.contains("entry number 19"));
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn concurrent_appends_are_serialized_and_total_is_capped() {
        use std::sync::Arc;
        use std::thread;

        let dir = temp_dir("concurrent");
        let logger = Arc::new(FileLogger::new(dir.clone(), 512));
        let mut handles = Vec::new();
        for worker in 0..4 {
            let logger = Arc::clone(&logger);
            handles.push(thread::spawn(move || {
                for index in 0..20 {
                    logger.log("INFO", &format!("worker {worker} entry {index}"));
                }
            }));
        }
        for handle in handles {
            handle.join().unwrap();
        }
        let current = fs::read_to_string(dir.join(LOG_FILE)).unwrap();
        let current_len = fs::metadata(dir.join(LOG_FILE)).unwrap().len();
        let old_len = fs::metadata(dir.join(OLD_LOG_FILE))
            .map(|m| m.len())
            .unwrap_or(0);
        assert!(current_len <= 512);
        assert!(old_len <= 512);
        assert!(current_len + old_len <= 1024, "2*MAX_LOG_BYTES total cap");
        for line in current.lines() {
            assert!(line.starts_with('['), "torn log line: {line:?}");
            assert!(line.contains("] INFO "), "missing level: {line:?}");
        }
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn message_sanitization_strips_newlines_controls_and_caps_length() {
        let message = format!("line one\r\nline two\t{}", "x".repeat(2000));
        let line = format_log_line("info", &message);
        assert_eq!(line.matches('\n').count(), 1, "only the line terminator");
        assert!(!line.contains('\r'));
        assert!(line.chars().count() < 700);
        assert_eq!(sanitize_message("  a\n\n b\t c  "), "a b c");
        assert_eq!(
            format_log_line("", "hello").split_whitespace().nth(2),
            Some("hello")
        );
    }

    #[test]
    fn panic_hook_drops_line_instead_of_deadlocking_when_append_lock_held() {
        use std::sync::mpsc;
        use std::thread;
        use std::time::Duration;

        let dir = temp_dir("panic-reentrant");
        let logger = FileLogger::new(dir.clone(), 4096);
        let (tx, rx) = mpsc::channel();
        let handle = thread::spawn(move || {
            // Simulate a panic while the same thread holds APPEND_LOCK.
            let _guard = APPEND_LOCK.lock().unwrap();
            let logged = log_panic_location_with(Some(&logger), "logger.rs:999");
            tx.send(logged).unwrap();
        });
        let logged = rx
            .recv_timeout(Duration::from_secs(2))
            .expect("panic-path logging must not block on a held APPEND_LOCK");
        assert!(!logged);
        handle.join().unwrap();
        // The dropped line wrote nothing while the lock was held.
        assert!(!dir.join(LOG_FILE).exists());
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn oversized_single_line_never_exceeds_cap() {
        let dir = temp_dir("oversized");
        let line = format!("[0.000] INFO {}\n", "z".repeat(500));
        append_line_limited(&dir, &line, 64).unwrap();
        let size = fs::metadata(dir.join(LOG_FILE)).unwrap().len();
        assert!(size <= 64, "size was {size}");
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn recent_tail_missing_file_is_empty() {
        let dir = temp_dir("tail-missing");
        assert_eq!(recent_tail(&dir, 10, 1024), "");
        assert_eq!(
            log_file_info(&dir),
            (dir.join(LOG_FILE), 0, 0),
            "missing logs report zero sizes"
        );
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn recent_tail_keeps_only_last_n_lines() {
        let dir = temp_dir("tail-lines");
        fs::create_dir_all(&dir).unwrap();
        fs::write(dir.join(LOG_FILE), "one\ntwo\nthree\nfour\n").unwrap();
        assert_eq!(recent_tail(&dir, 2, 1024), "three\nfour\n");
        assert_eq!(recent_tail(&dir, 0, 1024), "");
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn recent_tail_respects_byte_cap() {
        let dir = temp_dir("tail-bytes");
        fs::create_dir_all(&dir).unwrap();
        // Multi-byte chars pin the char-boundary cut.
        fs::write(dir.join(LOG_FILE), "αααααααα").unwrap();
        let tail = recent_tail(&dir, 10, 5);
        assert!(tail.len() <= 5, "tail was {tail:?} ({} bytes)", tail.len());
        assert!(tail.ends_with('α'));
        assert_eq!(recent_tail(&dir, 10, 0), "");
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn log_file_info_reports_current_and_old_sizes() {
        let dir = temp_dir("log-info");
        fs::create_dir_all(&dir).unwrap();
        fs::write(dir.join(LOG_FILE), "abc\n").unwrap();
        fs::write(dir.join(OLD_LOG_FILE), "old\n").unwrap();
        assert_eq!(log_file_info(&dir), (dir.join(LOG_FILE), 4, 4));
        let _ = fs::remove_dir_all(&dir);
    }
}
