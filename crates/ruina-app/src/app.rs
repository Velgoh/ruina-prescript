use crate::logging;
use crate::theme::{
    self, badge, rarity_color, AZURE, CARD_BG, CRIMSON, EMERALD, GOLD, MUTED_TEXT, PANEL_BG,
    PARCHMENT,
};
use crate::thumbs::ThumbCache;
use eframe::egui;
use ruina_bridge_client::{
    install_bridge, is_bridge_installed, uninstall_bridge, BridgeClient, LiveGameStatus,
};
use ruina_core::{
    ExportedSquad, FloorSquad, GameDatabase, LibrarianBuild, LorId, Playstyle, Sephirah, StageDef,
};
use ruina_extract::{
    is_valid_game_dir, load_or_extract_database, ArtIndex,
};
use ruina_save::{
    close_lor_gracefully, discover_save_slots, is_lor_running, launch_lor_via_steam,
    write_squads_to_save, SaveFile, SaveWatcher,
};
use ruina_sim::{
    analyze_gear_gap, analyze_stage_gimmicks, assess_squad_readiness, classify_receptions,
    compute_strengthen_targets, format_drop_sources, next_floor_abno_note,
    optimize_backup_floor_squads, optimize_floor_squad, pick_backup_floors, plan_book_burns,
    resolve_invite_chain_for_stage, select_best_floor, simulate_squad_vs_stage, BlockedGoalChain,
    BurnPlan, FloorRecommendation, GearGapReport, GearGapVerdict, HighlightedReception,
    OptimizationResult, ReceptionKind, SimReport, StrengthenTarget, StrengthenTier,
};
use std::collections::HashMap;
use std::fs;
use std::path::PathBuf;
use std::sync::{mpsc, Arc};
use std::thread;
use std::time::Duration;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Tab {
    BuildPlay,
    BookBurn,
    Receptions,
    Compendium,
    Settings,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum CompendiumKind {
    CombatPages,
    KeyPages,
    Passives,
    Abnormalities,
}

enum PollUpdate {
    Tick {
        lor_running: bool,
        new_save: Option<SaveFile>,
        bridge_connected: bool,
        bridge_status: Option<LiveGameStatus>,
    },
}

enum ApplyTaskMsg {
    Step(String),
    Done {
        msg: String,
        reloaded_save: Box<SaveFile>,
    },
    Failed(String),
}

struct LoadedState {
    game_dir: PathBuf,
    save_path: PathBuf,
    db: GameDatabase,
    thumbs: ThumbCache,
    save: SaveFile,
    receptions: Vec<HighlightedReception>,
    floor_rec: FloorRecommendation,
    opt_result: OptimizationResult,
    backup_squads: Vec<FloorSquad>,
    burn_plan: BurnPlan,
    strengthen_targets: Vec<StrengthenTarget>,
    gear_warning: Option<String>,
    gear_gap: Option<GearGapReport>,
    build_code_buf: String,
    bridge_installed: bool,
}

pub struct RuinaApp {
    cache_dir: PathBuf,
    game_dir_input: String,
    save_path_input: String,
    save_slots: Vec<PathBuf>,
    lang: String,

    loaded: Option<LoadedState>,
    setup_error: String,

    tab: Tab,
    active_floor: Sephirah,
    auto_floor: bool,
    playstyle: Playstyle,
    always_on_top: bool,
    compact_mode: bool,
    spoiler_show_all: bool,
    read_only_save: bool,
    pinned_units: [bool; 5],

    target_stage_id: Option<LorId>,
    other_fight_search: String,
    sim_cur: Option<SimReport>,
    sim_opt: Option<SimReport>,
    burn_reserve: usize,

    comp_kind: CompendiumKind,
    comp_search: String,

    status_msg: String,

    bridge_client: BridgeClient,
    bridge_connected: bool,
    bridge_status: Option<LiveGameStatus>,
    lor_running: bool,
    poll_rx: mpsc::Receiver<PollUpdate>,
    poll_watch_tx: mpsc::Sender<PathBuf>,

    apply_rx: Option<mpsc::Receiver<ApplyTaskMsg>>,
    apply_busy_label: Option<String>,
}

type InitialLoadResult = Result<(PathBuf, PathBuf, GameDatabase, Arc<ArtIndex>, SaveFile), String>;

impl RuinaApp {
    pub fn new(
        cc: &eframe::CreationContext<'_>,
        game_dir_opt: Option<PathBuf>,
        save_path_opt: Option<PathBuf>,
        save_slots: Vec<PathBuf>,
        cache_dir: PathBuf,
        initial: InitialLoadResult,
    ) -> Self {
        theme::apply_ruina_theme(&cc.egui_ctx);

        let game_dir_input = game_dir_opt
            .as_ref()
            .map(|p| p.to_string_lossy().into_owned())
            .unwrap_or_default();
        let save_path_input = save_path_opt
            .as_ref()
            .map(|p| p.to_string_lossy().into_owned())
            .unwrap_or_default();

        let (poll_tx, poll_rx) = mpsc::channel::<PollUpdate>();
        let (poll_watch_tx, poll_watch_rx) = mpsc::channel::<PathBuf>();
        let initial_watch = save_path_opt.clone();

        thread::spawn(move || {
            let mut watcher = initial_watch.map(SaveWatcher::new);
            let client = BridgeClient::default();
            loop {
                thread::sleep(Duration::from_millis(1200));
                while let Ok(new_path) = poll_watch_rx.try_recv() {
                    watcher = Some(SaveWatcher::new(new_path));
                }
                let running = is_lor_running();
                let new_save = watcher.as_mut().and_then(|w| {
                    if w.poll_changed() {
                        SaveFile::load(w.path()).ok()
                    } else {
                        None
                    }
                });
                let (connected, bstatus) = if running {
                    match client.fetch_status() {
                        Ok(st) => (true, Some(st)),
                        Err(_) => (client.ping(), None),
                    }
                } else {
                    (false, None)
                };
                if poll_tx
                    .send(PollUpdate::Tick {
                        lor_running: running,
                        new_save,
                        bridge_connected: connected,
                        bridge_status: bstatus,
                    })
                    .is_err()
                {
                    break;
                }
            }
        });

        let mut active_floor = Sephirah::Keter;
        let mut target_stage_id = None;
        let playstyle = Playstyle::SmartAuto;
        let burn_reserve = 1usize;
        let pinned_units = [false; 5];

        let (loaded, setup_error, tab) = match initial {
            Ok((game_dir, save_path, db, art, save)) => {
                let receptions = classify_receptions(&db, &save.snapshot, false);
                target_stage_id = receptions
                    .iter()
                    .find(|r| r.is_next)
                    .map(|r| r.stage_id.clone());
                let target_stage = target_stage_id.as_ref().and_then(|id| db.stages.get(id));
                let floor_rec = select_best_floor(&db, &save.snapshot, target_stage);
                active_floor = floor_rec.floor;
                let opt_result = optimize_floor_squad(
                    &db,
                    &save.snapshot,
                    active_floor,
                    playstyle,
                    target_stage,
                    &pinned_units,
                    false,
                );
                let backup_floors = pick_backup_floors(&db, &save.snapshot, active_floor, target_stage);
                let backup_squads = optimize_backup_floor_squads(
                    &db,
                    &save.snapshot,
                    &opt_result.optimal_squad,
                    &backup_floors,
                    playstyle,
                    target_stage,
                    false,
                );
                let burn_plan = plan_book_burns(
                    &db,
                    &save.snapshot,
                    Some(&opt_result.optimal_squad),
                    burn_reserve,
                    false,
                );
                let strengthen_targets = compute_strengthen_targets(&db, &save.snapshot);
                let gear_warning = target_stage.and_then(|stg| {
                    let active_squad = opt_result.optimal_squad.active_only();
                    let sim = simulate_squad_vs_stage(
                        &db,
                        &active_squad,
                        Some(stg),
                        100,
                        playstyle == Playstyle::SmartAuto,
                    );
                    assess_squad_readiness(
                        &db,
                        &save.snapshot,
                        &active_squad,
                        stg,
                        &sim,
                        &burn_plan,
                    )
                });
                let gear_gap = target_stage.map(|stg| {
                    analyze_gear_gap(
                        &db,
                        &save.snapshot,
                        &opt_result.optimal_squad,
                        active_floor,
                        playstyle,
                        stg,
                        &pinned_units,
                    )
                });
                let build_code_buf = ExportedSquad::from_squad(&opt_result.optimal_squad)
                    .encode()
                    .unwrap_or_default();
                let bridge_installed = is_bridge_installed(&game_dir);

                (
                    Some(LoadedState {
                        game_dir,
                        save_path,
                        db,
                        thumbs: ThumbCache::new(art),
                        save,
                        receptions,
                        floor_rec,
                        opt_result,
                        backup_squads,
                        burn_plan,
                        strengthen_targets,
                        gear_warning,
                        gear_gap,
                        build_code_buf,
                        bridge_installed,
                    }),
                    String::new(),
                    Tab::BuildPlay,
                )
            }
            Err(err) => (None, err, Tab::Settings),
        };

        Self {
            cache_dir,
            game_dir_input,
            save_path_input,
            save_slots,
            lang: "en".to_string(),
            loaded,
            setup_error,
            tab,
            active_floor,
            auto_floor: true,
            playstyle,
            always_on_top: false,
            compact_mode: false,
            spoiler_show_all: false,
            read_only_save: false,
            pinned_units,
            target_stage_id,
            other_fight_search: String::new(),
            sim_cur: None,
            sim_opt: None,
            burn_reserve,
            comp_kind: CompendiumKind::CombatPages,
            comp_search: String::new(),
            status_msg: "Ready".to_string(),
            bridge_client: BridgeClient::default(),
            bridge_connected: false,
            bridge_status: None,
            lor_running: is_lor_running(),
            poll_rx,
            poll_watch_tx,
            apply_rx: None,
            apply_busy_label: None,
        }
    }

    fn recompute_all(&mut self) {
        let Some(st) = self.loaded.as_mut() else {
            return;
        };
        st.receptions = classify_receptions(&st.db, &st.save.snapshot, self.spoiler_show_all);
        self.target_stage_id =
            resolve_target_stage(self.target_stage_id.as_ref(), &st.receptions, &st.db.stages);
        let target_stage = self
            .target_stage_id
            .as_ref()
            .and_then(|id| st.db.stages.get(id));
        st.floor_rec = select_best_floor(&st.db, &st.save.snapshot, target_stage);
        let prev_floor = self.active_floor;
        if st.floor_rec.locked_by_abno || self.auto_floor {
            self.active_floor = st.floor_rec.floor;
        }
        if self.active_floor != prev_floor {
            self.pinned_units = [false; 5];
        }
        st.opt_result = optimize_floor_squad(
            &st.db,
            &st.save.snapshot,
            self.active_floor,
            self.playstyle,
            target_stage,
            &self.pinned_units,
            self.spoiler_show_all,
        );
        let backup_floors = pick_backup_floors(&st.db, &st.save.snapshot, self.active_floor, target_stage);
        st.backup_squads = optimize_backup_floor_squads(
            &st.db,
            &st.save.snapshot,
            &st.opt_result.optimal_squad,
            &backup_floors,
            self.playstyle,
            target_stage,
            self.spoiler_show_all,
        );
        st.burn_plan = plan_book_burns(
            &st.db,
            &st.save.snapshot,
            Some(&st.opt_result.optimal_squad),
            self.burn_reserve,
            self.spoiler_show_all,
        );
        st.strengthen_targets = compute_strengthen_targets(&st.db, &st.save.snapshot);
        st.gear_warning = target_stage.and_then(|stg| {
            let active_squad = st.opt_result.optimal_squad.active_only();
            let sim = simulate_squad_vs_stage(
                &st.db,
                &active_squad,
                Some(stg),
                100,
                self.playstyle == Playstyle::SmartAuto,
            );
            assess_squad_readiness(
                &st.db,
                &st.save.snapshot,
                &active_squad,
                stg,
                &sim,
                &st.burn_plan,
            )
        });
        st.gear_gap = target_stage.map(|stg| {
            analyze_gear_gap(
                &st.db,
                &st.save.snapshot,
                &st.opt_result.optimal_squad,
                self.active_floor,
                self.playstyle,
                stg,
                &self.pinned_units,
            )
        });
        st.build_code_buf = ExportedSquad::from_squad(&st.opt_result.optimal_squad)
            .encode()
            .unwrap_or_default();
        self.sim_cur = None;
        self.sim_opt = None;
    }

    fn recompute_burn_plan(&mut self) {
        if let Some(st) = self.loaded.as_mut() {
            st.burn_plan = plan_book_burns(
                &st.db,
                &st.save.snapshot,
                Some(&st.opt_result.optimal_squad),
                self.burn_reserve,
                self.spoiler_show_all,
            );
            st.strengthen_targets = compute_strengthen_targets(&st.db, &st.save.snapshot);
        }
    }

    fn reload_from_inputs(&mut self, force_cache: bool) {
        let gd = PathBuf::from(self.game_dir_input.trim());
        let sp = PathBuf::from(self.save_path_input.trim());
        if !is_valid_game_dir(&gd) {
            self.setup_error = format!("Invalid Library of Ruina folder: {}", gd.display());
            self.status_msg = "Invalid game path".into();
            return;
        }
        if !sp.exists() {
            self.setup_error = format!("Save file not found: {}", sp.display());
            self.status_msg = "Invalid save path".into();
            return;
        }
        match (
            load_or_extract_database(&gd, &self.cache_dir, &self.lang, force_cache),
            SaveFile::load(&sp),
        ) {
            (Ok((db, art)), Ok(save)) => {
                let _ = self.poll_watch_tx.send(sp.clone());
                if !save.snapshot.opened_sephirah.contains(&self.active_floor)
                    && let Some(f) = save.snapshot.opened_sephirah.first().copied()
                {
                    self.active_floor = f;
                }
                let bridge_installed = is_bridge_installed(&gd);
                let floor_rec = select_best_floor(&db, &save.snapshot, None);
                let opt_result = optimize_floor_squad(
                    &db,
                    &save.snapshot,
                    self.active_floor,
                    self.playstyle,
                    None,
                    &self.pinned_units,
                    self.spoiler_show_all,
                );
                let burn_plan = plan_book_burns(
                    &db,
                    &save.snapshot,
                    Some(&opt_result.optimal_squad),
                    self.burn_reserve,
                    self.spoiler_show_all,
                );
                let strengthen_targets = compute_strengthen_targets(&db, &save.snapshot);
                let receptions = classify_receptions(&db, &save.snapshot, self.spoiler_show_all);
                let build_code_buf = ExportedSquad::from_squad(&opt_result.optimal_squad)
                    .encode()
                    .unwrap_or_default();
                self.loaded = Some(LoadedState {
                    game_dir: gd,
                    save_path: sp,
                    db,
                    thumbs: ThumbCache::new(Arc::new(art)),
                    save,
                    receptions,
                    floor_rec,
                    opt_result,
                    backup_squads: Vec::new(),
                    burn_plan,
                    strengthen_targets,
                    gear_warning: None,
                    gear_gap: None,
                    build_code_buf,
                    bridge_installed,
                });
                self.setup_error.clear();
                self.target_stage_id = None;
                self.auto_floor = true;
                self.recompute_all();
                self.tab = Tab::BuildPlay;
                self.status_msg = "Loaded game & save".into();
            }
            (Err(e), _) | (_, Err(e)) => {
                logging::log_line(&format!("Path reload error: {e:#}"));
                self.setup_error = format!("{e:#}");
                self.status_msg = "Load failed".into();
            }
        }
    }

    fn start_apply_and_launch(&mut self, launch_after: bool) {
        if self.apply_busy_label.is_some() {
            return;
        }
        let Some(st) = self.loaded.as_ref() else {
            return;
        };
        if self.read_only_save {
            self.status_msg = "Read-Only Save is enabled in Advanced".into();
            return;
        }

        let save_path = st.save_path.clone();
        let db = st.db.clone();
        let selected_floor = self.active_floor;
        let auto_floor = self.auto_floor;
        let playstyle = self.playstyle;
        let target_stage_id = self.target_stage_id.clone();
        let pinned_units = self.pinned_units;

        let (tx, rx) = mpsc::channel::<ApplyTaskMsg>();
        self.apply_rx = Some(rx);
        self.apply_busy_label = Some("Starting...".into());

        thread::spawn(move || {
            let run = || -> anyhow::Result<(String, SaveFile)> {
                if is_lor_running() {
                    let _ = tx.send(ApplyTaskMsg::Step("Closing Library of Ruina...".into()));
                    logging::log_line("Apply & Relaunch: closing LibraryOfRuina.exe");
                    let close_out = close_lor_gracefully(Duration::from_secs(6))?;
                    if close_out.was_running {
                        let how = if close_out.forced_kill {
                            "TerminateProcess fallback"
                        } else {
                            "WM_CLOSE clean exit"
                        };
                        logging::log_line(&format!(
                            "Apply & Relaunch: LibraryOfRuina.exe closed via {how} in {}ms",
                            close_out.elapsed_ms
                        ));
                    }
                }

                let _ = tx.send(ApplyTaskMsg::Step("Reloading latest save...".into()));
                let fresh_save = SaveFile::load(&save_path)?;
                let target_stage = target_stage_id.as_ref().and_then(|id| db.stages.get(id));
                let rec = select_best_floor(&db, &fresh_save.snapshot, target_stage);
                let eff_floor = if rec.locked_by_abno || auto_floor {
                    rec.floor
                } else {
                    selected_floor
                };
                let floor_mode = if rec.locked_by_abno {
                    "Abno-Locked"
                } else if auto_floor {
                    "Auto"
                } else {
                    "Manual"
                };

                let primary_squad = optimize_floor_squad(
                    &db,
                    &fresh_save.snapshot,
                    eff_floor,
                    playstyle,
                    target_stage,
                    &pinned_units,
                    false,
                )
                .optimal_squad;

                let mut squads = vec![primary_squad];
                let bfs = pick_backup_floors(&db, &fresh_save.snapshot, eff_floor, target_stage);
                let b_squads = optimize_backup_floor_squads(
                    &db,
                    &fresh_save.snapshot,
                    &squads[0],
                    &bfs,
                    playstyle,
                    target_stage,
                    false,
                );
                let b_names: Vec<&str> = b_squads.iter().map(|s| s.sephirah.short_name()).collect();
                let backup_tag = if b_names.is_empty() {
                    String::new()
                } else {
                    format!(" + {} backup", b_names.join(", "))
                };
                squads.extend(b_squads);

                let _ = tx.send(ApplyTaskMsg::Step("Backing up & writing decks...".into()));
                let outcome = write_squads_to_save(&fresh_save, &squads, false)?;
                let updated_save = SaveFile::load(&save_path)?;

                if launch_after {
                    let _ = tx.send(ApplyTaskMsg::Step("Launching Library of Ruina via Steam...".into()));
                    launch_lor_via_steam()?;
                }

                let bname = outcome
                    .backup_path
                    .file_name()
                    .unwrap_or_default()
                    .to_string_lossy()
                    .into_owned();
                let verb = if launch_after {
                    "Applied & launched LoR"
                } else {
                    "Applied build to save"
                };
                let fight_label = target_stage
                    .map(|s| format!("{} ({})", s.name, s.id))
                    .unwrap_or_else(|| "None".to_string());
                let kp_summary: Vec<String> = squads
                    .iter()
                    .map(|sq| {
                        let libs: Vec<String> = sq
                            .librarians
                            .iter()
                            .map(|l| format!("{}={}", l.name, db.book_name(&l.key_page_id)))
                            .collect();
                        format!("{}: [{}]", sq.sephirah.short_name(), libs.join(", "))
                    })
                    .collect();
                let summary = format!("{verb} ({}{backup_tag}, backup: {bname})", eff_floor.short_name());
                logging::log_line(&format!(
                    "{summary} | fight={fight_label} | mode={} | floor_mode={floor_mode} | squads={}",
                    playstyle.label(),
                    kp_summary.join(" ; ")
                ));
                Ok((summary, updated_save))
            };

            match run() {
                Ok((msg, reloaded_save)) => {
                    let _ = tx.send(ApplyTaskMsg::Done {
                        msg,
                        reloaded_save: Box::new(reloaded_save),
                    });
                }
                Err(e) => {
                    logging::log_line(&format!("Apply & Relaunch error: {e:#}"));
                    let _ = tx.send(ApplyTaskMsg::Failed(format!("{e:#}")));
                }
            }
        });
    }

    fn active_save_slot(&self) -> i32 {
        self.loaded
            .as_ref()
            .and_then(|st| st.save_path.file_stem())
            .and_then(|s| s.to_str())
            .and_then(|name| name.rsplit('_').next())
            .and_then(|num| num.parse::<i32>().ok())
            .map(|n| n.clamp(1, 3))
            .unwrap_or(1)
    }

    fn format_bridge_error(err: &anyhow::Error) -> String {
        let raw = format!("{err:#}");
        if raw.contains("not_loaded_into_library") {
            "Game is not loaded into the Library hub yet — enter your save file first.".into()
        } else if raw.contains("cannot_apply_during_active_battle") {
            "Cannot apply builds during an active battle — finish or forfeit the reception first.".into()
        } else if raw.contains("floor_not_found") {
            "Selected floor is not unlocked or unavailable in the current scene.".into()
        } else if raw.contains("inventory_not_ready") {
            "Game inventory is still loading — wait a second and try again.".into()
        } else if raw.contains("main_thread_timeout") {
            "Bridge timed out waiting for the game main thread (tab in or unpause and retry).".into()
        } else if raw.contains("unknown_id:") {
            format!("Bridge rejected an unknown/modded page ID ({raw}).")
        } else if raw.contains("refused") || raw.contains("not reachable") || raw.contains("timed out") {
            "Game bridge is not reachable — make sure Library of Ruina is running with the bridge installed.".into()
        } else if raw.contains("AddrInUse") || raw.contains("10048") {
            "Bridge port 47291 is already in use by another process.".into()
        } else {
            format!("Bridge apply failed: {raw}")
        }
    }

    fn apply_live_via_bridge(&mut self) {
        if self.read_only_save {
            self.status_msg = "Read-Only Save is enabled in Advanced".into();
            return;
        }
        let slot = self.active_save_slot();
        let Some(st) = self.loaded.as_ref() else {
            return;
        };
        let mut squads = vec![st.opt_result.optimal_squad.clone()];
        let backup_names: Vec<&str> = st
            .backup_squads
            .iter()
            .map(|b| b.sephirah.short_name())
            .collect();
        squads.extend(st.backup_squads.iter().cloned());
        let floor_name = st.opt_result.optimal_squad.sephirah.short_name();
        let save_path = st.save_path.clone();

        match self.bridge_client.apply_squads(&squads, true, slot) {
            Ok(n) => {
                let extra = if backup_names.is_empty() {
                    String::new()
                } else {
                    format!(" + {} backup", backup_names.join(", "))
                };
                let msg = format!("Applied live to {n} librarian(s) ({floor_name}{extra})");
                logging::log_line(&msg);
                self.status_msg = msg;
                if let Ok(reloaded) = SaveFile::load(&save_path)
                    && let Some(st_mut) = self.loaded.as_mut()
                {
                    st_mut.save = reloaded;
                    self.recompute_all();
                }
            }
            Err(e) => {
                let friendly = Self::format_bridge_error(&e);
                logging::log_line(&format!("Bridge apply failed: {e}"));
                self.status_msg = friendly;
            }
        }
    }

    fn poll_background(&mut self, ctx: &egui::Context) {
        if let Some(st) = self.loaded.as_mut() {
            st.thumbs.poll(ctx);
        }

        while let Ok(PollUpdate::Tick {
            lor_running,
            new_save,
            bridge_connected,
            bridge_status,
        }) = self.poll_rx.try_recv()
        {
            self.lor_running = lor_running;
            self.bridge_connected = bridge_connected;
            if let Some(ns) = new_save
                && self.apply_busy_label.is_none()
                && let Some(st) = self.loaded.as_mut()
            {
                st.save = ns;
                self.recompute_all();
                self.status_msg = "Save synced".into();
            }
            self.bridge_status = bridge_status;
        }

        if let Some(rx) = self.apply_rx.take() {
            let mut finished = false;
            loop {
                match rx.try_recv() {
                    Ok(ApplyTaskMsg::Step(s)) => {
                        self.apply_busy_label = Some(s.clone());
                        self.status_msg = s;
                    }
                    Ok(ApplyTaskMsg::Done { msg, reloaded_save }) => {
                        self.apply_busy_label = None;
                        self.status_msg = msg;
                        if let Some(st) = self.loaded.as_mut() {
                            st.save = *reloaded_save;
                            self.recompute_all();
                        }
                        finished = true;
                    }
                    Ok(ApplyTaskMsg::Failed(err)) => {
                        self.apply_busy_label = None;
                        self.status_msg = format!("Error: {err}");
                        finished = true;
                    }
                    Err(mpsc::TryRecvError::Empty) => break,
                    Err(mpsc::TryRecvError::Disconnected) => {
                        self.apply_busy_label = None;
                        self.status_msg = "Apply task interrupted".into();
                        finished = true;
                        break;
                    }
                }
            }
            if !finished {
                self.apply_rx = Some(rx);
            }
            ctx.request_repaint();
        }
    }
}

impl eframe::App for RuinaApp {
    fn update(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        self.poll_background(ctx);
        let repaint_ms = if self.loaded.as_ref().is_some_and(|st| st.thumbs.has_pending()) {
            50
        } else {
            600
        };
        ctx.request_repaint_after(Duration::from_millis(repaint_ms));

        egui::TopBottomPanel::top("top_bar").show(ctx, |ui| {
            ui.horizontal_wrapped(|ui| {
                ui.label(
                    egui::RichText::new("RUINA COMPANION")
                        .color(GOLD)
                        .strong()
                        .size(15.0),
                );
                ui.separator();

                if self.loaded.is_some() && !self.compact_mode {
                    ui.selectable_value(&mut self.tab, Tab::BuildPlay, "Build & Play");
                    let burn_label = match self
                        .loaded
                        .as_ref()
                        .map(|s| s.burn_plan.suggestions.len())
                        .unwrap_or(0)
                    {
                        0 => "Book Burn".to_string(),
                        n => format!("Book Burn ({n})"),
                    };
                    ui.selectable_value(&mut self.tab, Tab::BookBurn, burn_label);
                    ui.selectable_value(&mut self.tab, Tab::Receptions, "Receptions & Sim");
                    ui.selectable_value(&mut self.tab, Tab::Compendium, "Compendium");
                    ui.selectable_value(&mut self.tab, Tab::Settings, "Settings & Bridge");
                    ui.separator();
                }

                if ui.selectable_label(self.always_on_top, "Pin Top").clicked() {
                    self.always_on_top = !self.always_on_top;
                    self.compact_mode = self.always_on_top;
                    let level = if self.always_on_top {
                        egui::WindowLevel::AlwaysOnTop
                    } else {
                        egui::WindowLevel::Normal
                    };
                    ctx.send_viewport_cmd(egui::ViewportCommand::WindowLevel(level));
                    if self.compact_mode {
                        ctx.send_viewport_cmd(egui::ViewportCommand::InnerSize(egui::vec2(540.0, 680.0)));
                    }
                }

                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if self.bridge_connected {
                        if self
                            .bridge_status
                            .as_ref()
                            .is_some_and(|s| !s.is_bridge_version_compatible())
                        {
                            let got = self
                                .bridge_status
                                .as_ref()
                                .map(|s| s.bridge_version.as_str())
                                .filter(|v| !v.is_empty())
                                .unwrap_or("old");
                            badge(
                                ui,
                                &format!(
                                    "MOD OUTDATED ({got} != {})",
                                    ruina_bridge_client::EXPECTED_BRIDGE_VERSION
                                ),
                                GOLD,
                            );
                        } else {
                            badge(ui, "AUTO-MOD LIVE", EMERALD);
                        }
                    } else if self.lor_running {
                        badge(ui, "LOR RUNNING", GOLD);
                    } else if self.loaded.as_ref().is_some_and(|s| s.bridge_installed) {
                        badge(ui, "AUTO-MOD READY", EMERALD);
                    } else {
                        badge(ui, "AUTO-MOD OFF", MUTED_TEXT);
                    }
                    if let Some(st) = &self.loaded {
                        ui.label(
                            egui::RichText::new(format!("Ch.{}", st.save.snapshot.chapter))
                                .color(MUTED_TEXT)
                                .size(11.5),
                        );
                    }
                });
            });
            if !self.status_msg.is_empty() {
                let is_err = self.status_msg.starts_with("Error")
                    || self.status_msg.starts_with("Bridge apply failed")
                    || self.status_msg.starts_with("Invalid")
                    || self.status_msg.starts_with("Load failed")
                    || self.status_msg.starts_with("Install error")
                    || self.status_msg.starts_with("Uninstall error");
                let status_color = if is_err { CRIMSON } else { MUTED_TEXT };
                ui.add(
                    egui::Label::new(
                        egui::RichText::new(&self.status_msg)
                            .color(status_color)
                            .size(11.5),
                    )
                    .truncate(),
                )
                .on_hover_text(&self.status_msg);
            }
        });

        egui::CentralPanel::default().show(ctx, |ui| {
            if self.loaded.is_none() {
                self.render_setup_or_settings(ui);
                return;
            }
            if self.compact_mode {
                self.render_compact_view(ui);
                return;
            }
            match self.tab {
                Tab::BuildPlay => self.render_build_play_tab(ui),
                Tab::BookBurn => self.render_burn_tab(ui),
                Tab::Receptions => self.render_receptions_tab(ui),
                Tab::Compendium => self.render_compendium_tab(ui),
                Tab::Settings => self.render_setup_or_settings(ui),
            }
        });
    }
}

impl RuinaApp {
    fn render_primary_apply_button(&mut self, ui: &mut egui::Ui) {
        let busy = self.apply_busy_label.clone();
        let bridge_live_ready = self.bridge_connected
            && self
                .bridge_status
                .as_ref()
                .is_some_and(|s| s.game_ready && !s.in_battle);
        let bridge_in_battle = self.bridge_connected
            && self.bridge_status.as_ref().is_some_and(|s| s.in_battle);

        let label = if let Some(step) = &busy {
            step.clone()
        } else if bridge_in_battle {
            "In Battle — Finish Fight to Apply".to_string()
        } else if bridge_live_ready {
            "Apply Live (No Restart)".to_string()
        } else if self.lor_running {
            "Close Game, Apply & Relaunch".to_string()
        } else {
            "Apply & Launch Game".to_string()
        };

        let btn = egui::Button::new(
            egui::RichText::new(label)
                .size(14.5)
                .strong()
                .color(if busy.is_some() || bridge_in_battle {
                    MUTED_TEXT
                } else {
                    PARCHMENT
                }),
        )
        .fill(if busy.is_some() || bridge_in_battle {
            PANEL_BG
        } else {
            APPLY_BTN_BG
        })
        .stroke(egui::Stroke::new(1.5_f32, GOLD))
        .min_size(egui::vec2(240.0, 34.0));

        let enabled = busy.is_none() && !self.read_only_save && !bridge_in_battle;
        if ui
            .add_enabled(enabled, btn)
            .on_disabled_hover_text("Disabled during active battle, while busy, or when Read-Only Save is checked")
            .clicked()
        {
            if bridge_live_ready {
                self.apply_live_via_bridge();
            } else {
                self.start_apply_and_launch(true);
            }
        }
    }

    fn render_build_play_tab(&mut self, ui: &mut egui::Ui) {
        egui::ScrollArea::vertical().show(ui, |ui| {
            // STEP 1 — PICK THE FIGHT
            let mut next_chips: Vec<HighlightedReception> = Vec::new();
            let mut all_fights: Vec<HighlightedReception> = Vec::new();
            let mut abno_note: Option<String> = None;
            let mut selected_chain: Option<BlockedGoalChain> = None;
            let mut blocked_chains: Vec<BlockedGoalChain> = Vec::new();
            let mut strengthen_targets: Vec<StrengthenTarget> = Vec::new();

            if let Some(st) = self.loaded.as_ref() {
                next_chips = st
                    .receptions
                    .iter()
                    .filter(|r| r.is_next)
                    .cloned()
                    .collect();
                all_fights = st.receptions.clone();
                abno_note = next_floor_abno_note(&st.db, &st.save.snapshot, self.active_floor);
                selected_chain = self
                    .target_stage_id
                    .as_ref()
                    .and_then(|sid| resolve_invite_chain_for_stage(&st.db, &st.save.snapshot, sid));
                blocked_chains = st.burn_plan.blocked_chains.clone();
                strengthen_targets = st.strengthen_targets.clone();
            }

            let mut clicked_stage: Option<(LorId, Option<Sephirah>)> = None;

            egui::Frame::new()
                .fill(PANEL_BG)
                .stroke(egui::Stroke::new(1.0_f32, GOLD.gamma_multiply(0.35)))
                .corner_radius(4.0)
                .inner_margin(8.0)
                .show(ui, |ui| {
                    ui.horizontal(|ui| {
                        badge(ui, "STEP 1", GOLD);
                        ui.label(egui::RichText::new("Pick the Fight").strong().color(PARCHMENT));
                        if let Some(note) = &abno_note {
                            ui.label(egui::RichText::new(format!("·  {note}")).color(MUTED_TEXT).size(11.5));
                        }
                    });
                    ui.add_space(4.0);
                    ui.horizontal_wrapped(|ui| {
                        if next_chips.is_empty() {
                            ui.label(
                                egui::RichText::new("All currently unlocked story/abno fights are cleared — pick any fight below.")
                                    .color(MUTED_TEXT)
                                    .size(11.5),
                            );
                        } else {
                            for r in &next_chips {
                                let selected = self.target_stage_id.as_ref() == Some(&r.stage_id);
                                let accent = if r.kind == ReceptionKind::AvailableAbno {
                                    GOLD
                                } else {
                                    EMERALD
                                };
                                let text = format!("[{}] {}  ({})", r.kind.badge(), r.name, r.invitation_hint);
                                if ui
                                    .selectable_label(selected, egui::RichText::new(text).color(accent))
                                    .clicked()
                                {
                                    clicked_stage = Some((r.stage_id.clone(), r.sephirah));
                                }
                            }
                        }
                    });

                    if !all_fights.is_empty() {
                        ui.horizontal(|ui| {
                            ui.label(egui::RichText::new("All unlocked fights:").color(MUTED_TEXT).size(11.5));
                            let cur_label = self
                                .target_stage_id
                                .as_ref()
                                .and_then(|id| self.loaded.as_ref().and_then(|s| s.db.stages.get(id)))
                                .map(|s| s.name.clone())
                                .unwrap_or_else(|| "Select...".into());
                            egui::ComboBox::from_id_salt("other_fight_combo")
                                .selected_text(cur_label)
                                .width(280.0)
                                .show_ui(ui, |ui| {
                                    ui.text_edit_singleline(&mut self.other_fight_search);
                                    let q = self.other_fight_search.to_ascii_lowercase();
                                    for r in all_fights
                                        .iter()
                                        .filter(|r| q.is_empty() || r.name.to_ascii_lowercase().contains(&q))
                                    {
                                        if ui
                                            .selectable_label(
                                                self.target_stage_id.as_ref() == Some(&r.stage_id),
                                                format!("[{}] {}", r.kind.badge(), r.name),
                                            )
                                            .clicked()
                                        {
                                            clicked_stage = Some((r.stage_id.clone(), r.sephirah));
                                        }
                                    }
                                });
                        });
                    }

                    if let Some(ch) = &selected_chain {
                        ui.add_space(4.0);
                        egui::Frame::new()
                            .fill(CARD_BG)
                            .stroke(egui::Stroke::new(1.0_f32, GOLD.gamma_multiply(0.5)))
                            .corner_radius(4.0)
                            .inner_margin(6.0)
                            .show(ui, |ui| {
                                ui.horizontal_wrapped(|ui| {
                                    badge(ui, "MISSING BOOKS", GOLD);
                                    ui.label(
                                        egui::RichText::new(format!(
                                            "{} needs: {}",
                                            ch.goal_name,
                                            if ch.missing_books.is_empty() {
                                                "prerequisite steps".to_string()
                                            } else {
                                                ch.missing_books.join(", ")
                                            }
                                        ))
                                        .color(PARCHMENT)
                                        .size(11.5),
                                    );
                                    if let Some(step1) = ch.steps.first()
                                        && ui.small_button(format!("Jump to Step 1: {}", step1.stage_name)).clicked()
                                    {
                                        clicked_stage = Some((step1.stage_id.clone(), None));
                                    }
                                });
                                if !ch.steps.is_empty() {
                                    let ordered: Vec<String> = ch
                                        .steps
                                        .iter()
                                        .enumerate()
                                        .map(|(i, s)| {
                                            let via = if s.uses_books.is_empty() {
                                                String::new()
                                            } else {
                                                format!(" using {}", s.uses_books.join(" + "))
                                            };
                                            format!("{}. Clear {}{} (drops {})", i + 1, s.stage_name, via, s.drops_book_name)
                                        })
                                        .collect();
                                    ui.label(
                                        egui::RichText::new(format!("{} -> Unlock {}", ordered.join(" -> "), ch.goal_name))
                                            .color(MUTED_TEXT)
                                            .size(11.0),
                                    );
                                }
                                if let Some(n) = &ch.note {
                                    ui.label(egui::RichText::new(n).color(MUTED_TEXT).size(11.0));
                                }
                            });
                    }

                    if !blocked_chains.is_empty() {
                        ui.add_space(2.0);
                        egui::CollapsingHeader::new(
                            egui::RichText::new(format!("Blocked Abnos / Missing-Book Farm Chains ({})", blocked_chains.len()))
                                .color(GOLD)
                                .size(11.5),
                        )
                        .default_open(false)
                        .show(ui, |ui| {
                            for ch in &blocked_chains {
                                ui.horizontal_wrapped(|ui| {
                                    badge(ui, &ch.goal_badge, GOLD);
                                    let ordered: Vec<String> = ch
                                        .steps
                                        .iter()
                                        .enumerate()
                                        .map(|(i, s)| {
                                            let via = if s.uses_books.is_empty() {
                                                String::new()
                                            } else {
                                                format!(" using {}", s.uses_books.join(" + "))
                                            };
                                            format!("{}. {}{} -> {}", i + 1, s.stage_name, via, s.drops_book_name)
                                        })
                                        .collect();
                                    let summary = if ordered.is_empty() {
                                        ch.note.clone().unwrap_or_else(|| ch.missing_books.join(", "))
                                    } else {
                                        format!("{} -> {}", ordered.join(" -> "), ch.goal_name)
                                    };
                                    ui.label(egui::RichText::new(summary).color(PARCHMENT).size(11.0));
                                    if let Some(step1) = ch.steps.first()
                                        && ui.small_button("Pick Step 1").clicked()
                                    {
                                        clicked_stage = Some((step1.stage_id.clone(), None));
                                    }
                                });
                            }
                        });
                    }

                    if !strengthen_targets.is_empty() {
                        ui.add_space(2.0);
                        let upg_cnt = strengthen_targets
                            .iter()
                            .filter(|t| t.tier == StrengthenTier::PowerUpgrade)
                            .count();
                        let col_cnt = strengthen_targets.len().saturating_sub(upg_cnt);
                        egui::CollapsingHeader::new(
                            egui::RichText::new(format!(
                                "Strengthen — Farm Rewards & Collection ({upg_cnt} upgrades · {col_cnt} collection)"
                            ))
                            .color(EMERALD)
                            .size(11.5),
                        )
                        .default_open(next_chips.is_empty())
                        .show(ui, |ui| {
                            for tier in [StrengthenTier::PowerUpgrade, StrengthenTier::Collection] {
                                let tier_rows: Vec<&StrengthenTarget> =
                                    strengthen_targets.iter().filter(|t| t.tier == tier).collect();
                                if tier_rows.is_empty() {
                                    continue;
                                }
                                let (hdr, bdg, col) = match tier {
                                    StrengthenTier::PowerUpgrade => ("Tier 1 — Power Upgrades", "UPGRADE", EMERALD),
                                    StrengthenTier::Collection => ("Tier 2 — Complete Collection", "COLLECT", AZURE),
                                };
                                ui.label(egui::RichText::new(hdr).color(col).strong().size(11.5));
                                for t in tier_rows.into_iter().take(12) {
                                    ui.horizontal_wrapped(|ui| {
                                        badge(ui, bdg, col);
                                        let selected = self.target_stage_id.as_ref() == Some(&t.stage_id);
                                        let btn_lbl = format!(
                                            "{} ({}/{} collected)",
                                            t.stage_name, t.collected_rewards, t.total_rewards
                                        );
                                        if ui
                                            .selectable_label(selected, egui::RichText::new(btn_lbl).color(PARCHMENT))
                                            .clicked()
                                        {
                                            clicked_stage = Some((t.stage_id.clone(), None));
                                        }
                                        if !t.has_invite_now {
                                            badge(ui, "NEED INVITE", GOLD);
                                        }
                                        let mut preview: Vec<String> = Vec::new();
                                        preview.extend(t.missing_key_pages.iter().take(2).cloned());
                                        let rem_slots = 3usize.saturating_sub(preview.len());
                                        preview.extend(t.missing_combat_pages.iter().take(rem_slots).cloned());
                                        let total_missing = t.missing_key_pages.len() + t.missing_combat_pages.len();
                                        let extra = total_missing.saturating_sub(preview.len());
                                        let mut missing_txt = format!("Missing: {}", preview.join(", "));
                                        if extra > 0 {
                                            missing_txt.push_str(&format!(" (+{extra} more)"));
                                        }
                                        ui.label(egui::RichText::new(missing_txt).color(MUTED_TEXT).size(11.0));
                                    });
                                }
                            }
                        });
                    }
                });

            if let Some((sid, seph_opt)) = clicked_stage {
                self.target_stage_id = Some(sid);
                if let Some(seph) = seph_opt
                    && seph != self.active_floor
                {
                    self.active_floor = seph;
                    self.pinned_units = [false; 5];
                }
                self.recompute_all();
            }

            ui.add_space(5.0);

            // STEP 2 — PLAYSTYLE & FLOOR
            let mut floor_changed = false;
            let mut style_changed = false;
            let opened_floors: Vec<Sephirah> = self
                .loaded
                .as_ref()
                .map(|st| {
                    Sephirah::ALL
                        .iter()
                        .copied()
                        .filter(|s| self.spoiler_show_all || st.save.snapshot.opened_sephirah.contains(s))
                        .collect()
                })
                .unwrap_or_else(|| vec![Sephirah::Keter]);
            let floor_guide_rows: Vec<(Sephirah, i32, usize, &'static str)> = self
                .loaded
                .as_ref()
                .map(|st| {
                    opened_floors
                        .iter()
                        .copied()
                        .map(|s| {
                            let lvl = st.save.snapshot.floors.get(&s).map(|f| f.level).unwrap_or(1);
                            let libs = st.save.snapshot.unlocked_librarians(s).max(1);
                            (s, lvl, libs, s.plain_english_guide())
                        })
                        .collect()
                })
                .unwrap_or_default();
            let (floor_reason, mission_note, locked_by_abno, rec_floor) = self
                .loaded
                .as_ref()
                .map(|st| {
                    (
                        st.floor_rec.reason.clone(),
                        st.floor_rec.mission_note.clone(),
                        st.floor_rec.locked_by_abno,
                        st.floor_rec.floor,
                    )
                })
                .unwrap_or_else(|| (String::new(), None, false, Sephirah::Keter));
            let synergy_note = self
                .loaded
                .as_ref()
                .map(|st| st.opt_result.floor_synergy_note.clone())
                .unwrap_or_default();

            egui::Frame::new()
                .fill(PANEL_BG)
                .stroke(egui::Stroke::new(1.0_f32, GOLD.gamma_multiply(0.35)))
                .corner_radius(4.0)
                .inner_margin(8.0)
                .show(ui, |ui| {
                    ui.horizontal_wrapped(|ui| {
                        badge(ui, "STEP 2", GOLD);
                        ui.label(egui::RichText::new("Playstyle:").strong().color(PARCHMENT));
                        for m in [Playstyle::SmartAuto, Playstyle::Manual] {
                            if ui.selectable_label(self.playstyle == m, m.label()).clicked() {
                                self.playstyle = m;
                                style_changed = true;
                            }
                        }
                        ui.separator();
                        ui.label(egui::RichText::new("Floor:").strong().color(PARCHMENT));
                        if ui
                            .add_enabled(
                                !locked_by_abno,
                                egui::Button::new("Auto").selected(self.auto_floor || locked_by_abno),
                            )
                            .on_hover_text("Automatically choose the strongest floor whenever you pick a fight")
                            .clicked()
                        {
                            self.auto_floor = !self.auto_floor;
                            if self.auto_floor {
                                self.active_floor = rec_floor;
                                self.pinned_units = [false; 5];
                                floor_changed = true;
                            }
                        }
                        ui.add_enabled_ui(!locked_by_abno, |ui| {
                            egui::ComboBox::from_id_salt("step2_floor")
                                .selected_text(self.active_floor.short_name())
                                .width(105.0)
                                .show_ui(ui, |ui| {
                                    for f in opened_floors {
                                        if ui.selectable_value(&mut self.active_floor, f, f.short_name()).changed() {
                                            self.auto_floor = false;
                                            self.pinned_units = [false; 5];
                                            floor_changed = true;
                                        }
                                    }
                                });
                        });
                        let reason_line = if self.auto_floor || locked_by_abno {
                            floor_reason.as_str()
                        } else {
                            "Manual floor override — click Auto to pick best floor"
                        };
                        ui.label(egui::RichText::new(reason_line).color(EMERALD).size(11.5));
                    });

                    ui.horizontal_wrapped(|ui| {
                        ui.label(
                            egui::RichText::new(self.active_floor.prep_circle_cue())
                                .color(GOLD)
                                .size(11.5),
                        );
                        ui.label(egui::RichText::new("·").color(MUTED_TEXT));
                        ui.label(egui::RichText::new(&synergy_note).color(MUTED_TEXT).size(11.5));
                    });
                    if let Some(tip) = &mission_note {
                        ui.label(egui::RichText::new(tip).color(GOLD).size(11.5));
                    }

                    egui::CollapsingHeader::new(
                        egui::RichText::new("Floor Guide (all unlocked floors at a glance)").color(MUTED_TEXT).size(11.5),
                    )
                    .default_open(false)
                    .show(ui, |ui| {
                        for (s, lvl, libs, role) in floor_guide_rows {
                            ui.horizontal_wrapped(|ui| {
                                badge(ui, s.short_name(), GOLD);
                                ui.label(
                                    egui::RichText::new(format!("Lv{lvl} ({libs} librarian(s)) — {role}"))
                                        .color(PARCHMENT)
                                        .size(11.5),
                                );
                            });
                        }
                    });
                });

            if floor_changed || style_changed {
                self.recompute_all();
            }

            ui.add_space(5.0);

            // FIGHT WARNING BANNER + PRIMARY 1-CLICK ACTION
            if let Some(st) = self.loaded.as_ref()
                && let Some(stg) = self.target_stage_id.as_ref().and_then(|id| st.db.stages.get(id))
            {
                let callouts = analyze_stage_gimmicks(&st.db, stg);
                if !callouts.is_empty() {
                    egui::Frame::new()
                        .fill(PANEL_BG)
                        .stroke(egui::Stroke::new(1.0_f32, CRIMSON.gamma_multiply(0.75)))
                        .corner_radius(4.0)
                        .inner_margin(6.0)
                        .show(ui, |ui| {
                            for c in callouts {
                                ui.horizontal_wrapped(|ui| {
                                    badge(ui, c.severity, if c.severity == "TRAP" { CRIMSON } else { GOLD });
                                    ui.label(egui::RichText::new(c.text).color(PARCHMENT).size(12.0));
                                });
                            }
                        });
                    ui.add_space(4.0);
                }
                if let Some(gear_warn) = &st.gear_warning {
                    egui::Frame::new()
                        .fill(PANEL_BG)
                        .stroke(egui::Stroke::new(1.0_f32, GOLD.gamma_multiply(0.85)))
                        .corner_radius(4.0)
                        .inner_margin(6.0)
                        .show(ui, |ui| {
                            ui.horizontal_wrapped(|ui| {
                                badge(ui, "GEAR CHECK", GOLD);
                                ui.label(egui::RichText::new(gear_warn).color(PARCHMENT).size(12.0));
                            });
                        });
                    ui.add_space(4.0);
                }
            }

            // STEP 3 — YOUR SQUAD & 1-CLICK APPLY
            ui.horizontal(|ui| {
                badge(ui, "STEP 3", GOLD);
                ui.label(egui::RichText::new("Recommended Squad").strong().color(PARCHMENT));
                ui.add_space(8.0);
                self.render_primary_apply_button(ui);
            });
            if let Some(gap) = self.loaded.as_ref().and_then(|st| st.gear_gap.as_ref()) {
                let bdg_col = match gap.verdict {
                    GearGapVerdict::Ready => EMERALD,
                    GearGapVerdict::UpgradesAvailable => GOLD,
                    GearGapVerdict::GearGapFarmRecommended => CRIMSON,
                };
                let missing_cnt = gap.missing_key_pages.len()
                    + gap.missing_passives.len()
                    + gap.missing_combat_pages.len();
                ui.add_space(3.0);
                ui.horizontal_wrapped(|ui| {
                    badge(ui, "GEAR GAP", bdg_col);
                    badge(ui, gap.verdict.badge(), bdg_col);
                    ui.label(
                        egui::RichText::new(format!(
                            "Score {:.1} vs {:.1} ({missing_cnt} farmable upgrades — full drop list below)",
                            gap.owned_score, gap.ideal_farmable_score
                        ))
                        .color(MUTED_TEXT)
                        .size(11.5),
                    );
                });
            }
            ui.add_space(5.0);

            let libs = self
                .loaded
                .as_ref()
                .map(|st| st.opt_result.optimal_squad.librarians.clone())
                .unwrap_or_default();
            ui.columns(libs.len().clamp(1, 3), |cols| {
                for (i, lib) in libs.iter().enumerate() {
                    self.render_librarian_card(&mut cols[i % cols.len()], lib);
                }
            });

            if let Some(gap) = self.loaded.as_ref().and_then(|st| st.gear_gap.as_ref()) {
                ui.add_space(6.0);
                self.render_gear_gap_panel(ui, gap);
            }

            let backup_displays = self
                .loaded
                .as_ref()
                .map(|st| {
                    st.backup_squads
                        .iter()
                        .map(|bs| {
                            let rows = bs
                                .librarians
                                .iter()
                                .map(|l| {
                                    (
                                        l.name.clone(),
                                        st.db.book_name(&l.key_page_id).to_string(),
                                        l.deck.len(),
                                        l.is_reserve,
                                        l.is_locked,
                                    )
                                })
                                .collect::<Vec<_>>();
                            (bs.sephirah, rows)
                        })
                        .collect::<Vec<_>>()
                })
                .unwrap_or_default();
            for (b_floor, rows) in backup_displays {
                ui.add_space(4.0);
                egui::Frame::new()
                    .fill(PANEL_BG)
                    .stroke(egui::Stroke::new(1.0_f32, AZURE.gamma_multiply(0.5)))
                    .corner_radius(4.0)
                    .inner_margin(6.0)
                    .show(ui, |ui| {
                        ui.horizontal_wrapped(|ui| {
                            badge(ui, "BACKUP FLOOR (LEFTOVER GEAR)", AZURE);
                            ui.label(
                                egui::RichText::new(format!(
                                    "{} — equipped strictly with spare gear not used by {} / higher-priority floors",
                                    b_floor.short_name(),
                                    self.active_floor.short_name()
                                ))
                                .color(MUTED_TEXT)
                                .size(11.5),
                            );
                        });
                        for (name, kp, deck_len, is_res, is_locked) in rows {
                            let tag = if is_locked {
                                " [Locked]"
                            } else if is_res {
                                " [Reserve]"
                            } else {
                                ""
                            };
                            ui.label(
                                egui::RichText::new(format!("• {name}{tag} — {kp} ({deck_len} cards)"))
                                    .color(PARCHMENT)
                                    .size(11.5),
                            );
                        }
                    });
            }

            ui.add_space(6.0);

            // COLLAPSIBLE ADVANCED / DETAILS DRAWER
            egui::CollapsingHeader::new(
                egui::RichText::new("Advanced / Details (Diff, Pin, Apply Only, Bridge, Build Code)").color(MUTED_TEXT),
            )
            .default_open(false)
            .show(ui, |ui| {
                self.render_advanced_drawer(ui);
            });
        });
    }

    fn render_gear_gap_panel(&self, ui: &mut egui::Ui, gap: &GearGapReport) {
        let (bdg_col, stroke_col) = match gap.verdict {
            GearGapVerdict::Ready => (EMERALD, EMERALD.gamma_multiply(0.5)),
            GearGapVerdict::UpgradesAvailable => (GOLD, GOLD.gamma_multiply(0.6)),
            GearGapVerdict::GearGapFarmRecommended => (CRIMSON, CRIMSON.gamma_multiply(0.75)),
        };
        let total_missing = gap.missing_key_pages.len()
            + gap.missing_passives.len()
            + gap.missing_combat_pages.len();

        egui::Frame::new()
            .fill(PANEL_BG)
            .stroke(egui::Stroke::new(1.0_f32, stroke_col))
            .corner_radius(4.0)
            .inner_margin(8.0)
            .show(ui, |ui| {
                ui.horizontal_wrapped(|ui| {
                    badge(ui, "GEAR GAP", bdg_col);
                    badge(ui, gap.verdict.badge(), bdg_col);
                    ui.label(
                        egui::RichText::new(format!(
                            "{} · {} ({} deployable)",
                            gap.stage_name,
                            gap.floor.short_name(),
                            gap.deployable_librarians
                        ))
                        .strong()
                        .color(PARCHMENT)
                        .size(12.0),
                    );
                    ui.label(
                        egui::RichText::new(format!(
                            "Owned {:.0} vs Ideal {:.0} ({:.1}% gap)",
                            gap.owned_score, gap.ideal_farmable_score, gap.gap_pct
                        ))
                        .color(MUTED_TEXT)
                        .size(11.5),
                    );
                });
                ui.label(egui::RichText::new(&gap.verdict_summary).color(PARCHMENT).size(11.5));

                if total_missing == 0
                    && gap.future_locked_notes.is_empty()
                    && gap.coherence_issues.is_empty()
                {
                    return;
                }

                ui.add_space(4.0);
                egui::ScrollArea::vertical()
                    .id_salt("gear_gap_scroll")
                    .max_height(260.0)
                    .show(ui, |ui| {
                        if !gap.coherence_issues.is_empty() {
                            ui.label(
                                egui::RichText::new(format!(
                                    "Deck Coherence Issues ({})",
                                    gap.coherence_issues.len()
                                ))
                                .strong()
                                .color(CRIMSON)
                                .size(11.5),
                            );
                            for issue in &gap.coherence_issues {
                                ui.label(
                                    egui::RichText::new(format!("• {issue}"))
                                        .color(PARCHMENT)
                                        .size(11.0),
                                );
                            }
                            ui.add_space(3.0);
                        }
                        if !gap.missing_key_pages.is_empty() {
                            ui.label(
                                egui::RichText::new(format!(
                                    "Missing Key Pages ({})",
                                    gap.missing_key_pages.len()
                                ))
                                .strong()
                                .color(GOLD)
                                .size(11.5),
                            );
                            for kp in &gap.missing_key_pages {
                                ui.label(
                                    egui::RichText::new(format!(
                                        "• {} (have {}/{}, Ch.{}) — Farm: {}",
                                        kp.name,
                                        kp.have,
                                        kp.need,
                                        kp.chapter,
                                        format_drop_sources(&kp.sources)
                                    ))
                                    .color(PARCHMENT)
                                    .size(11.0),
                                );
                            }
                            ui.add_space(3.0);
                        }

                        if !gap.missing_passives.is_empty() {
                            ui.label(
                                egui::RichText::new(format!(
                                    "Missing Passives ({})",
                                    gap.missing_passives.len()
                                ))
                                .strong()
                                .color(AZURE)
                                .size(11.5),
                            );
                            for p in &gap.missing_passives {
                                ui.label(
                                    egui::RichText::new(format!(
                                        "• {} (cost {}) via {} — Farm: {}",
                                        p.passive_name,
                                        p.cost,
                                        p.source_kp_name,
                                        format_drop_sources(&p.sources)
                                    ))
                                    .color(PARCHMENT)
                                    .size(11.0),
                                );
                            }
                            ui.add_space(3.0);
                        }

                        if !gap.missing_combat_pages.is_empty() {
                            ui.label(
                                egui::RichText::new(format!(
                                    "Missing Combat Pages ({})",
                                    gap.missing_combat_pages.len()
                                ))
                                .strong()
                                .color(EMERALD)
                                .size(11.5),
                            );
                            for cp in &gap.missing_combat_pages {
                                ui.label(
                                    egui::RichText::new(format!(
                                        "• {} (have {}/{}, need {} more, Ch.{}) — Farm: {}",
                                        cp.name,
                                        cp.have,
                                        cp.need,
                                        cp.missing,
                                        cp.chapter,
                                        format_drop_sources(&cp.sources)
                                    ))
                                    .color(PARCHMENT)
                                    .size(11.0),
                                );
                            }
                            ui.add_space(3.0);
                        }

                        if !gap.future_locked_notes.is_empty() {
                            ui.label(
                                egui::RichText::new(format!(
                                    "Later / Endgame-Locked Upgrades (not farmable yet): {}",
                                    gap.future_locked_notes.join(" · ")
                                ))
                                .color(MUTED_TEXT)
                                .size(10.5),
                            );
                        }
                    });
            });
    }

    fn render_advanced_drawer(&mut self, ui: &mut egui::Ui) {
        ui.horizontal_wrapped(|ui| {
            let can_apply_only = self.apply_busy_label.is_none() && !self.read_only_save;
            if ui
                .add_enabled(can_apply_only, egui::Button::new("Apply Only (No Launch)"))
                .clicked()
            {
                self.start_apply_and_launch(false);
            }
            if self.lor_running
                && ui
                    .add_enabled(can_apply_only, egui::Button::new("Close Game, Apply & Relaunch"))
                    .clicked()
            {
                self.start_apply_and_launch(true);
            }
            let can_live = self.bridge_connected
                && !self.read_only_save
                && self.bridge_status.as_ref().is_some_and(|s| s.game_ready && !s.in_battle);
            if ui
                .add_enabled(can_live, egui::Button::new("Apply Live (Bridge)"))
                .clicked()
            {
                self.apply_live_via_bridge();
            }
            ui.checkbox(&mut self.read_only_save, "Read-Only Save");
            if ui
                .selectable_label(
                    self.spoiler_show_all,
                    if self.spoiler_show_all { "Showing All Chapters" } else { "Show Spoilers / All" },
                )
                .clicked()
            {
                self.spoiler_show_all = !self.spoiler_show_all;
                self.recompute_all();
            }
        });

        ui.add_space(4.0);
        // Per-librarian Pin toggles
        let libs = self
            .loaded
            .as_ref()
            .map(|st| st.opt_result.optimal_squad.librarians.clone())
            .unwrap_or_default();
        let mut pin_changed = false;
        ui.horizontal_wrapped(|ui| {
            ui.label(egui::RichText::new("Pin Librarians:").color(MUTED_TEXT));
            for lib in &libs {
                if lib.unit_index < self.pinned_units.len() {
                    let mut p = self.pinned_units[lib.unit_index];
                    if ui.checkbox(&mut p, &lib.name).changed() {
                        self.pinned_units[lib.unit_index] = p;
                        pin_changed = true;
                    }
                }
            }
        });
        if pin_changed {
            self.recompute_all();
        }

        ui.add_space(4.0);
        // Diffs vs current
        if let Some(st) = self.loaded.as_ref() {
            egui::Frame::new().fill(PANEL_BG).corner_radius(4.0).inner_margin(6.0).show(ui, |ui| {
                ui.label(
                    egui::RichText::new(format!(
                        "Current vs Optimal Diff ({} changes)",
                        st.opt_result.diffs.len()
                    ))
                    .color(GOLD)
                    .strong(),
                );
                if st.opt_result.diffs.is_empty() {
                    ui.label(egui::RichText::new("Equipped squad already matches optimal plan.").color(EMERALD));
                } else {
                    for d in &st.opt_result.diffs {
                        ui.horizontal_wrapped(|ui| {
                            badge(ui, d.category, if d.category == "Key Page" { GOLD } else { AZURE });
                            ui.label(egui::RichText::new(&d.librarian).strong());
                            ui.label(&d.summary);
                            ui.label(egui::RichText::new(format!("— {}", d.reason)).color(MUTED_TEXT));
                        });
                    }
                }
            });
        }

        ui.add_space(4.0);
        // Build code import/export
        if let Some(st) = self.loaded.as_mut() {
            let mut imported_squad: Option<(Sephirah, Vec<LibrarianBuild>)> = None;
            ui.horizontal(|ui| {
                ui.label("Build Code:");
                ui.add(egui::TextEdit::singleline(&mut st.build_code_buf).desired_width(380.0));
                if ui.button("Copy").clicked() {
                    ui.ctx().copy_text(st.build_code_buf.clone());
                    self.status_msg = "Build code copied".into();
                }
                if ui.button("Import").clicked() {
                    match ExportedSquad::decode(&st.build_code_buf) {
                        Ok(exp) => {
                            let mut imported = Vec::new();
                            for (idx, el) in exp.librarians.into_iter().enumerate() {
                                let inst = st
                                    .save
                                    .snapshot
                                    .owned_books
                                    .iter()
                                    .find(|b| b.book_id == el.key_page)
                                    .map(|b| b.instance_id)
                                    .unwrap_or(-1);
                                imported.push(LibrarianBuild {
                                    unit_index: idx,
                                    name: el.name,
                                    pinned: false,
                                    is_reserve: false,
                is_locked: false,
                                    key_page_id: el.key_page,
                                    key_page_instance_id: inst,
                                    attributed_donor_instances: vec![],
                                    attributed_passive_ids: el.passives,
                                    attributed_passive_sources: vec![],
                                    deck: el.deck,
                                    extra_decks: vec![],
                                });
                            }
                            imported_squad = Some((exp.sephirah, imported));
                            self.status_msg = "Imported build code".into();
                        }
                        Err(e) => self.status_msg = format!("Invalid code: {e}"),
                    }
                }
            });
            if let Some((seph, libs)) = imported_squad {
                self.active_floor = seph;
                st.opt_result.optimal_squad = FloorSquad {
                    sephirah: seph,
                    librarians: libs,
                };
            }
        }
    }

    fn render_compact_view(&mut self, ui: &mut egui::Ui) {
        egui::ScrollArea::vertical().show(ui, |ui| {
            self.render_primary_apply_button(ui);
            ui.add_space(4.0);
            let libs = self
                .loaded
                .as_ref()
                .map(|st| st.opt_result.optimal_squad.librarians.clone())
                .unwrap_or_default();
            for lib in &libs {
                self.render_librarian_compact(ui, lib);
            }
        });
    }

    fn render_librarian_card(&mut self, ui: &mut egui::Ui, lib: &LibrarianBuild) {
        let Some(st) = self.loaded.as_mut() else {
            return;
        };
        let kp = st.db.key_pages.get(&lib.key_page_id).cloned();
        let kp_name = kp.as_ref().map(|k| k.name.as_str()).unwrap_or("Basic Page");
        let kp_art_key = kp
            .as_ref()
            .map(|k| {
                if st.thumbs.has_art(&k.book_icon) {
                    k.book_icon.as_str()
                } else {
                    k.character_skin.as_str()
                }
            })
            .unwrap_or("");
        let rar_col = kp
            .as_ref()
            .map(|k| rarity_color(k.rarity))
            .unwrap_or(MUTED_TEXT);

        egui::Frame::new()
            .fill(CARD_BG)
            .stroke(egui::Stroke::new(1.0_f32, rar_col.gamma_multiply(0.6)))
            .corner_radius(4.0)
            .inner_margin(8.0)
            .show(ui, |ui| {
                ui.horizontal(|ui| {
                    if let Some(tex) = st.thumbs.get_or_request(kp_art_key) {
                        ui.image((tex.id(), egui::vec2(34.0, 34.0)));
                    }
                    ui.vertical(|ui| {
                        ui.horizontal(|ui| {
                            ui.label(egui::RichText::new(&lib.name).strong().color(PARCHMENT));
                            if lib.is_locked {
                                badge(ui, "LOCKED", CRIMSON);
                            } else if lib.is_reserve {
                                badge(ui, "RESERVE", AZURE);
                            }
                            if lib.pinned {
                                badge(ui, "PINNED", GOLD);
                            }
                        });
                        ui.label(egui::RichText::new(kp_name).color(rar_col).size(12.0));
                    });
                });

                if let Some(k) = &kp {
                    ui.label(
                        egui::RichText::new(format!(
                            "HP {} | BP {} | Spd {}-{} ({}d)",
                            k.hp, k.bp, k.speed_min, k.speed_max, k.speed_dice
                        ))
                        .size(11.0)
                        .color(MUTED_TEXT),
                    );
                }

                if !lib.attributed_passive_ids.is_empty() {
                    let pnames: Vec<String> = lib
                        .attributed_passive_ids
                        .iter()
                        .filter_map(|id| st.db.passives.get(id).map(|p| p.name.clone()))
                        .collect();
                    if !pnames.is_empty() {
                        ui.label(
                            egui::RichText::new(format!("Attributed: {}", pnames.join(", ")))
                                .size(11.0)
                                .color(GOLD),
                        );
                    }
                }

                ui.separator();
                let mut counts: HashMap<&LorId, usize> = HashMap::new();
                let mut order: Vec<&LorId> = Vec::new();
                for c in &lib.deck {
                    let e = counts.entry(c).or_insert(0);
                    if *e == 0 {
                        order.push(c);
                    }
                    *e += 1;
                }
                for cid in order {
                    let cnt = counts[cid];
                    let card = st.db.combat_pages.get(cid);
                    let cname = card.map(|c| c.name.as_str()).unwrap_or("Page");
                    let cost = card.map(|c| c.cost).unwrap_or(0);
                    let art = card.map(|c| c.artwork.as_str()).unwrap_or("");
                    let col = card.map(|c| rarity_color(c.rarity)).unwrap_or(PARCHMENT);

                    ui.horizontal(|ui| {
                        if let Some(tex) = st.thumbs.get_or_request(art) {
                            ui.image((tex.id(), egui::vec2(24.0, 24.0)));
                        }
                        badge(ui, &format!("{cost}"), GOLD);
                        ui.label(
                            egui::RichText::new(format!("{cnt}x {cname}"))
                                .color(col)
                                .size(12.0),
                        );
                    });
                }
            });
        ui.add_space(4.0);
    }

    fn render_librarian_compact(&mut self, ui: &mut egui::Ui, lib: &LibrarianBuild) {
        let Some(st) = self.loaded.as_ref() else {
            return;
        };
        let kp_name = st.db.book_name(&lib.key_page_id);
        egui::Frame::new()
            .fill(CARD_BG)
            .corner_radius(4.0)
            .inner_margin(6.0)
            .show(ui, |ui| {
                ui.horizontal(|ui| {
                    ui.label(egui::RichText::new(&lib.name).strong());
                    if lib.is_locked {
                        badge(ui, "LOCKED", CRIMSON);
                    } else if lib.is_reserve {
                        badge(ui, "RESERVE", AZURE);
                    }
                    ui.label(egui::RichText::new(kp_name).color(GOLD));
                });
                let mut counts: HashMap<&LorId, usize> = HashMap::new();
                let mut order: Vec<&LorId> = Vec::new();
                for c in &lib.deck {
                    let e = counts.entry(c).or_insert(0);
                    if *e == 0 {
                        order.push(c);
                    }
                    *e += 1;
                }
                let summary: Vec<String> = order
                    .into_iter()
                    .map(|id| format!("{}x {}", counts[id], st.db.card_name(id)))
                    .collect();
                ui.label(egui::RichText::new(summary.join(" · ")).size(11.5));
            });
    }

    fn render_burn_tab(&mut self, ui: &mut egui::Ui) {
        ui.horizontal(|ui| {
            ui.label("Keep Safety Reserve per Book (story, Abno & floor mission recipes):");
            if ui
                .add(egui::DragValue::new(&mut self.burn_reserve).range(1..=10))
                .changed()
            {
                self.recompute_burn_plan();
            }
            ui.label(
                egui::RichText::new("(Books needed directly or transitively for remaining story, Abnos, or floor missions are kept)")
                    .color(MUTED_TEXT)
                    .size(11.5),
            );
        });
        ui.separator();

        let mut jump_to_stage: Option<LorId> = None;
        {
            let Some(st) = self.loaded.as_ref() else {
                return;
            };

            egui::ScrollArea::vertical().show(ui, |ui| {
                ui.label(egui::RichText::new("Safe to Burn Now").color(EMERALD).strong());
                if st.burn_plan.suggestions.is_empty() {
                    ui.label(
                        egui::RichText::new("None yet — all your current unburned books are held for upcoming story, Abno, or floor missions.")
                            .color(MUTED_TEXT),
                    );
                } else {
                    egui::Grid::new("burn_grid").striped(true).show(ui, |ui| {
                        ui.label("Book");
                        ui.label("Owned");
                        ui.label("Burn Now");
                        ui.label("Reason / Possible Drops");
                        ui.end_row();
                        for s in &st.burn_plan.suggestions {
                            ui.label(&s.book_name);
                            ui.label(format!("{}", s.owned_copies));
                            ui.label(egui::RichText::new(format!("{}", s.burnable_copies)).color(EMERALD));
                            let detail = if s.missing_targets.is_empty() {
                                s.note.clone()
                            } else {
                                format!("{} — Drops: {}", s.note, s.missing_targets.join(", "))
                            };
                            ui.label(detail);
                            ui.end_row();
                        }
                    });
                }

                ui.add_space(10.0);
                ui.label(egui::RichText::new("KEEP — Needed for Story, Abnos & Floor Missions").color(GOLD).strong());
                if st.burn_plan.reserved_invitations.is_empty() {
                    ui.label(egui::RichText::new("No unburned books currently reserved.").color(MUTED_TEXT));
                } else {
                    for r in &st.burn_plan.reserved_invitations {
                        if r.needed_by_stages.len() == 1 && r.needed_by_stages[0] == "safety reserve" {
                            ui.label(format!(
                                "• KEEP 1 (safety reserve) — {} (owned: {})",
                                r.book_name, r.owned_copies
                            ));
                        } else {
                            ui.label(format!(
                                "• KEEP {} (needed for: {}) — {} (owned: {})",
                                r.kept_copies,
                                r.needed_by_stages.join(", "),
                                r.book_name,
                                r.owned_copies
                            ));
                        }
                    }
                }

                ui.add_space(10.0);
                ui.label(egui::RichText::new("Re-Farm Missing Books (Ordered Steps)").color(GOLD).strong());
                if st.burn_plan.blocked_chains.is_empty() {
                    ui.label(egui::RichText::new("No blocked story or floor Abnormality fights are missing books.").color(MUTED_TEXT));
                } else {
                    for ch in &st.burn_plan.blocked_chains {
                        ui.horizontal_wrapped(|ui| {
                            badge(ui, &ch.goal_badge, GOLD);
                            let ordered: Vec<String> = ch
                                .steps
                                .iter()
                                .enumerate()
                                .map(|(i, s)| {
                                    let via = if s.uses_books.is_empty() {
                                        String::new()
                                    } else {
                                        format!(" using {}", s.uses_books.join(" + "))
                                    };
                                    format!("{}. Clear {}{} (drops {})", i + 1, s.stage_name, via, s.drops_book_name)
                                })
                                .collect();
                            let line = if ordered.is_empty() {
                                format!("{} — {}", ch.goal_name, ch.note.clone().unwrap_or_else(|| ch.missing_books.join(", ")))
                            } else {
                                format!("{} -> Unlock {}", ordered.join(" -> "), ch.goal_name)
                            };
                            ui.label(line);
                            if let Some(step1) = ch.steps.first()
                                && ui.small_button(format!("Pick Step 1: {}", step1.stage_name)).clicked()
                            {
                                jump_to_stage = Some(step1.stage_id.clone());
                            }
                        });
                    }
                }

                ui.add_space(10.0);
                ui.label(egui::RichText::new("Recommended Receptions to Farm").color(GOLD).strong());
                if st.burn_plan.farm_targets.is_empty() {
                    ui.label(egui::RichText::new("No missing Key Pages need farming at your current chapter.").color(MUTED_TEXT));
                } else {
                    for f in &st.burn_plan.farm_targets {
                        ui.horizontal_wrapped(|ui| {
                            if f.is_general_invitation {
                                badge(ui, "General Reception — manual 1–3 book invite", AZURE);
                            } else {
                                badge(ui, "Story", GOLD);
                            }
                            ui.label(format!("{} — {}", f.stage_name, f.reason));
                        });
                    }
                }
            });
        }
        if let Some(sid) = jump_to_stage {
            self.target_stage_id = Some(sid);
            self.tab = Tab::BuildPlay;
            self.recompute_all();
        }
    }

    fn render_receptions_tab(&mut self, ui: &mut egui::Ui) {
        let Some(st) = self.loaded.as_ref() else {
            return;
        };
        let recs = st.receptions.clone();
        let mut clicked_rec: Option<(LorId, Option<Sephirah>)> = None;
        let mut run_sim = false;

        ui.columns(2, |cols| {
            cols[0].label(egui::RichText::new("Receptions").color(GOLD).strong());
            egui::ScrollArea::vertical()
                .id_salt("rec_list")
                .show(&mut cols[0], |ui| {
                    for r in &recs {
                        let sel = self.target_stage_id.as_ref() == Some(&r.stage_id);
                        let col = match r.kind {
                            ReceptionKind::AvailableAbno => GOLD,
                            ReceptionKind::NextStory => EMERALD,
                            ReceptionKind::ClearedStory => MUTED_TEXT,
                            ReceptionKind::GeneralInvitation => AZURE,
                            ReceptionKind::LockedFuture => CRIMSON,
                        };
                        if ui
                            .selectable_label(
                                sel,
                                egui::RichText::new(format!("[{}] {} — {}", r.kind.badge(), r.name, r.invitation_hint))
                                    .color(col),
                            )
                            .clicked()
                        {
                            clicked_rec = Some((r.stage_id.clone(), r.sephirah));
                        }
                    }
                });

            cols[1].vertical(|ui| {
                let stage_opt = self
                    .target_stage_id
                    .as_ref()
                    .and_then(|id| st.db.stages.get(id))
                    .cloned();
                if let Some(stg) = &stage_opt {
                    ui.label(egui::RichText::new(&stg.name).color(GOLD).size(15.0).strong());
                    for c in analyze_stage_gimmicks(&st.db, stg) {
                        ui.horizontal_wrapped(|ui| {
                            badge(ui, c.severity, if c.severity == "TRAP" { CRIMSON } else { GOLD });
                            ui.label(&c.text);
                        });
                    }
                    ui.separator();
                    if let Some(w) = stg.waves.first() {
                        ui.label(egui::RichText::new("Wave 1 Enemies:").strong());
                        for uid in &w.units {
                            if let Some(eu) = st.db.enemy_units.get(uid) {
                                let kp = st
                                    .db
                                    .enemy_key_pages
                                    .get(&eu.book_id)
                                    .or_else(|| st.db.key_pages.get(&eu.book_id));
                                let stats = kp
                                    .map(|k| {
                                        format!(
                                            "HP {} BP {} | S:{} P:{} B:{}",
                                            k.hp,
                                            k.bp,
                                            k.resists.slash_hp.label(),
                                            k.resists.pierce_hp.label(),
                                            k.resists.blunt_hp.label()
                                        )
                                    })
                                    .unwrap_or_default();
                                ui.label(format!("• {} — {}", eu.name, stats));
                            }
                        }
                    }
                } else {
                    ui.label("Select a reception to inspect & simulate.");
                }

                ui.separator();
                if ui.button("Run 10-Turn Clash & Economy Sim (500 runs)").clicked() {
                    run_sim = true;
                }

                if let (Some(c), Some(o)) = (&self.sim_cur, &self.sim_opt) {
                    let is_gimmick = self
                        .loaded
                        .as_ref()
                        .and_then(|st| self.target_stage_id.as_ref().and_then(|id| st.db.stages.get(id)))
                        .is_some_and(|s| s.is_creature);
                    let win_label = if is_gimmick {
                        "Win Rate (dice-only)"
                    } else {
                        "Win Rate"
                    };
                    egui::Grid::new("sim_cmp").striped(true).show(ui, |ui| {
                        ui.label("Metric");
                        ui.label("Current");
                        ui.label(egui::RichText::new("Optimal").color(GOLD));
                        ui.end_row();
                        for (lbl, cv, ov) in [
                            (win_label, format!("{:.1}%", c.win_rate * 100.0), format!("{:.1}%", o.win_rate * 100.0)),
                            ("Clash Win", format!("{:.1}%", c.avg_clash_win_rate * 100.0), format!("{:.1}%", o.avg_clash_win_rate * 100.0)),
                            ("Avg Turns", format!("{:.1}", c.avg_turns_to_win), format!("{:.1}", o.avg_turns_to_win)),
                            ("HP Left", format!("{:.1}%", c.avg_hp_remaining_pct), format!("{:.1}%", o.avg_hp_remaining_pct)),
                            ("End Light", format!("{:.2}", c.avg_light_end), format!("{:.2}", o.avg_light_end)),
                            ("Brick Rate", format!("{:.1}%", c.brick_turn_rate * 100.0), format!("{:.1}%", o.brick_turn_rate * 100.0)),
                        ] {
                            ui.label(lbl);
                            ui.label(cv);
                            ui.label(egui::RichText::new(ov).color(EMERALD));
                            ui.end_row();
                        }
                    });
                    if is_gimmick {
                        ui.label(
                            egui::RichText::new(
                                "Note: Boss passives/gimmicks (e.g., Hysteria, Arcana Slave, transforms) are not simulated by the dice Monte Carlo.",
                            )
                            .color(MUTED_TEXT)
                            .size(11.0),
                        );
                    }
                }
            });
        });

        if run_sim && let Some(st) = self.loaded.as_ref() {
            let stg_ref = self.target_stage_id.as_ref().and_then(|id| st.db.stages.get(id));
            let auto = self.playstyle == Playstyle::SmartAuto;
            self.sim_cur = Some(simulate_squad_vs_stage(&st.db, &st.opt_result.current_squad, stg_ref, 500, auto));
            self.sim_opt = Some(simulate_squad_vs_stage(&st.db, &st.opt_result.optimal_squad, stg_ref, 500, auto));
        }
        if let Some((sid, seph_opt)) = clicked_rec {
            self.target_stage_id = Some(sid);
            if let Some(seph) = seph_opt
                && seph != self.active_floor
            {
                self.active_floor = seph;
                self.pinned_units = [false; 5];
            }
            self.recompute_all();
        }
    }

    fn render_compendium_tab(&mut self, ui: &mut egui::Ui) {
        ui.horizontal(|ui| {
            ui.selectable_value(&mut self.comp_kind, CompendiumKind::CombatPages, "Combat Pages");
            ui.selectable_value(&mut self.comp_kind, CompendiumKind::KeyPages, "Key Pages");
            ui.selectable_value(&mut self.comp_kind, CompendiumKind::Passives, "Passives");
            ui.selectable_value(&mut self.comp_kind, CompendiumKind::Abnormalities, "Abnormalities");
            ui.separator();
            ui.label("Filter:");
            ui.text_edit_singleline(&mut self.comp_search);
        });
        ui.separator();

        let Some(st) = self.loaded.as_mut() else {
            return;
        };
        let q = self.comp_search.to_ascii_lowercase();
        let max_ch = if self.spoiler_show_all { 99 } else { st.save.snapshot.chapter };

        egui::ScrollArea::vertical().show(ui, |ui| match self.comp_kind {
            CompendiumKind::CombatPages => {
                let mut cards: Vec<_> = st
                    .db
                    .combat_pages
                    .values()
                    .filter(|c| c.is_collectible && c.chapter <= max_ch)
                    .filter(|c| {
                        q.is_empty()
                            || c.name.to_ascii_lowercase().contains(&q)
                            || c.script_desc.to_ascii_lowercase().contains(&q)
                    })
                    .cloned()
                    .collect();
                cards.sort_by_key(|c| (c.chapter, c.cost, c.id.id));
                for c in cards.into_iter().take(120) {
                    let owned = st.save.snapshot.total_owned_cards.get(&c.id).copied().unwrap_or(0);
                    let m = c.effective_mechanics();
                    let mut tags = Vec::new();
                    if m.light_gain > 0.0 { tags.push(format!("+{:.0} Light", m.light_gain)); }
                    if m.draw_cards > 0.0 { tags.push(format!("+{:.0} Draw", m.draw_cards)); }
                    if m.singleton_check { tags.push("Singleton".into()); }
                    if m.smoke_gain > 0.0 { tags.push("Smoke".into()); }
                    if m.charge_gain > 0.0 { tags.push("Charge".into()); }
                    if m.bleed_inflict > 0.0 { tags.push("Bleed".into()); }
                    if m.burn_inflict > 0.0 { tags.push("Burn".into()); }
                    let dice_str: Vec<String> = c
                        .dice
                        .iter()
                        .map(|d| format!("{}-{} {}", d.min, d.max, d.detail.label()))
                        .collect();
                    ui.horizontal(|ui| {
                        if let Some(tex) = st.thumbs.get_or_request(&c.artwork) {
                            ui.image((tex.id(), egui::vec2(26.0, 26.0)));
                        }
                        badge(ui, &format!("{}", c.cost), GOLD);
                        ui.label(egui::RichText::new(&c.name).color(rarity_color(c.rarity)).strong());
                        ui.label(format!("[{}]", dice_str.join(" | ")));
                        if !tags.is_empty() {
                            ui.label(egui::RichText::new(tags.join(", ")).color(EMERALD).size(11.0));
                        }
                        ui.label(egui::RichText::new(format!("Owned: {owned}")).color(MUTED_TEXT).size(11.0));
                    });
                }
            }
            CompendiumKind::KeyPages => {
                let mut books: Vec<_> = st
                    .db
                    .key_pages
                    .values()
                    .filter(|b| b.can_equip && b.chapter <= max_ch)
                    .filter(|b| q.is_empty() || b.name.to_ascii_lowercase().contains(&q))
                    .cloned()
                    .collect();
                books.sort_by_key(|b| (b.chapter, b.id.id));
                for b in books.into_iter().take(120) {
                    ui.horizontal(|ui| {
                        let art_key = if st.thumbs.has_art(&b.book_icon) {
                            &b.book_icon
                        } else {
                            &b.character_skin
                        };
                        if let Some(tex) = st.thumbs.get_or_request(art_key) {
                            ui.image((tex.id(), egui::vec2(26.0, 26.0)));
                        }
                        ui.label(egui::RichText::new(&b.name).color(rarity_color(b.rarity)).strong());
                        ui.label(format!(
                            "HP {} BP {} | Spd {}-{} ({}d)",
                            b.hp, b.bp, b.speed_min, b.speed_max, b.speed_dice
                        ));
                    });
                }
            }
            CompendiumKind::Passives => {
                let mut ps: Vec<_> = st
                    .db
                    .passives
                    .values()
                    .filter(|p| !p.is_enemy_only)
                    .filter(|p| {
                        q.is_empty()
                            || p.name.to_ascii_lowercase().contains(&q)
                            || p.desc.to_ascii_lowercase().contains(&q)
                    })
                    .collect();
                ps.sort_by_key(|p| (p.cost, p.id.id));
                for p in ps.into_iter().take(120) {
                    ui.horizontal_wrapped(|ui| {
                        badge(ui, &format!("Cost {}", p.cost), GOLD);
                        ui.label(egui::RichText::new(&p.name).strong());
                        ui.label(egui::RichText::new(&p.desc).color(MUTED_TEXT));
                    });
                }
            }
            CompendiumKind::Abnormalities => {
                for a in &st.db.abno_cards {
                    if !self.spoiler_show_all && !st.save.snapshot.opened_sephirah.contains(&a.sephirah) {
                        continue;
                    }
                    if !q.is_empty()
                        && !a.name.to_ascii_lowercase().contains(&q)
                        && !a.abnormality.to_ascii_lowercase().contains(&q)
                    {
                        continue;
                    }
                    ui.horizontal_wrapped(|ui| {
                        badge(ui, a.sephirah.short_name(), GOLD);
                        ui.label(egui::RichText::new(format!("{} — {}", a.abnormality, a.name)).strong());
                        ui.label(egui::RichText::new(&a.desc).color(MUTED_TEXT));
                    });
                }
            }
        });
    }

    fn render_setup_or_settings(&mut self, ui: &mut egui::Ui) {
        egui::ScrollArea::vertical().show(ui, |ui| {
            if !self.setup_error.is_empty() {
                egui::Frame::new()
                    .fill(PANEL_BG)
                    .stroke(egui::Stroke::new(1.0_f32, CRIMSON))
                    .corner_radius(4.0)
                    .inner_margin(8.0)
                    .show(ui, |ui| {
                        ui.label(egui::RichText::new(&self.setup_error).color(CRIMSON).strong());
                    });
                ui.add_space(6.0);
            }

            ui.label(egui::RichText::new("Game & Save Locations").color(GOLD).strong());
            egui::Grid::new("paths_grid").show(ui, |ui| {
                ui.label("Library of Ruina Folder:");
                ui.add(egui::TextEdit::singleline(&mut self.game_dir_input).desired_width(480.0));
                ui.end_row();

                ui.label("Save File:");
                ui.add(egui::TextEdit::singleline(&mut self.save_path_input).desired_width(480.0));
                if !self.save_slots.is_empty() {
                    let slots = self.save_slots.clone();
                    egui::ComboBox::from_id_salt("slot_pick")
                        .selected_text("Slots")
                        .show_ui(ui, |ui| {
                            for p in slots {
                                let label = p.file_name().unwrap_or_default().to_string_lossy().into_owned();
                                if ui.selectable_label(self.save_path_input == p.to_string_lossy(), label).clicked() {
                                    self.save_path_input = p.to_string_lossy().into_owned();
                                }
                            }
                        });
                }
                ui.end_row();

                ui.label("Language:");
                egui::ComboBox::from_id_salt("lang_sel")
                    .selected_text(self.lang.to_uppercase())
                    .width(70.0)
                    .show_ui(ui, |ui| {
                        for l in ["en", "kr", "jp", "cn", "trcn"] {
                            ui.selectable_value(&mut self.lang, l.to_string(), l.to_uppercase());
                        }
                    });
                ui.end_row();
            });

            ui.horizontal(|ui| {
                if ui.button("Load / Apply Paths").clicked() {
                    self.save_slots = discover_save_slots();
                    self.reload_from_inputs(false);
                }
                if ui.button("Rebuild Asset Cache").clicked() {
                    self.reload_from_inputs(true);
                }
            });

            ui.separator();
            ui.label(egui::RichText::new("Smart Auto-Battle Mod (Doorstop — Achievements Intact)").color(GOLD).strong());
            if let Some(st) = self.loaded.as_mut() {
                ui.horizontal_wrapped(|ui| {
                    if st.bridge_installed {
                        badge(ui, "INSTALLED", EMERALD);
                    } else {
                        badge(ui, "NOT INSTALLED", MUTED_TEXT);
                    }
                    let install_label = if st.bridge_installed {
                        "Update Auto-Battle Mod"
                    } else {
                        "1-Click Install Auto-Battle Mod"
                    };
                    if ui.button(install_label).clicked() {
                        match install_bridge(&st.game_dir) {
                            Ok(p) => {
                                st.bridge_installed = true;
                                logging::log_line(&format!("Installed Doorstop Smart Auto-Battle mod to {}", p.display()));
                                self.status_msg = format!("Installed Auto-Battle mod to {}", p.display());
                            }
                            Err(e) => self.status_msg = format!("Install error: {e}"),
                        }
                    }
                    if st.bridge_installed && ui.button("Uninstall Auto-Battle Mod").clicked() {
                        match uninstall_bridge(&st.game_dir) {
                            Ok(()) => {
                                st.bridge_installed = false;
                                logging::log_line("Uninstalled Doorstop Smart Auto-Battle mod");
                                self.status_msg = "Auto-Battle mod uninstalled".into();
                            }
                            Err(e) => self.status_msg = format!("Uninstall error: {e}"),
                        }
                    }
                    ui.label(
                        egui::RichText::new("Loads automatically on vanilla Steam launch (achievements intact). Press F6 in battle to toggle Smart Auto-Battle, F7 to smart-slot once.")
                            .color(MUTED_TEXT),
                    );
                });
            }

            if let Some(bs) = &self.bridge_status {
                ui.add_space(4.0);
                if bs.in_battle {
                    ui.label(format!("Active Battle: {} (Wave {}, Round {})", bs.stage_name, bs.wave, bs.round));
                    for u in &bs.units {
                        let col = if u.is_ally { EMERALD } else { CRIMSON };
                        ui.horizontal(|ui| {
                            badge(ui, if u.is_ally { "ALLY" } else { "FOE" }, col);
                            ui.label(&u.name);
                            ui.label(format!("HP {}/{} | BP {}/{} | Light {}/{}", u.hp, u.max_hp, u.bp, u.max_bp, u.light, u.max_light));
                        });
                    }
                }
            }

            if let Some(st) = self.loaded.as_ref() {
                ui.separator();
                ui.label(egui::RichText::new("Recent Save Backups").color(GOLD).strong());
                if let Some(bdir) = st.save_path.parent().map(|p| p.join("ruina_companion_backups"))
                    && let Ok(rd) = fs::read_dir(bdir)
                {
                    let mut entries: Vec<String> = rd
                        .flatten()
                        .map(|e| e.file_name().to_string_lossy().into_owned())
                        .collect();
                    entries.sort();
                    for name in entries.into_iter().rev().take(8) {
                        ui.label(name);
                    }
                }
            }

            ui.separator();
            ui.label(egui::RichText::new("Diagnostics Log").color(GOLD).strong());
            egui::Frame::new().fill(PANEL_BG).corner_radius(4.0).inner_margin(6.0).show(ui, |ui| {
                ui.label(egui::RichText::new(logging::read_recent_logs(12)).size(11.0).color(MUTED_TEXT));
            });
        });
    }
}

const APPLY_BTN_BG: egui::Color32 = egui::Color32::from_rgb(104, 42, 42);

fn resolve_target_stage(
    current: Option<&LorId>,
    receptions: &[HighlightedReception],
    stages: &HashMap<LorId, StageDef>,
) -> Option<LorId> {
    if let Some(id) = current
        && stages.contains_key(id)
    {
        return Some(id.clone());
    }
    receptions
        .iter()
        .find(|r| r.is_next)
        .or_else(|| receptions.first())
        .map(|r| r.stage_id.clone())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn mk_stage(id: i32, name: &str) -> StageDef {
        StageDef {
            id: LorId::vanilla(id),
            name: name.to_string(),
            chapter: 2,
            floor_num: 1,
            is_creature: false,
            is_normal_invitation: false,
            map_info: String::new(),
            invitation_books: Vec::new(),
            invitation_value: None,
            waves: Vec::new(),
            reward_books: Vec::new(),
            floor_only: Vec::new(),
            except_floor: Vec::new(),
            condition_stages: Vec::new(),
        }
    }

    fn mk_rec(id: i32, name: &str, kind: ReceptionKind, is_next: bool) -> HighlightedReception {
        HighlightedReception {
            stage_id: LorId::vanilla(id),
            name: name.to_string(),
            invitation_hint: String::new(),
            kind,
            sephirah: None,
            chapter: 2,
            is_next,
            is_cleared: false,
        }
    }

    #[test]
    fn resolve_target_stage_picks_next_when_unset_and_preserves_manual_pick() {
        let mut stages = HashMap::new();
        stages.insert(LorId::vanilla(20003), mk_stage(20003, "Streetlight Office"));
        stages.insert(LorId::vanilla(20004), mk_stage(20004, "Zwei Association"));
        stages.insert(LorId::vanilla(202002), mk_stage(202002, "All-Around Helper"));

        let recs = vec![
            mk_rec(20003, "Streetlight Office", ReceptionKind::NextStory, true),
            mk_rec(20004, "Zwei Association", ReceptionKind::NextStory, true),
            mk_rec(202002, "All-Around Helper", ReceptionKind::AvailableAbno, false),
        ];

        // 1. Initial unset state selects the first `is_next` reception
        assert_eq!(
            resolve_target_stage(None, &recs, &stages),
            Some(LorId::vanilla(20003))
        );

        // 2. Manual pick sticks across save reloads / classification updates
        let manual = Some(LorId::vanilla(20004));
        assert_eq!(
            resolve_target_stage(manual.as_ref(), &recs, &stages),
            Some(LorId::vanilla(20004))
        );
        let manual_abno = Some(LorId::vanilla(202002));
        assert_eq!(
            resolve_target_stage(manual_abno.as_ref(), &recs, &stages),
            Some(LorId::vanilla(202002))
        );

        // 3. Invalid / missing stage ID falls back to the next reception
        let missing = Some(LorId::vanilla(999999));
        assert_eq!(
            resolve_target_stage(missing.as_ref(), &recs, &stages),
            Some(LorId::vanilla(20003))
        );
    }
}
