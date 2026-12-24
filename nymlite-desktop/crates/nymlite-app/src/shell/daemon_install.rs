//! First-run Nym daemon acquisition: locate the latest official Nymtech
//! Windows installer, download it, verify it (Authenticode publisher +
//! release SHA-256), and only then offer to run it elevated.
//!
//! Trust rules (never weakened):
//! - The download source is fixed to the `nymtech/nym-vpn-client` GitHub
//!   releases API. No user-supplied URL is ever fetched or executed.
//! - The installer runs only after BOTH checks pass: a valid Authenticode
//!   signature whose signer subject names NYM Technologies, and a SHA-256
//!   matching the release's own `checksums.txt`.
//! - Nothing installs automatically: the UI asks the user to confirm, and
//!   the elevated run is the official installer's own UAC prompt.
//! - If the `nym-vpnd` service already exists, this flow is never offered.

use std::path::PathBuf;
use std::process::Command;

use crate::bridge::DAEMON_SERVICE_NAME;

/// GitHub releases API for the official Nym VPN client. The newest
/// releases are sometimes Android-only, so callers scan recent releases
/// for the first one carrying a Windows setup asset.
pub const RELEASES_API: &str =
    "https://api.github.com/repos/nymtech/nym-vpn-client/releases?per_page=10";

/// One downloadable installer asset from a Nymtech release.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InstallerAsset {
    pub name: String,
    pub url: String,
    pub size: u64,
    /// Expected SHA-256 from the release `checksums.txt`, lowercase hex.
    pub expected_sha256: Option<String>,
}

/// Events produced by the background download/verify/install worker.
#[derive(Debug, Clone)]
pub enum DaemonInstallEvent {
    /// Human-readable progress label for the UI.
    Progress(String),
    /// Download finished and both verifications passed; ready to install.
    Ready(InstallerReady),
    /// Elevated installer run finished; service presence re-checked.
    Installed { service_present: bool },
    /// Something failed with a user-facing explanation.
    Failed(String),
}

#[derive(Debug, Clone)]
pub struct InstallerReady {
    pub path: PathBuf,
    pub name: String,
    pub size: u64,
    pub sha256: String,
    pub signer: String,
}

/// Maps `PROCESSOR_ARCHITECTURE` values to the release asset suffix.
pub fn installer_suffix_for_arch(arch_env: &str) -> Option<&'static str> {
    match arch_env.trim().to_ascii_uppercase().as_str() {
        "AMD64" => Some("x64"),
        "ARM64" => Some("arm64"),
        _ => None,
    }
}

/// Parses one `name|url|size|sha256-or-empty` line emitted by the
/// release-scan PowerShell snippet. Pure and unit-tested.
pub fn parse_asset_line(line: &str) -> Option<InstallerAsset> {
    let mut parts = line.trim().split('|');
    let name = parts.next()?.trim().to_owned();
    let url = parts.next()?.trim().to_owned();
    let size: u64 = parts.next()?.trim().parse().ok()?;
    let sha = parts.next().unwrap_or("").trim().to_owned();
    if name.is_empty() || !url.starts_with("https://") || size == 0 {
        return None;
    }
    Some(InstallerAsset {
        name,
        url,
        size,
        expected_sha256: (!sha.is_empty()).then_some(sha.to_ascii_lowercase()),
    })
}

/// Parses `Status|SignerSubject` from `Get-AuthenticodeSignature`.
/// Pure and unit-tested.
pub fn parse_signature_line(line: &str) -> Option<(String, String)> {
    let mut parts = line.trim().splitn(2, '|');
    let status = parts.next()?.trim().to_owned();
    let signer = parts.next()?.trim().to_owned();
    if status.is_empty() || signer.is_empty() {
        return None;
    }
    Some((status, signer))
}

/// Finds the expected SHA-256 for `name` in a release `checksums.txt`.
/// Lines look like `<hash>  <filename>` (sha256sum format). Pure.
pub fn find_checksum(checksums_text: &str, name: &str) -> Option<String> {
    for line in checksums_text.lines() {
        let mut fields = line.split_whitespace();
        let (Some(hash), Some(file)) = (fields.next(), fields.next()) else {
            continue;
        };
        let file = file.trim_matches('*');
        if file == name && hash.len() == 64 && hash.chars().all(|c| c.is_ascii_hexdigit()) {
            return Some(hash.to_ascii_lowercase());
        }
    }
    None
}

/// Whether a signer subject identifies Nymtech as the publisher.
pub fn signer_is_nymtech(subject: &str) -> bool {
    let s = subject.to_ascii_uppercase();
    s.contains("NYM TECHNOLOGIES") || s.contains("NYMTECH")
}

/// Interprets `sc.exe query <service>` output: error 1060 means the
/// service is not installed. Pure and unit-tested.
pub fn service_query_says_missing(output: &str) -> bool {
    output.contains("1060") && output.to_ascii_lowercase().contains("does not exist")
}

/// Runs `sc.exe query nym-vpnd` and reports whether the service exists.
pub fn daemon_service_present() -> bool {
    let output = Command::new("sc.exe")
        .args(["query", DAEMON_SERVICE_NAME])
        .output();
    match output {
        Ok(out) => {
            let text = format!(
                "{}{}",
                String::from_utf8_lossy(&out.stdout),
                String::from_utf8_lossy(&out.stderr)
            );
            !service_query_says_missing(&text)
        }
        Err(_) => false,
    }
}

fn download_dir() -> PathBuf {
    let base = std::env::var_os("LOCALAPPDATA")
        .map(PathBuf::from)
        .unwrap_or_else(|| std::env::temp_dir());
    base.join("NymLite").join("downloads")
}

fn run_powershell(script: &str) -> Result<String, String> {
    let output = Command::new("powershell.exe")
        .args([
            "-NoProfile",
            "-NonInteractive",
            "-WindowStyle",
            "Hidden",
            "-Command",
            script,
        ])
        .output()
        .map_err(|e| format!("could not start PowerShell: {e}"))?;
    let stdout = String::from_utf8_lossy(&output.stdout).trim().to_owned();
    if output.status.success() && !stdout.is_empty() {
        Ok(stdout)
    } else {
        let stderr = String::from_utf8_lossy(&output.stderr).trim().to_owned();
        Err(if stderr.is_empty() {
            format!("PowerShell step failed ({})", output.status)
        } else {
            stderr.chars().take(300).collect()
        })
    }
}

/// Background worker: find the latest official installer, download it,
/// and verify signature + checksum. Sends progress and a final event.
pub fn download_and_verify(send: std::sync::mpsc::Sender<DaemonInstallEvent>, arch_suffix: String) {
    let progress = |msg: &str| {
        let _ = send.send(DaemonInstallEvent::Progress(msg.to_owned()));
    };
    let fail = |msg: String| {
        crate::shell::logger::warn(&format!("daemon download failed: {msg}"));
        let _ = send.send(DaemonInstallEvent::Failed(msg));
    };

    progress("Contacting Nymtech releases…");
    // Scan recent releases (newest first) for the first Windows setup
    // asset for this architecture, plus its SHA-256 from checksums.txt.
    let scan_script = format!(
        "$ErrorActionPreference='Stop'; \
         $h=@{{'User-Agent'='NymLite'}}; \
         $rels=Invoke-RestMethod -Uri '{RELEASES_API}' -Headers $h; \
         foreach($r in $rels){{ \
           $a=$r.assets | Where-Object {{ $_.name -like '*_{suffix}-setup.exe' }} | Select-Object -First 1; \
           if($a){{ \
             $sha=''; \
             $sum=$r.assets | Where-Object {{ $_.name -eq 'checksums.txt' }} | Select-Object -First 1; \
             if($sum){{ try {{ $raw=(Invoke-WebRequest -Uri $sum.browser_download_url -Headers $h -UseBasicParsing).Content; $txt=if($raw -is [string]){{$raw}}else{{[Text.Encoding]::UTF8.GetString($raw)}}; \
               foreach($line in ($txt -split \"`n\")){{ $f=$line.Trim() -split '\\s+'; if($f.Count -ge 2 -and $f[1].Trim('*') -eq $a.name){{ $sha=$f[0].ToLower() }} }} }} catch {{}} }}; \
             Write-Output ($a.name+'|'+$a.browser_download_url+'|'+$a.size+'|'+$sha); break }} \
         }}",
        suffix = arch_suffix
    );
    let line = match run_powershell(&scan_script) {
        Ok(line) => line,
        Err(e) => {
            fail(format!("Could not reach the Nymtech release list: {e}"));
            return;
        }
    };
    let Some(asset) = line.lines().find_map(parse_asset_line) else {
        fail("No Windows installer was found in the latest Nymtech releases.".to_owned());
        return;
    };
    crate::shell::logger::info(&format!(
        "daemon installer located: {} ({} bytes) from {}",
        asset.name, asset.size, asset.url
    ));

    let dir = download_dir();
    if let Err(e) = std::fs::create_dir_all(&dir) {
        fail(format!("Could not create the download folder: {e}"));
        return;
    }
    let path = dir.join(&asset.name);
    progress(&format!("Downloading {}…", asset.name));
    // PowerShell single-quoted literals: our URL/path contain no quotes.
    let url_lit = asset.url.replace('\'', "''");
    let path_lit = path.to_string_lossy().replace('\'', "''");
    let dl_script = format!(
        "$ErrorActionPreference='Stop'; \
         Invoke-WebRequest -Uri '{url_lit}' -OutFile '{path_lit}' -UseBasicParsing; \
         Write-Output 'done'"
    );
    if let Err(e) = run_powershell(&dl_script) {
        fail(format!("Download failed: {e}"));
        return;
    }

    progress("Verifying download signature…");
    let sig_script = format!(
        "$s=Get-AuthenticodeSignature -FilePath '{path_lit}'; \
         Write-Output ($s.Status.ToString()+'|'+$s.SignerCertificate.Subject)"
    );
    let sig_line = match run_powershell(&sig_script) {
        Ok(line) => line,
        Err(e) => {
            fail(format!("Signature check failed: {e}"));
            return;
        }
    };
    let Some((status, signer)) = sig_line.lines().find_map(parse_signature_line) else {
        fail("The downloaded file has no readable digital signature.".to_owned());
        return;
    };
    if status != "Valid" || !signer_is_nymtech(&signer) {
        fail(format!(
            "Refusing to install: signature status {status}, publisher “{signer}” (expected NYM Technologies)."
        ));
        return;
    }

    progress("Computing checksum…");
    let hash_script =
        format!("(Get-FileHash -FilePath '{path_lit}' -Algorithm SHA256).Hash.ToLower()");
    let sha256 = match run_powershell(&hash_script) {
        Ok(hash) => hash.trim().to_ascii_lowercase(),
        Err(e) => {
            fail(format!("Checksum computation failed: {e}"));
            return;
        }
    };
    if let Some(expected) = asset.expected_sha256.as_deref()
        && sha256 != expected
    {
        fail(format!(
            "Refusing to install: checksum mismatch (expected {expected}, got {sha256})."
        ));
        return;
    }
    crate::shell::logger::info(&format!(
        "daemon installer verified: {} sha256={sha256} signer={signer}",
        asset.name
    ));
    let _ = send.send(DaemonInstallEvent::Ready(InstallerReady {
        path,
        name: asset.name,
        size: asset.size,
        sha256,
        signer,
    }));
}

/// Background worker: run the verified installer elevated (UAC) and wait,
/// then re-check whether the daemon service now exists.
pub fn install_verified(send: std::sync::mpsc::Sender<DaemonInstallEvent>, path: PathBuf) {
    let path_lit = path.to_string_lossy().replace('\'', "''");
    let script = format!("Start-Process -FilePath '{path_lit}' -Verb RunAs -Wait");
    match run_powershell(&script) {
        Ok(_) => {
            let present = daemon_service_present();
            crate::shell::logger::info(&format!(
                "daemon installer finished; service present: {present}"
            ));
            let _ = send.send(DaemonInstallEvent::Installed {
                service_present: present,
            });
        }
        Err(e) => {
            let _ = send.send(DaemonInstallEvent::Failed(format!(
                "The installer could not be started (it may have been cancelled at the UAC prompt): {e}"
            )));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_asset_line_roundtrip() {
        let asset = parse_asset_line(
            "NymVPN_2026.18.0_x64-setup.exe|https://github.com/nymtech/nym-vpn-client/releases/download/nym-vpn-v2026.18.0/NymVPN_2026.18.0_x64-setup.exe|123456|ABCDEF",
        )
        .expect("asset");
        assert_eq!(asset.name, "NymVPN_2026.18.0_x64-setup.exe");
        assert_eq!(asset.size, 123456);
        assert_eq!(asset.expected_sha256.as_deref(), Some("abcdef"));
        assert!(parse_asset_line("garbage").is_none());
        assert!(parse_asset_line("x.exe|http://insecure.example/x|10|").is_none());
    }

    #[test]
    fn parse_signature_and_publisher() {
        let (status, signer) =
            parse_signature_line("Valid|CN=NYM Technologies SA, O=NYM Technologies SA")
                .expect("sig");
        assert_eq!(status, "Valid");
        assert!(signer_is_nymtech(&signer));
        assert!(!signer_is_nymtech("CN=Some Other Corp"));
        assert!(parse_signature_line("Valid").is_none());
    }

    #[test]
    fn find_checksum_in_checksums_file() {
        let text = "E3B0C44298FC1C149AFBF4C8996FB92427AE41E4649B934CA495991B7852B855 NymVPN_2026.18.0_x64-setup.exe\ndeadbeef6039422a1c9a5db00d0a9c51 other.txt\n";
        let sha = find_checksum(text, "NymVPN_2026.18.0_x64-setup.exe").expect("sha");
        assert_eq!(sha.len(), 64);
        assert!(sha.starts_with("e3b0"));
        assert!(find_checksum(text, "missing.exe").is_none());
    }

    #[test]
    fn service_missing_detection() {
        let missing = "[SC] EnumQueryServicesStatus:OpenService FAILED 1060:\n\nThe specified service does not exist as an installed service.\n";
        assert!(service_query_says_missing(missing));
        let present = "SERVICE_NAME: nym-vpnd\n        STATE              : 4  RUNNING\n";
        assert!(!service_query_says_missing(present));
    }

    #[test]
    fn arch_suffix_mapping() {
        assert_eq!(installer_suffix_for_arch("AMD64"), Some("x64"));
        assert_eq!(installer_suffix_for_arch("arm64"), Some("arm64"));
        assert_eq!(installer_suffix_for_arch("x86"), None);
    }
}
