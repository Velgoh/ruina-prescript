#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod app;
mod logging;
mod theme;
mod thumbs;

use anyhow::{Context, Result};
use app::RuinaApp;
use ruina_core::{
    validate_squad_inventory_for_chapter, GameDatabase, LorId, Playstyle, Rarity, Sephirah,
};
use ruina_extract::{default_cache_dir, default_game_dir, load_or_extract_database};
use ruina_save::{default_save_path, discover_save_slots, OwnedBookInstance, SaveFile, SaveSnapshot};
use ruina_sim::{
    analyze_gear_gap, assess_squad_readiness, classify_receptions, deployable_librarians,
    format_drop_sources, optimize_backup_floor_squads, optimize_floor_squad, pick_backup_floors,
    plan_book_burns, resolve_combat_page_sources, resolve_key_page_sources, select_best_floor,
    simulate_squad_vs_stage, ReceptionKind,
};
use std::collections::{HashMap, HashSet};
use std::sync::Arc;

#[cfg(windows)]
fn attach_parent_console_if_cli() {
    use windows_sys::Win32::System::Console::{AttachConsole, ATTACH_PARENT_PROCESS};
    unsafe {
        let _ = AttachConsole(ATTACH_PARENT_PROCESS);
    }
}

fn load_app_icon() -> egui::IconData {
    let rgba = include_bytes!(concat!(env!("OUT_DIR"), "/icon_64.rgba")).to_vec();
    egui::IconData {
        rgba,
        width: 64,
        height: 64,
    }
}

const BENCH_SYNTH_BOOK_BASE: i32 = 900_000;

fn mask_snapshot_to_chapter(
    db: &GameDatabase,
    snap: &SaveSnapshot,
    cap_chapter: i32,
) -> SaveSnapshot {
    let mut out = snap.clone();
    out.chapter = cap_chapter.min(snap.chapter);
    if cap_chapter <= 5 {
        let allowed_floors: &[Sephirah] = match cap_chapter {
            i32::MIN..=1 => &[Sephirah::Keter, Sephirah::Malkuth],
            2 => &[
                Sephirah::Keter,
                Sephirah::Malkuth,
                Sephirah::Yesod,
                Sephirah::Hod,
            ],
            3 => &[
                Sephirah::Keter,
                Sephirah::Malkuth,
                Sephirah::Yesod,
                Sephirah::Hod,
                Sephirah::Netzach,
            ],
            4 => &[
                Sephirah::Keter,
                Sephirah::Malkuth,
                Sephirah::Yesod,
                Sephirah::Hod,
                Sephirah::Netzach,
                Sephirah::Tiphereth,
            ],
            _ => &[
                Sephirah::Keter,
                Sephirah::Malkuth,
                Sephirah::Yesod,
                Sephirah::Hod,
                Sephirah::Netzach,
                Sephirah::Tiphereth,
                Sephirah::Gebura,
                Sephirah::Chesed,
            ],
        };
        out.opened_sephirah
            .retain(|s| allowed_floors.contains(s));
        let max_lv = cap_chapter.clamp(1, 5);
        for f in out.floors.values_mut() {
            if f.level > max_lv {
                f.level = max_lv;
            }
        }
    }
    out.owned_books.retain(|b| {
        db.key_pages
            .get(&b.book_id)
            .is_some_and(|kp| kp.chapter <= cap_chapter)
    });
    out.total_owned_cards.retain(|id, _| {
        db.combat_pages
            .get(id)
            .is_some_and(|cp| cp.chapter <= cap_chapter)
    });
    out.unequipped_cards.retain(|id, _| {
        db.combat_pages
            .get(id)
            .is_some_and(|cp| cp.chapter <= cap_chapter)
    });
    out
}

fn set_snapshot_floor_level(snap: &SaveSnapshot, level: i32) -> SaveSnapshot {
    let mut out = snap.clone();
    let target = level.clamp(1, 6);
    for seph in &out.opened_sephirah {
        let entry = out.floors.entry(*seph).or_insert_with(|| ruina_save::FloorSaveState {
            sephirah: *seph,
            level: target,
            progress: 0,
            mission_counts: HashMap::new(),
            units: vec![],
        });
        entry.level = target;
    }
    out
}

fn ch7_progression_rank(stage_id: i32) -> Option<i32> {
    match stage_id {
        60001 => Some(1),
        60002 => Some(2),
        70001..=70004 => Some(3),
        70005..=70007 => Some(4),
        70008..=70010 => Some(5),
        60003 => Some(6),
        210005..=210009 => Some(7),
        60004 => Some(8),
        60007 => Some(9),
        _ => None,
    }
}

fn ensemble_layer_stages(layer: &str) -> Option<&'static [i32]> {
    match layer.trim().to_ascii_lowercase().as_str() {
        "asiyah" => Some(&[70001, 70002, 70003, 70004]),
        "briah" => Some(&[70005, 70006, 70007]),
        "atziluth" => Some(&[70008, 70009, 70010]),
        _ => None,
    }
}

fn stage_is_excluded_from_grant(db: &GameDatabase, src_sid: &LorId, target_stage_id: i32, grant_chapter: i32) -> bool {
    if src_sid.id == target_stage_id {
        return true;
    }
    let Some(target) = db.stages.get(&LorId::vanilla(target_stage_id)) else {
        return false;
    };
    let Some(src) = db.stages.get(src_sid) else {
        return false;
    };
    if let (Some(src_rank), Some(tgt_rank)) = (ch7_progression_rank(src.id.id), ch7_progression_rank(target.id.id)) {
        return src_rank >= tgt_rank;
    }
    if ch7_progression_rank(target.id.id).is_some() && !src.is_creature {
        return src.chapter > grant_chapter;
    }
    if src.is_creature {
        return false;
    }
    if src.chapter > grant_chapter {
        return true;
    }
    if !target.is_creature
        && (src.chapter > target.chapter
            || (src.chapter == target.chapter && src.id.id >= target.id.id))
    {
        return true;
    }
    false
}

fn grant_snapshot_to_chapter(
    db: &GameDatabase,
    snap: &SaveSnapshot,
    grant_chapter: i32,
    target_stage_id: i32,
) -> SaveSnapshot {
    let mut out = snap.clone();
    out.chapter = out.chapter.max(grant_chapter);

    // Ensure authentic unique/story progression flags exist when testing endgame stages in memory.
    let mut excluded_kps: HashSet<LorId> = HashSet::new();
    let mut excluded_cps: HashSet<LorId> = HashSet::new();
    for stg in db.stages.values() {
        let is_excluded = stage_is_excluded_from_grant(db, &stg.id, target_stage_id, grant_chapter);
        if !is_excluded {
            continue;
        }
        let mut drop_books: HashSet<LorId> = HashSet::new();
        for rid in &stg.reward_books {
            if stg.id.is_vanilla() && (70001..=70010).contains(&stg.id.id) {
                if db.key_pages.contains_key(rid) {
                    excluded_kps.insert(rid.clone());
                }
                if db.combat_pages.contains_key(rid) {
                    excluded_cps.insert(rid.clone());
                }
            } else {
                drop_books.insert(rid.clone());
            }
        }
        for w in &stg.waves {
            for uid in &w.units {
                if let Some(eu) = db.enemy_units.get(uid) {
                    for (_, bid) in &eu.drop_table {
                        drop_books.insert(bid.clone());
                    }
                }
            }
        }
        for bid in &drop_books {
            if let Some(box_def) = db.drop_books.get(bid) {
                for kp_id in &box_def.equip_drops {
                    excluded_kps.insert(kp_id.clone());
                }
                for cp_id in &box_def.card_drops {
                    excluded_cps.insert(cp_id.clone());
                }
            }
        }
    }

    let mut owned_kp_counts: HashMap<LorId, usize> = HashMap::new();
    let mut used_inst_ids: HashSet<i32> = HashSet::new();
    for b in &out.owned_books {
        *owned_kp_counts.entry(b.book_id.clone()).or_insert(0) += 1;
        used_inst_ids.insert(b.instance_id);
    }

    let mut next_synth_inst = BENCH_SYNTH_BOOK_BASE;
    let mut kp_ids: Vec<&LorId> = db.key_pages.keys().collect();
    kp_ids.sort_by_key(|id| id.id);
    for kp_id in kp_ids {
        let kp = &db.key_pages[kp_id];
        if kp.id.id <= 1
            || !kp.id.package_id.is_empty()
            || kp.is_enemy_only
            || !kp.can_equip
            || kp.chapter > grant_chapter
            || matches!(kp.id.id, 8 | 102)
            || excluded_kps.contains(kp_id)
        {
            continue;
        }
        let target_copies = if kp.equip_limit <= 1 {
            1
        } else {
            (kp.equip_limit as usize).min(3)
        };
        let have = owned_kp_counts.get(kp_id).copied().unwrap_or(0);
        if have >= target_copies {
            continue;
        }
        // Only grant Key Pages with an authentic earlier drop source (never unobtainable/enemy/future pages).
        let sources = resolve_key_page_sources(db, kp_id);
        let has_allowed_src = !sources.is_empty()
            && sources.iter().any(|s| {
                s.stage_id
                    .as_ref()
                    .is_some_and(|sid| !stage_is_excluded_from_grant(db, sid, target_stage_id, grant_chapter))
            });
        if !has_allowed_src {
            continue;
        }
        for _ in have..target_copies {
            while used_inst_ids.contains(&next_synth_inst) {
                next_synth_inst += 1;
            }
            let inst_id = next_synth_inst;
            next_synth_inst += 1;
            used_inst_ids.insert(inst_id);
            out.owned_books.push(OwnedBookInstance {
                book_id: kp_id.clone(),
                instance_id: inst_id,
                locked: false,
                equipped_to_book_instance_id: -1,
                donor_book_instance_ids: vec![],
                deck: vec![],
                passives: vec![],
                is_black_silence: false,
            });
        }
    }

    let mut cp_ids: Vec<&LorId> = db.combat_pages.keys().collect();
    cp_ids.sort_by_key(|id| id.id);
    for cp_id in cp_ids {
        let cp = &db.combat_pages[cp_id];
        if !cp.id.package_id.is_empty()
            || !cp.is_collectible
            || cp.is_ego_or_special
            || cp.chapter > grant_chapter
            || excluded_cps.contains(cp_id)
        {
            continue;
        }
        let sources = resolve_combat_page_sources(db, cp_id);
        let has_allowed_src = !sources.is_empty()
            && sources.iter().any(|s| {
                s.stage_id
                    .as_ref()
                    .is_some_and(|sid| !stage_is_excluded_from_grant(db, sid, target_stage_id, grant_chapter))
            });
        if !has_allowed_src {
            continue;
        }
        let target_copies = if cp.rarity == Rarity::Unique { 1 } else { 3 };
        let have = out.total_owned_cards.get(cp_id).copied().unwrap_or(0);
        if have < target_copies {
            let delta = target_copies - have;
            out.total_owned_cards.insert(cp_id.clone(), target_copies);
            *out.unequipped_cards.entry(cp_id.clone()).or_insert(0) += delta;
        }
    }

    out
}

fn is_general_invitation_only_kp(db: &GameDatabase, kp_id: &LorId) -> bool {
    let sources = resolve_key_page_sources(db, kp_id);
    !sources.is_empty()
        && sources.iter().all(|s| {
            s.stage_id
                .as_ref()
                .and_then(|sid| db.stages.get(sid))
                .is_some_and(|st| st.is_normal_invitation)
        })
}

fn is_general_invitation_only_cp(db: &GameDatabase, cp_id: &LorId) -> bool {
    let sources = resolve_combat_page_sources(db, cp_id);
    !sources.is_empty()
        && sources.iter().all(|s| {
            s.stage_id
                .as_ref()
                .and_then(|sid| db.stages.get(sid))
                .is_some_and(|st| st.is_normal_invitation)
        })
}

fn apply_budget_mode(db: &GameDatabase, snap: &SaveSnapshot) -> SaveSnapshot {
    let mut out = snap.clone();
    let cap = out.chapter;
    out.owned_books.retain(|b| {
        let Some(kp) = db.key_pages.get(&b.book_id) else {
            return false;
        };
        if is_general_invitation_only_kp(db, &b.book_id) {
            return false;
        }
        if kp.chapter >= cap && kp.rarity == Rarity::Unique {
            return false;
        }
        true
    });
    out.total_owned_cards
        .retain(|id, _| !is_general_invitation_only_cp(db, id));
    out.unequipped_cards
        .retain(|id, _| !is_general_invitation_only_cp(db, id));
    out
}

fn main() -> Result<()> {
    logging::init_logging();

    let args: Vec<String> = std::env::args().collect();
    let smoke_check = args.iter().any(|a| a == "--smoke-check");
    let gear_gap_cli = args.iter().any(|a| a == "--gear-gap");
    let bench_config_pos = args.iter().position(|a| a == "--bench-config");
    let list_stages_pos = args.iter().position(|a| a == "--list-stages");
    if smoke_check || gear_gap_cli || bench_config_pos.is_some() || list_stages_pos.is_some() {
        #[cfg(windows)]
        attach_parent_console_if_cli();
    }

    let game_dir_opt = default_game_dir();
    let save_path_opt = default_save_path();
    let cache_dir = default_cache_dir();

    if let Some(pos) = list_stages_pos {
        let game_dir = game_dir_opt.context("Could not locate Library of Ruina Steam install")?;
        let (db, _) = load_or_extract_database(&game_dir, &cache_dir, "en", false)?;
        let mut stages: Vec<_> = db.stages.values().collect();
        stages.sort_by_key(|s| (s.chapter, s.id.id));
        let mut out = String::new();
        for s in stages {
            out.push_str(&format!(
                "{} | ch={} | creature={} | floors={} | {}\n",
                s.id.id, s.chapter, s.is_creature, s.floor_num, s.name
            ));
        }
        if let Some(path) = args.get(pos + 1).filter(|s| !s.starts_with("--")) {
            std::fs::write(path, &out)?;
        }
        print!("{out}");
        return Ok(());
    }

    if let Some(pos) = bench_config_pos {
        let stage_id: i32 = args
            .get(pos + 1)
            .context("Usage: --bench-config <stage_id> <out_json_path> [--runs N] [--timescale F] [--timeout SEC] [--bench-chapter-cap N]")?
            .parse()
            .context("Invalid stage_id for --bench-config")?;
        let out_path = std::path::PathBuf::from(
            args.get(pos + 2)
                .context("Missing <out_json_path> for --bench-config")?,
        );
        let parse_opt = |flag: &str| -> Option<&str> {
            args.iter()
                .position(|a| a == flag)
                .and_then(|i| args.get(i + 1))
                .map(|s| s.as_str())
        };
        let runs: u32 = parse_opt("--runs")
            .and_then(|s| s.parse().ok())
            .unwrap_or(3)
            .max(1);
        let time_scale: f32 = parse_opt("--timescale")
            .and_then(|s| s.parse::<f32>().ok())
            .unwrap_or(8.0)
            .clamp(1.0, 20.0);
        let run_timeout_sec: u32 = parse_opt("--timeout")
            .and_then(|s| s.parse().ok())
            .unwrap_or(240)
            .max(30);
        let chapter_cap: Option<i32> = parse_opt("--bench-chapter-cap")
            .and_then(|s| s.parse::<i32>().ok())
            .filter(|&c| c > 0);
        let floor_level: Option<i32> = parse_opt("--bench-floor-level")
            .and_then(|s| s.parse::<i32>().ok())
            .filter(|&l| l > 0);
        let grant_chapter: Option<i32> = parse_opt("--bench-grant-chapter")
            .and_then(|s| s.parse::<i32>().ok())
            .filter(|&c| c > 0);
        let ensemble_layer: Option<&str> = parse_opt("--bench-ensemble-layer")
            .filter(|s| !s.is_empty());
        let budget_mode = args.iter().any(|a| a == "--bench-budget-mode");

        let game_dir = game_dir_opt.context("Could not locate Library of Ruina Steam install")?;
        let save_path = save_path_opt.context("Could not locate any save_slot_N.dat")?;
        let (db, _) = load_or_extract_database(&game_dir, &cache_dir, "en", false)?;
        let save = SaveFile::load(&save_path)?;
        let mut active_snap = if let Some(cap) = chapter_cap {
            mask_snapshot_to_chapter(&db, &save.snapshot, cap)
        } else {
            save.snapshot.clone()
        };
        if let Some(gc) = grant_chapter {
            active_snap = grant_snapshot_to_chapter(&db, &active_snap, gc, stage_id);
        }
        if budget_mode {
            active_snap = apply_budget_mode(&db, &active_snap);
        }
        if let Some(fl) = floor_level {
            active_snap = set_snapshot_floor_level(&active_snap, fl);
        }
        let stg = db
            .stages
            .get(&LorId::vanilla(stage_id))
            .with_context(|| format!("Stage {stage_id} not found in extracted database"))?;
        let mut squads = if let Some(layer_name) = ensemble_layer
            && let Some(layer_ids) = ensemble_layer_stages(layer_name)
            && layer_ids.contains(&stage_id)
        {
            // Mutually non-overlapping Ensemble layer allocation (Key Pages, Donors, and Combat Pages).
            let mut layer_snap = active_snap.clone();
            let mut chosen_squads = Vec::new();
            for &lid in layer_ids {
                let Some(lstg) = db.stages.get(&LorId::vanilla(lid)) else {
                    continue;
                };
                let lrec = select_best_floor(&db, &layer_snap, Some(lstg));
                let lopt = optimize_floor_squad(
                    &db,
                    &layer_snap,
                    lrec.floor,
                    Playstyle::SmartAuto,
                    Some(lstg),
                    &[],
                    false,
                );
                let sq = lopt.optimal_squad;
                if lid == stage_id {
                    chosen_squads.push(sq);
                    break;
                }
                let mut used_insts: HashSet<i32> = HashSet::new();
                for lib in &sq.librarians {
                    if lib.key_page_instance_id > 0 {
                        used_insts.insert(lib.key_page_instance_id);
                    }
                    for &d in &lib.attributed_donor_instances {
                        if d > 0 {
                            used_insts.insert(d);
                        }
                    }
                    for cid in &lib.deck {
                        if let Some(cnt) = layer_snap.total_owned_cards.get_mut(cid) {
                            *cnt = cnt.saturating_sub(1);
                        }
                    }
                }
                layer_snap.owned_books.retain(|b| !used_insts.contains(&b.instance_id));
            }
            if chosen_squads.is_empty() {
                let rec = select_best_floor(&db, &active_snap, Some(stg));
                vec![optimize_floor_squad(&db, &active_snap, rec.floor, Playstyle::SmartAuto, Some(stg), &[], false).optimal_squad]
            } else {
                chosen_squads
            }
        } else {
            let rec = select_best_floor(&db, &active_snap, Some(stg));
            let opt = optimize_floor_squad(
                &db,
                &active_snap,
                rec.floor,
                Playstyle::SmartAuto,
                Some(stg),
                &[],
                false,
            );
            let backup_floors = pick_backup_floors(&db, &active_snap, rec.floor, Some(stg));
            let backup_squads = optimize_backup_floor_squads(
                &db,
                &active_snap,
                &opt.optimal_squad,
                &backup_floors,
                Playstyle::SmartAuto,
                Some(stg),
                false,
            );
            let mut list = vec![opt.optimal_squad.clone()];
            list.extend(backup_squads);
            list
        };
        if stage_id == 60007 {
            // Final Head battle uses fixed temporary Roland/Gebura/Binah books created by the game.
            squads.truncate(1);
        }
        let primary_rec = select_best_floor(&db, &active_snap, Some(stg));
        let floor_order: Vec<i32> = squads.iter().map(|s| s.sephirah.csharp_enum()).collect();

        // Emit only the synthetic books & extra card copies actually referenced by generated squads.
        let mut grant_books_json = Vec::new();
        let mut seen_grant_insts: HashSet<i32> = HashSet::new();
        let mut needed_cards: HashMap<i32, usize> = HashMap::new();
        let orig_book_insts: HashSet<i32> = save
            .snapshot
            .owned_books
            .iter()
            .map(|b| b.instance_id)
            .collect();
        let active_book_map: HashMap<i32, i32> = active_snap
            .owned_books
            .iter()
            .map(|b| (b.instance_id, b.book_id.id))
            .collect();
        for sq in &squads {
            for lib in &sq.librarians {
                for inst in std::iter::once(lib.key_page_instance_id)
                    .chain(lib.attributed_donor_instances.iter().copied())
                {
                    if inst > 0
                        && !orig_book_insts.contains(&inst)
                        && seen_grant_insts.insert(inst)
                        && let Some(&book_id) = active_book_map.get(&inst)
                    {
                        grant_books_json.push(serde_json::json!({
                            "instance_id": inst,
                            "book_id": book_id,
                        }));
                    }
                }
                for cid in &lib.deck {
                    if cid.package_id.is_empty() && cid.id > 0 {
                        *needed_cards.entry(cid.id).or_insert(0) += 1;
                    }
                }
                for extra in &lib.extra_decks {
                    for cid in extra {
                        if cid.package_id.is_empty() && cid.id > 0 {
                            *needed_cards.entry(cid.id).or_insert(0) += 1;
                        }
                    }
                }
            }
        }
        let mut grant_cards_json = Vec::new();
        let mut card_ids_sorted: Vec<i32> = needed_cards.keys().copied().collect();
        card_ids_sorted.sort();
        for cid in card_ids_sorted {
            let need = needed_cards[&cid];
            let have_orig = save
                .snapshot
                .total_owned_cards
                .get(&LorId::vanilla(cid))
                .copied()
                .unwrap_or(0);
            if need > have_orig {
                grant_cards_json.push(serde_json::json!({
                    "card_id": cid,
                    "count": need - have_orig,
                }));
            }
        }

        let gear_gap_json = if budget_mode {
            let gg = analyze_gear_gap(
                &db,
                &active_snap,
                &squads[0],
                primary_rec.floor,
                Playstyle::SmartAuto,
                stg,
                &[],
            );
            Some(serde_json::json!({
                "verdict": gg.verdict.badge(),
                "summary": gg.verdict_summary,
                "gap_pct": gg.gap_pct,
                "missing_key_pages": gg.missing_key_pages.iter().take(5).map(|m| m.name.clone()).collect::<Vec<_>>(),
                "missing_combat_pages": gg.missing_combat_pages.iter().take(5).map(|m| m.name.clone()).collect::<Vec<_>>(),
                "missing_passives": gg.missing_passives.iter().take(5).map(|m| m.passive_name.clone()).collect::<Vec<_>>(),
            }))
        } else {
            None
        };

        let out_dir = out_path
            .parent()
            .filter(|p| !p.as_os_str().is_empty())
            .unwrap_or_else(|| std::path::Path::new("."));
        std::fs::create_dir_all(out_dir)?;
        let payload_path = out_dir.join(format!("apply_payload_{stage_id}.json"));
        let result_path = out_dir.join(format!("bench_{stage_id}.results.jsonl"));
        let payload_line =
            ruina_bridge_client::serialize_apply_squads_payload(&squads, true, 1)?;
        std::fs::write(&payload_path, payload_line)?;

        let bench_unlock_binah = grant_chapter.is_some_and(|gc| gc >= 6)
            && stage_id >= 60001;
        let bench_unlock_black_silence = grant_chapter.is_some_and(|gc| gc >= 7)
            && ((70001..=70010).contains(&stage_id) || matches!(stage_id, 60003 | 60004 | 60007));

        let fwd = |p: &std::path::Path| p.to_string_lossy().replace('\\', "/");
        let cfg_json = serde_json::json!({
            "stage_id": stage_id,
            "stage_name": stg.name,
            "runs": runs,
            "time_scale": time_scale,
            "run_timeout_sec": run_timeout_sec,
            "chapter_cap": chapter_cap,
            "bench_floor_level": floor_level.unwrap_or(0),
            "bench_unlock_binah": bench_unlock_binah,
            "bench_unlock_black_silence": bench_unlock_black_silence,
            "grant_chapter": grant_chapter,
            "ensemble_layer": ensemble_layer,
            "budget_mode": budget_mode,
            "bench_grant_books": grant_books_json,
            "bench_grant_cards": grant_cards_json,
            "gear_gap": gear_gap_json,
            "result_path": fwd(&result_path),
            "apply_payload_path": fwd(&payload_path),
            "floor_order": floor_order,
        });
        std::fs::write(&out_path, serde_json::to_string_pretty(&cfg_json)?)?;
        let names: Vec<&str> = squads.iter().map(|s| s.sephirah.short_name()).collect();
        println!(
            "BENCH_CONFIG_OK stage={stage_id} ({}) floors=[{}] runs={runs} chapter_cap={chapter_cap:?} floor_level={floor_level:?} grant_chapter={grant_chapter:?} budget_mode={budget_mode} out={}",
            stg.name,
            names.join(", "),
            out_path.display()
        );
        return Ok(());
    }

    if gear_gap_cli {
        let game_dir = game_dir_opt.context("Could not locate Library of Ruina Steam install")?;
        let save_path = save_path_opt.context("Could not locate any save_slot_N.dat")?;
        let (db, _) = load_or_extract_database(&game_dir, &cache_dir, "en", false)?;
        let save = SaveFile::load(&save_path)?;
        let mut stage_ids: Vec<i32> = args
            .iter()
            .skip(1)
            .filter_map(|a| a.parse::<i32>().ok())
            .collect();
        if stage_ids.is_empty() {
            stage_ids = vec![50009, 206001, 210004, 205003, 203005, 207001];
        }
        println!(
            "GEAR_GAP_REPORT: chapter={}, opened_floors={:?}, owned_books={}, unique_cards={}",
            save.snapshot.chapter,
            save.snapshot
                .opened_sephirah
                .iter()
                .map(|s| s.short_name())
                .collect::<Vec<_>>(),
            save.snapshot.owned_books.len(),
            save.snapshot.total_owned_cards.len()
        );
        for sid in stage_ids {
            let Some(stg) = db.stages.get(&LorId::vanilla(sid)) else {
                println!("STAGE {sid}: NOT FOUND");
                continue;
            };
            let rec = select_best_floor(&db, &save.snapshot, Some(stg));
            let opt = optimize_floor_squad(
                &db,
                &save.snapshot,
                rec.floor,
                Playstyle::SmartAuto,
                Some(stg),
                &[],
                false,
            );
            let backups = pick_backup_floors(&db, &save.snapshot, rec.floor, Some(stg));
            let report = analyze_gear_gap(
                &db,
                &save.snapshot,
                &opt.optimal_squad,
                rec.floor,
                Playstyle::SmartAuto,
                stg,
                &[],
            );
            let dep = deployable_librarians(&save.snapshot, rec.floor, Some(stg));
            let floor_lv = save.snapshot.floors.get(&rec.floor).map(|f| f.level).unwrap_or(1);
            let squad_brief: Vec<String> = opt
                .optimal_squad
                .librarians
                .iter()
                .map(|l| {
                    format!(
                        "{}{}={}",
                        l.name,
                        if l.is_reserve { "(Reserve)" } else { "" },
                        db.book_name(&l.key_page_id)
                    )
                })
                .collect();
            println!(
                "\n=== STAGE {} ({}) | Floor={} (Lv{}, deployable={}/{}) | Backups={:?} ===",
                sid,
                stg.name,
                rec.floor.short_name(),
                floor_lv,
                dep,
                save.snapshot.unlocked_librarians(rec.floor),
                backups.iter().map(|b| b.short_name()).collect::<Vec<_>>()
            );
            println!("Owned Squad: [{}]", squad_brief.join(", "));
            for lib in opt.optimal_squad.librarians.iter().filter(|l| !l.is_reserve) {
                let kp_opt = db.key_pages.get(&lib.key_page_id);
                let (cg, cs, ar) = ruina_sim::deck_resource_summary(
                    &db,
                    kp_opt,
                    &lib.attributed_passive_ids,
                    &lib.deck,
                );
                let mut counts: std::collections::BTreeMap<String, usize> =
                    std::collections::BTreeMap::new();
                for cid in &lib.deck {
                    let name = db
                        .combat_pages
                        .get(cid)
                        .map(|c| c.name.clone())
                        .unwrap_or_else(|| format!("#{}", cid.id));
                    *counts.entry(name).or_insert(0) += 1;
                }
                let deck_str: Vec<String> = counts
                    .into_iter()
                    .map(|(n, c)| if c > 1 { format!("{c}x {n}") } else { n })
                    .collect();
                println!(
                    "  * {} [{} | charge {cg}g/{cs}s, ammo/ranged={ar}]: {}",
                    lib.name,
                    db.book_name(&lib.key_page_id),
                    deck_str.join(", ")
                );
            }
            if !report.coherence_issues.is_empty() {
                println!(
                    "Coherence Issues ({}): {}",
                    report.coherence_issues.len(),
                    report.coherence_issues.join(" | ")
                );
            }
            println!(
                "Verdict: {} | Owned={:.1} vs IdealFarmable={:.1} (delta=+{:.1}, gap={:.1}%)",
                report.verdict.badge(),
                report.owned_score,
                report.ideal_farmable_score,
                report.score_delta,
                report.gap_pct
            );
            println!(
                "Missing Key Pages ({}):",
                report.missing_key_pages.len()
            );
            for kp in &report.missing_key_pages {
                println!(
                    "  - {} (have {}/{}, Ch.{}) -> {}",
                    kp.name,
                    kp.have,
                    kp.need,
                    kp.chapter,
                    format_drop_sources(&kp.sources)
                );
            }
            println!("Missing Passives ({}):", report.missing_passives.len());
            for p in &report.missing_passives {
                println!(
                    "  - {} (cost {}) from {} -> {}",
                    p.passive_name,
                    p.cost,
                    p.source_kp_name,
                    format_drop_sources(&p.sources)
                );
            }
            println!(
                "Missing Combat Pages ({}):",
                report.missing_combat_pages.len()
            );
            for cp in &report.missing_combat_pages {
                println!(
                    "  - {} (have {}/{}, missing {}, Ch.{}) -> {}",
                    cp.name,
                    cp.have,
                    cp.need,
                    cp.missing,
                    cp.chapter,
                    format_drop_sources(&cp.sources)
                );
            }
            if !report.future_locked_notes.is_empty() {
                println!("Future/Endgame-Locked: {}", report.future_locked_notes.join(" | "));
            }
        }
        return Ok(());
    }

    if smoke_check {
        let game_dir = game_dir_opt.context("Could not locate Library of Ruina Steam install")?;
        let save_path = save_path_opt.context("Could not locate any save_slot_N.dat")?;
        let (db, art) = load_or_extract_database(&game_dir, &cache_dir, "en", false)?;
        let save = SaveFile::load(&save_path)?;
        let recs = classify_receptions(&db, &save.snapshot, false);
        let next_stage = recs
            .iter()
            .find(|r| r.is_next)
            .or_else(|| recs.first())
            .and_then(|r| db.stages.get(&r.stage_id));
        let floor_rec = select_best_floor(&db, &save.snapshot, next_stage);
        let floor = floor_rec.floor;
        let opt = optimize_floor_squad(
            &db,
            &save.snapshot,
            floor,
            Playstyle::SmartAuto,
            next_stage,
            &[],
            false,
        );
        let backup_floors = pick_backup_floors(&db, &save.snapshot, floor, next_stage);
        let backup_squads = optimize_backup_floor_squads(
            &db,
            &save.snapshot,
            &opt.optimal_squad,
            &backup_floors,
            Playstyle::SmartAuto,
            next_stage,
            false,
        );
        let backup_label = if backup_squads.is_empty() {
            "None".to_string()
        } else {
            backup_squads
                .iter()
                .map(|b| b.sephirah.short_name())
                .collect::<Vec<_>>()
                .join("+")
        };
        let issues = validate_squad_inventory_for_chapter(
            &opt.optimal_squad.librarians,
            &db,
            &save.snapshot.total_owned_cards,
            save.snapshot.chapter,
        );
        let sim = simulate_squad_vs_stage(&db, &opt.optimal_squad, None, 100, true);
        let burn = plan_book_burns(&db, &save.snapshot, Some(&opt.optimal_squad), 1, false);
        let bridge_dir = ruina_bridge_client::locate_compiled_bridge_dir()
            .context("Could not locate compiled RuinaCompanionBridge.dll")?;

        let sample_art = db
            .combat_pages
            .get(&LorId::vanilla(101001))
            .map(|c| c.artwork.as_str())
            .unwrap_or("Rats4");
        let thumb_path = art.ensure_thumbnail(sample_art, 96)?;
        let thumbs_ok = thumb_path.exists() && std::fs::metadata(&thumb_path)?.len() > 200;

        let names: Vec<&str> = opt
            .optimal_squad
            .librarians
            .iter()
            .map(|l| l.name.as_str())
            .collect();
        let attr_passives: usize = opt
            .optimal_squad
            .librarians
            .iter()
            .map(|l| l.attributed_passive_ids.len())
            .sum();
        let ready_abnos = recs
            .iter()
            .filter(|r| r.kind == ReceptionKind::AvailableAbno)
            .count();

        println!(
            "SMOKE_OK: chapter={}, cards={}, key_pages={}, passives={}, stages={}, art={}, save_books={}, auto_floor={}, backup_floor={}, floor_reason={:?}, names={:?}, kps={:?}, attr_passives={}, ready_abnos={}, next_recs={}, diffs={}, legal={}, thumbs_ok={}, sim_win={:.1}%, burn_suggestions={}, bridge_found=true, bridge_dir={}, cache_dir={}",
            save.snapshot.chapter,
            db.combat_pages.len(),
            db.key_pages.len(),
            db.passives.len(),
            db.stages.len(),
            art.count(),
            save.snapshot.owned_books.len(),
            floor.short_name(),
            backup_label,
            floor_rec.reason,
            names,
            opt.optimal_squad
                .librarians
                .iter()
                .map(|l| db.book_name(&l.key_page_id))
                .collect::<Vec<_>>(),
            attr_passives,
            ready_abnos,
            recs.iter().filter(|r| r.is_next).count(),
            opt.diffs.len(),
            issues.is_empty(),
            thumbs_ok,
            sim.win_rate * 100.0,
            burn.suggestions.len(),
            bridge_dir.display(),
            cache_dir.display()
        );
        if let Some(story_stage) = recs
            .iter()
            .filter(|r| r.is_next)
            .filter_map(|r| db.stages.get(&r.stage_id))
            .find(|s| !s.is_creature)
        {
            let st_rec = select_best_floor(&db, &save.snapshot, Some(story_stage));
            let st_opt = optimize_floor_squad(
                &db,
                &save.snapshot,
                st_rec.floor,
                Playstyle::SmartAuto,
                Some(story_stage),
                &[],
                false,
            );
            let st_bfs = pick_backup_floors(&db, &save.snapshot, st_rec.floor, Some(story_stage));
            let st_bks = optimize_backup_floor_squads(
                &db,
                &save.snapshot,
                &st_opt.optimal_squad,
                &st_bfs,
                Playstyle::SmartAuto,
                Some(story_stage),
                false,
            );
            let p_rows: Vec<String> = st_opt
                .optimal_squad
                .librarians
                .iter()
                .map(|l| {
                    let c3 = l
                        .deck
                        .iter()
                        .filter(|c| db.combat_pages.get(c).is_some_and(|p| p.cost >= 3))
                        .count();
                    let draw = l
                        .deck
                        .iter()
                        .filter(|c| {
                            db.combat_pages.get(c).is_some_and(|p| {
                                p.script.to_ascii_lowercase().contains("draw")
                            })
                        })
                        .count();
                    format!("{}:{}(c3={},draw={})", l.name, db.book_name(&l.key_page_id), c3, draw)
                })
                .collect();
            let db_ref = &db;
            let b_rows: Vec<String> = st_bks
                .iter()
                .flat_map(|b| {
                    b.librarians
                        .iter()
                        .map(move |l| format!("{}:{}:{}", b.sephirah.short_name(), l.name, db_ref.book_name(&l.key_page_id)))
                })
                .collect();
            let b_names = if st_bks.is_empty() {
                "None".to_string()
            } else {
                st_bks
                    .iter()
                    .map(|b| b.sephirah.short_name())
                    .collect::<Vec<_>>()
                    .join("+")
            };
            println!(
                "SMOKE_STORY: stage={}, floor={}, backups={}, primary_squad={:?}, backup_squads={:?}",
                story_stage.name,
                st_rec.floor.short_name(),
                b_names,
                p_rows,
                b_rows
            );
        }
        for sid in [50005, 50001] {
            if let Some(stg) = db.stages.get(&LorId::vanilla(sid)) {
                let rec = select_best_floor(&db, &save.snapshot, Some(stg));
                let opt = optimize_floor_squad(
                    &db,
                    &save.snapshot,
                    rec.floor,
                    Playstyle::SmartAuto,
                    Some(stg),
                    &[],
                    false,
                );
                let rows: Vec<String> = opt
                    .optimal_squad
                    .librarians
                    .iter()
                    .map(|l| {
                        let passives: Vec<&str> = l
                            .attributed_passive_ids
                            .iter()
                            .filter_map(|p| db.passives.get(p).map(|pd| pd.name.as_str()))
                            .collect();
                        let deck: Vec<&str> = l.deck.iter().map(|c| db.card_name(c)).collect();
                        format!(
                            "{}:{} | passives={:?} | deck={:?}",
                            l.name,
                            db.book_name(&l.key_page_id),
                            passives,
                            deck
                        )
                    })
                    .collect();
                println!(
                    "SMOKE_CH6_{sid}: stage={}, floor={}, reason={}, squad={:?}",
                    stg.name,
                    rec.floor.short_name(),
                    rec.reason,
                    rows
                );
            }
        }
        if save.snapshot.opened_sephirah.contains(&Sephirah::Tiphereth)
            && let Some(qoh) = db.stages.get(&LorId::vanilla(205001))
        {
            let qoh_opt = optimize_floor_squad(
                &db,
                &save.snapshot,
                Sephirah::Tiphereth,
                Playstyle::SmartAuto,
                Some(qoh),
                &[],
                false,
            );
            let qoh_rows: Vec<String> = qoh_opt
                .optimal_squad
                .librarians
                .iter()
                .map(|l| {
                    let p_desc: Vec<String> = l
                        .attributed_passive_ids
                        .iter()
                        .map(|pid| {
                            db.passives
                                .get(pid)
                                .map(|p| format!("{}({})", p.name, p.cost))
                                .unwrap_or_else(|| pid.id.to_string())
                        })
                        .collect();
                    let p_cost: i32 = l
                        .attributed_passive_ids
                        .iter()
                        .filter_map(|pid| db.passives.get(pid))
                        .map(|p| p.cost)
                        .sum();
                    let cards: Vec<&str> = l.deck.iter().map(|cid| db.card_name(cid)).collect();
                    let qoh_cap = ruina_core::max_passive_attribution_cost(save.snapshot.chapter);
                    format!(
                        "{}:{} pass_cost={}/{} [{}] deck=[{}]",
                        l.name,
                        db.book_name(&l.key_page_id),
                        p_cost,
                        qoh_cap,
                        p_desc.join(", "),
                        cards.join(", ")
                    )
                })
                .collect();
            let qoh_sim = simulate_squad_vs_stage(&db, &qoh_opt.optimal_squad, Some(qoh), 100, true);
            let qoh_warn = assess_squad_readiness(
                &db,
                &save.snapshot,
                &qoh_opt.optimal_squad,
                qoh,
                &qoh_sim,
                &burn,
            );
            println!(
                "SMOKE_QOH: librarians={}, squad={:?}, gear_warn={:?}",
                qoh_opt.optimal_squad.librarians.len(),
                qoh_rows,
                qoh_warn
            );
        }
        return Ok(());
    }

    let initial_loaded = match (game_dir_opt.clone(), save_path_opt.clone()) {
        (Some(gd), Some(sp)) => {
            match (
                load_or_extract_database(&gd, &cache_dir, "en", false),
                SaveFile::load(&sp),
            ) {
                (Ok((db, art)), Ok(save)) => Ok((gd, sp, db, Arc::new(art), save)),
                (Err(e), _) | (_, Err(e)) => {
                    logging::log_line(&format!("Startup load error: {e:#}"));
                    Err(format!("{e:#}"))
                }
            }
        }
        (None, _) => Err("Could not auto-detect Library of Ruina folder. Set it in Setup below.".into()),
        (_, None) => Err("Could not auto-detect a Library of Ruina save file. Set it in Setup below.".into()),
    };

    let save_slots = discover_save_slots();
    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_inner_size([1180.0, 800.0])
            .with_min_inner_size([900.0, 560.0])
            .with_icon(Arc::new(load_app_icon()))
            .with_title("Ruina Companion"),
        ..Default::default()
    };

    eframe::run_native(
        "Ruina Companion",
        options,
        Box::new(move |cc| {
            Ok(Box::new(RuinaApp::new(
                cc,
                game_dir_opt,
                save_path_opt,
                save_slots,
                cache_dir,
                initial_loaded,
            )))
        }),
    )
    .map_err(|e| {
        logging::log_line(&format!("eframe fatal error: {e}"));
        anyhow::anyhow!("eframe error: {e}")
    })?;

    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use ruina_core::{CardRange, CilMechanics, CombatPage, KeyPage, Rarity, ResistSet};
    use ruina_save::OwnedBookInstance;
    use std::collections::HashMap;

    #[test]
    fn mask_snapshot_to_chapter_filters_higher_chapter_gear_and_caps_chapter() {
        let mk_kp = |id: i32, chapter: i32| KeyPage {
            id: LorId::vanilla(id),
            text_id: 0,
            name: format!("KP{id}"),
            book_icon: String::new(),
            character_skin: String::new(),
            rarity: Rarity::Common,
            chapter,
            episode: 0,
            range_type: "Near".into(),
            hp: 80,
            bp: 40,
            speed_min: 2,
            speed_max: 5,
            speed_dice: 1,
            passive_cost: 6,
            resists: ResistSet::default(),
            passives: vec![],
            only_cards: vec![],
            categories: vec![],
            is_enemy_only: false,
            can_equip: true,
            equip_limit: 5,
        };
        let mk_cp = |id: i32, chapter: i32| CombatPage {
            id: LorId::vanilla(id),
            name: format!("CP{id}"),
            artwork: String::new(),
            rarity: Rarity::Common,
            range: CardRange::Near,
            cost: 1,
            chapter,
            priority: 0,
            script: String::new(),
            script_desc: String::new(),
            options: vec![],
            dice: vec![],
            mechanics: CilMechanics::default(),
            is_collectible: true,
            is_ego_or_special: false,
        };
        let mut db = GameDatabase::default();
        let kp_ch4 = mk_kp(1004, 4);
        let kp_ch6 = mk_kp(1006, 6);
        db.key_pages.insert(kp_ch4.id.clone(), kp_ch4);
        db.key_pages.insert(kp_ch6.id.clone(), kp_ch6);

        let cp_ch4 = mk_cp(2004, 4);
        let cp_ch6 = mk_cp(2006, 6);
        db.combat_pages.insert(cp_ch4.id.clone(), cp_ch4);
        db.combat_pages.insert(cp_ch6.id.clone(), cp_ch6);

        let snap = SaveSnapshot {
            version: "1".into(),
            chapter: 6,
            opened_sephirah: vec![Sephirah::Keter],
            cleared_stages: HashMap::new(),
            unlocked_stages: vec![],
            unequipped_cards: HashMap::from([
                (LorId::vanilla(2004), 3),
                (LorId::vanilla(2006), 3),
            ]),
            total_owned_cards: HashMap::from([
                (LorId::vanilla(2004), 3),
                (LorId::vanilla(2006), 3),
            ]),
            owned_books: vec![
                OwnedBookInstance {
                    book_id: LorId::vanilla(1004),
                    instance_id: 1,
                    locked: false,
                    equipped_to_book_instance_id: -1,
                    donor_book_instance_ids: vec![],
                    deck: vec![],
                    passives: vec![],
                    is_black_silence: false,
                },
                OwnedBookInstance {
                    book_id: LorId::vanilla(1006),
                    instance_id: 2,
                    locked: false,
                    equipped_to_book_instance_id: -1,
                    donor_book_instance_ids: vec![],
                    deck: vec![],
                    passives: vec![],
                    is_black_silence: false,
                },
            ],
            unburned_drop_books: HashMap::new(),
            drop_boxes: HashMap::new(),
            floors: HashMap::new(),
            story_seen: vec![],
            blue_primary_active: false,
            locked_ensemble_floors: vec![],
        };

        let masked = mask_snapshot_to_chapter(&db, &snap, 4);
        assert_eq!(masked.chapter, 4);
        assert_eq!(masked.owned_books.len(), 1);
        assert_eq!(masked.owned_books[0].book_id, LorId::vanilla(1004));
        assert!(masked.total_owned_cards.contains_key(&LorId::vanilla(2004)));
        assert!(!masked.total_owned_cards.contains_key(&LorId::vanilla(2006)));
        assert!(masked.unequipped_cards.contains_key(&LorId::vanilla(2004)));
        assert!(!masked.unequipped_cards.contains_key(&LorId::vanilla(2006)));

        let elevated = set_snapshot_floor_level(&snap, 5);
        assert_eq!(elevated.floors.get(&Sephirah::Keter).unwrap().level, 5);
        let lowered = set_snapshot_floor_level(&elevated, 2);
        assert_eq!(lowered.floors.get(&Sephirah::Keter).unwrap().level, 2);

        let mut ch_snap = snap.clone();
        ch_snap.opened_sephirah = vec![
            Sephirah::Keter,
            Sephirah::Malkuth,
            Sephirah::Yesod,
            Sephirah::Hod,
            Sephirah::Netzach,
            Sephirah::Tiphereth,
            Sephirah::Gebura,
            Sephirah::Chesed,
            Sephirah::Binah,
            Sephirah::Hokma,
        ];
        ch_snap.floors.insert(
            Sephirah::Yesod,
            ruina_save::FloorSaveState {
                sephirah: Sephirah::Yesod,
                level: 6,
                progress: 0,
                mission_counts: HashMap::new(),
                units: vec![],
            },
        );
        let m1 = mask_snapshot_to_chapter(&db, &ch_snap, 1);
        assert_eq!(m1.opened_sephirah, vec![Sephirah::Keter, Sephirah::Malkuth]);
        assert_eq!(m1.floors.get(&Sephirah::Yesod).unwrap().level, 1);
        let m3 = mask_snapshot_to_chapter(&db, &ch_snap, 3);
        assert!(m3.opened_sephirah.contains(&Sephirah::Netzach));
        assert!(!m3.opened_sephirah.contains(&Sephirah::Tiphereth));
        assert_eq!(m3.floors.get(&Sephirah::Yesod).unwrap().level, 3);

        db.drop_books.insert(
            LorId::vanilla(3006),
            ruina_core::DropBookDef {
                id: LorId::vanilla(3006),
                name: "Ch6 Book".into(),
                chapter: 6,
                book_icon: String::new(),
                equip_prob: 1.0,
                equip_drops: vec![LorId::vanilla(1006)],
                card_drops: vec![LorId::vanilla(2006)],
            },
        );
        db.stages.insert(
            LorId::vanilla(50001),
            ruina_core::StageDef {
                id: LorId::vanilla(50001),
                name: "Ch6 Stage".into(),
                chapter: 6,
                floor_num: 1,
                is_creature: false,
                is_normal_invitation: false,
                map_info: String::new(),
                invitation_books: vec![],
                invitation_value: None,
                reward_books: vec![LorId::vanilla(3006)],
                waves: vec![],
                floor_only: vec![],
                except_floor: vec![],
                condition_stages: vec![],
            },
        );
        let granted = grant_snapshot_to_chapter(&db, &masked, 6, 99999);
        assert!(granted.owned_books.iter().any(|b| b.book_id == LorId::vanilla(1006)));
        assert!(granted.total_owned_cards.contains_key(&LorId::vanilla(2006)));
        // Same stage drops must never be granted.
        let excluded = grant_snapshot_to_chapter(&db, &masked, 6, 50001);
        assert!(!excluded.owned_books.iter().any(|b| b.book_id == LorId::vanilla(1006)));
        assert!(!excluded.total_owned_cards.contains_key(&LorId::vanilla(2006)));
    }
}
