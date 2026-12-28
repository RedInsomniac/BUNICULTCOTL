# Legacy COTLMP v0.9.4 + H Read-Only Relay Slice (`MC-003` / M2)

- **Owner:** MultiCult Protocol (`MC-003`)
- **Status:** M2 First Slice (combat & room lifecycle; read-only shadow observation)
- **Normative `MCP2` impact:** None (`docs/protocol-v0.md` v0.2 + Section 13 remain frozen and unchanged).
- **Reference provenance:** Read-only inspection of `COTLMP-v0.9.4-Red-Performance` (MIT License, Copyright 2025–2026 COTLMP contributors / `XDinka/cult_of_the_lamb_co-op_anything`).

## 1. Outer Relay Frame & Sender Identity Preservation

Per `COTLMPServer/Messages/Message.cs`, `MessageType.cs`, and `COTLMP/Network/Network.cs:377-391`:

- **16-byte legacy header (LE):** `magic: u32 = 0x0017_3495`, `message_type: i32` (`Relay = 9`), `sequence: u32`, `data_len: i32` (`-1` for empty). Hard frame ceiling: `MAX_FRAME_BYTES = 60_000`.
- **Server-to-client forwarded `Relay` data:** 4-byte LE `forwarded_sender_id: u32` (`uint From`) followed by `>= 1` byte `CoopSync` payload (`data[0]` is `CoopSync.Kind`).
- **Bounds:** `LEGACY_MAX_RELAY_PAYLOAD_BYTES = 59_980`, `LEGACY_MAX_STRING_BYTES = 256` (pre-allocation cap on .NET 7-bit LEB128 UTF-8 strings), `LEGACY_MAX_ENEMY_HEALTH_ENTRIES = 255`, `LEGACY_MAX_SNAPSHOT_ENTRIES = 255`. All floats must be finite; booleans must be `0` or `1`; trailing bytes on supported kinds are rejected.

## 2. Unrepresentable Legacy Fields (Never Invented)

When translating any legacy message into `LegacyShadowObservation`:

| Canonical `MCP2` Field | Legacy v0.9.4 Representation | Shadow Translation Rule |
|---|---|---|
| `forwarded_sender_id` | 4-byte LE `uint From` on forwarded Relay | Preserved verbatim (`Option<u32>`) |
| `owner_epoch` | Absent | Always `None` (unknown) |
| `room_gen` | Absent | Always `None` (unknown) |
| `event_id` | Absent | Always `None` (unknown) |
| `entity_id` | Fuzzy `place\|name\|ordinal` string or `i32` hash | Always `None` (unknown); raw string/hash kept in `detail` |
| `incarnation` | Absent | Always `None` (unknown) |
| `room_x` / `room_y` | Only present when `place` matches `<scene>#<layer>.<floor>.<stop>@<x>,<y>` | Parsed when exact; `None` for cult/non-dungeon strings |

## 3. Supported vs. Unsupported `CoopSync.Kind` Table

### Supported in M2 First Slice (Combat & Room Lifecycle)

| `Kind` | Name | Verified MIT Source | Wire Body (after 1-byte `Kind`, all LE; strings are .NET 7-bit LEB128 + UTF-8) |
|---:|---|---|---|
| `1` | `RunStart` | `CoopSync.cs:277,627`; `RunGrass.cs:89-104` | `location: i32`, `run_id: i32`, `grass_dungeon_run: i32`, `grass_sozo_progress: i32`, `grass_factors: [f32; 4]` (32 B) |
| `2` | `EnemyHealth` | `CoopSync.cs:296-315` | `run_id: i32`, `count: u8`, `count × (enemy_id: String, health_fraction: f32)` |
| `3` | `Place` | `RoomSync.cs:208-219` | `place: String`, `owns: bool` |
| `4` | `EnemySnapshot` | `RoomSync.cs:440-472,622-637`; `SnapshotBatch.cs:16` | `place: String`, `count: u8`, `count × (enemy_hash_id: i32, x: f32, y: f32, z: f32, spine_z: f32, scale_x: f32, animation: String, loop: bool)` |
| `5` | `PlayerHit` | `RoomSync.cs:658-674` | `place: String`, `damage: f32`, `loc_x: f32`, `loc_y: f32`, `attack_type: i32` |
| `9` | `RoomCleared` | `ClearedRooms.cs:145-160` | `run_id: i32`, `place: String` |
| `17` | `Hello` | `CoopSync.cs:346,541-544` | `version: u8` (`1`) |

### Explicitly Unsupported in M2 First Slice (Decoded as `LegacyRelayPayload::Unsupported { kind, body_len }`)

| `Kind` Range | Names | Planned M2 Slice / Notes |
|---:|---|---|
| `6` | `PickedUp` | Deferred (shared pickups) |
| `7`–`8` | `Life`, `Revive` | Deferred (player life/revive) |
| `10` | `Dialog` | Next slice (scenes/dialogs) |
| `11`, `13`–`14` | `HazardSpawn`, `HazardMove`, `HazardGone` | Deferred (`12` unused upstream) |
| `15`–`16` | `NetPing`, `NetPong` | Deferred (link RTT probes) |
| `18`–`19`, `21`–`22` | `Map`, `TarotDraw`, `PropBroken`, `PuppetPose` | Deferred (`20` unused upstream) |
| `23`–`27`, `29`–`35` | `SaveRequest`, `SaveChunk`, `CultReady`, `CultData`, `CultItems`, `CultPoses`, `CultHands`, `CultHit`, `CultCheck*`, `CultFixAsk` | Deferred (cult save/sync) |
| `28` | `CultTime` | Next slice (cult clock) |
| `36`–`41` | `ModVersion`, `UpdateSuggest`, `Lobby`, `IntroCrown`, `FoxTalk`, `MapCursor` | Deferred (meta/lobby/map) |
| `42`, `44`–`45`, `51` | `SceneStep`, `ScenePull`, `SceneState`, `SceneHold` | Next slice (scene lifecycle) |
| `43` | `Recruit` | Deferred (after scenes/clock) |
| `46`–`50` | `RejoinKeep`, `RejoinBack`, `RejoinRestore`, `RejoinCharacter`, `RejoinYou` | Deferred (legacy rejoin) |
| `52`–`56` | `PatchReport`, `ChatLine`, `HeartTaken`, `FinalChoice`, `RunClock` | Deferred |
| `0`, `12`, `20`, `57`–`255` | Unused / unknown future kinds | Explicitly non-fatal `Unsupported` |

## 4. Golden Synthetic Fixtures (`crates/multicult-protocol/src/legacy.rs`)

- `lgv1_run_start_golden_and_translation`: Full forwarded `0x173495` Relay frame (`seq=42`, `sender_id=77`) carrying `RunStart(1)` + `RunGrass.Inputs`.
- `lgv2_enemy_health_golden_and_translation`: `EnemyHealth(2)` with fuzzy `Dungeon1_1#1.2.3@4,-2|Scamp|0` confirming `entity_id == None`.
- `lgv3_place_golden_dungeon_and_non_dungeon`: `Place(3)` parsing both dungeon coords and non-dungeon `"Base Biome 1"` (confirming `room_x/room_y == None`).
- `lgv4_enemy_snapshot_golden`: `EnemySnapshot(4)` with Spine pose + animation string + loop flag.
- `lgv5_player_hit_room_cleared_and_hello_golden`: `PlayerHit(5)`, `RoomCleared(9)`, and `Hello(17)`.
- `legacy_unsupported_truncated_oversized_and_malformed_cases`: Non-fatal unsupported kinds (`10, 28, 45, 250`), truncated frames/payloads, trailing bytes, invalid bool, `NaN` float, oversized payload (`> 59_980 B`), and oversized 7-bit string length (`257 > 256`).


## 5. M2 Sub-Slice 2: Additive Scene Lifecycle & Cult Clock Decoders (`decode_scene_clock_payload`)

Verified from MIT reference checkout (`Dialogs.cs`, `CultSync.cs`, `SharedScenes.cs`, `SceneEnds.cs`). Kept additive alongside `decode_relay_payload` so M2 Slice 1 callers remain source-compatible while shadow ingestion expands:

| `Kind` | Name | Verified MIT Source | Wire Body (after 1-byte `Kind`, all LE) |
|---:|---|---|---|
| `10` | `Dialog` | `Dialogs.cs:44-52, 170-208` | `step: u8` (`1=Line, 2=End, 3=Choice, 4=Highlight`), `place: String`; `Line`: `name_term, name, term, line`; `End`: none; `Choice`: `count: u8 (<=32)`, `count × (opt_term, opt_text)`; `Highlight`: `partner_pick: i8` |
| `28` | `CultTime` | `CultSync.cs:944-956` | `day: i32`, `phase: i32`, `minutes: f32` (finite `TimeManager.CurrentGameTime`) |
| `42` | `SceneStep` | `SharedScenes.cs:48-53, 178-183` | `event: u8` (`1=Line, 2=Answer, 3=End`), `place: String`, `key: i32`, `value: i32` |
| `44` | `ScenePull` | `SharedScenes.cs:606-609` | `place: String`, `x: f32`, `y: f32` (finite) |
| `45` | `SceneState` | `SceneEnds.cs:45-53, 131-143` | `event: u8` (`1=SceneOn, 2=SceneOff, 3=Talk, 4=FilmOn, 5=FilmOff, 6=Ready`), `text: String`, `value: i32` |
| `51` | `SceneHold` | `SharedScenes.cs:726-739` | `place: String`, `holding: bool` (`0\|1`) |
| `43` | `Recruit` | `CultRecruits.cs:36-40, 55-75` | `step: u8` (`1=Start, 2=Done`), `follower_id: i32` (5 B) |

- **Golden & negative tests (`crates/multicult-protocol/src/legacy.rs`):** `lgv6_dialog_all_four_steps_golden`, `lgv7_cult_time_golden`, `lgv8_scene_step_pull_state_hold_golden`, `lgv9_scene_clock_negative_bounds_and_non_slice`, `lgv10_recruit_golden_and_invalid`.
