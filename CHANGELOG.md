# Changelog

## v1.0.0 (2026-12-26)

- **Full-Game Coverage (Ch.1–Ch.7 & Endgame):** Expanded optimizer floor-counter scoring (`50009` Red Mist, `50013` Xiao, `60003` Black Silence, `60004` Distorted Reverberation Ensemble), preferred **The Red Mist** (`#250022`) on Gebura Slot 0, built full 4-stance **Purple Tear** (`#250035`) decks on backup floors, and avoided Yujin (`#240001`) on long multi-wave fights.
- **Gear Gap Advisor & Chapter Clamping:** Refined `gear_gap` recommendations to stay strictly clamped to obtainable books up to the user's current save chapter.
- **Version Sync (`1.0.0`):** Updated workspace package version and `EXPECTED_BRIDGE_VERSION` to `1.0.0` (paired with `RuinaCompanionBridge-v1.0.0.zip`); handshake tests accept `1.0.0` and reject legacy `0.3.0`/`0.2.0`/`0.1.0` builds.
- **Real-Engine Verification:** Tested cleanly across Ch.4/5/6 Budget receptions (`30005`, `40001`, `50009` all `2/2 WON`), all 6 Ch.6 General Invitations (`12/12 WON`), standalone Abnormalities (`208002`, `208003`, `209002`, `207003`, `207004`), Tiphereth Realization (`205005`), Keter Realization (`210005`, `210006`, `210007`, `210008`), Hana (`60001`, `60002`), Ensemble (`70002`, `70005`, `70006`, `70007`, `70009`, `70010`), and The Head (`60007`), with read-only save safety verified byte-for-byte.

## v0.3.0 (2026-12-24)

- **Gear Gap Advisor:** Chapter-clamped gear gap analysis highlighting missing Key Pages and Combat Pages before challenging hard receptions or realizations.
- **Purple Tear 4-Stance & Multi-Slot Saves:** Full *Purple Tear* extra stance deck (`deck2`..`deck4`) optimization/reservation and multi-slot save support (`save_slot_1..3.dat`).
- **Ch.5–Ch.7 Optimizer Refinements:** Improved Light/draw seeding, patron unlocking for endgame receptions, and floor counter recommendations.
- **Bridge Version Sync (`0.3.0`):** Updated workspace package version and `EXPECTED_BRIDGE_VERSION` to `0.3.0` (paired with `RuinaCompanionBridge-v0.3.0.zip`). Handshake tests reject legacy `0.1.0`/`0.2.0` builds so `MOD OUTDATED` only fires on real mismatches.
- **Dynamic Steam Path & Diagnostics:** Automatic Steam library discovery and `autobattle.prev.log` rotation reference for bug reports.

## v0.1.0 (2026-12-17)

- Standalone Windows desktop companion (`RuinaCompanion.exe`) built in Rust with `eframe`/`egui`.
- Reads local *Library of Ruina* Unity assets (`resources.assets`, `Assembly-CSharp.dll` CIL metadata, `card_art.pres`) and `save_slot_N.dat` MS-NRBF files.
- Chapter 1-7 squad optimizer: Key Page scoring, budget-aware passive attribution respecting LoR chapter cost caps (`0/6/8/10/12`), card legality filtering (`RangeType`, `OnlyPage`), Thumb Ammo vs. regular Discard separation, Charge/Smoke generator gating, locked Patron (`Binah`, `The Black Silence`, `The Red Mist`) pinning, and *Purple Tear* extra stance reservation.
- Progression & farming tools: `Next Story`, ready Abnormalities, missing-book farm chains, `Strengthen` collection/upgrade tracker, and `Book Burn` planner keeping a minimum of 1 copy of every book plus progression reserves.
- Direct MS-NRBF save writer with round-trip validation, card conservation checks, timestamped `.bak` backups, and graceful game close/relaunch.
- Optional TCP bridge client (`127.0.0.1:47291`) for live, no-restart squad applies when paired with `ruina-proxy`.
