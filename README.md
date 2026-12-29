# Ruina Prescript

Desktop companion, deck optimizer, and save manager for **Library of Ruina** on Windows. Reads your local game data and save file to build legal Chapter 1-7 Key Page, passive attribution, and 9-card deck loadouts, track missing drops, plan safe book burns, and write builds back to `save_slot_N.dat` with automatic backups.

Works completely standalone with zero game mods installed. Optionally pairs with [ruina-proxy](https://github.com/Velgoh/ruina-proxy) for live no-restart deck applies while the game is running.

---

## Features

- **Real Game Data & Save Extraction:** Parses Unity `.assets` XMLs, `Assembly-CSharp.dll` CIL mechanics, and card/key-page thumbnails directly from your local *Library of Ruina* install with cached extraction under `%LOCALAPPDATA%\ruina-companion\cache`.
- **Legal Chapter 1-7 Optimizer:** Assigns Key Pages, attributed passives, and 9-card decks across unlocked librarians while enforcing LoR's chapter passive cost caps (`0 / 6 / 8 / 10 / 12`), ranged/melee compatibility, `OnlyPage` rules, Thumb ammunition separation, Charge/Smoke generator requirements, locked Patrons (`Binah`, `The Black Silence`, `The Red Mist`), and *Purple Tear* extra stances (`deck2`..`deck4`).
- **Gear Gap Advisor:** Chapter-clamped gear gap analysis highlights missing Key Pages and Combat Pages before tackling tough receptions or realizations.
- **Auto Floor & Backup Floors:** Picks the strongest unlocked floor for the chosen reception and optionally equips backup floors strictly from remaining spare gear.
- **Multi-Slot Saves & Dynamic Steam Path:** Supports `save_slot_1.dat` through `save_slot_3.dat` and discovers Steam libraries automatically via registry and `libraryfolders.vdf`.
- **Book Burn & Strengthen Planners:** Keeps at least 1 copy of every unburned book plus any copies needed directly or transitively for uncleared receptions, floor missions, and Abnormalities, and highlights cleared receptions that still hold uncollected Key Pages or Combat Pages.
- **Safe Save Write-Back:** Pure-Rust MS-NRBF reader/writer with card conservation checks, timestamped `.dat.bak` backups inside `ruina_companion_backups\`, and clean game close/relaunch handling.

---

## Requirements

- Windows 10/11 (x64)
- Steam installation of **Library of Ruina**
- Existing save slot at `%USERPROFILE%\AppData\LocalLow\Project Moon\LibraryOfRuina\save_slot_1.dat` (supports slots 1–3)

---

## Installation

1. Download `RuinaCompanion-v1.2.0-win64.zip` from [Releases](https://github.com/Velgoh/ruina-prescript/releases/latest).
2. Extract `RuinaCompanion.exe` to any folder (no installer required).
3. Run `RuinaCompanion.exe`.

---

## Usage

1. **Step 1 - Pick the Fight:** Choose your next story reception, ready Abnormality battle, or `Strengthen` farming target.
2. **Step 2 - Playstyle & Floor:** Select **Smart Auto-Battle** or **Manual**, and leave **Auto Floor** enabled or pick a specific floor.
3. **Step 3 - Apply:** Review the generated Key Pages, passives, 9-card decks, and fight warnings, then click **Apply & Launch Game** (or **Close Game, Apply & Relaunch**).
   - Timestamped backups are created automatically before every save write in `AppData\LocalLow\Project Moon\LibraryOfRuina\ruina_companion_backups\`.
   - Enable **Read-Only Save** inside **Advanced / Details** if you only want to browse builds without touching `save_slot_N.dat`.

---

## Optional Live Bridge

`ruina-prescript` runs 100% standalone via disk save writes (`Apply & Launch Game`).

If you also install [ruina-proxy](https://github.com/Velgoh/ruina-proxy) inside *Library of Ruina*, `ruina-prescript` connects over `127.0.0.1:47291` to show active battle state and enable **Apply Live (No Restart)** while on the Library Hub or Invitation prep screen. Confirm the status badge reads **AUTO-MOD LIVE** (bridge version `1.2.0`). For bug reports, attach `%LOCALAPPDATA%\ruina-companion\logs\autobattle.log` (and `autobattle.prev.log` if the issue happened in the previous session).

---

## Troubleshooting

- **`MOD OUTDATED` badge:** Re-install `RuinaCompanionBridge-v1.2.0.zip` via `install.ps1` so both companion and bridge match version `1.2.0`.
- **Game path not found:** Confirm *Library of Ruina* has been launched once via Steam so `libraryfolders.vdf` is populated.
- **Logs:** Current session logs live at `%LOCALAPPDATA%\ruina-companion\logs\autobattle.log` and rotate at 2 MB to `autobattle.prev.log`.

---

## Known Limitations

- **Steam Cloud Timing:** Closing *Library of Ruina* too quickly before or after a manual exit can cause Steam Cloud to sync an older save timestamp; the app waits for the process to exit before writing `save_slot_N.dat`.
- **Full-Game Coverage (`133/133` Ch.1–Ch.7):** Verified live across all **133 playable stages** (`UNVERIFIED_ITEMS = 0`) — every Story Reception and General Invitation, all Ch.1–Ch.7 Abnormalities, all 10 Floor Realizations (including *Keter Realization — Silent Girl*), the full *Reverberation Ensemble*, *The Black Silence*, and the *Distorted Reverberation Ensemble*, plus multi-stance *Purple Tear* decks (`deck2`..`deck4`) and locked Patrons (`Binah`, `The Red Mist`, `The Black Silence`).
- **Passive Attribution Rules:** Donor books already equipped on pinned librarians remain locked; cross-floor borrowing skips locked Patrons and *Purple Tear* backup stances.

---

## Building from Source

Requirements: Rust toolchain (`1.85+`, MSVC target on Windows).

```powershell
cargo test
cargo clippy --all-targets -- -D warnings
cargo build --release
```

The compiled executable is placed at `target\release\ruina-app.exe`. You can rename/copy it to `RuinaCompanion.exe` or run `RuinaCompanion.exe --smoke-check` for a headless read-only self-test against your local install.

---

## Uninstall

Delete `RuinaCompanion.exe`. To clear cached game assets and logs, also delete `%LOCALAPPDATA%\ruina-companion\`. Save backups in `%USERPROFILE%\AppData\LocalLow\Project Moon\LibraryOfRuina\ruina_companion_backups\` are harmless and can be removed manually if no longer needed.

---

## License & Copyright

This project is open source and licensed under the [MIT License](LICENSE). You are free to use, modify, distribute, and build upon this software, provided proper credit is given to the original author (Velgoh).

---

## Support

~~Glory to mankind.~~

May you find your book in this place.
