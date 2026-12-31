//! Downloading and unpacking the official Tor expert bundle.
//!
//! # Why the expert bundle
//!
//! Tor Project publishes a self-contained Windows archive containing `tor.exe`
//! and its GeoIP databases. Fetching it on demand from the settings page keeps
//! the app installer small for everyone who never turns Tor on.
//!
//! # Why the archive is verified and unpacked selectively
//!
//! The bundle is fetched from `dist.torproject.org` and checked against the
//! `sha256sums-signed-build.txt` published beside it before a single file is
//! extracted. Only `tor/tor.exe`, `data/geoip` and `data/geoip6` are taken;
//! the archive's docs, browser pluggable transports and anything else are
//! ignored, so the installed folder holds exactly what a plain client
//! connection needs.

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};

use flate2::read::GzDecoder;
use futures_util::StreamExt;
use regex::Regex;
use sha2::{Digest, Sha256};

use super::tor;

const DIST_ROOT: &str = "https://dist.torproject.org/torbrowser/";
const SUMS_FILE: &str = "sha256sums-signed-build.txt";
const ARCHIVE_PREFIX: &str = "tor-expert-bundle-windows";

static INSTALLING: AtomicBool = AtomicBool::new(false);

pub fn is_installing() -> bool {
    INSTALLING.load(Ordering::Relaxed)
}

/// Fetches the newest stable bundle, verifies it, and installs `tor.exe`.
///
/// Returns the installed Tor Browser version string (the bundle shares the
/// Tor Browser release version, which is also how the download is labelled).
pub async fn install_latest() -> Result<String, String> {
    if INSTALLING.swap(true, Ordering::SeqCst) {
        return Err("Tor is already being installed.".to_string());
    }
    // A drop guard, so an early error or a cancelled future still releases
    // the lock; otherwise one failed download would permanently block installs.
    struct Finish;
    impl Drop for Finish {
        fn drop(&mut self) {
            INSTALLING.store(false, Ordering::SeqCst);
        }
    }
    let _finish = Finish;

    // The expert bundle fetched below is the Windows archive. On Linux the page
    // is blocked as in development; a system `tor` package is the right install
    // path there rather than downloading this archive.
    if cfg!(not(windows)) {
        return Err(
            "Tor installation is not available on Linux yet. Install Tor with your package manager instead."
                .to_string(),
        );
    }

    let client = reqwest::Client::builder()
        .user_agent(concat!("projectz/", env!("CARGO_PKG_VERSION")))
        .connect_timeout(std::time::Duration::from_secs(20))
        .build()
        .map_err(|error| format!("Could not prepare the Tor download: {error}"))?;

    let version = latest_version(&client).await?;
    let filename = archive_name(&version)?;
    let archive_url = format!("{DIST_ROOT}{version}/{filename}");
    let expected = expected_hash(&client, &version, &filename).await?;

    let tmp = crate::app_paths::tmp_root();
    std::fs::create_dir_all(&tmp)
        .map_err(|error| format!("Could not create {}: {error}", tmp.display()))?;
    let archive_path = tmp.join(format!("tor-bundle-{version}.tar.gz.part"));

    if let Err(error) = download_verified(&client, &archive_url, &archive_path, &expected).await {
        let _ = std::fs::remove_file(&archive_path);
        return Err(error);
    }

    let root = tor::install_root();
    std::fs::create_dir_all(&root)
        .map_err(|error| format!("Could not create {}: {error}", root.display()))?;

    let archive_for_extract = archive_path.clone();
    let root_for_extract = root.clone();
    let extracted = tokio::task::spawn_blocking(move || {
        extract_bundle(&archive_for_extract, &root_for_extract)
    })
    .await
    .map_err(|error| format!("Tor extraction task failed: {error}"));
    let _ = std::fs::remove_file(&archive_path);
    extracted??;

    std::fs::write(root.join("version.txt"), format!("{version}\n"))
        .map_err(|error| format!("Could not record the Tor version: {error}"))?;
    tracing::info!(version, "Tor expert bundle installed");
    Ok(version)
}

/// The newest stable Tor Browser directory listed at `DIST_ROOT`.
///
/// Alpha directories (`17.0a1`) do not match the three-number pattern and are
/// skipped. The directory listing is small HTML; parsing the `href` values is
/// the stable part of that page.
async fn latest_version(client: &reqwest::Client) -> Result<String, String> {
    let response = client
        .get(DIST_ROOT)
        .timeout(std::time::Duration::from_secs(30))
        .send()
        .await
        .map_err(|error| format!("Could not reach dist.torproject.org: {error}"))?;
    if !response.status().is_success() {
        return Err(format!(
            "dist.torproject.org answered {} for the release list",
            response.status().as_u16()
        ));
    }
    let index = response
        .text()
        .await
        .map_err(|error| format!("Could not read the Tor release list: {error}"))?;
    let pattern = Regex::new(r#"href="(\d+)\.(\d+)\.(\d+)/""#)
        .expect("the release-link pattern is a valid regex");
    let mut best: Option<((u64, u64, u64), String)> = None;
    for captures in pattern.captures_iter(&index) {
        let numbers = (
            captures[1].parse::<u64>().unwrap_or(0),
            captures[2].parse::<u64>().unwrap_or(0),
            captures[3].parse::<u64>().unwrap_or(0),
        );
        let version = format!("{}.{}.{}", numbers.0, numbers.1, numbers.2);
        let newer = best
            .as_ref()
            .map(|(current, _)| numbers > *current)
            .unwrap_or(true);
        if newer {
            best = Some((numbers, version));
        }
    }
    best.map(|(_, version)| version)
        .ok_or_else(|| "No stable Tor release was found at dist.torproject.org.".to_string())
}

/// The expert bundle filename for this machine's Windows architecture.
fn archive_name(version: &str) -> Result<String, String> {
    let arch = match std::env::consts::ARCH {
        "x86_64" => "x86_64",
        "x86" => "i686",
        other => {
            return Err(format!(
                "Tor Project does not publish a Windows expert bundle for {other}."
            ))
        }
    };
    Ok(format!("{ARCHIVE_PREFIX}-{arch}-{version}.tar.gz"))
}

/// The published SHA-256 for `filename`, from the signed-build sums file.
async fn expected_hash(
    client: &reqwest::Client,
    version: &str,
    filename: &str,
) -> Result<String, String> {
    let url = format!("{DIST_ROOT}{version}/{SUMS_FILE}");
    let response = client
        .get(&url)
        .timeout(std::time::Duration::from_secs(30))
        .send()
        .await
        .map_err(|error| format!("Could not fetch the Tor checksum list: {error}"))?;
    if !response.status().is_success() {
        return Err(format!(
            "The Tor checksum list answered {}",
            response.status().as_u16()
        ));
    }
    let sums = response
        .text()
        .await
        .map_err(|error| format!("Could not read the Tor checksum list: {error}"))?;
    sums.lines()
        .find_map(|line| {
            let mut parts = line.split_whitespace();
            let hash = parts.next()?;
            let name = parts.next()?;
            (name == filename).then(|| hash.to_ascii_lowercase())
        })
        .ok_or_else(|| format!("{filename} is missing from the Tor checksum list."))
}

/// Streams the archive to disk while hashing it, then compares the digest.
async fn download_verified(
    client: &reqwest::Client,
    url: &str,
    destination: &Path,
    expected: &str,
) -> Result<(), String> {
    use tokio::io::AsyncWriteExt;

    let response = client
        .get(url)
        .send()
        .await
        .map_err(|error| format!("Could not download Tor: {error}"))?;
    if !response.status().is_success() {
        return Err(format!(
            "Tor download answered {}",
            response.status().as_u16()
        ));
    }

    let mut file = tokio::fs::File::create(destination)
        .await
        .map_err(|error| format!("Could not write {}: {error}", destination.display()))?;
    let mut hasher = Sha256::new();
    let mut body = response.bytes_stream();
    while let Some(chunk) = body.next().await {
        let chunk = chunk.map_err(|error| format!("The Tor download was interrupted: {error}"))?;
        hasher.update(&chunk);
        file.write_all(&chunk)
            .await
            .map_err(|error| format!("Could not write {}: {error}", destination.display()))?;
    }
    file.flush()
        .await
        .map_err(|error| format!("Could not finish {}: {error}", destination.display()))?;
    drop(file);

    let digest = hasher.finalize();
    let actual: String = digest.iter().map(|byte| format!("{byte:02x}")).collect();
    if actual != expected {
        return Err(format!(
            "The downloaded Tor archive failed verification (expected {expected}, got {actual})."
        ));
    }
    Ok(())
}

/// Extracts only the three files Tor needs, flattening them into `root`.
fn extract_bundle(archive_path: &Path, root: &Path) -> Result<(), String> {
    let file = std::fs::File::open(archive_path)
        .map_err(|error| format!("Could not open {}: {error}", archive_path.display()))?;
    let decoder = GzDecoder::new(file);
    let mut archive = tar::Archive::new(decoder);
    let entries = archive
        .entries()
        .map_err(|error| format!("Could not read the Tor archive: {error}"))?;

    let binary = root.join(if cfg!(windows) { "tor.exe" } else { "tor" });
    let mut tor_found = false;

    for entry in entries {
        let mut entry = entry.map_err(|error| format!("Could not read the Tor archive: {error}"))?;
        let raw = entry
            .path()
            .map_err(|error| format!("Could not read an archive path: {error}"))?
            .to_string_lossy()
            .replace('\\', "/");
        let destination: Option<PathBuf> = if matches_suffix(&raw, "tor/tor.exe") {
            tor_found = true;
            Some(binary.clone())
        } else if matches_suffix(&raw, "data/geoip") {
            Some(root.join("geoip"))
        } else if matches_suffix(&raw, "data/geoip6") {
            Some(root.join("geoip6"))
        } else {
            None
        };
        let Some(destination) = destination else {
            continue;
        };
        if let Some(parent) = destination.parent() {
            std::fs::create_dir_all(parent)
                .map_err(|error| format!("Could not create {}: {error}", parent.display()))?;
        }
        entry
            .unpack(&destination)
            .map_err(|error| format!("Could not extract {}: {error}", destination.display()))?;
    }

    if !tor_found {
        return Err("The Tor archive did not contain tor.exe.".to_string());
    }
    Ok(())
}

/// Matches an archive entry path against a known suffix at a path boundary.
fn matches_suffix(path: &str, suffix: &str) -> bool {
    path == suffix || path.ends_with(&format!("/{suffix}"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn archive_entries_match_only_at_a_path_boundary() {
        assert!(matches_suffix("tor/tor.exe", "tor/tor.exe"));
        assert!(matches_suffix("./tor/tor.exe", "tor/tor.exe"));
        assert!(matches_suffix("data/geoip", "data/geoip"));
        assert!(!matches_suffix("data/geoip6", "data/geoip"));
        assert!(!matches_suffix("docs/geoip", "data/geoip"));
    }

    #[test]
    fn sums_lines_are_parsed_as_hash_and_name() {
        let line = "a604c095282582fb7a466a47c945715f0ea148cbe8bbfe71a070970c702dbbd9  tor-expert-bundle-windows-x86_64-16.0.4.tar.gz";
        let mut parts = line.split_whitespace();
        assert_eq!(
            parts.next().unwrap().len(),
            64,
            "the checksum is a full SHA-256"
        );
        assert_eq!(
            parts.next().unwrap(),
            "tor-expert-bundle-windows-x86_64-16.0.4.tar.gz"
        );
    }
}
