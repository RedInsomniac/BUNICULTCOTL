use base64::{engine::general_purpose::STANDARD as B64, Engine as _};
use ring::digest::{Context, SHA256};
use ring::signature::{UnparsedPublicKey, ED25519};
use serde::{Deserialize, Serialize};
use std::collections::BTreeSet;
use std::fs::File;
use std::io::Read;
use std::path::Path;
use url::Url;

use crate::{Result, UpdaterError};

pub const MAX_MANIFEST_BYTES: usize = 65_536;
pub const MAX_SIG_BYTES: usize = 4_096;
pub const HARD_MAX_ARCHIVE_BYTES: u64 = 33_554_432; // 32 MiB
pub const HARD_MAX_UNCOMPRESSED_BYTES: u64 = 67_108_864; // 64 MiB
pub const HARD_MAX_FILE_COUNT: usize = 64;
pub const SUPPORTED_SCHEMA_VERSION: u32 = 1;
pub const EXPECTED_PROJECT: &str = "BUNICULT";
pub const SUPPORTED_FFI_ABI_VERSION: u32 = 1;

pub const ALLOWED_CHANNELS: &[&str] = &["stable", "experimental"];
pub const APPROVED_GITHUB_REPO: &str = "RedInsomniac/BUNICULTCOTL";

/// Production pinned Ed25519 public keys (key_id, 32-byte raw public key).
/// Public verification keys only; private signing keys stay strictly offline outside the repo.
/// Fail-closed by default: no unsigned or unpinned releases are ever accepted.
pub const PRODUCTION_PINNED_KEYS: &[(&str, [u8; 32])] = &[(
    "bunicult-prod-2026-12",
    [
        0x14, 0x1a, 0x39, 0x8e, 0x1d, 0x3e, 0xd0, 0x42,
        0x12, 0x74, 0x8e, 0xd9, 0xc0, 0xba, 0xc9, 0x77,
        0x95, 0x54, 0x8a, 0xeb, 0xbe, 0x04, 0xaf, 0x65,
        0xea, 0x7a, 0x67, 0x2a, 0x47, 0xf8, 0x12, 0x67,
    ],
)];

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct ManifestFileEntry {
    pub path: String,
    pub size_bytes: u64,
    pub sha256: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct ReleaseManifest {
    pub schema_version: u32,
    pub project: String,
    pub channel: String,
    pub semver: String,
    pub build_id: String,
    pub plugin_guid: String,
    pub protocol_version: String,
    pub ffi_abi_version: u32,
    pub game_version: String,
    pub published_utc: String,
    pub archive_name: String,
    pub archive_sha256: String,
    pub archive_size_bytes: u64,
    pub max_archive_bytes: u64,
    pub key_id: String,
    pub files: Vec<ManifestFileEntry>,
}

/// Trust store for Ed25519 detached signature verification.
/// Production keys are compiled-in; test fixture keys are opt-in and explicitly labeled.
#[derive(Debug, Clone, Default)]
pub struct KeyStore {
    test_keys: Vec<(String, [u8; 32])>,
}

impl KeyStore {
    pub fn production_only() -> Self {
        Self {
            test_keys: Vec::new(),
        }
    }

    pub fn with_test_key(mut self, key_id: impl Into<String>, pubkey: [u8; 32]) -> Self {
        self.test_keys.push((key_id.into(), pubkey));
        self
    }

    /// Parses `<key_id>:<base64_32B>` for offline L0 test fixtures only.
    pub fn parse_and_add_test_key(&mut self, spec: &str) -> Result<()> {
        let (key_id, b64) = spec.split_once(':').ok_or_else(|| {
            UpdaterError::new(
                "ERR_KEY_FORMAT",
                "Test public key must be formatted as <key_id>:<base64_32_bytes>",
            )
        })?;
        let key_id = key_id.trim();
        if key_id.is_empty() {
            return Err(UpdaterError::new("ERR_KEY_FORMAT", "Empty test key_id"));
        }
        let raw = B64.decode(b64.trim()).map_err(|e| {
            UpdaterError::new("ERR_KEY_FORMAT", format!("Invalid base64 public key: {e}"))
        })?;
        let arr: [u8; 32] = raw.try_into().map_err(|_| {
            UpdaterError::new(
                "ERR_KEY_FORMAT",
                "Ed25519 public key must decode to exactly 32 bytes",
            )
        })?;
        self.test_keys.push((key_id.to_string(), arr));
        Ok(())
    }

    pub fn lookup(&self, key_id: &str) -> Option<([u8; 32], bool)> {
        for (id, key) in PRODUCTION_PINNED_KEYS {
            if *id == key_id {
                return Some((*key, false));
            }
        }
        for (id, key) in &self.test_keys {
            if id == key_id {
                return Some((*key, true));
            }
        }
        None
    }

    pub fn has_any_keys(&self) -> bool {
        !PRODUCTION_PINNED_KEYS.is_empty() || !self.test_keys.is_empty()
    }
}

pub fn sha256_hex_upper(bytes: &[u8]) -> String {
    let mut ctx = Context::new(&SHA256);
    ctx.update(bytes);
    bytes_to_upper_hex(ctx.finish().as_ref())
}

pub fn sha256_file_upper(path: &Path) -> Result<(String, u64)> {
    let mut file = File::open(path).map_err(|e| {
        UpdaterError::new(
            "ERR_IO",
            format!("Failed to open '{}' for hashing: {e}", path.display()),
        )
    })?;
    let mut ctx = Context::new(&SHA256);
    let mut buf = [0u8; 64 * 1024];
    let mut total: u64 = 0;
    loop {
        let n = file.read(&mut buf).map_err(|e| {
            UpdaterError::new(
                "ERR_IO",
                format!("Failed reading '{}' for hashing: {e}", path.display()),
            )
        })?;
        if n == 0 {
            break;
        }
        ctx.update(&buf[..n]);
        total = total.saturating_add(n as u64);
    }
    Ok((bytes_to_upper_hex(ctx.finish().as_ref()), total))
}

pub fn bytes_to_upper_hex(bytes: &[u8]) -> String {
    const HEX: &[u8; 16] = b"0123456789ABCDEF";
    let mut out = String::with_capacity(bytes.len() * 2);
    for &b in bytes {
        out.push(HEX[(b >> 4) as usize] as char);
        out.push(HEX[(b & 0x0F) as usize] as char);
    }
    out
}

pub fn is_valid_sha256_hex(s: &str) -> bool {
    s.len() == 64 && s.bytes().all(|b| b.is_ascii_hexdigit())
}

/// Validates a manifest or archive relative path against docs/bunicult-release-channel.md §2.
pub fn validate_safe_relative_path(raw: &str) -> Result<String> {
    if raw.is_empty() || raw.contains('\0') {
        return Err(UpdaterError::new(
            "ERR_ZIP_SLIP",
            "Empty or NUL-containing path rejected",
        ));
    }
    if raw.contains('\\') {
        return Err(UpdaterError::new(
            "ERR_ZIP_SLIP",
            format!("Backslash/UNC path rejected: '{raw}'"),
        ));
    }
    if raw.starts_with('/') || raw.starts_with("//") {
        return Err(UpdaterError::new(
            "ERR_ZIP_SLIP",
            format!("Absolute path rejected: '{raw}'"),
        ));
    }
    // Reject drive letters like C:...
    let bytes = raw.as_bytes();
    if bytes.len() >= 2 && bytes[1] == b':' {
        return Err(UpdaterError::new(
            "ERR_ZIP_SLIP",
            format!("Drive-letter path rejected: '{raw}'"),
        ));
    }
    if raw.contains(':') {
        return Err(UpdaterError::new(
            "ERR_ZIP_SLIP",
            format!("Colon/ADS path rejected: '{raw}'"),
        ));
    }
    for seg in raw.split('/') {
        if seg.is_empty() || seg == "." || seg == ".." {
            return Err(UpdaterError::new(
                "ERR_ZIP_SLIP",
                format!("Traversal or empty path segment rejected: '{raw}'"),
            ));
        }
    }

    let allowed = raw.starts_with("BepInEx/plugins/MultiCult/")
        || raw.starts_with("licenses/")
        || matches!(raw, "LICENSE" | "CREDITS" | "README-ROLLBACK.txt");
    if !allowed {
        return Err(UpdaterError::new(
            "ERR_ZIP_SLIP",
            format!("Path outside allowed BUNICULT install roots rejected: '{raw}'"),
        ));
    }

    Ok(raw.to_string())
}

/// Validates a remote release URL: HTTPS only and strictly approved GitHub release hosts.
/// Loopback HTTP (`http://127.0.0.1` / `http://localhost`) is ONLY allowed when `allow_loopback_test_http` is true.
pub fn validate_remote_url(raw_url: &str, allow_loopback_test_http: bool) -> Result<Url> {
    let parsed = Url::parse(raw_url).map_err(|e| {
        UpdaterError::new("ERR_UNTRUSTED_ORIGIN", format!("Malformed URL: {e}"))
    })?;
    if !parsed.username().is_empty() || parsed.password().is_some() {
        return Err(UpdaterError::new(
            "ERR_UNTRUSTED_ORIGIN",
            "Credentials embedded in remote URL are rejected",
        ));
    }
    let scheme = parsed.scheme();
    let host = parsed.host_str().unwrap_or("").to_ascii_lowercase();

    if allow_loopback_test_http && scheme == "http" && (host == "127.0.0.1" || host == "localhost") {
        return Ok(parsed);
    }

    if scheme != "https" {
        return Err(UpdaterError::new(
            "ERR_UNTRUSTED_ORIGIN",
            format!("Non-HTTPS URL rejected: '{raw_url}'"),
        ));
    }

    let approved_host = matches!(
        host.as_str(),
        "api.github.com"
            | "github.com"
            | "objects.githubusercontent.com"
            | "release-assets.githubusercontent.com"
    );
    if !approved_host {
        return Err(UpdaterError::new(
            "ERR_UNTRUSTED_ORIGIN",
            format!("Unapproved host '{host}' rejected"),
        ));
    }

    // Never allow upstream XDinka or arbitrary repos on github.com / api.github.com.
    if host == "api.github.com" {
        let expected_prefix = format!("/repos/{}/", APPROVED_GITHUB_REPO.to_ascii_lowercase());
        if !parsed.path().to_ascii_lowercase().starts_with(&expected_prefix) {
            return Err(UpdaterError::new(
                "ERR_UNTRUSTED_ORIGIN",
                format!(
                    "GitHub API path '{}' is outside approved repo '{APPROVED_GITHUB_REPO}'",
                    parsed.path()
                ),
            ));
        }
    } else if host == "github.com" {
        let expected_prefix = format!("/{}/releases/", APPROVED_GITHUB_REPO.to_ascii_lowercase());
        if !parsed.path().to_ascii_lowercase().starts_with(&expected_prefix) {
            return Err(UpdaterError::new(
                "ERR_UNTRUSTED_ORIGIN",
                format!(
                    "GitHub URL path '{}' is outside approved repo releases '{APPROVED_GITHUB_REPO}'",
                    parsed.path()
                ),
            ));
        }
    }

    Ok(parsed)
}

#[derive(Debug, Clone)]
pub struct VerifiedManifest {
    pub manifest: ReleaseManifest,
    pub raw_sha256: String,
    pub used_test_fixture_key: bool,
}

/// Parses, bounds-checks, schema-validates, and Ed25519-verifies a manifest + detached signature.
pub fn parse_and_verify_manifest(
    manifest_bytes: &[u8],
    sig_bytes: &[u8],
    expected_channel: &str,
    key_store: &KeyStore,
) -> Result<VerifiedManifest> {
    if manifest_bytes.is_empty() {
        return Err(UpdaterError::new("ERR_MANIFEST_EMPTY", "Manifest is empty"));
    }
    if manifest_bytes.len() > MAX_MANIFEST_BYTES {
        return Err(UpdaterError::new(
            "ERR_MANIFEST_OVERSIZED",
            format!(
                "Manifest size {} exceeds hard cap of {} bytes",
                manifest_bytes.len(),
                MAX_MANIFEST_BYTES
            ),
        ));
    }
    if sig_bytes.is_empty() {
        return Err(UpdaterError::new(
            "ERR_SIG_MISSING",
            "Detached Ed25519 signature is empty/missing",
        ));
    }
    if sig_bytes.len() > MAX_SIG_BYTES {
        return Err(UpdaterError::new(
            "ERR_SIG_OVERSIZED",
            format!(
                "Signature file size {} exceeds hard cap of {} bytes",
                sig_bytes.len(),
                MAX_SIG_BYTES
            ),
        ));
    }

    let manifest: ReleaseManifest = serde_json::from_slice(manifest_bytes).map_err(|e| {
        UpdaterError::new(
            "ERR_MANIFEST_SCHEMA",
            format!("Invalid manifest JSON or unknown field: {e}"),
        )
    })?;

    if manifest.schema_version != SUPPORTED_SCHEMA_VERSION {
        return Err(UpdaterError::new(
            "ERR_SCHEMA_VERSION",
            format!(
                "Unsupported schema_version {} (expected {SUPPORTED_SCHEMA_VERSION})",
                manifest.schema_version
            ),
        ));
    }
    if manifest.project != EXPECTED_PROJECT {
        return Err(UpdaterError::new(
            "ERR_PROJECT_MISMATCH",
            format!(
                "Project '{}' does not match expected '{EXPECTED_PROJECT}'",
                manifest.project
            ),
        ));
    }
    if !ALLOWED_CHANNELS.contains(&manifest.channel.as_str()) {
        return Err(UpdaterError::new(
            "ERR_CHANNEL_MISMATCH",
            format!("Unknown release channel '{}'", manifest.channel),
        ));
    }
    if manifest.channel != expected_channel {
        return Err(UpdaterError::new(
            "ERR_CHANNEL_MISMATCH",
            format!(
                "Manifest channel '{}' does not match expected channel '{expected_channel}'",
                manifest.channel
            ),
        ));
    }
    if manifest.ffi_abi_version != SUPPORTED_FFI_ABI_VERSION {
        return Err(UpdaterError::new(
            "ERR_ABI_MISMATCH",
            format!(
                "Incompatible ffi_abi_version {} (expected {SUPPORTED_FFI_ABI_VERSION})",
                manifest.ffi_abi_version
            ),
        ));
    }
    if manifest.build_id.trim().is_empty() || manifest.semver.trim().is_empty() {
        return Err(UpdaterError::new(
            "ERR_MANIFEST_SCHEMA",
            "build_id and semver must be non-empty",
        ));
    }
    if manifest.max_archive_bytes == 0 || manifest.max_archive_bytes > HARD_MAX_ARCHIVE_BYTES {
        return Err(UpdaterError::new(
            "ERR_ARCHIVE_CAP_EXCEEDED",
            format!(
                "max_archive_bytes {} exceeds hard ceiling {}",
                manifest.max_archive_bytes, HARD_MAX_ARCHIVE_BYTES
            ),
        ));
    }
    if manifest.archive_size_bytes == 0
        || manifest.archive_size_bytes > manifest.max_archive_bytes
        || manifest.archive_size_bytes > HARD_MAX_ARCHIVE_BYTES
    {
        return Err(UpdaterError::new(
            "ERR_ARCHIVE_CAP_EXCEEDED",
            format!(
                "archive_size_bytes {} is invalid or exceeds cap {}",
                manifest.archive_size_bytes, manifest.max_archive_bytes
            ),
        ));
    }
    if !is_valid_sha256_hex(&manifest.archive_sha256) {
        return Err(UpdaterError::new(
            "ERR_MANIFEST_SCHEMA",
            "archive_sha256 must be 64 hex characters",
        ));
    }
    if manifest.archive_name.contains('/')
        || manifest.archive_name.contains('\\')
        || manifest.archive_name.contains("..")
        || manifest.archive_name.trim().is_empty()
    {
        return Err(UpdaterError::new(
            "ERR_MANIFEST_SCHEMA",
            format!("Invalid archive_name '{}'", manifest.archive_name),
        ));
    }
    if manifest.files.is_empty() || manifest.files.len() > HARD_MAX_FILE_COUNT {
        return Err(UpdaterError::new(
            "ERR_MANIFEST_SCHEMA",
            format!(
                "Manifest files count {} must be in 1..={HARD_MAX_FILE_COUNT}",
                manifest.files.len()
            ),
        ));
    }

    let mut seen_paths = BTreeSet::new();
    let mut total_uncompressed: u64 = 0;
    for entry in &manifest.files {
        let norm = validate_safe_relative_path(&entry.path)?;
        if !seen_paths.insert(norm.to_ascii_lowercase()) {
            return Err(UpdaterError::new(
                "ERR_MANIFEST_SCHEMA",
                format!("Duplicate file path in manifest: '{}'", entry.path),
            ));
        }
        if !is_valid_sha256_hex(&entry.sha256) {
            return Err(UpdaterError::new(
                "ERR_MANIFEST_SCHEMA",
                format!("Invalid SHA-256 hex for '{}'", entry.path),
            ));
        }
        total_uncompressed = total_uncompressed.saturating_add(entry.size_bytes);
        if total_uncompressed > HARD_MAX_UNCOMPRESSED_BYTES {
            return Err(UpdaterError::new(
                "ERR_ARCHIVE_CAP_EXCEEDED",
                format!(
                    "Total manifest uncompressed size {} exceeds hard ceiling {}",
                    total_uncompressed, HARD_MAX_UNCOMPRESSED_BYTES
                ),
            ));
        }
    }

    // Detached Ed25519 signature verification against pinned key_id.
    let (pubkey, is_test_key) = key_store.lookup(&manifest.key_id).ok_or_else(|| {
        if !key_store.has_any_keys() {
            UpdaterError::new(
                "ERR_NO_PINNED_KEY",
                format!(
                    "No pinned public key is configured for key_id '{}' (production key awaits maintainer's offline signing public key; use --test-pubkey for offline fixtures)",
                    manifest.key_id
                ),
            )
        } else {
            UpdaterError::new(
                "ERR_KEY_ID_MISMATCH",
                format!(
                    "Manifest key_id '{}' is not in the trusted key store",
                    manifest.key_id
                ),
            )
        }
    })?;

    let sig_str = std::str::from_utf8(sig_bytes).map_err(|_| {
        UpdaterError::new("ERR_SIG_INVALID", "Detached signature is not valid UTF-8 base64")
    })?;
    let sig_raw = B64.decode(sig_str.trim()).map_err(|e| {
        UpdaterError::new(
            "ERR_SIG_INVALID",
            format!("Detached signature base64 decode failed: {e}"),
        )
    })?;
    if sig_raw.len() != 64 {
        return Err(UpdaterError::new(
            "ERR_SIG_INVALID",
            format!(
                "Ed25519 signature must be 64 bytes (got {})",
                sig_raw.len()
            ),
        ));
    }

    let verifier = UnparsedPublicKey::new(&ED25519, pubkey);
    verifier.verify(manifest_bytes, &sig_raw).map_err(|_| {
        UpdaterError::new(
            "ERR_SIG_INVALID",
            format!(
                "Ed25519 signature verification failed for key_id '{}'",
                manifest.key_id
            ),
        )
    })?;

    Ok(VerifiedManifest {
        manifest,
        raw_sha256: sha256_hex_upper(manifest_bytes),
        used_test_fixture_key: is_test_key,
    })
}
