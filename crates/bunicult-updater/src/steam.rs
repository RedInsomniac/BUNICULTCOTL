use std::collections::BTreeSet;
use std::fs;
use std::path::{Path, PathBuf};

use crate::win_platform;
use crate::{Result, UpdaterError};

pub const COTL_FOLDER_NAME: &str = "Cult of the Lamb";
pub const COTL_EXE_NAME: &str = "Cult Of The Lamb.exe";

#[derive(Debug, Clone)]
pub struct DiscoveryReport {
    /// Distinct, canonicalized, case-insensitively deduplicated Cult of the Lamb installations.
    pub installs: Vec<PathBuf>,
    /// Non-fatal warnings (e.g. skipped absent/stale drive roots).
    pub skipped_roots: Vec<String>,
}

/// Parses Steam `libraryfolders.vdf` text and returns every `"path"` value (unescaped).
/// Also supports legacy VDF numeric keys whose value is a directory path.
pub fn parse_libraryfolders_vdf(content: &str) -> Vec<PathBuf> {
    let mut out = Vec::new();
    for line in content.lines() {
        let trimmed = line.trim();
        let tokens = extract_quoted_tokens(trimmed);
        let mut i = 0;
        while i + 1 < tokens.len() {
            let key = tokens[i].to_ascii_lowercase();
            let val = unescape_vdf(&tokens[i + 1]);
            if key == "path" && !val.is_empty() {
                out.push(PathBuf::from(val));
                i += 2;
                continue;
            } else if i == 0
                && tokens.len() == 2
                && key.chars().all(|c| c.is_ascii_digit())
                && (val.contains('\\') || val.contains('/') || val.contains(':'))
            {
                out.push(PathBuf::from(val));
                i += 2;
                continue;
            }
            i += 1;
        }
    }
    out
}

fn extract_quoted_tokens(line: &str) -> Vec<String> {
    let mut tokens = Vec::new();
    let mut chars = line.chars().peekable();
    while let Some(c) = chars.next() {
        if c == '"' {
            let mut s = String::new();
            let mut escaped = false;
            for ch in chars.by_ref() {
                if escaped {
                    s.push('\\');
                    s.push(ch);
                    escaped = false;
                } else if ch == '\\' {
                    escaped = true;
                } else if ch == '"' {
                    break;
                } else {
                    s.push(ch);
                }
            }
            tokens.push(s);
        }
    }
    tokens
}

fn unescape_vdf(s: &str) -> String {
    s.replace("\\\\", "\\")
}

/// Checks if a path looks like a valid Cult of the Lamb game directory.
pub fn is_valid_cotl_install(dir: &Path) -> bool {
    if !dir.is_dir() {
        return false;
    }
    // Check case-insensitively for Cult Of The Lamb.exe or Cult of the Lamb_Data.
    if dir.join(COTL_EXE_NAME).is_file() || dir.join("Cult of the Lamb_Data").is_dir() {
        return true;
    }
    if let Ok(rd) = fs::read_dir(dir) {
        for entry in rd.flatten() {
            let name = entry.file_name().to_string_lossy().to_ascii_lowercase();
            if name == "cult of the lamb.exe" || name == "cult of the lamb_data" {
                return true;
            }
        }
    }
    false
}

/// Normalizes a path for canonical case-insensitive deduplication on Windows.
pub fn canonical_dedup_key(path: &Path) -> (PathBuf, String) {
    let canonical = fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf());
    let s = canonical.to_string_lossy().to_string();
    // Strip Windows extended-length prefix \\?\ for clean display and dedup.
    let clean = s.strip_prefix(r"\\?\").unwrap_or(&s).to_string();
    let trimmed = clean.trim_end_matches(['\\', '/']).to_string();
    let key = trimmed.replace('/', "\\").to_ascii_lowercase();
    (PathBuf::from(trimmed), key)
}

/// Discovers Cult of the Lamb installations across supplied Steam roots and/or explicit candidate roots.
/// - Safely skips absent or stale drives without crashing.
/// - Deduplicates canonical case-insensitive paths.
/// - Returns all distinct valid installations so caller can require explicit choice when len > 1.
pub fn discover_from_roots(
    steam_roots: &[PathBuf],
    extra_vdf_paths: &[PathBuf],
    extra_library_roots: &[PathBuf],
) -> DiscoveryReport {
    let mut candidate_libraries: Vec<PathBuf> = Vec::new();
    let mut skipped_roots: Vec<String> = Vec::new();

    for root in steam_roots {
        if !root.exists() {
            skipped_roots.push(format!("Skipped missing Steam root: {}", root.display()));
            continue;
        }
        candidate_libraries.push(root.clone());
        let vdf = root.join("steamapps").join("libraryfolders.vdf");
        if vdf.is_file() {
            if let Ok(text) = fs::read_to_string(&vdf) {
                candidate_libraries.extend(parse_libraryfolders_vdf(&text));
            }
        }
    }

    for vdf in extra_vdf_paths {
        if !vdf.is_file() {
            skipped_roots.push(format!("Skipped missing VDF: {}", vdf.display()));
            continue;
        }
        if let Ok(text) = fs::read_to_string(vdf) {
            candidate_libraries.extend(parse_libraryfolders_vdf(&text));
        }
    }

    candidate_libraries.extend(extra_library_roots.iter().cloned());

    let mut seen_keys: BTreeSet<String> = BTreeSet::new();
    let mut installs: Vec<PathBuf> = Vec::new();

    for lib_root in candidate_libraries {
        // Guard absent/stale drives BEFORE joining child paths.
        if !lib_root.exists() || !lib_root.is_dir() {
            skipped_roots.push(format!(
                "Skipped absent/stale library path: {}",
                lib_root.display()
            ));
            continue;
        }

        // Support passing either a Steam library root or a direct game directory.
        let direct_candidates = [
            lib_root.join("steamapps").join("common").join(COTL_FOLDER_NAME),
            lib_root.join("common").join(COTL_FOLDER_NAME),
            lib_root.clone(),
        ];

        for cand in direct_candidates {
            if is_valid_cotl_install(&cand) {
                let (clean_path, key) = canonical_dedup_key(&cand);
                if seen_keys.insert(key) {
                    installs.push(clean_path);
                }
            }
        }
    }

    DiscoveryReport {
        installs,
        skipped_roots,
    }
}

/// Discovers Cult of the Lamb installations using the current Windows system's Steam registry + default paths.
pub fn discover_system_installs() -> DiscoveryReport {
    let mut steam_roots = Vec::new();
    if let Some(reg_path) = win_platform::read_steam_path_from_registry() {
        steam_roots.push(reg_path);
    }
    for default in [
        r"C:\Program Files (x86)\Steam",
        r"C:\Program Files\Steam",
    ] {
        steam_roots.push(PathBuf::from(default));
    }
    discover_from_roots(&steam_roots, &[], &[])
}

/// Resolves a single target game directory. Fails closed if 0 or >1 distinct installations are found
/// unless an explicit `override_game_dir` was chosen by the user.
pub fn resolve_single_install(
    override_game_dir: Option<&Path>,
    report: &DiscoveryReport,
) -> Result<PathBuf> {
    if let Some(dir) = override_game_dir {
        if !dir.exists() || !is_valid_cotl_install(dir) {
            return Err(UpdaterError::new(
                "ERR_INVALID_GAME_DIR",
                format!(
                    "Specified game directory '{}' does not look like a Cult of the Lamb installation",
                    dir.display()
                ),
            ));
        }
        return Ok(canonical_dedup_key(dir).0);
    }

    match report.installs.len() {
        0 => Err(UpdaterError::new(
            "ERR_NO_GAME_FOUND",
            "No Cult of the Lamb installation found. Pass --game-dir <path> explicitly.",
        )),
        1 => Ok(report.installs[0].clone()),
        n => {
            let list = report
                .installs
                .iter()
                .enumerate()
                .map(|(i, p)| format!("  [{}] {}", i + 1, p.display()))
                .collect::<Vec<_>>()
                .join("\n");
            Err(UpdaterError::new(
                "ERR_MULTIPLE_INSTALLS",
                format!(
                    "Found {n} distinct Cult of the Lamb installations; explicit choice required (--game-dir):\n{list}"
                ),
            ))
        }
    }
}
