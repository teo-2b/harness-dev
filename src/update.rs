//! Self-update from GitHub Releases.
//!
//! Each release carries one raw binary per platform, named
//! `harness-{os}-{arch}[.exe]` (e.g. `harness-windows-x86_64.exe`). The updater
//! downloads the asset for this platform and swaps it in place of the running
//! executable; the new version starts on the next launch (or on "Restart").

use std::io::Read as _;
use std::path::{Path, PathBuf};

use anyhow::{anyhow, Context as _, Result};
use semver::Version;
use serde::Deserialize;

/// `owner/repo` the app updates from, baked in at build time by CI
/// (`HARNESS_REPO=${{ github.repository }}`). Builds without it never check.
pub const REPO: Option<&str> = option_env!("HARNESS_REPO");
pub const CURRENT_VERSION: &str = env!("CARGO_PKG_VERSION");

static EXE_PATH: std::sync::OnceLock<PathBuf> = std::sync::OnceLock::new();

/// Record the executable path at startup. Once the file has been replaced,
/// Linux reports the running image as `… (deleted)`, which can't be relaunched.
pub fn remember_exe_path() {
    if let Ok(exe) = std::env::current_exe() {
        let _ = EXE_PATH.set(exe.canonicalize().unwrap_or(exe));
    }
}

fn exe_path() -> Result<PathBuf> {
    match EXE_PATH.get() {
        Some(p) => Ok(p.clone()),
        None => Ok(std::env::current_exe()?.canonicalize()?),
    }
}

#[derive(Debug, Clone)]
pub struct Release {
    pub version: Version,
    pub download_url: String,
    /// Size GitHub reports for the asset, used to reject truncated downloads.
    pub size: u64,
}

#[derive(Deserialize)]
struct GhRelease {
    tag_name: String,
    draft: bool,
    prerelease: bool,
    assets: Vec<GhAsset>,
}

#[derive(Deserialize)]
struct GhAsset {
    name: String,
    browser_download_url: String,
    size: u64,
}

/// Name of this platform's release asset.
pub fn asset_name() -> String {
    let os = match std::env::consts::OS {
        "macos" => "macos",
        "windows" => "windows",
        other => other,
    };
    let ext = if cfg!(windows) { ".exe" } else { "" };
    format!("harness-{os}-{}{ext}", std::env::consts::ARCH)
}

/// GitHub API root; overridable to test the updater against a local server.
fn api_base() -> String {
    std::env::var("HARNESS_UPDATE_API").unwrap_or_else(|_| "https://api.github.com".into())
}

fn agent() -> ureq::Agent {
    ureq::AgentBuilder::new()
        .timeout_connect(std::time::Duration::from_secs(10))
        .timeout_read(std::time::Duration::from_secs(60))
        .user_agent(concat!("harness/", env!("CARGO_PKG_VERSION")))
        .build()
}

/// The latest release if it is newer than this build and has an asset for this
/// platform. Blocking: call it off the UI thread.
pub fn check() -> Result<Option<Release>> {
    let Some(repo) = REPO else { return Ok(None) };
    let release: GhRelease = agent()
        .get(&format!("{}/repos/{repo}/releases/latest", api_base()))
        .set("Accept", "application/vnd.github+json")
        .call()
        .context("Could not reach GitHub")?
        .into_json()?;
    if release.draft || release.prerelease {
        return Ok(None);
    }
    let latest = Version::parse(release.tag_name.trim_start_matches('v'))
        .with_context(|| format!("Unexpected release tag {}", release.tag_name))?;
    let current = Version::parse(CURRENT_VERSION)?;
    if latest <= current {
        return Ok(None);
    }
    let wanted = asset_name();
    let Some(asset) = release.assets.into_iter().find(|a| a.name == wanted) else {
        return Ok(None);
    };
    Ok(Some(Release {
        version: latest,
        download_url: asset.browser_download_url,
        size: asset.size,
    }))
}

/// Download `release` and replace the running executable with it. Blocking.
pub fn install(release: &Release) -> Result<()> {
    let exe = exe_path()?;
    let dir = exe.parent().ok_or_else(|| anyhow!("Executable has no parent folder"))?;
    // Same folder as the executable, so the final rename never crosses filesystems.
    let tmp = dir.join(format!(".harness-update-{}", std::process::id()));

    let result = download(&release.download_url, release.size, &tmp).and_then(|_| {
        self_replace::self_replace(&tmp).context("Could not replace the application file")
    });
    let _ = std::fs::remove_file(&tmp);
    result?;

    // The bundle's ad-hoc signature no longer matches the swapped binary: re-sign
    // it so macOS keeps launching the app.
    if let Some(bundle) = app_bundle(&exe) {
        let _ = std::process::Command::new("codesign")
            .args(["--force", "--deep", "--sign", "-"])
            .arg(&bundle)
            .output();
    }
    Ok(())
}

fn download(url: &str, expected_size: u64, dest: &Path) -> Result<()> {
    let response = agent().get(url).call().context("Download failed")?;
    let mut file = std::fs::File::create(dest)
        .with_context(|| format!("No permission to write in {}", dest.display()))?;
    // Stream to disk; read one byte past the expected size to detect a mismatch.
    let written = std::io::copy(&mut response.into_reader().take(expected_size + 1), &mut file)
        .context("Download interrupted")?;
    file.sync_all()?;
    drop(file);
    if written != expected_size {
        return Err(anyhow!(
            "Downloaded {written} bytes, expected {expected_size}: the update was not installed"
        ));
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(dest, std::fs::Permissions::from_mode(0o755))?;
    }
    Ok(())
}

/// Start the (updated) application again. The caller quits afterwards.
pub fn relaunch() -> Result<()> {
    let exe = exe_path()?;
    if let Some(bundle) = app_bundle(&exe) {
        std::process::Command::new("open").arg("-n").arg(bundle).spawn()?;
    } else {
        std::process::Command::new(exe).spawn()?;
    }
    Ok(())
}

/// `Foo.app` when running from inside a macOS bundle.
fn app_bundle(exe: &Path) -> Option<PathBuf> {
    if !cfg!(target_os = "macos") {
        return None;
    }
    exe.ancestors()
        .find(|p| p.extension().is_some_and(|e| e == "app"))
        .map(Path::to_path_buf)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn asset_name_matches_release_naming() {
        let name = asset_name();
        assert!(name.starts_with("harness-"));
        #[cfg(all(target_os = "linux", target_arch = "x86_64"))]
        assert_eq!(name, "harness-linux-x86_64");
        #[cfg(all(windows, target_arch = "x86_64"))]
        assert_eq!(name, "harness-windows-x86_64.exe");
    }

    #[test]
    fn current_version_is_semver() {
        assert!(Version::parse(CURRENT_VERSION).is_ok());
    }
}
