use base64::{engine::general_purpose::STANDARD as B64, Engine as _};
use bunicult_updater::manifest::{
    sha256_file_upper, sha256_hex_upper, validate_remote_url, ManifestFileEntry, ReleaseManifest,
};
use bunicult_updater::steam::{discover_from_roots, resolve_single_install};
use ring::rand::SystemRandom;
use ring::signature::{Ed25519KeyPair, KeyPair};
use std::fs::{self, File};
use std::io::{Read, Write};
use std::net::TcpListener;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::thread;
use zip::write::SimpleFileOptions;
use zip::ZipWriter;

fn exe_path() -> PathBuf {
    PathBuf::from(env!("CARGO_BIN_EXE_BUNICULTUpdater"))
}

fn fresh_temp_dir(label: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!(
        "bunicult-l0-{}-{}-{}",
        label,
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    fs::create_dir_all(&dir).unwrap();
    dir
}

fn make_fake_cotl_install(dir: &Path, with_legacy_h: bool) {
    fs::create_dir_all(dir.join("BepInEx").join("plugins")).unwrap();
    fs::create_dir_all(dir.join("BepInEx").join("config")).unwrap();
    fs::create_dir_all(dir.join("saves")).unwrap();
    fs::write(dir.join("Cult Of The Lamb.exe"), b"FAKE_COTL_EXE").unwrap();
    fs::write(
        dir.join("BepInEx").join("config").join("user.cfg"),
        b"ShadowMode=true\n",
    )
    .unwrap();
    fs::write(
        dir.join("saves").join("slot_0.json"),
        b"{\"cult\":\"BuniCultSave\",\"day\":42}",
    )
    .unwrap();
    if with_legacy_h {
        let legacy = dir.join("BepInEx").join("plugins").join("COTLMP");
        fs::create_dir_all(&legacy).unwrap();
        fs::write(legacy.join("COTLMP.dll"), b"LEGACY_PERF_H_DLL_V094").unwrap();
    }
}

#[allow(dead_code)]
struct SignedTestBundle {
    key_id: String,
    pubkey_spec: String,
    manifest_path: PathBuf,
    sig_path: PathBuf,
    archive_path: PathBuf,
    manifest_bytes: Vec<u8>,
    sig_bytes: Vec<u8>,
    archive_bytes: Vec<u8>,
    archive_name: String,
}

fn build_signed_bundle(
    out_dir: &Path,
    channel: &str,
    build_id: &str,
    semver: &str,
    files: &[(&str, &[u8])],
    extra_zip_entry: Option<(&str, &[u8])>,
) -> SignedTestBundle {
    let rng = SystemRandom::new();
    let pkcs8 = Ed25519KeyPair::generate_pkcs8(&rng).unwrap();
    let kp = Ed25519KeyPair::from_pkcs8(pkcs8.as_ref()).unwrap();
    let pub_b64 = B64.encode(kp.public_key().as_ref());
    let key_id = "bunicult-test-fixture-01".to_string();
    let pubkey_spec = format!("{key_id}:{pub_b64}");

    let archive_name = format!("BUNICULT-{channel}-{build_id}.zip");
    let archive_path = out_dir.join(&archive_name);
    {
        let f = File::create(&archive_path).unwrap();
        let mut zw = ZipWriter::new(f);
        let opts = SimpleFileOptions::default();
        for (rel, data) in files {
            zw.start_file(*rel, opts).unwrap();
            zw.write_all(data).unwrap();
        }
        if let Some((rel, data)) = extra_zip_entry {
            zw.start_file(rel, opts).unwrap();
            zw.write_all(data).unwrap();
        }
        zw.finish().unwrap();
    }

    let archive_bytes = fs::read(&archive_path).unwrap();
    let archive_sha = sha256_hex_upper(&archive_bytes);

    let manifest_files: Vec<ManifestFileEntry> = files
        .iter()
        .map(|(rel, data)| ManifestFileEntry {
            path: (*rel).to_string(),
            size_bytes: data.len() as u64,
            sha256: sha256_hex_upper(data),
        })
        .collect();

    let manifest = ReleaseManifest {
        schema_version: 1,
        project: "BUNICULT".to_string(),
        channel: channel.to_string(),
        semver: semver.to_string(),
        build_id: build_id.to_string(),
        plugin_guid: "codebuni.cotl.multicult.dev".to_string(),
        protocol_version: "legacy-v0.9.4+mcp2-shadow-v1".to_string(),
        ffi_abi_version: 1,
        game_version: "1.4.x".to_string(),
        published_utc: "2026-12-28T00:00:00Z".to_string(),
        archive_name: archive_name.clone(),
        archive_sha256: archive_sha,
        archive_size_bytes: archive_bytes.len() as u64,
        max_archive_bytes: 33_554_432,
        key_id: key_id.clone(),
        files: manifest_files,
    };

    let manifest_bytes = serde_json::to_vec_pretty(&manifest).unwrap();
    let sig = kp.sign(&manifest_bytes);
    let sig_b64 = B64.encode(sig.as_ref());
    let sig_bytes = sig_b64.into_bytes();

    let manifest_path = out_dir.join("bunicult-release.json");
    let sig_path = out_dir.join("bunicult-release.json.sig");
    fs::write(&manifest_path, &manifest_bytes).unwrap();
    fs::write(&sig_path, &sig_bytes).unwrap();

    SignedTestBundle {
        key_id,
        pubkey_spec,
        manifest_path,
        sig_path,
        archive_path,
        manifest_bytes,
        sig_bytes,
        archive_bytes,
        archive_name,
    }
}

#[test]
fn l0_01_steam_discovery_stale_drive_dedup_and_multi_choice() {
    let root = fresh_temp_dir("steam");
    let lib1 = root.join("SteamLibA");
    let cotl1 = lib1.join("steamapps").join("common").join("Cult of the Lamb");
    make_fake_cotl_install(&cotl1, false);

    // VDF includes a stale nonexistent drive + duplicate paths differing only in case / relative segments.
    let lib1_escaped = lib1.to_string_lossy().replace('\\', "\\\\");
    let lib1_dup_escaped = format!("{}\\\\.\\\\", lib1.to_string_lossy().to_ascii_lowercase())
        .replace('\\', "\\\\");
    let vdf_path = root.join("libraryfolders.vdf");
    let vdf = format!(
        "\"libraryfolders\"\n{{\n  \"0\"\n  {{\n    \"path\"\t\t\"Z:\\\\NonExistentStaleDrive\\\\SteamLibrary\"\n  }}\n  \"1\"\n  {{\n    \"path\"\t\t\"{lib1_escaped}\"\n  }}\n  \"2\"\n  {{\n    \"path\"\t\t\"{lib1_dup_escaped}\"\n  }}\n}}\n"
    );
    fs::write(&vdf_path, vdf).unwrap();

    let report = discover_from_roots(&[], &[vdf_path.clone()], &[]);
    assert_eq!(report.installs.len(), 1, "duplicates must collapse to 1");
    assert!(!report.skipped_roots.is_empty(), "stale drive must be skipped cleanly");

    // Verify real EXE `discover` succeeds with 1 deduplicated install.
    let out = Command::new(exe_path())
        .args(["discover", "--library-vdf"])
        .arg(&vdf_path)
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "discover failed: {}",
        String::from_utf8_lossy(&out.stderr)
    );

    // Now add a second distinct installation -> must fail closed requiring explicit choice.
    let lib2 = root.join("SteamLibB");
    let cotl2 = lib2.join("steamapps").join("common").join("Cult of the Lamb");
    make_fake_cotl_install(&cotl2, false);
    let lib2_escaped = lib2.to_string_lossy().replace('\\', "\\\\");
    let vdf2 = format!(
        "\"libraryfolders\"\n{{\n  \"0\" {{ \"path\" \"{lib1_escaped}\" }}\n  \"1\" {{ \"path\" \"{lib2_escaped}\" }}\n}}\n"
    );
    fs::write(&vdf_path, vdf2).unwrap();

    let report2 = discover_from_roots(&[], &[vdf_path.clone()], &[]);
    assert_eq!(report2.installs.len(), 2);
    let err = resolve_single_install(None, &report2).unwrap_err();
    assert_eq!(err.code, "ERR_MULTIPLE_INSTALLS");

    let out2 = Command::new(exe_path())
        .args(["discover", "--library-vdf"])
        .arg(&vdf_path)
        .output()
        .unwrap();
    assert!(!out2.status.success());
    assert!(String::from_utf8_lossy(&out2.stderr).contains("ERR_MULTIPLE_INSTALLS"));

    let _ = fs::remove_dir_all(root);
}

#[test]
fn l0_02_local_h_to_bunicult_upgrade_verify_already_current_and_rollback() {
    let root = fresh_temp_dir("h_upgrade");
    let game_dir = root.join("Cult of the Lamb");
    make_fake_cotl_install(&game_dir, true);

    let cfg_path = game_dir.join("BepInEx").join("config").join("user.cfg");
    let save_path = game_dir.join("saves").join("slot_0.json");
    let legacy_dll = game_dir
        .join("BepInEx")
        .join("plugins")
        .join("COTLMP")
        .join("COTLMP.dll");
    let cfg_sha_before = sha256_file_upper(&cfg_path).unwrap().0;
    let save_sha_before = sha256_file_upper(&save_path).unwrap().0;
    let legacy_sha_before = sha256_file_upper(&legacy_dll).unwrap().0;

    let bundle_dir = root.join("bundle");
    fs::create_dir_all(&bundle_dir).unwrap();
    let bundle = build_signed_bundle(
        &bundle_dir,
        "experimental",
        "20261227-69c8bec",
        "0.9.4-bunicult.3",
        &[
            ("BepInEx/plugins/MultiCult/MultiCult.dll", b"BUNICULT_DLL_69C8BEC"),
            ("BepInEx/plugins/MultiCult/multicult_ffi.dll", b"RUST_FFI_SLICE2"),
            ("LICENSE", b"MIT License - XDinka + CodeBuni"),
        ],
        None,
    );

    // 1. Check reports UPGRADE_FROM_LEGACY_H
    let chk = Command::new(exe_path())
        .args(["check", "--game-dir"])
        .arg(&game_dir)
        .args(["--manifest"])
        .arg(&bundle.manifest_path)
        .args(["--channel", "experimental", "--test-pubkey", &bundle.pubkey_spec])
        .output()
        .unwrap();
    assert!(chk.status.success(), "{}", String::from_utf8_lossy(&chk.stderr));
    let chk_out = String::from_utf8_lossy(&chk.stdout);
    assert!(chk_out.contains("UPGRADE_FROM_LEGACY_H"), "{chk_out}");

    // 2. Install without --yes must fail closed (user authorization required)
    let no_yes = Command::new(exe_path())
        .args(["install", "--game-dir"])
        .arg(&game_dir)
        .args(["--manifest"])
        .arg(&bundle.manifest_path)
        .args(["--channel", "experimental", "--test-pubkey", &bundle.pubkey_spec])
        .output()
        .unwrap();
    assert!(!no_yes.status.success());
    assert!(String::from_utf8_lossy(&no_yes.stderr).contains("ERR_CONFIRMATION_REQUIRED"));

    // 3. Install with --yes succeeds, removes legacy H, preserves config/save
    let inst = Command::new(exe_path())
        .args(["install", "--yes", "--game-dir"])
        .arg(&game_dir)
        .args(["--manifest"])
        .arg(&bundle.manifest_path)
        .args(["--channel", "experimental", "--test-pubkey", &bundle.pubkey_spec])
        .output()
        .unwrap();
    assert!(inst.status.success(), "{}", String::from_utf8_lossy(&inst.stderr));
    assert!(String::from_utf8_lossy(&inst.stdout).contains("INSTALL_OK"));
    assert!(!legacy_dll.exists(), "legacy COTLMP must be removed during swap");
    assert_eq!(sha256_file_upper(&cfg_path).unwrap().0, cfg_sha_before);
    assert_eq!(sha256_file_upper(&save_path).unwrap().0, save_sha_before);

    // 4. Verify passes
    let ver = Command::new(exe_path())
        .args(["verify", "--game-dir"])
        .arg(&game_dir)
        .output()
        .unwrap();
    assert!(ver.status.success(), "{}", String::from_utf8_lossy(&ver.stderr));
    assert!(String::from_utf8_lossy(&ver.stdout).contains("VERIFY_OK"));

    // 5. Re-running check/install reports ALREADY_CURRENT
    let chk2 = Command::new(exe_path())
        .args(["check", "--game-dir"])
        .arg(&game_dir)
        .args(["--manifest"])
        .arg(&bundle.manifest_path)
        .args(["--channel", "experimental", "--test-pubkey", &bundle.pubkey_spec])
        .output()
        .unwrap();
    assert!(chk2.status.success());
    assert!(String::from_utf8_lossy(&chk2.stdout).contains("ALREADY_CURRENT"));

    // 6. Rollback restores legacy H byte-for-byte & preserves config/save
    let rb = Command::new(exe_path())
        .args(["rollback", "--yes", "--game-dir"])
        .arg(&game_dir)
        .output()
        .unwrap();
    assert!(rb.status.success(), "{}", String::from_utf8_lossy(&rb.stderr));
    assert!(String::from_utf8_lossy(&rb.stdout).contains("ROLLBACK_OK"));
    assert!(legacy_dll.is_file());
    assert_eq!(sha256_file_upper(&legacy_dll).unwrap().0, legacy_sha_before);
    assert_eq!(sha256_file_upper(&cfg_path).unwrap().0, cfg_sha_before);
    assert_eq!(sha256_file_upper(&save_path).unwrap().0, save_sha_before);

    let _ = fs::remove_dir_all(root);
}

#[test]
fn l0_03_tamper_signature_hash_channel_zipslip_and_game_running_rejected() {
    let root = fresh_temp_dir("negative");
    let game_dir = root.join("Cult of the Lamb");
    make_fake_cotl_install(&game_dir, true);

    let bundle_dir = root.join("bundle");
    fs::create_dir_all(&bundle_dir).unwrap();
    let bundle = build_signed_bundle(
        &bundle_dir,
        "experimental",
        "20261227-neg",
        "0.9.4-bunicult.3",
        &[("BepInEx/plugins/MultiCult/MultiCult.dll", b"GOOD_DLL")],
        None,
    );

    // A. No pinned production key -> ERR_NO_PINNED_KEY
    let no_key = Command::new(exe_path())
        .args(["install", "--yes", "--game-dir"])
        .arg(&game_dir)
        .args(["--manifest"])
        .arg(&bundle.manifest_path)
        .output()
        .unwrap();
    assert!(!no_key.status.success());
    assert!(String::from_utf8_lossy(&no_key.stderr).contains("ERR_KEY_ID_MISMATCH"));

    // B. Channel mismatch -> ERR_CHANNEL_MISMATCH
    let bad_chan = Command::new(exe_path())
        .args(["install", "--yes", "--game-dir"])
        .arg(&game_dir)
        .args(["--manifest"])
        .arg(&bundle.manifest_path)
        .args(["--channel", "stable", "--test-pubkey", &bundle.pubkey_spec])
        .output()
        .unwrap();
    assert!(!bad_chan.status.success());
    assert!(String::from_utf8_lossy(&bad_chan.stderr).contains("ERR_CHANNEL_MISMATCH"));

    // C. Game running -> ERR_GAME_RUNNING
    let running = Command::new(exe_path())
        .args(["install", "--yes", "--simulate-game-running", "--game-dir"])
        .arg(&game_dir)
        .args(["--manifest"])
        .arg(&bundle.manifest_path)
        .args(["--channel", "experimental", "--test-pubkey", &bundle.pubkey_spec])
        .output()
        .unwrap();
    assert!(!running.status.success());
    assert!(String::from_utf8_lossy(&running.stderr).contains("ERR_GAME_RUNNING"));

    // D. --token passed in CLI args -> ERR_SECRET_IN_ARGS
    let bad_arg = Command::new(exe_path())
        .args(["check", "--token", "DUMMY_TEST_TOKEN_VALUE"])
        .output()
        .unwrap();
    assert!(!bad_arg.status.success());
    assert!(String::from_utf8_lossy(&bad_arg.stderr).contains("ERR_SECRET_IN_ARGS"));

    // E. 1-byte tampered archive -> ERR_ARCHIVE_SHA256_MISMATCH
    let mut bad_zip = bundle.archive_bytes.clone();
    let last = bad_zip.len() - 1;
    bad_zip[last] ^= 0x01;
    let tampered_zip = bundle_dir.join("tampered.zip");
    fs::write(&tampered_zip, &bad_zip).unwrap();
    let tamp = Command::new(exe_path())
        .args(["install", "--yes", "--game-dir"])
        .arg(&game_dir)
        .args(["--manifest"])
        .arg(&bundle.manifest_path)
        .args(["--archive"])
        .arg(&tampered_zip)
        .args(["--channel", "experimental", "--test-pubkey", &bundle.pubkey_spec])
        .output()
        .unwrap();
    assert!(!tamp.status.success());
    assert!(String::from_utf8_lossy(&tamp.stderr).contains("ERR_ARCHIVE_SHA256_MISMATCH"));

    // F. Corrupted Ed25519 signature -> ERR_SIG_INVALID
    let mut raw_sig = B64.decode(std::str::from_utf8(&bundle.sig_bytes).unwrap().trim()).unwrap();
    raw_sig[0] ^= 0x80;
    let bad_sig_path = bundle_dir.join("bad.sig");
    fs::write(&bad_sig_path, B64.encode(&raw_sig)).unwrap();
    let bsig = Command::new(exe_path())
        .args(["install", "--yes", "--game-dir"])
        .arg(&game_dir)
        .args(["--manifest"])
        .arg(&bundle.manifest_path)
        .args(["--sig"])
        .arg(&bad_sig_path)
        .args(["--channel", "experimental", "--test-pubkey", &bundle.pubkey_spec])
        .output()
        .unwrap();
    assert!(!bsig.status.success());
    assert!(String::from_utf8_lossy(&bsig.stderr).contains("ERR_SIG_INVALID"));

    // G. Real zip-slip archive entry -> ERR_ZIP_SLIP
    let slip_dir = root.join("slip");
    fs::create_dir_all(&slip_dir).unwrap();
    let slip_bundle = build_signed_bundle(
        &slip_dir,
        "experimental",
        "20261227-slip",
        "0.9.4-bunicult.3",
        &[("BepInEx/plugins/MultiCult/MultiCult.dll", b"GOOD_DLL")],
        Some(("../../evil.dll", b"PWNED")),
    );
    let slip = Command::new(exe_path())
        .args(["install", "--yes", "--game-dir"])
        .arg(&game_dir)
        .args(["--manifest"])
        .arg(&slip_bundle.manifest_path)
        .args(["--channel", "experimental", "--test-pubkey", &slip_bundle.pubkey_spec])
        .output()
        .unwrap();
    assert!(!slip.status.success());
    assert!(String::from_utf8_lossy(&slip.stderr).contains("ERR_ZIP_SLIP"));

    let _ = fs::remove_dir_all(root);
}

#[test]
fn l0_04_interrupted_swap_fault_triggers_automatic_rollback_and_invariance() {
    let root = fresh_temp_dir("swap_fault");
    let game_dir = root.join("Cult of the Lamb");
    make_fake_cotl_install(&game_dir, false);

    let cfg_path = game_dir.join("BepInEx").join("config").join("user.cfg");
    let save_path = game_dir.join("saves").join("slot_0.json");
    let cfg_sha = sha256_file_upper(&cfg_path).unwrap().0;
    let save_sha = sha256_file_upper(&save_path).unwrap().0;

    let b1_dir = root.join("b1");
    let b2_dir = root.join("b2");
    fs::create_dir_all(&b1_dir).unwrap();
    fs::create_dir_all(&b2_dir).unwrap();

    let b1 = build_signed_bundle(
        &b1_dir,
        "experimental",
        "20261227-v1",
        "0.9.4-bunicult.1",
        &[
            ("BepInEx/plugins/MultiCult/MultiCult.dll", b"DLL_V1_GOOD"),
            ("BepInEx/plugins/MultiCult/multicult_ffi.dll", b"FFI_V1_GOOD"),
        ],
        None,
    );
    let b2 = build_signed_bundle(
        &b2_dir,
        "experimental",
        "20261227-v2",
        "0.9.4-bunicult.2",
        &[
            ("BepInEx/plugins/MultiCult/MultiCult.dll", b"DLL_V2_NEW"),
            ("BepInEx/plugins/MultiCult/multicult_ffi.dll", b"FFI_V2_NEW"),
        ],
        None,
    );

    // Install v1 cleanly
    let ok1 = Command::new(exe_path())
        .args(["install", "--yes", "--game-dir"])
        .arg(&game_dir)
        .args(["--manifest"])
        .arg(&b1.manifest_path)
        .args(["--channel", "experimental", "--test-pubkey", &b1.pubkey_spec])
        .output()
        .unwrap();
    assert!(ok1.status.success(), "{}", String::from_utf8_lossy(&ok1.stderr));

    let dll_path = game_dir
        .join("BepInEx")
        .join("plugins")
        .join("MultiCult")
        .join("MultiCult.dll");
    let v1_sha = sha256_file_upper(&dll_path).unwrap().0;

    // Attempt v2 with --simulate-swap-fault -> must auto-rollback to exact v1 state
    let fail2 = Command::new(exe_path())
        .args(["install", "--yes", "--simulate-swap-fault", "--game-dir"])
        .arg(&game_dir)
        .args(["--manifest"])
        .arg(&b2.manifest_path)
        .args(["--channel", "experimental", "--test-pubkey", &b2.pubkey_spec])
        .output()
        .unwrap();
    assert!(!fail2.status.success());
    assert!(String::from_utf8_lossy(&fail2.stderr).contains("ERR_SWAP_ROLLED_BACK"));

    assert_eq!(sha256_file_upper(&dll_path).unwrap().0, v1_sha);
    assert_eq!(sha256_file_upper(&cfg_path).unwrap().0, cfg_sha);
    assert_eq!(sha256_file_upper(&save_path).unwrap().0, save_sha);

    let ver = Command::new(exe_path())
        .args(["verify", "--game-dir"])
        .arg(&game_dir)
        .output()
        .unwrap();
    assert!(ver.status.success(), "{}", String::from_utf8_lossy(&ver.stderr));
    assert!(String::from_utf8_lossy(&ver.stdout).contains("20261227-v1"));

    let _ = fs::remove_dir_all(root);
}

#[test]
fn l0_05_url_origin_policy_rejects_xdinka_http_credentials_and_arbitrary_peers() {
    assert!(validate_remote_url(
        "https://api.github.com/repos/RedInsomniac/BUNICULTCOTL/releases",
        false
    )
    .is_ok());
    assert!(validate_remote_url(
        "https://github.com/RedInsomniac/BUNICULTCOTL/releases/download/v0.1.0/bunicult-release.json",
        false
    )
    .is_ok());
    assert!(validate_remote_url(
        "https://objects.githubusercontent.com/github-production-release-asset/123",
        false
    )
    .is_ok());
    assert!(validate_remote_url(
        "https://release-assets.githubusercontent.com/github-production-release-asset/456",
        false
    )
    .is_ok());
    assert!(validate_remote_url(
        "http://api.github.com/repos/RedInsomniac/BUNICULTCOTL/releases",
        false
    )
    .is_err());
    assert!(validate_remote_url(
        "https://api.github.com/repos/XDinka/cult_of_the_lamb_co-op_anything/releases",
        false
    )
    .is_err());
    assert!(validate_remote_url(
        "https://user:pass@github.com/RedInsomniac/BUNICULTCOTL/releases/download/v0.1.0/a.zip",
        false
    )
    .is_err());
    assert!(validate_remote_url("https://peer-ip.example.com/update.zip", false).is_err());
}

#[test]
fn l0_06_anti_downgrade_blocked_and_local_rollback_preserved() {
    let root = fresh_temp_dir("anti_downgrade");
    let game_dir = root.join("Cult of the Lamb");
    make_fake_cotl_install(&game_dir, false);

    let b1_dir = root.join("b1");
    let b2_dir = root.join("b2");
    let old_dir = root.join("old");
    fs::create_dir_all(&b1_dir).unwrap();
    fs::create_dir_all(&b2_dir).unwrap();
    fs::create_dir_all(&old_dir).unwrap();

    let b1 = build_signed_bundle(
        &b1_dir,
        "experimental",
        "20261227-v1",
        "0.9.4-bunicult.1",
        &[("BepInEx/plugins/MultiCult/MultiCult.dll", b"DLL_V1")],
        None,
    );
    let b2 = build_signed_bundle(
        &b2_dir,
        "experimental",
        "20261227-v2",
        "0.9.4-bunicult.2",
        &[("BepInEx/plugins/MultiCult/MultiCult.dll", b"DLL_V2")],
        None,
    );
    let older = build_signed_bundle(
        &old_dir,
        "experimental",
        "20261227-v0",
        "0.9.4-bunicult.0",
        &[("BepInEx/plugins/MultiCult/MultiCult.dll", b"DLL_V0_OLD")],
        None,
    );

    // Install v1, then upgrade to v2
    for b in [&b1, &b2] {
        let out = Command::new(exe_path())
            .args(["install", "--yes", "--game-dir"])
            .arg(&game_dir)
            .args(["--manifest"])
            .arg(&b.manifest_path)
            .args(["--channel", "experimental", "--test-pubkey", &b.pubkey_spec])
            .output()
            .unwrap();
        assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
    }

    let dll_path = game_dir
        .join("BepInEx")
        .join("plugins")
        .join("MultiCult")
        .join("MultiCult.dll");
    let v2_sha = sha256_file_upper(&dll_path).unwrap().0;

    // Check against older version -> must fail closed with ERR_DOWNGRADE_BLOCKED
    let chk = Command::new(exe_path())
        .args(["check", "--game-dir"])
        .arg(&game_dir)
        .args(["--manifest"])
        .arg(&older.manifest_path)
        .args(["--channel", "experimental", "--test-pubkey", &older.pubkey_spec])
        .output()
        .unwrap();
    assert!(!chk.status.success());
    assert!(String::from_utf8_lossy(&chk.stderr).contains("ERR_DOWNGRADE_BLOCKED"));

    // Install older version (even with --force) -> must still fail closed with ERR_DOWNGRADE_BLOCKED
    let inst_old = Command::new(exe_path())
        .args(["install", "--yes", "--force", "--game-dir"])
        .arg(&game_dir)
        .args(["--manifest"])
        .arg(&older.manifest_path)
        .args(["--channel", "experimental", "--test-pubkey", &older.pubkey_spec])
        .output()
        .unwrap();
    assert!(!inst_old.status.success());
    assert!(String::from_utf8_lossy(&inst_old.stderr).contains("ERR_DOWNGRADE_BLOCKED"));
    assert_eq!(sha256_file_upper(&dll_path).unwrap().0, v2_sha);

    // Local rollback to verified backup of v1 still works!
    let rb = Command::new(exe_path())
        .args(["rollback", "--yes", "--game-dir"])
        .arg(&game_dir)
        .output()
        .unwrap();
    assert!(rb.status.success(), "{}", String::from_utf8_lossy(&rb.stderr));
    let ver = Command::new(exe_path())
        .args(["verify", "--game-dir"])
        .arg(&game_dir)
        .output()
        .unwrap();
    assert!(ver.status.success(), "{}", String::from_utf8_lossy(&ver.stderr));
    assert!(String::from_utf8_lossy(&ver.stdout).contains("20261227-v1"));

    let _ = fs::remove_dir_all(root);
}

#[cfg(windows)]
#[test]
fn l0_07_public_github_unauthenticated_redirect_error_and_offline_fixtures() {
    use std::sync::{
        atomic::{AtomicBool, Ordering},
        Arc,
    };

    let root = fresh_temp_dir("gh_public_mock");
    let game_dir = root.join("Cult of the Lamb");
    make_fake_cotl_install(&game_dir, false);
    let bundle_dir = root.join("bundle");
    fs::create_dir_all(&bundle_dir).unwrap();
    let bundle = build_signed_bundle(
        &bundle_dir,
        "experimental",
        "20261227-pubmock",
        "0.9.4-bunicult.5",
        &[("BepInEx/plugins/MultiCult/MultiCult.dll", b"PUBLIC_GITHUB_ASSET_DLL")],
        None,
    );

    fn spawn_mock(
        handler: impl Fn(&str, &str) -> (u16, Vec<(String, String)>, Vec<u8>) + Send + 'static,
        max_reqs: usize,
    ) -> (String, thread::JoinHandle<()>) {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        let base = format!("http://127.0.0.1:{}", addr.port());
        let handle = thread::spawn(move || {
            for _ in 0..max_reqs {
                let (mut stream, _) = match listener.accept() {
                    Ok(v) => v,
                    Err(_) => break,
                };
                let mut buf = [0u8; 4096];
                let n = stream.read(&mut buf).unwrap_or(0);
                let req = String::from_utf8_lossy(&buf[..n]).to_string();
                let first_line = req.lines().next().unwrap_or("");
                let path = first_line.split_whitespace().nth(1).unwrap_or("/");
                let (status, headers, body) = handler(path, &req);
                let reason = match status {
                    200 => "OK",
                    302 => "Found",
                    403 => "Forbidden",
                    404 => "Not Found",
                    429 => "Too Many Requests",
                    _ => "Error",
                };
                let mut resp = format!(
                    "HTTP/1.1 {status} {reason}\r\nContent-Length: {}\r\nConnection: close\r\n",
                    body.len()
                );
                for (k, v) in headers {
                    resp.push_str(&format!("{k}: {v}\r\n"));
                }
                resp.push_str("\r\n");
                let _ = stream.write_all(resp.as_bytes());
                let _ = stream.write_all(&body);
                let _ = stream.flush();
            }
        });
        (base, handle)
    }

    // 1. Public unauthenticated 200 OK -> 302 allowed redirect -> 200 OK asset install
    //    AND assert ZERO Authorization / Cookie headers on every request and redirect hop!
    let manifest_bytes = fs::read(&bundle.manifest_path).unwrap();
    let sig_bytes = fs::read(&bundle.sig_path).unwrap();
    let zip_bytes = fs::read(&bundle.archive_path).unwrap();
    let saw_auth_header = Arc::new(AtomicBool::new(false));
    let saw_redirect_hit = Arc::new(AtomicBool::new(false));

    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let base_ok = format!("http://127.0.0.1:{}", listener.local_addr().unwrap().port());
    let base_ok_clone = base_ok.clone();
    let auth_flag = Arc::clone(&saw_auth_header);
    let redir_flag = Arc::clone(&saw_redirect_hit);
    let archive_name = bundle.archive_name.clone();
    let handle_ok = thread::spawn(move || {
        // 5 requests: releases JSON + manifest + sig + archive (302) + redirected archive (200)
        for _ in 0..5 {
            let (mut stream, _) = match listener.accept() {
                Ok(v) => v,
                Err(_) => break,
            };
            let mut buf = [0u8; 4096];
            let n = stream.read(&mut buf).unwrap_or(0);
            let req = String::from_utf8_lossy(&buf[..n]).to_string();
            let req_lower = req.to_ascii_lowercase();
            if req_lower.contains("\nauthorization:") || req_lower.contains("\ncookie:") {
                auth_flag.store(true, Ordering::SeqCst);
            }
            let path = req
                .lines()
                .next()
                .unwrap_or("")
                .split_whitespace()
                .nth(1)
                .unwrap_or("/");
            let (status, headers, body): (u16, Vec<(String, String)>, Vec<u8>) =
                if path.starts_with("/repos/RedInsomniac/BUNICULTCOTL/releases") {
                    let json = serde_json::json!([{
                        "tag_name": "v0.9.4-bunicult.5",
                        "prerelease": true,
                        "draft": false,
                        "assets": [
                            { "name": "bunicult-release.json", "browser_download_url": format!("{base_ok_clone}/dl/manifest"), "size": manifest_bytes.len() },
                            { "name": "bunicult-release.json.sig", "browser_download_url": format!("{base_ok_clone}/dl/sig"), "size": sig_bytes.len() },
                            { "name": archive_name, "browser_download_url": format!("{base_ok_clone}/dl/zip"), "size": zip_bytes.len() }
                        ]
                    }])
                    .to_string()
                    .into_bytes();
                    (200, vec![("Content-Type".into(), "application/json".into())], json)
                } else if path == "/dl/manifest" {
                    (200, vec![], manifest_bytes.clone())
                } else if path == "/dl/sig" {
                    (200, vec![], sig_bytes.clone())
                } else if path == "/dl/zip" {
                    (
                        302,
                        vec![("Location".into(), format!("{base_ok_clone}/cdn/zip"))],
                        Vec::new(),
                    )
                } else if path == "/cdn/zip" {
                    redir_flag.store(true, Ordering::SeqCst);
                    (200, vec![], zip_bytes.clone())
                } else {
                    (404, vec![], Vec::new())
                };
            let reason = if status == 200 {
                "OK"
            } else if status == 302 {
                "Found"
            } else {
                "Not Found"
            };
            let mut resp = format!(
                "HTTP/1.1 {status} {reason}\r\nContent-Length: {}\r\nConnection: close\r\n",
                body.len()
            );
            for (k, v) in headers {
                resp.push_str(&format!("{k}: {v}\r\n"));
            }
            resp.push_str("\r\n");
            let _ = stream.write_all(resp.as_bytes());
            let _ = stream.write_all(&body);
            let _ = stream.flush();
        }
    });

    let out_ok = Command::new(exe_path())
        .args([
            "install",
            "--yes",
            "--github",
            "--allow-loopback-test-http",
            "--github-api-base",
            &base_ok,
            "--game-dir",
        ])
        .arg(&game_dir)
        .args(["--channel", "experimental", "--test-pubkey", &bundle.pubkey_spec])
        .output()
        .unwrap();
    let _ = handle_ok.join();
    assert!(
        out_ok.status.success(),
        "public unauthenticated mock install failed: {}",
        String::from_utf8_lossy(&out_ok.stderr)
    );
    assert!(
        !saw_auth_header.load(Ordering::SeqCst),
        "Public updater must NEVER send Authorization or Cookie headers"
    );
    assert!(
        saw_redirect_hit.load(Ordering::SeqCst),
        "Expected 302 redirect hop to be followed cleanly"
    );

    // 2. HTTP 403 -> ERR_RATE_LIMITED_OR_FORBIDDEN
    let (base_403, h403) = spawn_mock(|_, _| (403, vec![], b"rate limit".to_vec()), 1);
    let out_403 = Command::new(exe_path())
        .args([
            "check",
            "--github",
            "--allow-loopback-test-http",
            "--github-api-base",
            &base_403,
            "--game-dir",
        ])
        .arg(&game_dir)
        .args(["--test-pubkey", &bundle.pubkey_spec])
        .output()
        .unwrap();
    let _ = h403.join();
    assert!(!out_403.status.success());
    assert!(String::from_utf8_lossy(&out_403.stderr).contains("ERR_RATE_LIMITED_OR_FORBIDDEN"));

    // 3. HTTP 404 -> ERR_RELEASE_NOT_FOUND
    let (base_404, h404) = spawn_mock(|_, _| (404, vec![], b"not found".to_vec()), 1);
    let out_404 = Command::new(exe_path())
        .args([
            "check",
            "--github",
            "--allow-loopback-test-http",
            "--github-api-base",
            &base_404,
            "--game-dir",
        ])
        .arg(&game_dir)
        .args(["--test-pubkey", &bundle.pubkey_spec])
        .output()
        .unwrap();
    let _ = h404.join();
    assert!(!out_404.status.success());
    assert!(String::from_utf8_lossy(&out_404.stderr).contains("ERR_RELEASE_NOT_FOUND"));

    // 4. HTTP 429 -> ERR_RATE_LIMITED
    let (base_429, h429) = spawn_mock(|_, _| (429, vec![], b"rate limited".to_vec()), 1);
    let out_429 = Command::new(exe_path())
        .args([
            "check",
            "--github",
            "--allow-loopback-test-http",
            "--github-api-base",
            &base_429,
            "--game-dir",
        ])
        .arg(&game_dir)
        .args(["--test-pubkey", &bundle.pubkey_spec])
        .output()
        .unwrap();
    let _ = h429.join();
    assert!(!out_429.status.success());
    assert!(String::from_utf8_lossy(&out_429.stderr).contains("ERR_RATE_LIMITED"));

    // 5. HTTP 302 to untrusted host -> ERR_UNTRUSTED_ORIGIN
    let (base_redir, hredir) = spawn_mock(
        |_, _| {
            (
                302,
                vec![("Location".into(), "https://evil.example.com/payload.zip".into())],
                Vec::new(),
            )
        },
        1,
    );
    let out_redir = Command::new(exe_path())
        .args([
            "check",
            "--github",
            "--allow-loopback-test-http",
            "--github-api-base",
            &base_redir,
            "--game-dir",
        ])
        .arg(&game_dir)
        .args(["--test-pubkey", &bundle.pubkey_spec])
        .output()
        .unwrap();
    let _ = hredir.join();
    assert!(!out_redir.status.success());
    assert!(String::from_utf8_lossy(&out_redir.stderr).contains("ERR_UNTRUSTED_ORIGIN"));

    // 6. HTTP 302 to upstream XDinka repo -> ERR_UNTRUSTED_ORIGIN
    let (base_xd, hxd) = spawn_mock(
        |_, _| {
            (
                302,
                vec![(
                    "Location".into(),
                    "https://github.com/XDinka/cult_of_the_lamb_co-op_anything/releases/download/v0.9.4/mod.zip".into(),
                )],
                Vec::new(),
            )
        },
        1,
    );
    let out_xd = Command::new(exe_path())
        .args([
            "check",
            "--github",
            "--allow-loopback-test-http",
            "--github-api-base",
            &base_xd,
            "--game-dir",
        ])
        .arg(&game_dir)
        .args(["--test-pubkey", &bundle.pubkey_spec])
        .output()
        .unwrap();
    let _ = hxd.join();
    assert!(!out_xd.status.success());
    assert!(String::from_utf8_lossy(&out_xd.stderr).contains("ERR_UNTRUSTED_ORIGIN"));

    // 7. Oversized release JSON (>256 KiB) -> ERR_RESPONSE_OVERSIZED
    let (base_big, hbig) = spawn_mock(|_, _| (200, vec![], vec![b'A'; 300_000]), 1);
    let out_big = Command::new(exe_path())
        .args([
            "check",
            "--github",
            "--allow-loopback-test-http",
            "--github-api-base",
            &base_big,
            "--game-dir",
        ])
        .arg(&game_dir)
        .args(["--test-pubkey", &bundle.pubkey_spec])
        .output()
        .unwrap();
    let _ = hbig.join();
    assert!(!out_big.status.success());
    assert!(String::from_utf8_lossy(&out_big.stderr).contains("ERR_RESPONSE_OVERSIZED"));

    // 8. Offline / connection refused -> ERR_OFFLINE
    let dead_port = {
        let l = TcpListener::bind("127.0.0.1:0").unwrap();
        l.local_addr().unwrap().port()
    };
    let out_off = Command::new(exe_path())
        .args([
            "check",
            "--github",
            "--allow-loopback-test-http",
            "--github-api-base",
            &format!("http://127.0.0.1:{dead_port}"),
            "--game-dir",
        ])
        .arg(&game_dir)
        .args(["--test-pubkey", &bundle.pubkey_spec])
        .output()
        .unwrap();
    assert!(!out_off.status.success());
    assert!(String::from_utf8_lossy(&out_off.stderr).contains("ERR_OFFLINE"));

    let _ = fs::remove_dir_all(root);
}

#[test]
fn l0_08_mc011_automatic_double_click_ux_matrix() {
    use std::process::Stdio;
    use std::sync::{
        atomic::{AtomicBool, Ordering},
        Arc,
    };

    let root = fresh_temp_dir("mc011_auto_ux");
    let bundle_dir = root.join("bundle");
    fs::create_dir_all(&bundle_dir).unwrap();
    let bundle = build_signed_bundle(
        &bundle_dir,
        "experimental",
        "20261227-mc011",
        "0.9.5-exp.2",
        &[("BepInEx/plugins/MultiCult/MultiCult.dll", b"MC011_AUTO_INSTALL_DLL")],
        None,
    );

    let manifest_bytes = fs::read(&bundle.manifest_path).unwrap();
    let sig_bytes = fs::read(&bundle.sig_path).unwrap();
    let zip_bytes = fs::read(&bundle.archive_path).unwrap();
    let zip_name = bundle
        .archive_path
        .file_name()
        .unwrap()
        .to_string_lossy()
        .to_string();

    // Persistent mock public GitHub Releases server for the full interactive matrix.
    let stop = Arc::new(AtomicBool::new(false));
    let stop_srv = Arc::clone(&stop);
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    listener.set_nonblocking(true).unwrap();
    let port = listener.local_addr().unwrap().port();
    let base = format!("http://127.0.0.1:{port}");
    let base_srv = base.clone();

    let srv = thread::spawn(move || {
        while !stop_srv.load(Ordering::Relaxed) {
            match listener.accept() {
                Ok((mut stream, _)) => {
                    stream.set_nonblocking(false).unwrap();
                    let mut buf = [0u8; 4096];
                    let n = stream.read(&mut buf).unwrap_or(0);
                    let req = String::from_utf8_lossy(&buf[..n]).to_string();
                    let path = req
                        .lines()
                        .next()
                        .unwrap_or("")
                        .split_whitespace()
                        .nth(1)
                        .unwrap_or("/");
                    let (status, body): (u16, Vec<u8>) = if path.contains("/releases") {
                        let json = serde_json::json!([
                            {
                                "tag_name": "v0.9.5-exp.2",
                                "draft": false,
                                "prerelease": true,
                                "assets": [
                                    {"name": "bunicult-release.json", "size": manifest_bytes.len(), "browser_download_url": format!("{base_srv}/dl/manifest")},
                                    {"name": "bunicult-release.json.sig", "size": sig_bytes.len(), "browser_download_url": format!("{base_srv}/dl/sig")},
                                    {"name": zip_name, "size": zip_bytes.len(), "browser_download_url": format!("{base_srv}/dl/zip")}
                                ]
                            }
                        ]);
                        (200, serde_json::to_vec(&json).unwrap())
                    } else if path == "/dl/manifest" {
                        (200, manifest_bytes.clone())
                    } else if path == "/dl/sig" {
                        (200, sig_bytes.clone())
                    } else if path == "/dl/zip" {
                        (200, zip_bytes.clone())
                    } else {
                        (404, b"not found".to_vec())
                    };
                    let resp = format!(
                        "HTTP/1.1 {status} OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                        body.len()
                    );
                    let _ = stream.write_all(resp.as_bytes());
                    let _ = stream.write_all(&body);
                    let _ = stream.flush();
                }
                Err(ref e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                    thread::sleep(std::time::Duration::from_millis(5));
                }
                Err(_) => break,
            }
        }
    });

    fn run_interactive(args: &[&str], stdin_text: &str) -> (bool, String, String) {
        let mut child = Command::new(exe_path())
            .args(args)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        {
            let mut stdin = child.stdin.take().unwrap();
            stdin.write_all(stdin_text.as_bytes()).unwrap();
        }
        let out = child.wait_with_output().unwrap();
        (
            out.status.success(),
            String::from_utf8_lossy(&out.stdout).to_string(),
            String::from_utf8_lossy(&out.stderr).to_string(),
        )
    }

    // 1. Single Steam install + stale/absent drive -> ZERO path typing, auto-check, Y -> INSTALL_OK + VERIFY_OK
    let steam1 = root.join("steam_single");
    let game1 = steam1.join("steamapps/common/Cult of the Lamb");
    make_fake_cotl_install(&game1, true);
    let stale_root = root.join("absent_drive_Z");
    let s1 = steam1.to_string_lossy().to_string();
    let stale_s = stale_root.to_string_lossy().to_string();

    let (ok1, out1, err1) = run_interactive(
        &[
            "--steam-root",
            &stale_s,
            "--steam-root",
            &s1,
            "--allow-loopback-test-http",
            "--github-api-base",
            &base,
            "--test-pubkey",
            &bundle.pubkey_spec,
        ],
        "y\n\n",
    );
    assert!(ok1, "auto single-install failed: stdout={out1} stderr={err1}");
    assert!(out1.contains("AUTO_SELECTED_INSTALL:"), "stdout={out1}");
    assert!(out1.contains("INSTALL_OK:"), "stdout={out1}");
    assert!(out1.contains("VERIFY_OK:"), "stdout={out1}");
    assert_eq!(
        fs::read(game1.join("BepInEx/plugins/MultiCult/MultiCult.dll")).unwrap(),
        b"MC011_AUTO_INSTALL_DLL"
    );
    let backups_before: usize = fs::read_dir(game1.join("BUNICULT-backups"))
        .unwrap()
        .count();

    // 2. Already current -> reports ALREADY_CURRENT and exits cleanly with zero reinstall
    let (ok2, out2, _) = run_interactive(
        &[
            "--steam-root",
            &s1,
            "--allow-loopback-test-http",
            "--github-api-base",
            &base,
            "--test-pubkey",
            &bundle.pubkey_spec,
        ],
        "\n",
    );
    assert!(ok2, "already-current flow failed: {out2}");
    assert!(out2.contains("ALREADY_CURRENT:"), "stdout={out2}");
    assert!(!out2.contains("INSTALL_OK:"), "should not reinstall: {out2}");
    let backups_after: usize = fs::read_dir(game1.join("BUNICULT-backups"))
        .unwrap()
        .count();
    assert_eq!(backups_before, backups_after);

    // 3. User cancellation ('n') -> CANCELED, zero writes
    let steam_cancel = root.join("steam_cancel");
    let game_cancel = steam_cancel.join("steamapps/common/Cult of the Lamb");
    make_fake_cotl_install(&game_cancel, false);
    let sc = steam_cancel.to_string_lossy().to_string();
    let (ok3, out3, _) = run_interactive(
        &[
            "--steam-root",
            &sc,
            "--allow-loopback-test-http",
            "--github-api-base",
            &base,
            "--test-pubkey",
            &bundle.pubkey_spec,
        ],
        "n\n",
    );
    assert!(ok3, "cancel flow failed: {out3}");
    assert!(out3.contains("CANCELED:"), "stdout={out3}");
    assert!(!game_cancel
        .join("BepInEx/plugins/MultiCult/MultiCult.dll")
        .exists());

    // 4. Closed-game guard (--simulate-game-running) -> ERR_GAME_RUNNING, cancel -> zero writes
    let (ok4, out4, _) = run_interactive(
        &[
            "--steam-root",
            &sc,
            "--simulate-game-running",
            "--allow-loopback-test-http",
            "--github-api-base",
            &base,
            "--test-pubkey",
            &bundle.pubkey_spec,
        ],
        "y\nn\n",
    );
    assert!(ok4, "closed-game guard flow failed: {out4}");
    assert!(out4.contains("ERR_GAME_RUNNING"), "stdout={out4}");
    assert!(!game_cancel
        .join("BepInEx/plugins/MultiCult/MultiCult.dll")
        .exists());

    // 5. Two distinct installs -> numbered selection ('2') with zero path typing
    let steam_a = root.join("steam_multi_a");
    let game_a = steam_a.join("steamapps/common/Cult of the Lamb");
    make_fake_cotl_install(&game_a, false);
    let steam_b = root.join("steam_multi_b");
    let game_b = steam_b.join("steamapps/common/Cult of the Lamb");
    make_fake_cotl_install(&game_b, false);
    let sa = steam_a.to_string_lossy().to_string();
    let sb = steam_b.to_string_lossy().to_string();
    let (ok5, out5, _) = run_interactive(
        &[
            "--steam-root",
            &sa,
            "--steam-root",
            &sb,
            "--allow-loopback-test-http",
            "--github-api-base",
            &base,
            "--test-pubkey",
            &bundle.pubkey_spec,
        ],
        "2\ny\n\n",
    );
    assert!(ok5, "multi-install numbered selection failed: {out5}");
    assert!(out5.contains("SELECTED_INSTALL:"), "stdout={out5}");
    assert!(out5.contains("VERIFY_OK:"), "stdout={out5}");
    assert!(!game_a
        .join("BepInEx/plugins/MultiCult/MultiCult.dll")
        .exists());
    assert!(game_b
        .join("BepInEx/plugins/MultiCult/MultiCult.dll")
        .exists());

    // 6. Zero installs -> Retry ('r') then Quit ('q') with zero writes
    let empty_steam = root.join("steam_empty");
    fs::create_dir_all(&empty_steam).unwrap();
    let se = empty_steam.to_string_lossy().to_string();
    let (ok6, out6, _) = run_interactive(&["--steam-root", &se], "r\nq\n");
    assert!(ok6, "zero-install flow failed: {out6}");
    assert!(out6.contains("NO_GAME_FOUND"), "stdout={out6}");
    assert!(out6.contains("CANCELED:"), "stdout={out6}");

    // 7. Offline / unreachable server -> CHECK_FAILED + actionable retry, zero writes
    let dead_port = {
        let l = TcpListener::bind("127.0.0.1:0").unwrap();
        l.local_addr().unwrap().port()
    };
    let dead_base = format!("http://127.0.0.1:{dead_port}");
    let (ok7, out7, _) = run_interactive(
        &[
            "--steam-root",
            &sc,
            "--allow-loopback-test-http",
            "--github-api-base",
            &dead_base,
            "--test-pubkey",
            &bundle.pubkey_spec,
        ],
        "\n",
    );
    assert!(ok7, "offline flow failed: {out7}");
    assert!(out7.contains("CHECK_FAILED:"), "stdout={out7}");
    assert!(!game_cancel
        .join("BepInEx/plugins/MultiCult/MultiCult.dll")
        .exists());

    stop.store(true, Ordering::Relaxed);
    let _ = srv.join();
    let _ = fs::remove_dir_all(root);
}
