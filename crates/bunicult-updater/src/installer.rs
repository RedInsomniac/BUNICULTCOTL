use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::fs::{self, File};
use std::io::Read;
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};
use zip::ZipArchive;

use crate::manifest::{
    parse_and_verify_manifest, sha256_file_upper, validate_safe_relative_path, KeyStore,
    ManifestFileEntry, VerifiedManifest, HARD_MAX_FILE_COUNT, HARD_MAX_UNCOMPRESSED_BYTES,
};
use crate::steam::COTL_EXE_NAME;
use crate::win_platform;
use crate::{Result, UpdaterError};

pub const INSTALLED_BUILD_FILE: &str = "installed-build.json";
pub const BACKUPS_DIR_NAME: &str = "BUNICULT-backups";

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct InstalledBuildRecord {
    pub schema_version: u32,
    pub project: String,
    pub channel: String,
    pub semver: String,
    pub build_id: String,
    #[serde(default)]
    pub published_utc: String,
    pub manifest_sha256: String,
    pub installed_unix_secs: u64,
    pub files: Vec<ManifestFileEntry>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum InstalledState {
    None,
    LegacyPerformanceH {
        detected_paths: Vec<PathBuf>,
    },
    Bunicult(InstalledBuildRecord),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum UpdateStatus {
    FreshInstall,
    LegacyUpgradeFromH,
    UpgradeAvailable {
        from_build_id: String,
        to_build_id: String,
    },
    AlreadyCurrent {
        build_id: String,
    },
    DowngradeBlocked {
        installed_semver: String,
        candidate_semver: String,
        installed_build_id: String,
        candidate_build_id: String,
    },
}

#[derive(Debug, Clone)]
pub struct InstallOptions {
    pub expected_channel: String,
    pub allow_reinstall_same_build: bool,
    pub simulate_game_running: bool,
    pub simulate_swap_fault: bool,
}

#[derive(Debug, Clone)]
pub struct InstallResult {
    pub status: UpdateStatus,
    pub installed: InstalledBuildRecord,
    pub backup_dir: Option<PathBuf>,
    pub used_test_fixture_key: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct BackupMetadata {
    created_unix_secs: u64,
    had_multicult_dir: bool,
    legacy_dirs: Vec<String>,
    legacy_files: Vec<String>,
}

fn now_unix_secs() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

fn now_unix_millis() -> u128 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis())
        .unwrap_or(0)
}

fn multicult_plugin_dir(game_dir: &Path) -> PathBuf {
    game_dir.join("BepInEx").join("plugins").join("MultiCult")
}

fn plugins_root(game_dir: &Path) -> PathBuf {
    game_dir.join("BepInEx").join("plugins")
}

fn backups_root(game_dir: &Path) -> PathBuf {
    game_dir.join(BACKUPS_DIR_NAME)
}

/// Inspects `<game_dir>` to determine whether BUNICULT, legacy Performance H / COTLMP, or nothing is installed.
pub fn inspect_installed(game_dir: &Path) -> Result<InstalledState> {
    let mc_dir = multicult_plugin_dir(game_dir);
    let rec_path = mc_dir.join(INSTALLED_BUILD_FILE);
    if rec_path.is_file() {
        let bytes = fs::read(&rec_path).map_err(|e| {
            UpdaterError::new(
                "ERR_IO",
                format!("Failed reading '{}': {e}", rec_path.display()),
            )
        })?;
        let rec: InstalledBuildRecord = serde_json::from_slice(&bytes).map_err(|e| {
            UpdaterError::new(
                "ERR_CORRUPT_INSTALL_RECORD",
                format!("Invalid installed-build.json: {e}"),
            )
        })?;
        return Ok(InstalledState::Bunicult(rec));
    }

    let mut legacy = Vec::new();
    let plugins = plugins_root(game_dir);
    for dir_name in ["COTLMP", "CultOfTheLambMultiplayer"] {
        let p = plugins.join(dir_name);
        if p.exists() {
            legacy.push(p);
        }
    }
    for file_name in [
        "COTLMP.dll",
        "CultOfTheLambMultiplayer.dll",
        "COTLMPServer.dll",
    ] {
        let p = plugins.join(file_name);
        if p.is_file() {
            legacy.push(p);
        }
    }
    if mc_dir.join("MultiCult.dll").is_file() {
        legacy.push(mc_dir);
    }

    if !legacy.is_empty() {
        Ok(InstalledState::LegacyPerformanceH {
            detected_paths: legacy,
        })
    } else {
        Ok(InstalledState::None)
    }
}

/// Compares installed state against a verified release manifest.
pub fn check_update_status(
    installed: &InstalledState,
    verified: &VerifiedManifest,
) -> Result<UpdateStatus> {
    match installed {
        InstalledState::None => Ok(UpdateStatus::FreshInstall),
        InstalledState::LegacyPerformanceH { .. } => Ok(UpdateStatus::LegacyUpgradeFromH),
        InstalledState::Bunicult(rec) => {
            if rec.channel != verified.manifest.channel {
                return Err(UpdaterError::new(
                    "ERR_CHANNEL_MISMATCH",
                    format!(
                        "Installed channel '{}' does not match release channel '{}' (cross-channel upgrades are blocked by default)",
                        rec.channel, verified.manifest.channel
                    ),
                ));
            }
            if rec.build_id == verified.manifest.build_id
                && rec.manifest_sha256.eq_ignore_ascii_case(&verified.raw_sha256)
            {
                return Ok(UpdateStatus::AlreadyCurrent {
                    build_id: rec.build_id.clone(),
                });
            }
            match compare_semver(&verified.manifest.semver, &rec.semver)? {
                std::cmp::Ordering::Less => Ok(UpdateStatus::DowngradeBlocked {
                    installed_semver: rec.semver.clone(),
                    candidate_semver: verified.manifest.semver.clone(),
                    installed_build_id: rec.build_id.clone(),
                    candidate_build_id: verified.manifest.build_id.clone(),
                }),
                std::cmp::Ordering::Equal => {
                    if !rec.published_utc.is_empty()
                        && !verified.manifest.published_utc.is_empty()
                        && verified.manifest.published_utc < rec.published_utc
                    {
                        Ok(UpdateStatus::DowngradeBlocked {
                            installed_semver: rec.semver.clone(),
                            candidate_semver: verified.manifest.semver.clone(),
                            installed_build_id: rec.build_id.clone(),
                            candidate_build_id: verified.manifest.build_id.clone(),
                        })
                    } else {
                        Ok(UpdateStatus::UpgradeAvailable {
                            from_build_id: rec.build_id.clone(),
                            to_build_id: verified.manifest.build_id.clone(),
                        })
                    }
                }
                std::cmp::Ordering::Greater => Ok(UpdateStatus::UpgradeAvailable {
                    from_build_id: rec.build_id.clone(),
                    to_build_id: verified.manifest.build_id.clone(),
                }),
            }
        }
    }
}


/// Compares two SemVer 2.0.0 strings (`MAJOR.MINOR.PATCH[-PRERELEASE][+BUILD]`).
pub fn compare_semver(a: &str, b: &str) -> Result<std::cmp::Ordering> {
    fn parse(raw: &str) -> Result<(u64, u64, u64, Vec<String>)> {
        let no_build = raw.trim().split('+').next().unwrap_or("");
        let (core, pre) = match no_build.split_once('-') {
            Some((c, p)) => (c, Some(p)),
            None => (no_build, None),
        };
        let parts: Vec<&str> = core.split('.').collect();
        if parts.len() != 3 {
            return Err(UpdaterError::new(
                "ERR_SEMVER_INVALID",
                format!("Invalid SemVer '{raw}'"),
            ));
        }
        let maj = parts[0].parse::<u64>().map_err(|_| {
            UpdaterError::new("ERR_SEMVER_INVALID", format!("Invalid SemVer major in '{raw}'"))
        })?;
        let min = parts[1].parse::<u64>().map_err(|_| {
            UpdaterError::new("ERR_SEMVER_INVALID", format!("Invalid SemVer minor in '{raw}'"))
        })?;
        let pat = parts[2].parse::<u64>().map_err(|_| {
            UpdaterError::new("ERR_SEMVER_INVALID", format!("Invalid SemVer patch in '{raw}'"))
        })?;
        let pre_ids = match pre {
            Some(p) if !p.is_empty() => p.split('.').map(|s| s.to_string()).collect(),
            _ => Vec::new(),
        };
        Ok((maj, min, pat, pre_ids))
    }

    let (a_maj, a_min, a_pat, a_pre) = parse(a)?;
    let (b_maj, b_min, b_pat, b_pre) = parse(b)?;
    let core_ord = (a_maj, a_min, a_pat).cmp(&(b_maj, b_min, b_pat));
    if core_ord != std::cmp::Ordering::Equal {
        return Ok(core_ord);
    }
    match (a_pre.is_empty(), b_pre.is_empty()) {
        (true, true) => Ok(std::cmp::Ordering::Equal),
        (true, false) => Ok(std::cmp::Ordering::Greater),
        (false, true) => Ok(std::cmp::Ordering::Less),
        (false, false) => {
            for (x, y) in a_pre.iter().zip(b_pre.iter()) {
                let ord = match (x.parse::<u64>(), y.parse::<u64>()) {
                    (Ok(nx), Ok(ny)) => nx.cmp(&ny),
                    (Ok(_), Err(_)) => std::cmp::Ordering::Less,
                    (Err(_), Ok(_)) => std::cmp::Ordering::Greater,
                    (Err(_), Err(_)) => x.cmp(y),
                };
                if ord != std::cmp::Ordering::Equal {
                    return Ok(ord);
                }
            }
            Ok(a_pre.len().cmp(&b_pre.len()))
        }
    }
}

pub fn ensure_game_closed(simulate_game_running: bool) -> Result<()> {
    if simulate_game_running || win_platform::is_process_running(COTL_EXE_NAME)? {
        return Err(UpdaterError::new(
            "ERR_GAME_RUNNING",
            "Cult Of The Lamb.exe is currently running. Close the game before installing, updating, or rolling back.",
        ));
    }
    Ok(())
}

/// Extracts and validates an archive against a verified manifest into a clean sibling staging directory.
pub fn stage_and_verify_archive(
    archive_path: &Path,
    verified: &VerifiedManifest,
    staging_dir: &Path,
) -> Result<()> {
    let manifest = &verified.manifest;
    let (actual_zip_sha, actual_zip_size) = sha256_file_upper(archive_path)?;
    if actual_zip_size > manifest.max_archive_bytes || actual_zip_size != manifest.archive_size_bytes
    {
        return Err(UpdaterError::new(
            "ERR_ARCHIVE_SIZE_MISMATCH",
            format!(
                "Archive size {} does not match manifest archive_size_bytes {} (cap {})",
                actual_zip_size, manifest.archive_size_bytes, manifest.max_archive_bytes
            ),
        ));
    }
    if !actual_zip_sha.eq_ignore_ascii_case(&manifest.archive_sha256) {
        return Err(UpdaterError::new(
            "ERR_ARCHIVE_SHA256_MISMATCH",
            format!(
                "Archive SHA-256 mismatch: expected {}, got {}",
                manifest.archive_sha256, actual_zip_sha
            ),
        ));
    }

    if staging_dir.exists() {
        fs::remove_dir_all(staging_dir).map_err(|e| {
            UpdaterError::new("ERR_IO", format!("Failed cleaning staging dir: {e}"))
        })?;
    }
    fs::create_dir_all(staging_dir).map_err(|e| {
        UpdaterError::new("ERR_IO", format!("Failed creating staging dir: {e}"))
    })?;

    let mut expected_map: BTreeMap<String, &ManifestFileEntry> = BTreeMap::new();
    for f in &manifest.files {
        expected_map.insert(f.path.clone(), f);
    }

    let file = File::open(archive_path).map_err(|e| {
        UpdaterError::new("ERR_IO", format!("Failed opening archive: {e}"))
    })?;
    let mut zip = ZipArchive::new(file).map_err(|e| {
        UpdaterError::new("ERR_ARCHIVE_CORRUPT", format!("Invalid ZIP archive: {e}"))
    })?;

    let mut extracted_files: BTreeMap<String, PathBuf> = BTreeMap::new();
    let mut total_uncompressed: u64 = 0;

    for i in 0..zip.len() {
        let mut entry = zip.by_index(i).map_err(|e| {
            UpdaterError::new("ERR_ARCHIVE_CORRUPT", format!("Failed reading ZIP entry {i}: {e}"))
        })?;
        let raw_name = entry.name().to_string();

        // Directory entries are harmless only if their prefix is safe.
        if entry.is_dir() || raw_name.ends_with('/') {
            let trimmed = raw_name.trim_end_matches('/');
            if trimmed.contains("..")
                || trimmed.contains('\\')
                || trimmed.starts_with('/')
                || trimmed.contains(':')
                || trimmed.contains('\0')
            {
                return Err(UpdaterError::new(
                    "ERR_ZIP_SLIP",
                    format!("Unsafe directory entry in archive: '{raw_name}'"),
                ));
            }
            continue;
        }

        // Reject symlinks (Unix mode 0o120000).
        if let Some(mode) = entry.unix_mode() {
            if (mode & 0o170000) == 0o120000 {
                return Err(UpdaterError::new(
                    "ERR_ZIP_SLIP",
                    format!("Symlink entry rejected in archive: '{raw_name}'"),
                ));
            }
        }

        let safe_rel = validate_safe_relative_path(&raw_name)?;
        if extracted_files.len() >= HARD_MAX_FILE_COUNT {
            return Err(UpdaterError::new(
                "ERR_ARCHIVE_CAP_EXCEEDED",
                format!("Archive exceeds hard max file count {HARD_MAX_FILE_COUNT}"),
            ));
        }

        let expected = expected_map.get(&safe_rel).ok_or_else(|| {
            UpdaterError::new(
                "ERR_UNEXPECTED_FILE",
                format!("Archive contains unexpected file not listed in manifest: '{safe_rel}'"),
            )
        })?;

        if extracted_files.contains_key(&safe_rel) {
            return Err(UpdaterError::new(
                "ERR_ARCHIVE_CORRUPT",
                format!("Duplicate file entry in archive: '{safe_rel}'"),
            ));
        }

        // Bounded read into staging (protects against zip bombs regardless of declared header size).
        let dest_path = staging_dir.join(safe_rel.replace('/', std::path::MAIN_SEPARATOR_STR));
        if let Some(parent) = dest_path.parent() {
            fs::create_dir_all(parent).map_err(|e| {
                UpdaterError::new("ERR_IO", format!("Failed creating staging subdir: {e}"))
            })?;
        }
        let mut out_file = File::create(&dest_path).map_err(|e| {
            UpdaterError::new("ERR_IO", format!("Failed creating staged file: {e}"))
        })?;

        let mut buf = [0u8; 32 * 1024];
        let mut entry_written: u64 = 0;
        loop {
            let n = entry.read(&mut buf).map_err(|e| {
                UpdaterError::new("ERR_ARCHIVE_CORRUPT", format!("ZIP decompression failed: {e}"))
            })?;
            if n == 0 {
                break;
            }
            entry_written = entry_written.saturating_add(n as u64);
            total_uncompressed = total_uncompressed.saturating_add(n as u64);
            if total_uncompressed > HARD_MAX_UNCOMPRESSED_BYTES
                || entry_written > expected.size_bytes
            {
                return Err(UpdaterError::new(
                    "ERR_ARCHIVE_CAP_EXCEEDED",
                    format!(
                        "Entry '{safe_rel}' exceeded expected size {} or global cap {HARD_MAX_UNCOMPRESSED_BYTES}",
                        expected.size_bytes
                    ),
                ));
            }
            std::io::Write::write_all(&mut out_file, &buf[..n]).map_err(|e| {
                UpdaterError::new("ERR_IO", format!("Failed writing staged file: {e}"))
            })?;
        }
        drop(out_file);

        let (actual_sha, actual_len) = sha256_file_upper(&dest_path)?;
        if actual_len != expected.size_bytes {
            return Err(UpdaterError::new(
                "ERR_FILE_SIZE_MISMATCH",
                format!(
                    "Staged file '{safe_rel}' size mismatch: expected {}, got {actual_len}",
                    expected.size_bytes
                ),
            ));
        }
        if !actual_sha.eq_ignore_ascii_case(&expected.sha256) {
            return Err(UpdaterError::new(
                "ERR_FILE_SHA256_MISMATCH",
                format!(
                    "Staged file '{safe_rel}' SHA-256 mismatch: expected {}, got {actual_sha}",
                    expected.sha256
                ),
            ));
        }

        extracted_files.insert(safe_rel, dest_path);
    }

    for expected_path in expected_map.keys() {
        if !extracted_files.contains_key(expected_path) {
            return Err(UpdaterError::new(
                "ERR_MISSING_FILE",
                format!("Manifest file missing from archive: '{expected_path}'"),
            ));
        }
    }

    Ok(())
}

fn copy_dir_recursive(src: &Path, dst: &Path) -> Result<()> {
    fs::create_dir_all(dst).map_err(|e| {
        UpdaterError::new(
            "ERR_IO",
            format!("Failed creating directory '{}': {e}", dst.display()),
        )
    })?;
    for entry in fs::read_dir(src).map_err(|e| {
        UpdaterError::new(
            "ERR_IO",
            format!("Failed reading directory '{}': {e}", src.display()),
        )
    })? {
        let entry = entry.map_err(|e| UpdaterError::new("ERR_IO", e.to_string()))?;
        let ty = entry
            .file_type()
            .map_err(|e| UpdaterError::new("ERR_IO", e.to_string()))?;
        let src_path = entry.path();
        let dst_path = dst.join(entry.file_name());
        if ty.is_dir() {
            copy_dir_recursive(&src_path, &dst_path)?;
        } else if ty.is_file() {
            fs::copy(&src_path, &dst_path).map_err(|e| {
                UpdaterError::new(
                    "ERR_IO",
                    format!(
                        "Failed copying '{}' -> '{}': {e}",
                        src_path.display(),
                        dst_path.display()
                    ),
                )
            })?;
        }
    }
    Ok(())
}

fn create_backup(game_dir: &Path) -> Result<PathBuf> {
    let ts = now_unix_secs();
    let pid = std::process::id();
    let ts_ms = now_unix_millis();
    let backup_dir = backups_root(game_dir).join(format!("backup-{ts_ms:013}-{pid}"));
    fs::create_dir_all(&backup_dir).map_err(|e| {
        UpdaterError::new(
            "ERR_IO",
            format!("Failed creating backup dir '{}': {e}", backup_dir.display()),
        )
    })?;

    let mut meta = BackupMetadata {
        created_unix_secs: ts,
        had_multicult_dir: false,
        legacy_dirs: Vec::new(),
        legacy_files: Vec::new(),
    };

    let mc_dir = multicult_plugin_dir(game_dir);
    if mc_dir.is_dir() {
        copy_dir_recursive(&mc_dir, &backup_dir.join("MultiCult"))?;
        meta.had_multicult_dir = true;
    }

    let plugins = plugins_root(game_dir);
    for dir_name in ["COTLMP", "CultOfTheLambMultiplayer"] {
        let p = plugins.join(dir_name);
        if p.is_dir() {
            copy_dir_recursive(&p, &backup_dir.join("legacy-dirs").join(dir_name))?;
            meta.legacy_dirs.push(dir_name.to_string());
        }
    }
    for file_name in [
        "COTLMP.dll",
        "CultOfTheLambMultiplayer.dll",
        "COTLMPServer.dll",
    ] {
        let p = plugins.join(file_name);
        if p.is_file() {
            let dst = backup_dir.join("legacy-files").join(file_name);
            if let Some(parent) = dst.parent() {
                fs::create_dir_all(parent).map_err(|e| UpdaterError::new("ERR_IO", e.to_string()))?;
            }
            fs::copy(&p, &dst).map_err(|e| UpdaterError::new("ERR_IO", e.to_string()))?;
            meta.legacy_files.push(file_name.to_string());
        }
    }

    let meta_json = serde_json::to_vec_pretty(&meta)
        .map_err(|e| UpdaterError::new("ERR_IO", format!("Failed serializing backup meta: {e}")))?;
    fs::write(backup_dir.join("backup-meta.json"), meta_json)
        .map_err(|e| UpdaterError::new("ERR_IO", format!("Failed writing backup-meta.json: {e}")))?;

    Ok(backup_dir)
}

/// Restores a backup directory atomically, leaving user BepInEx/config and saves completely untouched.
pub fn restore_backup(game_dir: &Path, backup_dir: &Path) -> Result<()> {
    let meta_path = backup_dir.join("backup-meta.json");
    let meta_bytes = fs::read(&meta_path).map_err(|e| {
        UpdaterError::new(
            "ERR_ROLLBACK_FAILED",
            format!("Missing or unreadable backup metadata '{}': {e}", meta_path.display()),
        )
    })?;
    let meta: BackupMetadata = serde_json::from_slice(&meta_bytes).map_err(|e| {
        UpdaterError::new(
            "ERR_ROLLBACK_FAILED",
            format!("Corrupt backup-meta.json: {e}"),
        )
    })?;

    let plugins = plugins_root(game_dir);
    let mc_dir = multicult_plugin_dir(game_dir);
    if mc_dir.exists() {
        fs::remove_dir_all(&mc_dir).map_err(|e| {
            UpdaterError::new(
                "ERR_ROLLBACK_FAILED",
                format!("Failed removing partial MultiCult dir during rollback: {e}"),
            )
        })?;
    }
    if meta.had_multicult_dir {
        copy_dir_recursive(&backup_dir.join("MultiCult"), &mc_dir)?;
    }

    for dir_name in &meta.legacy_dirs {
        let src = backup_dir.join("legacy-dirs").join(dir_name);
        let dst = plugins.join(dir_name);
        if dst.exists() {
            let _ = fs::remove_dir_all(&dst);
        }
        if src.is_dir() {
            copy_dir_recursive(&src, &dst)?;
        }
    }
    for file_name in &meta.legacy_files {
        let src = backup_dir.join("legacy-files").join(file_name);
        let dst = plugins.join(file_name);
        if src.is_file() {
            fs::create_dir_all(&plugins)
                .map_err(|e| UpdaterError::new("ERR_ROLLBACK_FAILED", e.to_string()))?;
            fs::copy(&src, &dst)
                .map_err(|e| UpdaterError::new("ERR_ROLLBACK_FAILED", e.to_string()))?;
        }
    }

    Ok(())
}

/// Finds the latest backup under `<game_dir>\BUNICULT-backups\`.
pub fn find_latest_backup(game_dir: &Path) -> Result<PathBuf> {
    let root = backups_root(game_dir);
    if !root.is_dir() {
        return Err(UpdaterError::new(
            "ERR_NO_BACKUP",
            format!("No BUNICULT backups found under '{}'", root.display()),
        ));
    }
    let mut dirs: Vec<PathBuf> = fs::read_dir(&root)
        .map_err(|e| UpdaterError::new("ERR_IO", e.to_string()))?
        .flatten()
        .map(|e| e.path())
        .filter(|p| p.is_dir() && p.join("backup-meta.json").is_file())
        .collect();
    dirs.sort();
    dirs.pop().ok_or_else(|| {
        UpdaterError::new(
            "ERR_NO_BACKUP",
            format!("No valid BUNICULT backups found under '{}'", root.display()),
        )
    })
}

/// Verifies every installed file listed in `installed-build.json` against its recorded SHA-256 & size.
pub fn verify_installed(game_dir: &Path) -> Result<InstalledBuildRecord> {
    let state = inspect_installed(game_dir)?;
    let rec = match state {
        InstalledState::Bunicult(r) => r,
        InstalledState::LegacyPerformanceH { .. } => {
            return Err(UpdaterError::new(
                "ERR_LEGACY_INSTALL",
                "Legacy Performance H / COTLMP installation detected (not a managed BUNICULT install yet)",
            ));
        }
        InstalledState::None => {
            return Err(UpdaterError::new(
                "ERR_NOT_INSTALLED",
                "BUNICULT is not installed in the selected game directory",
            ));
        }
    };

    for entry in &rec.files {
        let safe_rel = validate_safe_relative_path(&entry.path)?;
        let target = game_dir.join(safe_rel.replace('/', std::path::MAIN_SEPARATOR_STR));
        if !target.is_file() {
            return Err(UpdaterError::new(
                "ERR_VERIFY_MISSING",
                format!("Installed file missing: '{safe_rel}'"),
            ));
        }
        let (actual_sha, actual_size) = sha256_file_upper(&target)?;
        if actual_size != entry.size_bytes {
            return Err(UpdaterError::new(
                "ERR_VERIFY_SIZE_MISMATCH",
                format!(
                    "Installed file '{safe_rel}' size mismatch: expected {}, got {actual_size}",
                    entry.size_bytes
                ),
            ));
        }
        if !actual_sha.eq_ignore_ascii_case(&entry.sha256) {
            return Err(UpdaterError::new(
                "ERR_VERIFY_SHA256_MISMATCH",
                format!(
                    "Installed file '{safe_rel}' SHA-256 mismatch: expected {}, got {actual_sha}",
                    entry.sha256
                ),
            ));
        }
    }

    Ok(rec)
}

/// Full local signed manifest + ZIP install/update with staging outside plugins, backup, atomic swap,
/// post-install verification, and automatic rollback on any swap/verify failure.
pub fn install_from_local_bundle(
    game_dir: &Path,
    manifest_path: &Path,
    sig_path: &Path,
    archive_path: &Path,
    key_store: &KeyStore,
    opts: &InstallOptions,
) -> Result<InstallResult> {
    ensure_game_closed(opts.simulate_game_running)?;

    let manifest_bytes = fs::read(manifest_path).map_err(|e| {
        UpdaterError::new(
            "ERR_IO",
            format!("Failed reading manifest '{}': {e}", manifest_path.display()),
        )
    })?;
    let sig_bytes = fs::read(sig_path).map_err(|e| {
        UpdaterError::new(
            "ERR_SIG_MISSING",
            format!("Failed reading detached signature '{}': {e}", sig_path.display()),
        )
    })?;

    let verified =
        parse_and_verify_manifest(&manifest_bytes, &sig_bytes, &opts.expected_channel, key_store)?;
    let installed_state = inspect_installed(game_dir)?;
    let status = check_update_status(&installed_state, &verified)?;

    if let UpdateStatus::DowngradeBlocked {
        ref installed_semver,
        ref candidate_semver,
        ref installed_build_id,
        ref candidate_build_id,
    } = status
    {
        return Err(UpdaterError::new(
            "ERR_DOWNGRADE_BLOCKED",
            format!(
                "Refusing downgrade from {installed_semver} ({installed_build_id}) to {candidate_semver} ({candidate_build_id}); use 'rollback' to restore a verified local backup"
            ),
        ));
    }

    if matches!(status, UpdateStatus::AlreadyCurrent { .. }) && !opts.allow_reinstall_same_build {
        if let InstalledState::Bunicult(rec) = installed_state {
            return Ok(InstallResult {
                status,
                installed: rec,
                backup_dir: None,
                used_test_fixture_key: verified.used_test_fixture_key,
            });
        }
    }

    // Stage strictly OUTSIDE BepInEx/plugins/.
    let staging_dir = game_dir
        .join(BACKUPS_DIR_NAME)
        .join(format!(".staging-{}-{}", now_unix_secs(), std::process::id()));
    let stage_res = stage_and_verify_archive(archive_path, &verified, &staging_dir);
    if let Err(e) = stage_res {
        let _ = fs::remove_dir_all(&staging_dir);
        return Err(e);
    }

    // Snapshot existing plugins before mutating anything.
    let backup_dir = create_backup(game_dir)?;

    // Swap staged files into place; any failure triggers automatic rollback.
    let swap_outcome: Result<InstalledBuildRecord> = (|| {
        let plugins = plugins_root(game_dir);
        fs::create_dir_all(&plugins)
            .map_err(|e| UpdaterError::new("ERR_SWAP_FAILED", e.to_string()))?;

        // Remove legacy incompatible COTLMP plugin files/dirs (already backed up).
        for dir_name in ["COTLMP", "CultOfTheLambMultiplayer"] {
            let p = plugins.join(dir_name);
            if p.is_dir() {
                fs::remove_dir_all(&p)
                    .map_err(|e| UpdaterError::new("ERR_SWAP_FAILED", e.to_string()))?;
            }
        }
        for file_name in [
            "COTLMP.dll",
            "CultOfTheLambMultiplayer.dll",
            "COTLMPServer.dll",
        ] {
            let p = plugins.join(file_name);
            if p.is_file() {
                fs::remove_file(&p)
                    .map_err(|e| UpdaterError::new("ERR_SWAP_FAILED", e.to_string()))?;
            }
        }

        let mc_dir = multicult_plugin_dir(game_dir);
        if mc_dir.exists() {
            fs::remove_dir_all(&mc_dir)
                .map_err(|e| UpdaterError::new("ERR_SWAP_FAILED", e.to_string()))?;
        }

        let mut copied = 0usize;
        for entry in &verified.manifest.files {
            if opts.simulate_swap_fault && copied >= 1 {
                return Err(UpdaterError::new(
                    "ERR_SIMULATED_SWAP_FAULT",
                    "Simulated mid-swap I/O fault triggered",
                ));
            }
            let rel_os = entry.path.replace('/', std::path::MAIN_SEPARATOR_STR);
            let src = staging_dir.join(&rel_os);
            let dst = game_dir.join(&rel_os);
            if let Some(parent) = dst.parent() {
                fs::create_dir_all(parent)
                    .map_err(|e| UpdaterError::new("ERR_SWAP_FAILED", e.to_string()))?;
            }
            fs::copy(&src, &dst)
                .map_err(|e| UpdaterError::new("ERR_SWAP_FAILED", e.to_string()))?;
            copied += 1;
        }

        if opts.simulate_swap_fault {
            return Err(UpdaterError::new(
                "ERR_SIMULATED_SWAP_FAULT",
                "Simulated mid-swap I/O fault triggered",
            ));
        }

        let rec = InstalledBuildRecord {
            schema_version: verified.manifest.schema_version,
            project: verified.manifest.project.clone(),
            channel: verified.manifest.channel.clone(),
            semver: verified.manifest.semver.clone(),
            build_id: verified.manifest.build_id.clone(),
            published_utc: verified.manifest.published_utc.clone(),
            manifest_sha256: verified.raw_sha256.clone(),
            installed_unix_secs: now_unix_secs(),
            files: verified.manifest.files.clone(),
        };

        fs::create_dir_all(&mc_dir)
            .map_err(|e| UpdaterError::new("ERR_SWAP_FAILED", e.to_string()))?;
        let rec_bytes = serde_json::to_vec_pretty(&rec)
            .map_err(|e| UpdaterError::new("ERR_SWAP_FAILED", e.to_string()))?;
        fs::write(mc_dir.join(INSTALLED_BUILD_FILE), rec_bytes)
            .map_err(|e| UpdaterError::new("ERR_SWAP_FAILED", e.to_string()))?;

        // Post-install hash verification of every installed file.
        verify_installed(game_dir)?;
        Ok(rec)
    })();

    let _ = fs::remove_dir_all(&staging_dir);

    match swap_outcome {
        Ok(installed) => Ok(InstallResult {
            status,
            installed,
            backup_dir: Some(backup_dir),
            used_test_fixture_key: verified.used_test_fixture_key,
        }),
        Err(swap_err) => {
            if let Err(rb_err) = restore_backup(game_dir, &backup_dir) {
                return Err(UpdaterError::new(
                    "ERR_ROLLBACK_FAILED",
                    format!(
                        "Swap failed ({}) AND rollback failed ({})",
                        swap_err, rb_err
                    ),
                ));
            }
            Err(UpdaterError::new(
                "ERR_SWAP_ROLLED_BACK",
                format!(
                    "Install failed ({}) — automatically rolled back to prior working state from '{}'",
                    swap_err,
                    backup_dir.display()
                ),
            ))
        }
    }
}
