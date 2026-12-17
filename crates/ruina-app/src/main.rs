#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod app;
mod logging;
mod theme;
mod thumbs;

use anyhow::{Context, Result};
use app::RuinaApp;
use ruina_core::{validate_squad_inventory_for_chapter, LorId, Playstyle, Sephirah};
use ruina_extract::{default_cache_dir, default_game_dir, load_or_extract_database};
use ruina_save::{default_save_path, discover_save_slots, SaveFile};
use ruina_sim::{
    assess_squad_readiness, classify_receptions, optimize_backup_floor_squads,
    optimize_floor_squad, pick_backup_floors, plan_book_burns, select_best_floor,
    simulate_squad_vs_stage, ReceptionKind,
};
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

fn main() -> Result<()> {
    logging::init_logging();

    let args: Vec<String> = std::env::args().collect();
    let smoke_check = args.iter().any(|a| a == "--smoke-check");
    if smoke_check {
        #[cfg(windows)]
        attach_parent_console_if_cli();
    }

    let game_dir_opt = default_game_dir();
    let save_path_opt = default_save_path();
    let cache_dir = default_cache_dir();

    if smoke_check {
        let game_dir = game_dir_opt.context("Could not locate Library of Ruina Steam install")?;
        let save_path = save_path_opt.context("Could not locate save_slot_1.dat")?;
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
                    format!(
                        "{}:{} pass_cost={}/6 [{}] deck=[{}]",
                        l.name,
                        db.book_name(&l.key_page_id),
                        p_cost,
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
            .with_min_inner_size([480.0, 520.0])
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
