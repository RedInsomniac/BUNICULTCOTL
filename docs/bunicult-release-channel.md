# BUNICULT Trusted Local-First Release & Update Channel (`MC-010`)

Status: Draft v1 (offline L0 design & schema; no remote publication or signing keys in source).
Scope: Defines how BUNICULT packages, verifies, stages, and rolls back updates locally first, with an opt-in path for Red's future private GitHub repository (`RedInsomniac/BUNICULTCOTL`) or controlled release server.

## 1. Non-Negotiable Security & Compatibility Rules
1. **No upstream auto-updates:** `adapter/COTLMP/Network/Updater.cs` and `HotUpdate.cs` MUST NEVER query `XDinka/cult_of_the_lamb_co-op_anything`, execute `CotlCoopInstaller.exe`, download arbitrary code, or perform in-process DLL hot-swaps.
2. **Fail-closed version gate:** `Game/VersionCheck.cs` preserves compatible lobby version announcements and MUST fail closed (`Done(false)`) when host/guest BUNICULT `build_id`, `channel`, or `protocol_version` disagree. Peer-supplied release URLs are unconditionally rejected.
3. **Keys strictly outside source:** Real Ed25519 signing keys are never committed to Git or placed in build directories. Red holds the offline signing key and issues the pinned public key (`key_id` + 32-byte base64 public key) when activating signed releases.
4. **Closed-game atomic install only:** No live game modification, no forced restarts, and no automatic installation without explicit player confirmation.
5. **Least-privilege delivery:** When a private remote index is later enabled by Red, each device uses its own read-only fine-grained token scoped solely to release artifacts (never write/push scope), over HTTPS only, rejecting redirects to unapproved origins.

## 2. Canonical Release Manifest Schema (`bunicult-release.json`)
Maximum manifest size: **65,536 bytes** (64 KiB). UTF-8 JSON, no comments, unknown critical fields fail closed.

```json
{
  "schema_version": 1,
  "project": "BUNICULT",
  "channel": "experimental",
  "semver": "0.9.4-bunicult.2",
  "build_id": "20261227-655e69a",
  "plugin_guid": "codebuni.cotl.multicult.dev",
  "protocol_version": "legacy-v0.9.4+mcp2-shadow-v1",
  "ffi_abi_version": 1,
  "game_version": "1.4.x",
  "published_utc": "2026-12-27T19:30:00Z",
  "archive_name": "BUNICULT-experimental-20261227-655e69a.zip",
  "archive_sha256": "<64-hex-upper>",
  "archive_size_bytes": 816133,
  "max_archive_bytes": 33554432,
  "key_id": "bunicult-rel-2026-01",
  "files": [
    {
      "path": "BepInEx/plugins/MultiCult/MultiCult.dll",
      "size_bytes": 1057280,
      "sha256": "<64-hex-upper>"
    }
  ]
}
```

### Detached Signature (`bunicult-release.json.sig`)
- Base64-encoded 64-byte Ed25519 signature over the exact raw UTF-8 bytes of `bunicult-release.json`, verified against the pinned public key matching `key_id` before any archive extraction or staging begins.

### Hard Path & Size Limits
- `max_archive_bytes` hard ceiling: **32 MiB** (`33,554,432 B`); uncompressed total ceiling: **64 MiB**; max file count: **64**.
- Every `files[].path` MUST be relative, normalized with forward slashes (`/`), start with `BepInEx/plugins/MultiCult/` or `licenses/` (or root `LICENSE` / `CREDITS` / `README-ROLLBACK.txt`), and contain **zero** `..` segments, drive letters (`C:`), leading slashes, UNC prefixes (`\\`), NUL bytes, or symlinks/reparse points.

## 3. Staging, Verification & Atomic Rollback Flow
1. **Pre-flight:** Verify `Cult Of The Lamb.exe` is not running; verify manifest size <= 64 KiB, `schema_version == 1`, `project == "BUNICULT"`, expected `channel` (`stable` vs `experimental` never cross-upgrade implicitly), compatible `ffi_abi_version` and `protocol_version`, and valid Ed25519 signature.
2. **Stage outside plugins:** Extract ZIP into a fresh sibling staging directory outside `BepInEx/plugins/`, rejecting any zip-slip/traversal, unexpected extra files, missing manifest entries, or per-file size/SHA-256 mismatch.
3. **Backup:** Snapshot existing `BepInEx/plugins/MultiCult/` (or legacy `COTLMP` plugin dir) plus plugin config and disposable save metadata to a timestamped backup directory.
4. **Atomic swap & post-install verify:** Swap staged `MultiCult/` into `BepInEx/plugins/MultiCult/`, re-hash every installed file against `files[].sha256`, and write a local `installed-build.json` (`build_id`, `channel`, `sha256` manifest digest).
5. **Rollback on any failure:** If swap or post-install hash verification fails (or is interrupted mid-step), restore the backup directory atomically and leave the player's prior working install, config, and saves intact.

## 4. Offline `L0` Negative Test Matrix (`MC-006` / QA)
All tests run offline against local fixtures in temp directories (zero network, zero live Steam/game touches):
- **T1 (Tampered payload):** 1-byte flip in staged DLL or archive fails SHA-256 check; prior install untouched.
- **T2 (Invalid/missing signature):** Missing `.sig`, wrong `key_id`, or corrupted Ed25519 signature rejects before extraction.
- **T3 (Channel/build/ABI mismatch):** `stable` client fed `experimental` manifest, wrong `project`, or mismatched `ffi_abi_version` fails closed.
- **T4 (Missing file):** Manifest lists a file absent from the archive -> rejected cleanly.
- **T5 (Oversized manifest/archive):** Manifest > 64 KiB or archive/uncompressed size exceeding cap -> rejected before extraction.
- **T6 (Path traversal / zip-slip):** Entries with `../`, `C:\...`, `/etc/...`, `\\server\share`, or symlinks -> hard-rejected.
- **T7 (Untrusted origin / peer URL):** Non-HTTPS remote URL, unapproved redirect host, or peer-supplied URL -> hard-rejected.
- **T8 (Interrupted install / rollback):** Simulated failure during swap or post-install verify restores exact prior backup hashes and config/save invariance.
