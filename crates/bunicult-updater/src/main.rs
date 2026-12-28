use bunicult_updater::github::{fetch_and_verify_release_bundle, GitHubAdapterConfig};
use bunicult_updater::installer::{
    check_update_status, ensure_game_closed, find_latest_backup, inspect_installed,
    install_from_local_bundle, restore_backup, verify_installed, InstallOptions, InstalledState,
    UpdateStatus,
};
use bunicult_updater::manifest::{parse_and_verify_manifest, KeyStore, APPROVED_GITHUB_REPO};
use bunicult_updater::steam::{
    discover_from_roots, discover_system_installs, resolve_single_install, DiscoveryReport,
};
use bunicult_updater::{Result, UpdaterError};
use std::env;
use std::fs;
use std::io::{self, Write};
use std::path::{Path, PathBuf};

fn print_banner() {
    println!("========================================================");
    println!("  BUNICULT Updater (MC-010) - Standalone Windows x64");
    println!("  Public Signed Release Channel ({APPROVED_GITHUB_REPO})");
    println!("  MIT License - preserves XDinka/COTLMP attribution");
    println!("========================================================");
}

fn print_usage() {
    print_banner();
    println!("Usage: BUNICULTUpdater.exe [COMMAND] [OPTIONS]");
    println!();
    println!("Run with no arguments for the interactive menu.");
    println!();
    println!("Commands:");
    println!("  discover   Discover Cult of the Lamb Steam installations");
    println!("  status     Show installed BUNICULT / legacy mod state");
    println!("  check      Check a local signed manifest or GitHub release against installed state");
    println!("  install    Install or update from a verified local bundle or GitHub release (requires --yes in CLI)");
    println!("  verify     Re-hash every installed BUNICULT file against installed-build.json");
    println!("  rollback   Restore the latest (or specified --backup-dir) backup (requires --yes in CLI)");
    println!();
    println!("Common options:");
    println!("  --game-dir <path>            Explicit Cult of the Lamb directory");
    println!("  --steam-root <path>          Override Steam root (repeatable; offline fixtures)");
    println!("  --library-vdf <path>         Explicit libraryfolders.vdf (repeatable; offline fixtures)");
    println!("  --channel <stable|experimental>  Release channel (default: experimental)");
    println!("  --manifest <path>            Local bunicult-release.json path");
    println!("  --sig <path>                 Local bunicult-release.json.sig path (defaults to <manifest>.sig)");
    println!("  --archive <path>             Local release .zip path (defaults to sibling of manifest)");
    println!("  --github                     Fetch public signed release assets from GitHub Releases (unauthenticated)");
    println!("  --github-api-base <url>      Override GitHub API base (requires --allow-loopback-test-http for http://127.0.0.1)");
    println!("  --allow-loopback-test-http   Allow http://127.0.0.1 mock server for offline L0 tests only");
    println!("  --test-pubkey <id>:<b64>     Opt-in TEST-FIXTURE-KEY Ed25519 public key (offline L0 tests only)");
    println!("  --backup-dir <path>          Explicit backup directory for rollback");
    println!("  --yes                        Authorize install/update/rollback in non-interactive CLI mode");
    println!("  --force                      Reinstall even if already current");
    println!("  --simulate-game-running      L0 test hook: simulate Cult Of The Lamb.exe running");
    println!("  --simulate-swap-fault        L0 test hook: trigger mid-swap fault to verify auto-rollback");
}

#[derive(Default)]
struct CliOpts {
    game_dir: Option<PathBuf>,
    steam_roots: Vec<PathBuf>,
    library_vdfs: Vec<PathBuf>,
    channel: String,
    manifest: Option<PathBuf>,
    sig: Option<PathBuf>,
    archive: Option<PathBuf>,
    use_github: bool,
    github_api_base: Option<String>,
    allow_loopback_test_http: bool,
    test_pubkeys: Vec<String>,
    backup_dir: Option<PathBuf>,
    yes: bool,
    force: bool,
    simulate_game_running: bool,
    simulate_swap_fault: bool,
    sub_action: Option<String>,
}

fn parse_opts(args: &[String]) -> Result<CliOpts> {
    let mut opts = CliOpts {
        channel: "experimental".to_string(),
        ..Default::default()
    };
    let mut i = 0;
    while i < args.len() {
        let a = args[i].as_str();
        let next_val = |idx: &mut usize, flag: &str| -> Result<String> {
            if *idx + 1 >= args.len() {
                return Err(UpdaterError::new(
                    "ERR_ARGS",
                    format!("Option '{flag}' requires a value"),
                ));
            }
            *idx += 1;
            Ok(args[*idx].clone())
        };
        match a {
            "--game-dir" => opts.game_dir = Some(PathBuf::from(next_val(&mut i, a)?)),
            "--steam-root" => opts.steam_roots.push(PathBuf::from(next_val(&mut i, a)?)),
            "--library-vdf" => opts.library_vdfs.push(PathBuf::from(next_val(&mut i, a)?)),
            "--channel" => opts.channel = next_val(&mut i, a)?,
            "--manifest" => opts.manifest = Some(PathBuf::from(next_val(&mut i, a)?)),
            "--sig" => opts.sig = Some(PathBuf::from(next_val(&mut i, a)?)),
            "--archive" => opts.archive = Some(PathBuf::from(next_val(&mut i, a)?)),
            "--github" => opts.use_github = true,
            "--github-api-base" => opts.github_api_base = Some(next_val(&mut i, a)?),
            "--allow-loopback-test-http" => opts.allow_loopback_test_http = true,
            "--test-pubkey" => opts.test_pubkeys.push(next_val(&mut i, a)?),
            "--backup-dir" => opts.backup_dir = Some(PathBuf::from(next_val(&mut i, a)?)),
            "--yes" => opts.yes = true,
            "--force" => opts.force = true,
            "--simulate-game-running" => opts.simulate_game_running = true,
            "--simulate-swap-fault" => opts.simulate_swap_fault = true,
            "--token" => {
                return Err(UpdaterError::new(
                    "ERR_SECRET_IN_ARGS",
                    "Refusing --token on command line: public releases require no token and secrets are never accepted as CLI arguments.",
                ));
            }
            other if !other.starts_with('-') && opts.sub_action.is_none() => {
                opts.sub_action = Some(other.to_string());
            }
            other => {
                return Err(UpdaterError::new(
                    "ERR_ARGS",
                    format!("Unknown argument '{other}'"),
                ));
            }
        }
        i += 1;
    }
    Ok(opts)
}

fn build_key_store(opts: &CliOpts) -> Result<KeyStore> {
    let mut ks = KeyStore::production_only();
    for spec in &opts.test_pubkeys {
        ks.parse_and_add_test_key(spec)?;
    }
    Ok(ks)
}

fn run_discovery(opts: &CliOpts) -> DiscoveryReport {
    if !opts.steam_roots.is_empty() || !opts.library_vdfs.is_empty() {
        discover_from_roots(&opts.steam_roots, &opts.library_vdfs, &[])
    } else {
        discover_system_installs()
    }
}

fn print_installed_state(game_dir: &Path, state: &InstalledState) {
    println!("Game directory : {}", game_dir.display());
    match state {
        InstalledState::None => {
            println!("Installed      : None (vanilla / no BUNICULT or COTLMP detected)");
        }
        InstalledState::LegacyPerformanceH { detected_paths } => {
            println!("Installed      : Legacy COTLMP / Performance H (upgradeable to BUNICULT)");
            for p in detected_paths {
                println!("  Legacy item  : {}", p.display());
            }
        }
        InstalledState::Bunicult(rec) => {
            println!(
                "Installed      : {} {} (build_id={}, channel={})",
                rec.project, rec.semver, rec.build_id, rec.channel
            );
            println!("Manifest SHA256: {}", rec.manifest_sha256);
            println!("Tracked files  : {}", rec.files.len());
        }
    }
}

fn make_github_cfg(opts: &CliOpts) -> GitHubAdapterConfig {
    let mut cfg = GitHubAdapterConfig::default();
    if let Some(base) = &opts.github_api_base {
        cfg.api_base = base.clone();
    }
    cfg.allow_loopback_test_http = opts.allow_loopback_test_http;
    cfg
}

fn resolve_local_paths(opts: &CliOpts) -> Result<(PathBuf, PathBuf, Option<PathBuf>)> {
    let manifest_path = opts.manifest.clone().ok_or_else(|| {
        UpdaterError::new(
            "ERR_ARGS",
            "Specify --manifest <path> for local bundle mode or --github for private GitHub Releases",
        )
    })?;
    let sig_path = opts.sig.clone().unwrap_or_else(|| {
        PathBuf::from(format!("{}.sig", manifest_path.display()))
    });
    Ok((manifest_path, sig_path, opts.archive.clone()))
}

fn cmd_discover(opts: &CliOpts) -> Result<()> {
    let report = run_discovery(opts);
    for skip in &report.skipped_roots {
        println!("[INFO] {skip}");
    }
    if report.installs.is_empty() {
        return Err(UpdaterError::new(
            "ERR_NO_GAME_FOUND",
            "No Cult of the Lamb installation found.",
        ));
    }
    println!("Discovered {} installation(s):", report.installs.len());
    for (i, path) in report.installs.iter().enumerate() {
        println!("  [{}] {}", i + 1, path.display());
    }
    if report.installs.len() > 1 {
        return Err(UpdaterError::new(
            "ERR_MULTIPLE_INSTALLS",
            "Multiple distinct installations found; pass --game-dir <path> to choose explicitly.",
        ));
    }
    Ok(())
}

fn cmd_status(opts: &CliOpts) -> Result<()> {
    let report = run_discovery(opts);
    let game_dir = resolve_single_install(opts.game_dir.as_deref(), &report)?;
    let state = inspect_installed(&game_dir)?;
    print_installed_state(&game_dir, &state);
    Ok(())
}

fn cmd_check(opts: &CliOpts) -> Result<()> {
    let report = run_discovery(opts);
    let game_dir = resolve_single_install(opts.game_dir.as_deref(), &report)?;
    let installed = inspect_installed(&game_dir)?;
    print_installed_state(&game_dir, &installed);

    let ks = build_key_store(opts)?;
    let verified = if opts.use_github {
        let cfg = make_github_cfg(opts);
        let tmp_dir = env::temp_dir().join(format!("bunicult-check-{}", std::process::id()));
        let fetched = fetch_and_verify_release_bundle(&cfg, &opts.channel, &ks, &tmp_dir)?;
        let _ = fs::remove_dir_all(&tmp_dir);
        fetched.verified
    } else {
        let (m_path, s_path, _) = resolve_local_paths(opts)?;
        let m_bytes = fs::read(&m_path).map_err(|e| {
            UpdaterError::new("ERR_IO", format!("Failed reading manifest: {e}"))
        })?;
        let s_bytes = fs::read(&s_path).map_err(|e| {
            UpdaterError::new("ERR_SIG_MISSING", format!("Failed reading signature: {e}"))
        })?;
        parse_and_verify_manifest(&m_bytes, &s_bytes, &opts.channel, &ks)?
    };

    if verified.used_test_fixture_key {
        println!("[WARNING] Verified with opt-in TEST-FIXTURE-KEY (offline L0 fixture only).");
    }
    println!(
        "Available      : {} {} (build_id={}, channel={}, key_id={})",
        verified.manifest.project,
        verified.manifest.semver,
        verified.manifest.build_id,
        verified.manifest.channel,
        verified.manifest.key_id
    );
    let status = check_update_status(&installed, &verified)?;
    match status {
        UpdateStatus::FreshInstall => println!("Action         : FRESH_INSTALL"),
        UpdateStatus::LegacyUpgradeFromH => println!("Action         : UPGRADE_FROM_LEGACY_H"),
        UpdateStatus::UpgradeAvailable {
            from_build_id,
            to_build_id,
        } => println!("Action         : UPGRADE_AVAILABLE ({from_build_id} -> {to_build_id})"),
        UpdateStatus::AlreadyCurrent { build_id } => {
            println!("Action         : ALREADY_CURRENT ({build_id})")
        }
        UpdateStatus::DowngradeBlocked {
            installed_semver,
            candidate_semver,
            installed_build_id,
            candidate_build_id,
        } => {
            println!("Action         : DOWNGRADE_BLOCKED ({installed_semver} [{installed_build_id}] -> {candidate_semver} [{candidate_build_id}])");
            return Err(UpdaterError::new(
                "ERR_DOWNGRADE_BLOCKED",
                format!("Downgrade from {installed_semver} to {candidate_semver} is blocked; use 'rollback' to restore a local backup"),
            ));
        }
    }
    Ok(())
}

fn cmd_install(opts: &CliOpts) -> Result<()> {
    if !opts.yes {
        return Err(UpdaterError::new(
            "ERR_CONFIRMATION_REQUIRED",
            "User authorization required: pass --yes in CLI mode or use the interactive menu.",
        ));
    }
    let report = run_discovery(opts);
    let game_dir = resolve_single_install(opts.game_dir.as_deref(), &report)?;
    let ks = build_key_store(opts)?;

    let install_opts = InstallOptions {
        expected_channel: opts.channel.clone(),
        allow_reinstall_same_build: opts.force,
        simulate_game_running: opts.simulate_game_running,
        simulate_swap_fault: opts.simulate_swap_fault,
    };

    let (m_path, s_path, a_path, cleanup_dir) = if opts.use_github {
        let cfg = make_github_cfg(opts);
        let tmp_dir = env::temp_dir().join(format!("bunicult-dl-{}", std::process::id()));
        let fetched = fetch_and_verify_release_bundle(&cfg, &opts.channel, &ks, &tmp_dir)?;
        (
            fetched.manifest_path,
            fetched.sig_path,
            fetched.archive_path,
            Some(tmp_dir),
        )
    } else {
        let (m_path, s_path, a_opt) = resolve_local_paths(opts)?;
        let a_path = match a_opt {
            Some(p) => p,
            None => {
                // Read archive_name from manifest sibling dir.
                let m_bytes = fs::read(&m_path).map_err(|e| {
                    UpdaterError::new("ERR_IO", format!("Failed reading manifest: {e}"))
                })?;
                let s_bytes = fs::read(&s_path).map_err(|e| {
                    UpdaterError::new("ERR_SIG_MISSING", format!("Failed reading sig: {e}"))
                })?;
                let v = parse_and_verify_manifest(&m_bytes, &s_bytes, &opts.channel, &ks)?;
                m_path
                    .parent()
                    .unwrap_or_else(|| Path::new("."))
                    .join(&v.manifest.archive_name)
            }
        };
        (m_path, s_path, a_path, None)
    };

    let res = install_from_local_bundle(&game_dir, &m_path, &s_path, &a_path, &ks, &install_opts);
    if let Some(dir) = cleanup_dir {
        let _ = fs::remove_dir_all(dir);
    }
    let res = res?;

    if res.used_test_fixture_key {
        println!("[WARNING] Installed using opt-in TEST-FIXTURE-KEY (offline L0 fixture only).");
    }
    match res.status {
        UpdateStatus::AlreadyCurrent { build_id } if res.backup_dir.is_none() => {
            println!("ALREADY_CURRENT: build_id={build_id} (no changes made).");
        }
        _ => {
            println!(
                "INSTALL_OK: {} {} (build_id={}, channel={})",
                res.installed.project,
                res.installed.semver,
                res.installed.build_id,
                res.installed.channel
            );
            if let Some(b) = res.backup_dir {
                println!("Backup saved   : {}", b.display());
            }
        }
    }
    Ok(())
}

fn cmd_verify(opts: &CliOpts) -> Result<()> {
    let report = run_discovery(opts);
    let game_dir = resolve_single_install(opts.game_dir.as_deref(), &report)?;
    let rec = verify_installed(&game_dir)?;
    println!(
        "VERIFY_OK: {} {} (build_id={}, channel={}, files={})",
        rec.project,
        rec.semver,
        rec.build_id,
        rec.channel,
        rec.files.len()
    );
    Ok(())
}

fn cmd_rollback(opts: &CliOpts) -> Result<()> {
    if !opts.yes {
        return Err(UpdaterError::new(
            "ERR_CONFIRMATION_REQUIRED",
            "User authorization required: pass --yes to confirm rollback.",
        ));
    }
    ensure_game_closed(opts.simulate_game_running)?;
    let report = run_discovery(opts);
    let game_dir = resolve_single_install(opts.game_dir.as_deref(), &report)?;
    let backup = match &opts.backup_dir {
        Some(p) => p.clone(),
        None => find_latest_backup(&game_dir)?,
    };
    restore_backup(&game_dir, &backup)?;
    println!("ROLLBACK_OK: Restored backup from '{}'", backup.display());
    Ok(())
}

fn prompt_line(prompt: &str) -> String {
    print!("{prompt}");
    io::stdout().flush().ok();
    let mut s = String::new();
    let _ = io::stdin().read_line(&mut s);
    s.trim().to_string()
}

fn run_interactive_menu() -> Result<()> {
    print_banner();
    let report = discover_system_installs();
    for skip in &report.skipped_roots {
        println!("[INFO] {skip}");
    }

    let mut selected_dir: Option<PathBuf> = match report.installs.len() {
        0 => {
            println!("No Cult of the Lamb installation auto-detected.");
            None
        }
        1 => {
            println!("Detected installation: {}", report.installs[0].display());
            Some(report.installs[0].clone())
        }
        _ => {
            println!("Multiple Cult of the Lamb installations detected. Please choose:");
            for (i, p) in report.installs.iter().enumerate() {
                println!("  [{}] {}", i + 1, p.display());
            }
            let choice = prompt_line("Enter number (or blank to set manually later): ");
            choice
                .parse::<usize>()
                .ok()
                .and_then(|n| report.installs.get(n.saturating_sub(1)).cloned())
        }
    };

    let mut channel = "experimental".to_string();

    loop {
        println!();
        println!(
            "Target game dir : {}",
            selected_dir
                .as_ref()
                .map(|p| p.display().to_string())
                .unwrap_or_else(|| "<not selected>".to_string())
        );
        println!("Release channel : {channel}");
        println!("--------------------------------------------------------");
        println!("  1) Select / Discover game directory");
        println!("  2) Show installed status & Verify files");
        println!("  3) Check for updates (Public GitHub Releases: {APPROVED_GITHUB_REPO})");
        println!("  4) Install / Update from Public GitHub Releases (unauthenticated)");
        println!("  5) Install / Update from local signed manifest + ZIP");
        println!("  6) Rollback to latest backup");
        println!("  7) Switch release channel (stable / experimental)");
        println!("  0) Exit");
        let sel = prompt_line("Choose an option [0-7]: ");
        match sel.as_str() {
            "0" | "q" | "Q" => break,
            "1" => {
                let p = prompt_line("Enter full Cult of the Lamb folder path: ");
                if !p.is_empty() {
                    selected_dir = Some(PathBuf::from(p));
                }
            }
            "2" => {
                if let Some(dir) = &selected_dir {
                    match inspect_installed(dir) {
                        Ok(st) => print_installed_state(dir, &st),
                        Err(e) => println!("Error: {e}"),
                    }
                    match verify_installed(dir) {
                        Ok(rec) => println!("VERIFY_OK: {} ({})", rec.semver, rec.build_id),
                        Err(e) => println!("Verify result: {e}"),
                    }
                } else {
                    println!("Select a game directory first (option 1).");
                }
            }
            "3" => {
                if let Some(dir) = &selected_dir {
                    let opts = CliOpts {
                        game_dir: Some(dir.clone()),
                        channel: channel.clone(),
                        use_github: true,
                        ..Default::default()
                    };
                    if let Err(e) = cmd_check(&opts) {
                        println!("Check failed: {e}");
                    }
                } else {
                    println!("Select a game directory first (option 1).");
                }
            }
            "4" => {
                if let Some(dir) = &selected_dir {
                    let confirm = prompt_line("Authorize closed-game Install/Update from GitHub? (yes/no): ");
                    if confirm.eq_ignore_ascii_case("yes") {
                        let opts = CliOpts {
                            game_dir: Some(dir.clone()),
                            channel: channel.clone(),
                            use_github: true,
                            yes: true,
                            ..Default::default()
                        };
                        if let Err(e) = cmd_install(&opts) {
                            println!("Install failed: {e}");
                        }
                    } else {
                        println!("Canceled by user.");
                    }
                } else {
                    println!("Select a game directory first (option 1).");
                }
            }
            "5" => {
                if let Some(dir) = &selected_dir {
                    let m = prompt_line("Path to bunicult-release.json: ");
                    let confirm = prompt_line("Authorize closed-game Install/Update from local bundle? (yes/no): ");
                    if !m.is_empty() && confirm.eq_ignore_ascii_case("yes") {
                        let opts = CliOpts {
                            game_dir: Some(dir.clone()),
                            channel: channel.clone(),
                            manifest: Some(PathBuf::from(m)),
                            yes: true,
                            ..Default::default()
                        };
                        if let Err(e) = cmd_install(&opts) {
                            println!("Install failed: {e}");
                        }
                    } else {
                        println!("Canceled by user.");
                    }
                } else {
                    println!("Select a game directory first (option 1).");
                }
            }
            "6" => {
                if let Some(dir) = &selected_dir {
                    let confirm = prompt_line("Authorize Rollback to latest backup? (yes/no): ");
                    if confirm.eq_ignore_ascii_case("yes") {
                        let opts = CliOpts {
                            game_dir: Some(dir.clone()),
                            yes: true,
                            ..Default::default()
                        };
                        if let Err(e) = cmd_rollback(&opts) {
                            println!("Rollback failed: {e}");
                        }
                    } else {
                        println!("Canceled by user.");
                    }
                } else {
                    println!("Select a game directory first (option 1).");
                }
            }
            "7" => {
                channel = if channel == "experimental" {
                    "stable".to_string()
                } else {
                    "experimental".to_string()
                };
                println!("Switched channel to '{channel}'.");
            }
            _ => println!("Unknown option."),
        }
    }
    Ok(())
}

fn real_main() -> Result<()> {
    let args: Vec<String> = env::args().skip(1).collect();
    if args.is_empty() {
        return run_interactive_menu();
    }
    let cmd = args[0].as_str();
    if matches!(cmd, "-h" | "--help" | "help") {
        print_usage();
        return Ok(());
    }
    let opts = parse_opts(&args[1..])?;
    match cmd {
        "discover" => cmd_discover(&opts),
        "status" => cmd_status(&opts),
        "check" => cmd_check(&opts),
        "install" | "update" => cmd_install(&opts),
        "verify" => cmd_verify(&opts),
        "rollback" => cmd_rollback(&opts),
        other => Err(UpdaterError::new(
            "ERR_ARGS",
            format!("Unknown command '{other}'. Run with --help for usage."),
        )),
    }
}

fn main() {
    if let Err(e) = real_main() {
        eprintln!("ERROR {e}");
        std::process::exit(1);
    }
}
