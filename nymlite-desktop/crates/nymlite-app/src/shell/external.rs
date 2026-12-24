//! External links: strict `https://` validation and default-browser launch.
//!
//! Account links come from the daemon and are opened with `ShellExecuteW`.
//! Only well-formed `https://` URLs are accepted; every other scheme
//! (`http:`, `file:`, `javascript:`, custom app protocols, ...), embedded
//! whitespace/control characters, credentials in the authority or malformed
//! hosts/ports are rejected before reaching the shell.

use std::net::{Ipv4Addr, Ipv6Addr};
#[cfg(any(windows, test))]
use std::path::{Path, PathBuf};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum UrlError {
    Empty,
    NotHttps,
    TooLong,
    InvalidCharacter,
    MissingHost,
    UserInfo,
    InvalidHost,
    InvalidPort,
}

impl UrlError {
    pub fn message(self) -> &'static str {
        match self {
            Self::Empty => "the link is empty",
            Self::NotHttps => "only https:// links can be opened",
            Self::TooLong => "the link is too long",
            Self::InvalidCharacter => "the link contains unsupported characters",
            Self::MissingHost => "the link has no host name",
            Self::UserInfo => "the link contains a user name or password",
            Self::InvalidHost => "the link host name is not valid",
            Self::InvalidPort => "the link port is not valid",
        }
    }
}

/// Validates an external URL. Returns the original string on success so the
/// browser receives exactly what the daemon supplied.
pub fn validate_https_url(raw: &str) -> Result<&str, UrlError> {
    if raw.is_empty() {
        return Err(UrlError::Empty);
    }
    if raw.len() > 2048 {
        return Err(UrlError::TooLong);
    }
    if raw.chars().any(|ch| {
        ch.is_control() || ch.is_whitespace() || matches!(ch, '"' | '\'' | '<' | '>' | '`' | '\\')
    }) {
        return Err(UrlError::InvalidCharacter);
    }
    let rest = raw.strip_prefix("https://").ok_or(UrlError::NotHttps)?;
    if rest.is_empty() || rest.starts_with('/') || rest.starts_with('?') || rest.starts_with('#') {
        return Err(UrlError::MissingHost);
    }
    let authority_end = rest
        .find(|ch| matches!(ch, '/' | '?' | '#'))
        .unwrap_or(rest.len());
    let authority = &rest[..authority_end];
    if authority.is_empty() {
        return Err(UrlError::MissingHost);
    }
    if authority.contains('@') {
        return Err(UrlError::UserInfo);
    }

    if let Some(after_open) = authority.strip_prefix('[') {
        let close = after_open.find(']').ok_or(UrlError::InvalidHost)?;
        let host = &after_open[..close];
        host.parse::<Ipv6Addr>()
            .map_err(|_| UrlError::InvalidHost)?;
        let remainder = &after_open[close + 1..];
        if !remainder.is_empty() {
            let port = remainder.strip_prefix(':').ok_or(UrlError::InvalidHost)?;
            validate_port(port)?;
        }
        return Ok(raw);
    }

    let mut pieces = authority.split(':');
    let host = pieces.next().unwrap_or("");
    if let Some(port) = pieces.next() {
        if pieces.next().is_some() {
            return Err(UrlError::InvalidHost);
        }
        validate_port(port)?;
    }
    validate_host(host)?;
    Ok(raw)
}

fn validate_port(port: &str) -> Result<(), UrlError> {
    if port.is_empty() || !port.bytes().all(|byte| byte.is_ascii_digit()) {
        return Err(UrlError::InvalidPort);
    }
    match port.parse::<u32>() {
        Ok(value) if (1..=65535).contains(&value) => Ok(()),
        _ => Err(UrlError::InvalidPort),
    }
}

fn validate_host(host: &str) -> Result<(), UrlError> {
    if host.is_empty() {
        return Err(UrlError::MissingHost);
    }
    if host.len() > 253 {
        return Err(UrlError::InvalidHost);
    }
    if host.parse::<Ipv4Addr>().is_ok() {
        return Ok(());
    }
    if host
        .bytes()
        .all(|byte| byte.is_ascii_digit() || byte == b'.')
    {
        // Numeric dotted hosts like `127.1` or `1.2.3.999` are shorthand /
        // out-of-range IPv4 forms that browsers may reinterpret; only a
        // strict dotted-quad accepted by Ipv4Addr above is allowed.
        return Err(UrlError::InvalidHost);
    }
    if host.starts_with('.') || host.ends_with('.') || host.contains("..") {
        return Err(UrlError::InvalidHost);
    }
    for label in host.split('.') {
        if label.is_empty() || label.len() > 63 {
            return Err(UrlError::InvalidHost);
        }
        if label.starts_with('-') || label.ends_with('-') {
            return Err(UrlError::InvalidHost);
        }
        if !label
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || byte == b'-')
        {
            return Err(UrlError::InvalidHost);
        }
        // WHATWG URL parsers reinterpret hex (`0x7f`) and leading-zero
        // octal (`0177`) numeric labels as IPv4 octets. Only a strict dotted
        // quad already accepted by `Ipv4Addr` above may use numeric-only
        // labels; reject these alternate radix forms everywhere else.
        // Conservative policy: this rejects any label starting `0x`/`0X` or
        // a leading zero followed by another digit, including otherwise valid
        // alphabetic hostnames such as `01.example` / `001.example`. The
        // intentional over-rejection is documented in README and pinned by
        // tests.
        let bytes = label.as_bytes();
        if bytes.len() >= 2
            && bytes[0] == b'0'
            && (bytes[1] == b'x' || bytes[1] == b'X' || bytes[1].is_ascii_digit())
        {
            return Err(UrlError::InvalidHost);
        }
    }
    Ok(())
}

fn wide_null(text: &str) -> Vec<u16> {
    text.encode_utf16().chain(std::iter::once(0)).collect()
}

/// Opens an already-validated URL with the system default browser.
/// Returns a user-facing error message (never echoing a rejected URL) on
/// validation or shell failure.
#[cfg(windows)]
pub fn open_url(url: &str) -> Result<(), String> {
    use windows_sys::Win32::UI::Shell::ShellExecuteW;
    use windows_sys::Win32::UI::WindowsAndMessaging::SW_SHOWNORMAL;

    let url = validate_https_url(url).map_err(|err| err.message().to_owned())?;
    let operation = wide_null("open");
    let target = wide_null(url);
    let result = unsafe {
        ShellExecuteW(
            std::ptr::null_mut(),
            operation.as_ptr(),
            target.as_ptr(),
            std::ptr::null(),
            std::ptr::null(),
            SW_SHOWNORMAL,
        )
    };
    if result as isize > 32 {
        Ok(())
    } else {
        Err("the default browser could not be launched".to_owned())
    }
}

#[cfg(not(windows))]
pub fn open_url(url: &str) -> Result<(), String> {
    validate_https_url(url).map_err(|err| err.message().to_owned())?;
    Err("opening external links is only implemented on Windows".to_owned())
}

#[cfg(any(windows, test))]
fn log_folder_target(dir: &Path) -> PathBuf {
    dir.to_path_buf()
}

/// Opens the app log folder (see `crate::shell::logger::log_dir`) in the OS
/// file manager. The path is resolved internally; no caller-supplied path
/// is accepted.
#[cfg(windows)]
pub fn open_log_folder() -> Result<(), String> {
    use windows_sys::Win32::UI::Shell::ShellExecuteW;
    use windows_sys::Win32::UI::WindowsAndMessaging::SW_SHOWNORMAL;

    let dir = log_folder_target(&crate::shell::logger::log_dir());
    std::fs::create_dir_all(&dir).map_err(|err| format!("create log folder: {err}"))?;
    let operation = wide_null("open");
    let target = wide_null(&dir.to_string_lossy());
    let result = unsafe {
        ShellExecuteW(
            std::ptr::null_mut(),
            operation.as_ptr(),
            target.as_ptr(),
            std::ptr::null(),
            std::ptr::null(),
            SW_SHOWNORMAL,
        )
    };
    if result as isize > 32 {
        Ok(())
    } else {
        Err("the log folder could not be opened".to_owned())
    }
}

#[cfg(not(windows))]
pub fn open_log_folder() -> Result<(), String> {
    Err("unsupported platform".to_owned())
}

/// Convenience for the Onboarding notice: success or a safe error message.
pub fn open_external(url: &str) -> String {
    match open_url(url) {
        Ok(()) => "Opened the link in your browser.".to_owned(),
        Err(reason) => format!("Couldn't open that link: {reason}."),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn accepts_well_formed_https_urls() {
        for url in [
            "https://example.com",
            "https://example.com/",
            "https://example.com/sign-up?ref=one#top",
            "https://sub.example.co.uk:8443/path",
            "https://127.0.0.1:443/",
            "https://[2001:db8::1]/account",
            "https://xn--bcher-kva.example/",
        ] {
            assert_eq!(validate_https_url(url), Ok(url), "should accept {url}");
        }
    }

    #[test]
    fn rejects_non_https_and_smuggled_schemes() {
        for url in [
            "http://example.com",
            "HTTP://example.com",
            "Https://example.com",
            "javascript:alert(1)",
            "file:///C:/Windows/win.ini",
            "data:text/html,hi",
            "mailto:user@example.com",
            "ms-settings:privacy",
            "//example.com",
            "",
        ] {
            assert!(validate_https_url(url).is_err(), "should reject {url:?}");
        }
        assert_eq!(
            validate_https_url("http://example.com"),
            Err(UrlError::NotHttps)
        );
        assert_eq!(validate_https_url(""), Err(UrlError::Empty));
    }

    #[test]
    fn rejects_whitespace_controls_userinfo_bad_hosts_and_ports() {
        for (url, expected) in [
            ("https://example.com/a b", UrlError::InvalidCharacter),
            ("https://example.com/\n", UrlError::InvalidCharacter),
            ("https://example.com/\"x", UrlError::InvalidCharacter),
            (
                "https://example.com\\@evil.test/",
                UrlError::InvalidCharacter,
            ),
            ("https://", UrlError::MissingHost),
            ("https:///path", UrlError::MissingHost),
            ("https://user:pass@example.com/", UrlError::UserInfo),
            ("https://@example.com/", UrlError::UserInfo),
            ("https://-bad.example/", UrlError::InvalidHost),
            ("https://bad-.example/", UrlError::InvalidHost),
            ("https://bad..example/", UrlError::InvalidHost),
            ("https://example.com:0/", UrlError::InvalidPort),
            ("https://example.com:99999/", UrlError::InvalidPort),
            ("https://example.com:abc/", UrlError::InvalidPort),
            ("https://example.com:/", UrlError::InvalidPort),
            ("https://[not-ipv6]/", UrlError::InvalidHost),
            ("https://127.1/", UrlError::InvalidHost),
            ("https://1.2.3.999/", UrlError::InvalidHost),
            ("https://127.0.0.256/", UrlError::InvalidHost),
            ("https://0177.0.0.1/", UrlError::InvalidHost),
            ("https://0177.1/", UrlError::InvalidHost),
            ("https://0x7f.0.0.1/", UrlError::InvalidHost),
            ("https://0X7F.0.0.1/", UrlError::InvalidHost),
            ("https://0x7f.1/", UrlError::InvalidHost),
            ("https://example.0x7f/", UrlError::InvalidHost),
            ("https://example.001/", UrlError::InvalidHost),
            ("https://01.example/", UrlError::InvalidHost),
            ("https://001.example/", UrlError::InvalidHost),
            ("https://0x.example/", UrlError::InvalidHost),
            ("https://2130706433/", UrlError::InvalidHost),
        ] {
            assert_eq!(validate_https_url(url), Err(expected), "{url}");
        }

        // A valid strict dotted-quad IPv4 host (including a port) still works.
        assert_eq!(
            validate_https_url("https://127.0.0.1:443/path"),
            Ok("https://127.0.0.1:443/path")
        );
        // Numeric labels in an ordinary hostname remain valid, as do labels
        // that merely contain digits/alphanumerics.
        for url in [
            "https://example.123/",
            "https://a0x1.example/",
            "https://version0.example/",
            "https://0.example/",
            "https://dev-01.example/",
        ] {
            assert_eq!(validate_https_url(url), Ok(url), "should accept {url}");
        }

        let too_long = format!("https://example.com/{}", "a".repeat(2048));
        assert_eq!(validate_https_url(&too_long), Err(UrlError::TooLong));
    }

    #[test]
    fn log_folder_target_returns_given_dir() {
        assert_eq!(
            log_folder_target(Path::new("some/logs")),
            std::path::PathBuf::from("some/logs")
        );
    }

    #[test]
    fn unsafe_links_are_not_handed_to_the_browser() {
        let message = open_external("file:///C:/secret.txt");
        assert!(message.contains("https://"));
        assert!(!message.contains("C:/secret.txt"));
    }
}
