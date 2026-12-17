# Changelog

## v1.0.0 (2026-12-17)

- Standalone Windows desktop companion (`RuinaCompanion.exe`) built in Rust with `eframe`/`egui`.
- Reads local *Library of Ruina* Unity assets (`resources.assets`, `Assembly-CSharp.dll` CIL metadata, `card_art.pres`) and `save_slot_N.dat` MS-NRBF files.
- Chapter 1-7 squad optimizer: Key Page scoring, budget-aware passive attribution respecting LoR chapter cost caps (`0/6/8/10/12`), card legality filtering (`RangeType`, `OnlyPage`), Thumb Ammo vs. regular Discard separation, Charge/Smoke generator gating, locked Patron (`Binah`, `The Black Silence`, `The Red Mist`) pinning, and *Purple Tear* extra stance reservation.
- Progression & farming tools: `Next Story`, ready Abnormalities, missing-book farm chains, `Strengthen` collection/upgrade tracker, and `Book Burn` planner keeping a minimum of 1 copy of every book plus progression reserves.
- Direct MS-NRBF save writer with round-trip validation, card conservation checks, timestamped `.bak` backups, and graceful game close/relaunch.
- Optional TCP bridge client (`127.0.0.1:47291`) for live, no-restart squad applies when paired with `ruina-proxy`.
