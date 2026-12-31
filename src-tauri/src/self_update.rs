//! Automatic updates from this project's GitHub releases.
//!
//! A release is only an update when it carries an asset for the running
//! platform: on Windows that is the NSIS setup executable, on Linux it is the
//! raw x86-64 ELF binary. A release that only holds the other platform's build
//! is skipped, so a Linux beta never hides a Windows release or the other way
//! around.
//!
//! Nothing downloaded here runs or replaces the app until its SHA-256 matches
//! the digest GitHub publishes for the release asset. The platform payload is
//! also sanity-checked (PE/ELF header) before it is handed to the installer or
//! written over the running executable.

use std::fs;
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::time::Duration;

use semver::Version;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use tauri::AppHandle;

const RELEASES_URL: &str =
    "https://api.github.com/repos/Herra-Atlas/projectz/releases?per_page=30";
const USER_AGENT: &str = concat!("ProjectZ/", env!("CARGO_PKG_VERSION"));
const MAX_UPDATE_BYTES: u64 = 300 * 1024 * 1024;

/// Hosts a release download may pass through. GitHub answers the first request
/// itself and redirects the asset bytes to one of its storage hosts.
const DOWNLOAD_HOSTS: &[&str] = &[
    "github.com",
    "release-assets.githubusercontent.com",
    "objects.githubusercontent.com",
];

/// Which asset in a release this installation can consume.
#[allow(dead_code)] // Each target constructs only its own variant in normal builds.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Platform {
    Windows,
    Linux,
}

impl Platform {
    fn label(self) -> &'static str {
        match self {
            Self::Windows => "windows",
            Self::Linux => "linux",
        }
    }
}

#[cfg(target_os = "windows")]
fn current_platform() -> Result<Platform, String> {
    Ok(Platform::Windows)
}

#[cfg(target_os = "linux")]
fn current_platform() -> Result<Platform, String> {
    Ok(Platform::Linux)
}

#[cfg(not(any(target_os = "windows", target_os = "linux")))]
fn current_platform() -> Result<Platform, String> {
    Err("Automatic updates are not available on this platform yet.".to_string())
}

#[derive(Debug, Clone, Deserialize)]
struct GitHubRelease {
    tag_name: String,
    name: Option<String>,
    html_url: String,
    draft: bool,
    published_at: Option<String>,
    body: Option<String>,
    #[serde(default)]
    assets: Vec<GitHubAsset>,
}

#[derive(Debug, Clone, Deserialize)]
struct GitHubAsset {
    name: String,
    browser_download_url: String,
    size: u64,
    digest: Option<String>,
}

/// The update the System page offers. Mirrored in `SystemPage.tsx`.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct AppUpdateInfo {
    pub current_version: String,
    pub version: String,
    pub tag: String,
    pub release_name: String,
    pub release_url: String,
    pub published_at: Option<String>,
    pub notes: String,
    pub asset_name: String,
    pub asset_size: u64,
    pub platform: String,
}

#[derive(Debug, Clone)]
struct UpdateCandidate {
    release: GitHubRelease,
    version: Version,
    asset: GitHubAsset,
    digest: String,
    url: reqwest::Url,
}

impl UpdateCandidate {
    fn info(&self, current: &Version, platform: Platform) -> AppUpdateInfo {
        let release_name = self
            .release
            .name
            .as_deref()
            .map(str::trim)
            .filter(|name| !name.is_empty())
            .map(str::to_string)
            .unwrap_or_else(|| self.release.tag_name.clone());
        AppUpdateInfo {
            current_version: current.to_string(),
            version: self.version.to_string(),
            tag: self.release.tag_name.clone(),
            release_name,
            release_url: self.release.html_url.clone(),
            published_at: self.release.published_at.clone(),
            notes: self.release.body.clone().unwrap_or_default(),
            asset_name: self.asset.name.clone(),
            asset_size: self.asset.size,
            platform: platform.label().to_string(),
        }
    }
}

/// The numeric version at the start of a release tag.
///
/// Tags look like `v0.7.4` or `v0.8.1-linux-beta`; only the leading
/// `major.minor.patch` is compared. That lets a beta release keep a descriptive
/// suffix while still advancing from the plain version installed before it.
fn release_version(tag: &str) -> Option<Version> {
    let trimmed = tag.trim().trim_start_matches(|character| character == 'v' || character == 'V');
    let base: String = trimmed
        .chars()
        .take_while(|character| character.is_ascii_digit() || *character == '.')
        .collect();
    let mut parts = base.split('.');
    let major = parts.next()?.parse().ok()?;
    let minor = parts.next()?.parse().ok()?;
    let patch = parts.next()?.parse().ok()?;
    if parts.next().is_some() {
        return None;
    }
    Some(Version::new(major, minor, patch))
}

fn current_version() -> Result<Version, String> {
    Version::parse(env!("CARGO_PKG_VERSION"))
        .map_err(|error| format!("The app version could not be parsed: {error}"))
}

fn is_windows_installer(name: &str) -> bool {
    let lower = name.to_ascii_lowercase();
    let x64 = lower.contains("x64") || lower.contains("x86_64");
    x64 && lower.ends_with("-setup.exe")
}

fn is_linux_binary(name: &str) -> bool {
    let lower = name.to_ascii_lowercase();
    let linux_x64 = lower.contains("linux") && (lower.contains("x86_64") || lower.contains("amd64"));
    let archive_or_package = lower.ends_with(".deb")
        || lower.ends_with(".rpm")
        || lower.ends_with(".appimage")
        || lower.ends_with(".zip")
        || lower.ends_with(".tar.gz")
        || lower.ends_with(".tar.xz")
        || lower.ends_with(".sig")
        || lower.ends_with(".sha256")
        || lower.ends_with(".exe");
    linux_x64 && !archive_or_package && !lower.contains("debug")
}

fn select_asset<'a>(assets: &'a [GitHubAsset], platform: Platform) -> Option<&'a GitHubAsset> {
    assets.iter().find(|asset| match platform {
        Platform::Windows => is_windows_installer(&asset.name),
        Platform::Linux => is_linux_binary(&asset.name),
    })
}

/// GitHub's `sha256:<hex>` digest, when it is present and well-formed.
fn asset_digest(asset: &GitHubAsset) -> Option<String> {
    let hex = asset.digest.as_deref()?.strip_prefix("sha256:")?;
    if hex.len() == 64 && hex.bytes().all(|byte| byte.is_ascii_hexdigit()) {
        Some(hex.to_ascii_lowercase())
    } else {
        None
    }
}

fn download_url(value: &str) -> Result<reqwest::Url, String> {
    let url = reqwest::Url::parse(value)
        .map_err(|error| format!("The release asset URL is invalid: {error}"))?;
    if url.scheme() != "https" || url.host_str() != Some("github.com") {
        return Err("The release asset URL is not on GitHub.".to_string());
    }
    Ok(url)
}

fn candidate_from_release(
    release: GitHubRelease,
    platform: Platform,
    current: &Version,
) -> Option<UpdateCandidate> {
    if release.draft {
        return None;
    }
    let version = release_version(&release.tag_name)?;
    if version <= *current {
        return None;
    }
    let asset = select_asset(&release.assets, platform)?.clone();
    let digest = asset_digest(&asset)?;
    if asset.size > MAX_UPDATE_BYTES {
        return None;
    }
    let url = download_url(&asset.browser_download_url).ok()?;
    Some(UpdateCandidate {
        release,
        version,
        asset,
        digest,
        url,
    })
}

fn find_update(
    releases: Vec<GitHubRelease>,
    platform: Platform,
    current: &Version,
) -> Option<UpdateCandidate> {
    releases
        .into_iter()
        .filter_map(|release| candidate_from_release(release, platform, current))
        .max_by(|left, right| left.version.cmp(&right.version))
}

fn find_update_by_tag(
    releases: Vec<GitHubRelease>,
    platform: Platform,
    current: &Version,
    tag: &str,
) -> Option<UpdateCandidate> {
    releases
        .into_iter()
        .find(|release| release.tag_name == tag)
        .and_then(|release| candidate_from_release(release, platform, current))
}

fn api_client() -> Result<reqwest::Client, String> {
    reqwest::Client::builder()
        .timeout(Duration::from_secs(20))
        .user_agent(USER_AGENT)
        .https_only(true)
        .build()
        .map_err(|error| format!("Could not prepare the update request: {error}"))
}

async fn fetch_releases() -> Result<Vec<GitHubRelease>, String> {
    let response = api_client()?
        .get(RELEASES_URL)
        .header(reqwest::header::ACCEPT, "application/vnd.github+json")
        .send()
        .await
        .map_err(|error| format!("Could not check GitHub for updates: {error}"))?;
    let status = response.status();
    if !status.is_success() {
        if status == reqwest::StatusCode::FORBIDDEN || status == reqwest::StatusCode::TOO_MANY_REQUESTS {
            return Err("GitHub is rate-limiting update checks. Try again in a few minutes.".to_string());
        }
        return Err(format!(
            "GitHub returned HTTP {} while checking for updates.",
            status.as_u16()
        ));
    }
    response
        .json::<Vec<GitHubRelease>>()
        .await
        .map_err(|error| format!("Could not read the GitHub releases: {error}"))
}

fn download_client() -> Result<reqwest::Client, String> {
    reqwest::Client::builder()
        .connect_timeout(Duration::from_secs(15))
        .timeout(Duration::from_secs(300))
        .user_agent(USER_AGENT)
        .https_only(true)
        .redirect(reqwest::redirect::Policy::custom(|attempt| {
            let host = attempt.url().host_str().unwrap_or_default();
            if attempt.previous().len() >= 5
                || attempt.url().scheme() != "https"
                || !DOWNLOAD_HOSTS.contains(&host)
            {
                attempt.stop()
            } else {
                attempt.follow()
            }
        }))
        .build()
        .map_err(|error| format!("Could not prepare the update download: {error}"))
}

fn updates_root() -> PathBuf {
    crate::app_paths::data_root().join("updates")
}

/// Accepts only the executable shape the platform expects, so a truncated or
/// mislabelled asset never reaches the installer or replaces the binary.
fn payload_matches(header: &[u8], platform: Platform) -> bool {
    match platform {
        Platform::Windows => header.starts_with(b"MZ"),
        Platform::Linux => {
            if !header.starts_with(b"\x7fELF") {
                return false;
            }
            #[cfg(target_arch = "x86_64")]
            {
                // ELF64, little-endian, x86-64 (ELFCLASS64, ELFDATA2LSB, EM_X86_64).
                if header.len() < 20 || header[4] != 2 || header[5] != 1 {
                    return false;
                }
                if u16::from_le_bytes([header[18], header[19]]) != 0x3E {
                    return false;
                }
            }
            true
        }
    }
}

fn validate_payload(path: &Path, platform: Platform) -> Result<(), String> {
    let mut file = fs::File::open(path)
        .map_err(|error| format!("Could not open the downloaded update: {error}"))?;
    let mut header = [0u8; 20];
    let read = file
        .read(&mut header)
        .map_err(|error| format!("Could not read the downloaded update: {error}"))?;
    if !payload_matches(&header[..read], platform) {
        let expected = match platform {
            Platform::Windows => "a Windows installer",
            Platform::Linux => "an x86-64 Linux executable",
        };
        return Err(format!("The downloaded file is not {expected}."));
    }
    Ok(())
}

async fn stream_download(
    response: &mut reqwest::Response,
    file: &mut fs::File,
    hasher: &mut Sha256,
) -> Result<u64, String> {
    let mut downloaded = 0u64;
    while let Some(chunk) = response
        .chunk()
        .await
        .map_err(|error| format!("The update download stopped: {error}"))?
    {
        downloaded = downloaded.saturating_add(chunk.len() as u64);
        if downloaded > MAX_UPDATE_BYTES {
            return Err("The update download exceeds the size limit.".to_string());
        }
        hasher.update(&chunk);
        file.write_all(&chunk)
            .map_err(|error| format!("Could not save the update: {error}"))?;
    }
    file.flush()
        .map_err(|error| format!("Could not finish saving the update: {error}"))?;
    Ok(downloaded)
}

async fn download_candidate(
    candidate: &UpdateCandidate,
    platform: Platform,
) -> Result<PathBuf, String> {
    let directory = updates_root();
    fs::create_dir_all(&directory).map_err(|error| {
        format!(
            "Could not create the update folder {}: {error}",
            directory.display()
        )
    })?;
    let extension = match platform {
        Platform::Windows => "exe",
        Platform::Linux => "bin",
    };
    let destination = directory.join(format!("update-{}.{}", uuid::Uuid::new_v4(), extension));

    let client = download_client()?;
    let mut response = client
        .get(candidate.url.clone())
        .send()
        .await
        .map_err(|error| format!("Could not download the update: {error}"))?
        .error_for_status()
        .map_err(|error| format!("GitHub refused the update download: {error}"))?;
    if response
        .content_length()
        .is_some_and(|length| length > MAX_UPDATE_BYTES)
    {
        return Err("The update download exceeds the size limit.".to_string());
    }

    let mut file = fs::File::create(&destination).map_err(|error| {
        format!(
            "Could not create the update file {}: {error}",
            destination.display()
        )
    })?;
    let mut hasher = Sha256::new();
    let downloaded = match stream_download(&mut response, &mut file, &mut hasher).await {
        Ok(downloaded) => downloaded,
        Err(error) => {
            drop(file);
            let _ = fs::remove_file(&destination);
            return Err(error);
        }
    };
    drop(file);

    let digest = format!("{:x}", hasher.finalize());
    if digest != candidate.digest {
        let _ = fs::remove_file(&destination);
        return Err("The update download did not match GitHub's SHA-256 digest.".to_string());
    }
    if candidate.asset.size > 0 && downloaded != candidate.asset.size {
        let _ = fs::remove_file(&destination);
        return Err(format!(
            "The update download was incomplete ({downloaded} of {} bytes).",
            candidate.asset.size
        ));
    }
    if let Err(error) = validate_payload(&destination, platform) {
        let _ = fs::remove_file(&destination);
        return Err(error);
    }
    Ok(destination)
}

/// Checks GitHub for a newer release that has an asset for this platform.
#[tauri::command]
pub async fn system_update_check() -> Result<Option<AppUpdateInfo>, String> {
    let platform = current_platform()?;
    let current = current_version()?;
    let releases = fetch_releases().await?;
    Ok(find_update(releases, platform, &current).map(|candidate| candidate.info(&current, platform)))
}

/// Downloads, verifies and applies the release the user picked in the UI.
///
/// `tag` is the release tag returned by [`system_update_check`]; GitHub is
/// asked again for the actual URL and digest instead of trusting those from
/// the page, and the release is re-checked to be newer than this build.
#[tauri::command]
pub async fn system_update_install(app: AppHandle, tag: String) -> Result<(), String> {
    let platform = current_platform()?;
    let current = current_version()?;
    let releases = fetch_releases().await?;
    let candidate = find_update_by_tag(releases, platform, &current, &tag)
        .ok_or_else(|| format!("No update to {tag} is available for this platform."))?;
    let downloaded = download_candidate(&candidate, platform).await?;
    apply_update(&app, &downloaded)
}

#[cfg(windows)]
fn apply_update(app: &AppHandle, downloaded: &Path) -> Result<(), String> {
    use std::process::{Command, Stdio};

    // The installer cannot replace files while this process is still running, and
    // Tauri's NSIS `CheckIfAppIsRunning` check can fail the update if it starts
    // while the old process is shutting down. A hidden PowerShell helper waits for
    // our PID to exit, then starts the installer with Tauri's updater flags:
    // passive progress UI (`/P`), keep the existing install's state (`/UPDATE`),
    // and launch the updated app when done (`/R`).
    let path = downloaded
        .to_string_lossy()
        .replace('\'', "''");
    let script = format!(
        "Wait-Process -Id {} -ErrorAction SilentlyContinue; Start-Process -FilePath '{}' -ArgumentList '/P','/UPDATE','/R'",
        std::process::id(),
        path
    );
    let mut command = Command::new("powershell.exe");
    command
        .args([
            "-NoProfile",
            "-NonInteractive",
            "-WindowStyle",
            "Hidden",
            "-Command",
            script.as_str(),
        ])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    crate::child::hide_console(&mut command)
        .spawn()
        .map_err(|error| format!("Could not start the update installer: {error}"))?;
    // Cleanup runs on exit; the helper starts the installer after this process is gone.
    app.exit(0);
    Ok(())
}

#[cfg(target_os = "linux")]
fn shell_quote(text: &str) -> String {
    format!("'{}'", text.replace('\'', r"'\''"))
}

#[cfg(target_os = "linux")]
fn apply_update(app: &AppHandle, downloaded: &Path) -> Result<(), String> {
    use std::os::unix::fs::PermissionsExt;
    use std::process::{Command, Stdio};

    let executable = std::env::current_exe()
        .map_err(|error| format!("Could not locate the running ProjectZ executable: {error}"))?;
    let target = fs::canonicalize(&executable).unwrap_or(executable);
    let parent = target
        .parent()
        .ok_or_else(|| "The ProjectZ executable has no parent folder.".to_string())?;
    let temporary = parent.join(format!(".projectz-update-{}.tmp", uuid::Uuid::new_v4()));

    let replace = (|| -> Result<(), String> {
        fs::copy(downloaded, &temporary).map_err(|error| {
            format!(
                "Could not write the update next to {}: {error}",
                target.display()
            )
        })?;
        fs::set_permissions(&temporary, fs::Permissions::from_mode(0o755)).map_err(|error| {
            format!(
                "Could not make the update executable at {}: {error}",
                temporary.display()
            )
        })?;
        // Replacing a running executable is a rename on Unix: the old process keeps
        // its mapped inode and the next launch gets the new file atomically.
        fs::rename(&temporary, &target).map_err(|error| {
            format!(
                "Could not replace {}: {error}",
                target.display()
            )
        })
    })();
    if let Err(error) = replace {
        let _ = fs::remove_file(&temporary);
        return Err(error);
    }
    let _ = fs::remove_file(downloaded);

    // The old process still holds the single-instance lock until it exits, so a
    // detached shell waits for that and then starts the new binary.
    let pid = std::process::id();
    let executable_text = target.to_string_lossy();
    let mut script = format!(
        "while kill -0 {pid} 2>/dev/null; do sleep 0.1; done; sleep 0.4; exec {}",
        shell_quote(&executable_text)
    );
    for argument in std::env::args_os().skip(1) {
        script.push(' ');
        script.push_str(&shell_quote(&argument.to_string_lossy()));
    }
    Command::new("/bin/sh")
        .arg("-c")
        .arg(&script)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .map_err(|error| {
            format!("The update was installed, but ProjectZ could not restart: {error}")
        })?;

    let handle = app.clone();
    tauri::async_runtime::spawn(async move {
        tokio::time::sleep(Duration::from_millis(200)).await;
        handle.exit(0);
    });
    Ok(())
}

#[cfg(not(any(target_os = "windows", target_os = "linux")))]
fn apply_update(_app: &AppHandle, _downloaded: &Path) -> Result<(), String> {
    Err("Automatic updates are not available on this platform yet.".to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn asset(name: &str, size: u64) -> GitHubAsset {
        GitHubAsset {
            name: name.to_string(),
            browser_download_url: format!("https://github.com/Herra-Atlas/projectz/releases/download/v1.2.3/{name}"),
            size,
            digest: Some(format!("sha256:{}", "a".repeat(64))),
        }
    }

    fn release(tag: &str, draft: bool, assets: Vec<GitHubAsset>) -> GitHubRelease {
        GitHubRelease {
            tag_name: tag.to_string(),
            name: Some(format!("ProjectZ {tag}")),
            html_url: format!("https://github.com/Herra-Atlas/projectz/releases/tag/{tag}"),
            draft,
            published_at: Some("2026-12-30T00:00:00Z".to_string()),
            body: None,
            assets,
        }
    }

    #[test]
    fn parses_plain_and_suffixed_release_tags() {
        assert_eq!(release_version("v0.7.4"), Some(Version::new(0, 7, 4)));
        assert_eq!(release_version("v0.8.1-linux-beta"), Some(Version::new(0, 8, 1)));
        assert_eq!(release_version("0.8.1-beta.1"), Some(Version::new(0, 8, 1)));
        assert_eq!(release_version("nightly"), None);
        assert_eq!(release_version("v1.2"), None);
    }

    #[test]
    fn picks_the_platform_asset_only() {
        let assets = vec![
            asset("projectz_0.8.1_x64-setup.exe", 11_000_000),
            asset("projectz_0.8.1_linux_x86_64_beta", 40_000_000),
            asset("projectz_0.8.1_linux_x86_64.deb", 20_000_000),
        ];
        assert_eq!(
            select_asset(&assets, Platform::Windows).map(|item| item.name.as_str()),
            Some("projectz_0.8.1_x64-setup.exe")
        );
        assert_eq!(
            select_asset(&assets, Platform::Linux).map(|item| item.name.as_str()),
            Some("projectz_0.8.1_linux_x86_64_beta")
        );
    }

    #[test]
    fn skips_linux_packages_and_debug_builds() {
        let assets = vec![
            asset("projectz_0.8.1_linux_x86_64.deb", 20_000_000),
            asset("projectz_0.8.1_linux_x86_64-debug", 140_000_000),
        ];
        assert!(select_asset(&assets, Platform::Linux).is_none());
    }

    #[test]
    fn newest_valid_release_wins_and_same_version_is_not_an_update() {
        let releases = vec![
            release("v0.8.1-linux-beta", false, vec![asset("projectz_0.8.1_linux_x86_64_beta", 40_000_000)]),
            release("v0.8.0-linux-beta", false, vec![asset("projectz_0.8.0_linux_x86_64_beta", 40_000_000)]),
            release("v0.8.2-linux-beta", true, vec![asset("projectz_0.8.2_linux_x86_64_beta", 40_000_000)]),
            release("v0.8.3-linux-beta", false, vec![asset("projectz_0.8.3_linux_x86_64_beta", 40_000_000)]),
        ];
        let current = Version::new(0, 8, 0);
        let found = find_update(releases.clone(), Platform::Linux, &current).unwrap();
        assert_eq!(found.version, Version::new(0, 8, 3));
        assert_eq!(found.asset.name, "projectz_0.8.3_linux_x86_64_beta");
        assert!(find_update(releases, Platform::Windows, &current).is_none());

        let current = Version::new(0, 8, 3);
        assert!(find_update(
            vec![release("v0.8.3-linux-beta", false, vec![asset("projectz_0.8.3_linux_x86_64_beta", 40_000_000)])],
            Platform::Linux,
            &current
        )
        .is_none());
    }

    #[test]
    fn release_without_a_digest_is_not_offered() {
        let mut missing = asset("projectz_0.8.1_linux_x86_64_beta", 40_000_000);
        missing.digest = None;
        assert!(find_update(
            vec![release("v0.8.1-linux-beta", false, vec![missing])],
            Platform::Linux,
            &Version::new(0, 8, 0)
        )
        .is_none());
    }

    #[test]
    fn only_https_github_download_urls_are_accepted() {
        assert!(download_url("https://github.com/Herra-Atlas/projectz/releases/download/v0.8.0/file")
            .is_ok());
        assert!(download_url("http://github.com/Herra-Atlas/projectz/releases/download/v0.8.0/file")
            .is_err());
        assert!(download_url("https://github.com.evil.test/file").is_err());
    }

    #[test]
    fn payload_magic_matches_the_platform() {
        let mut elf = vec![0u8; 20];
        elf[..4].copy_from_slice(b"\x7fELF");
        elf[4] = 2;
        elf[5] = 1;
        elf[18] = 0x3E;
        elf[19] = 0x00;
        assert!(payload_matches(b"MZ\x90\x00", Platform::Windows));
        assert!(!payload_matches(b"\x7fELF", Platform::Windows));
        assert!(payload_matches(&elf, Platform::Linux));
        assert!(!payload_matches(b"MZ\x90\x00", Platform::Linux));
        let mut wrong_arch = elf.clone();
        wrong_arch[18] = 0xB7; // aarch64
        assert!(!payload_matches(&wrong_arch, Platform::Linux));
    }
}
