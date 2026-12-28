use serde::Deserialize;
use std::fs;
use std::path::{Path, PathBuf};

use crate::manifest::{
    parse_and_verify_manifest, validate_remote_url, KeyStore, VerifiedManifest,
    APPROVED_GITHUB_REPO, HARD_MAX_ARCHIVE_BYTES, MAX_MANIFEST_BYTES, MAX_SIG_BYTES,
};
use crate::win_platform;
use crate::{Result, UpdaterError};

const MAX_RELEASE_JSON_BYTES: usize = 262_144; // 256 KiB
const MAX_REDIRECTS: usize = 3;

#[derive(Debug, Clone)]
pub struct GitHubAdapterConfig {
    /// Expected owner/repo; strictly pinned to `RedInsomniac/BUNICULTCOTL`.
    pub repo: String,
    /// API base URL; defaults to `https://api.github.com`.
    pub api_base: String,
    /// Only true for offline L0 loopback mock HTTP tests (`http://127.0.0.1:...`).
    pub allow_loopback_test_http: bool,
}

impl Default for GitHubAdapterConfig {
    fn default() -> Self {
        Self {
            repo: APPROVED_GITHUB_REPO.to_string(),
            api_base: "https://api.github.com".to_string(),
            allow_loopback_test_http: false,
        }
    }
}

#[derive(Debug, Clone, Deserialize)]
pub struct GitHubReleaseAsset {
    pub name: String,
    #[serde(default)]
    pub url: String,
    #[serde(default)]
    pub browser_download_url: Option<String>,
    pub size: u64,
}

impl GitHubReleaseAsset {
    /// Prefers the public `browser_download_url` when present, falling back to `url`.
    pub fn download_url(&self) -> Result<&str> {
        if let Some(ref bdu) = self.browser_download_url {
            if !bdu.trim().is_empty() {
                return Ok(bdu.as_str());
            }
        }
        if !self.url.trim().is_empty() {
            return Ok(self.url.as_str());
        }
        Err(UpdaterError::new(
            "ERR_MISSING_ASSET",
            format!("Release asset '{}' has no download URL", self.name),
        ))
    }
}

#[derive(Debug, Clone, Deserialize)]
pub struct GitHubRelease {
    pub tag_name: String,
    pub prerelease: bool,
    pub draft: bool,
    pub assets: Vec<GitHubReleaseAsset>,
}

#[derive(Debug, Clone)]
pub struct FetchedReleaseBundle {
    pub tag_name: String,
    pub verified: VerifiedManifest,
    pub manifest_path: PathBuf,
    pub sig_path: PathBuf,
    pub archive_path: PathBuf,
}

/// Fetches a public URL unauthenticated with strict origin validation, manual redirect allowlist,
/// hard byte cap, and fail-closed HTTP errors. Never sends Authorization or any credential header
/// on initial requests or redirects.
pub fn fetch_checked(
    initial_url: &str,
    accept: &str,
    max_bytes: usize,
    allow_loopback_test_http: bool,
) -> Result<Vec<u8>> {
    let mut current_url = validate_remote_url(initial_url, allow_loopback_test_http)?;

    for hop in 0..=MAX_REDIRECTS {
        let headers: [(&str, &str); 2] = [
            ("Accept", accept),
            ("X-GitHub-Api-Version", "2022-11-28"),
        ];

        let resp = win_platform::http_get_no_redirect(&current_url, &headers, max_bytes)?;
        match resp.status {
            200 => return Ok(resp.body),
            301 | 302 | 303 | 307 | 308 => {
                if hop == MAX_REDIRECTS {
                    return Err(UpdaterError::new(
                        "ERR_BAD_REDIRECT",
                        "Exceeded maximum allowed HTTP redirects",
                    ));
                }
                let loc = resp.location.ok_or_else(|| {
                    UpdaterError::new(
                        "ERR_BAD_REDIRECT",
                        "Redirect response missing Location header",
                    )
                })?;
                current_url = validate_remote_url(&loc, allow_loopback_test_http)?;
            }
            401 => {
                return Err(UpdaterError::new(
                    "ERR_HTTP_UNAUTHORIZED",
                    "Public release endpoint returned HTTP 401 (unexpected for public repo)",
                ));
            }
            403 => {
                return Err(UpdaterError::new(
                    "ERR_RATE_LIMITED_OR_FORBIDDEN",
                    "GitHub public API returned HTTP 403 (forbidden or unauthenticated rate limit reached).",
                ));
            }
            404 => {
                return Err(UpdaterError::new(
                    "ERR_RELEASE_NOT_FOUND",
                    "No published release found at RedInsomniac/BUNICULTCOTL (HTTP 404).",
                ));
            }
            429 => {
                return Err(UpdaterError::new(
                    "ERR_RATE_LIMITED",
                    "GitHub API rate limit exceeded (HTTP 429). Retry later.",
                ));
            }
            other => {
                return Err(UpdaterError::new(
                    "ERR_HTTP_STATUS",
                    format!("Unexpected HTTP status {other} from release endpoint"),
                ));
            }
        }
    }

    Err(UpdaterError::new(
        "ERR_BAD_REDIRECT",
        "Redirect loop terminated without 200 OK",
    ))
}

fn validate_repo_pinned(repo: &str) -> Result<()> {
    if !repo.eq_ignore_ascii_case(APPROVED_GITHUB_REPO) {
        return Err(UpdaterError::new(
            "ERR_UNTRUSTED_ORIGIN",
            format!(
                "Repository '{repo}' rejected; only '{APPROVED_GITHUB_REPO}' is permitted"
            ),
        ));
    }
    Ok(())
}

/// Fetches the latest non-draft public GitHub release metadata for the target channel (unauthenticated).
pub fn fetch_latest_release(
    cfg: &GitHubAdapterConfig,
    channel: &str,
) -> Result<GitHubRelease> {
    validate_repo_pinned(&cfg.repo)?;
    let endpoint = format!(
        "{}/repos/{}/releases?per_page=10",
        cfg.api_base.trim_end_matches('/'),
        cfg.repo
    );
    let body = fetch_checked(
        &endpoint,
        "application/vnd.github+json",
        MAX_RELEASE_JSON_BYTES,
        cfg.allow_loopback_test_http,
    )?;

    let releases: Vec<GitHubRelease> = serde_json::from_slice(&body).map_err(|e| {
        UpdaterError::new(
            "ERR_GITHUB_JSON",
            format!("Failed parsing GitHub releases JSON: {e}"),
        )
    })?;

    let want_prerelease = channel == "experimental";
    releases
        .into_iter()
        .find(|r| !r.draft && r.prerelease == want_prerelease)
        .ok_or_else(|| {
            UpdaterError::new(
                "ERR_RELEASE_NOT_FOUND",
                format!("No published public GitHub release found for channel '{channel}'"),
            )
        })
}

/// Downloads `bunicult-release.json` and `bunicult-release.json.sig` unauthenticated,
/// verifies the detached Ed25519 signature BEFORE downloading the ZIP,
/// then downloads the referenced ZIP asset into `download_dir`.
pub fn fetch_and_verify_release_bundle(
    cfg: &GitHubAdapterConfig,
    channel: &str,
    key_store: &KeyStore,
    download_dir: &Path,
) -> Result<FetchedReleaseBundle> {
    let release = fetch_latest_release(cfg, channel)?;

    let manifest_asset = release
        .assets
        .iter()
        .find(|a| a.name == "bunicult-release.json")
        .ok_or_else(|| {
            UpdaterError::new(
                "ERR_MISSING_ASSET",
                "Release is missing 'bunicult-release.json' asset",
            )
        })?;
    let sig_asset = release
        .assets
        .iter()
        .find(|a| a.name == "bunicult-release.json.sig")
        .ok_or_else(|| {
            UpdaterError::new(
                "ERR_SIG_MISSING",
                "Release is missing 'bunicult-release.json.sig' detached signature asset",
            )
        })?;

    if manifest_asset.size > MAX_MANIFEST_BYTES as u64 {
        return Err(UpdaterError::new(
            "ERR_MANIFEST_OVERSIZED",
            format!(
                "Remote manifest asset size {} exceeds {MAX_MANIFEST_BYTES} bytes",
                manifest_asset.size
            ),
        ));
    }
    if sig_asset.size > MAX_SIG_BYTES as u64 {
        return Err(UpdaterError::new(
            "ERR_SIG_OVERSIZED",
            format!(
                "Remote signature asset size {} exceeds {MAX_SIG_BYTES} bytes",
                sig_asset.size
            ),
        ));
    }

    let manifest_bytes = fetch_checked(
        manifest_asset.download_url()?,
        "application/octet-stream",
        MAX_MANIFEST_BYTES,
        cfg.allow_loopback_test_http,
    )?;
    let sig_bytes = fetch_checked(
        sig_asset.download_url()?,
        "application/octet-stream",
        MAX_SIG_BYTES,
        cfg.allow_loopback_test_http,
    )?;

    // Verify detached Ed25519 signature & manifest schema BEFORE downloading the ZIP payload!
    let verified = parse_and_verify_manifest(&manifest_bytes, &sig_bytes, channel, key_store)?;

    let archive_asset = release
        .assets
        .iter()
        .find(|a| a.name == verified.manifest.archive_name)
        .ok_or_else(|| {
            UpdaterError::new(
                "ERR_MISSING_ASSET",
                format!(
                    "Release is missing archive asset '{}'",
                    verified.manifest.archive_name
                ),
            )
        })?;

    let cap = verified
        .manifest
        .max_archive_bytes
        .min(HARD_MAX_ARCHIVE_BYTES) as usize;
    if archive_asset.size > cap as u64 {
        return Err(UpdaterError::new(
            "ERR_ARCHIVE_CAP_EXCEEDED",
            format!(
                "Remote archive asset size {} exceeds cap {cap}",
                archive_asset.size
            ),
        ));
    }

    let archive_bytes = fetch_checked(
        archive_asset.download_url()?,
        "application/octet-stream",
        cap,
        cfg.allow_loopback_test_http,
    )?;

    fs::create_dir_all(download_dir).map_err(|e| {
        UpdaterError::new(
            "ERR_IO",
            format!("Failed creating download dir '{}': {e}", download_dir.display()),
        )
    })?;
    let manifest_path = download_dir.join("bunicult-release.json");
    let sig_path = download_dir.join("bunicult-release.json.sig");
    let archive_path = download_dir.join(&verified.manifest.archive_name);

    fs::write(&manifest_path, &manifest_bytes)
        .map_err(|e| UpdaterError::new("ERR_IO", e.to_string()))?;
    fs::write(&sig_path, &sig_bytes).map_err(|e| UpdaterError::new("ERR_IO", e.to_string()))?;
    fs::write(&archive_path, &archive_bytes)
        .map_err(|e| UpdaterError::new("ERR_IO", e.to_string()))?;

    Ok(FetchedReleaseBundle {
        tag_name: release.tag_name,
        verified,
        manifest_path,
        sig_path,
        archive_path,
    })
}
