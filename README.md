# BUNICULT (MultiCult)

Independent online co-op fork and Rust/C# architecture modernization for *Cult of the Lamb*, maintained by CodeBuni (`RedInsomniac`).

## License & Attribution
Licensed under the **MIT License** (see `LICENSE`, `CREDITS`, and `licenses/`).
Derived from and preserves attribution for upstream `XDinka/cult_of_the_lamb_co-op_anything` (MIT) and its contributors, BepInEx (LGPL-2.1), and COTL_API (MIT).

## Repository Layout
- `crates/multicult-protocol/` — Protocol domain types and legacy v0.9.4 bounded read-only decoder
- `crates/multicult-core/` — Pure deterministic multiplayer state machine & shadow comparison core
- `crates/multicult-ffi/` — Narrow, panic-contained C ABI (`cdylib`) for C# P/Invoke
- `crates/bunicult-updater/` — Standalone native Windows x64 `BUNICULTUpdater.exe` (unauthenticated public GitHub Releases fetch for `RedInsomniac/BUNICULTCOTL`, detached Ed25519 manifest verification, anti-downgrade, Steam library discovery, closed-game guard, atomic swap & rollback)
- `adapter/` — BepInEx / Harmony C# game adapter (`MultiCult`), P/Invoke bridge (`MultiCult.Bridge`), and offline test harness (`MultiCult.Bridge.Tests`)
- `docs/` — Technical specifications (`bunicult-release-channel.md`, `legacy-v094-slice.md`)
- `tests/` — Offline `L0` release-manifest and negative security test suites

## Offline Build & Verification
```powershell
# Rust core + FFI workspace tests
cargo test -j 2

# Standalone Windows x64 updater tests
cargo test --release --manifest-path crates/bunicult-updater/Cargo.toml -j 2
```

Zero proprietary *Cult of the Lamb* game DLLs, assets, saves, credentials, or signing keys are included in this repository.