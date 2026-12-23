pub mod burn_planner;
pub mod clash;
pub mod gear_gap;
pub mod gimmicks;
pub mod monte_carlo;
pub mod optimizer;
pub mod progression;

pub use burn_planner::*;
pub use clash::*;
pub use gear_gap::*;
pub use gimmicks::*;
pub use monte_carlo::*;
pub use optimizer::*;
pub use progression::*;

#[cfg(test)]
mod tests {
    use super::*;
    use ruina_core::{validate_squad_inventory_for_chapter, LorId, Playstyle, Sephirah};
    use ruina_extract::{default_game_dir, load_or_extract_database};
    use ruina_save::{default_save_path, SaveFile};

    #[test]
    fn real_save_optimize_sim_progression_and_burn_planner() {
        let (Some(game_dir), Some(save_path)) = (default_game_dir(), default_save_path()) else {
            return;
        };
        let cache_dir = std::env::temp_dir().join("ruina_sim_test_cache");
        let (db, _) = load_or_extract_database(&game_dir, &cache_dir, "en", false).unwrap();
        let save = SaveFile::load(&save_path).unwrap();

        // 1. Progression highlights: Bloodbath (Lv1) is cleared when Keter is Lv2,
        //    Heart of Aspiration (Lv2) stays locked until Ch.3 + 4 Tier-1 floors open, Pinocchio (Lv3) stays locked.
        let recs = classify_receptions(&db, &save.snapshot, false);
        assert!(!recs.is_empty());
        assert!(recs.iter().any(|r| r.kind == ReceptionKind::NextStory));
        if save.snapshot.floors.get(&Sephirah::Keter).map(|f| f.level) == Some(2) {
            let mut ch2_keter = save.snapshot.clone();
            ch2_keter.chapter = 2;
            ch2_keter.opened_sephirah.retain(|s| *s != Sephirah::Netzach);
            let recs_ch2 = classify_receptions(&db, &ch2_keter, false);
            assert!(
                !recs_ch2
                    .iter()
                    .any(|r| r.sephirah == Some(Sephirah::Keter) && r.kind == ReceptionKind::AvailableAbno),
                "No Keter abno should be marked ready before Ch.3 / Netzach unlock"
            );
            assert!(
                recs.iter().any(|r| r.stage_id.id == 210001 && r.kind == ReceptionKind::ClearedStory),
                "Bloodbath should be marked cleared on Keter Lv2"
            );
            assert!(
                !recs.iter().any(|r| r.stage_id.id == 210003 && r.kind == ReceptionKind::AvailableAbno),
                "Pinocchio (Lv3) must not be marked ready while Keter is Lv2"
            );
        }

        // 2. Gimmick callouts (including Bloodbath signature check)
        if let Some(bb) = db.stages.get(&LorId::vanilla(210001)) {
            let g = analyze_stage_gimmicks(&db, bb);
            assert!(g.iter().any(|c| c.text.contains("Bloodbath")));
        }

        // 3. Squad optimization in Smart Auto-Battle mode + real librarian name "Ryn" + real chapter detection
        assert!(save.snapshot.chapter >= 2, "playHistory.currentchapterLevel must detect >= Ch.2");
        let opt = optimize_floor_squad(
            &db,
            &save.snapshot,
            Sephirah::Keter,
            Playstyle::SmartAuto,
            None,
            &[],
            false,
        );
        assert_eq!(opt.optimal_squad.librarians[0].name, "Roland");
        if opt.optimal_squad.librarians.len() >= 2 {
            assert_eq!(opt.optimal_squad.librarians[1].name, "Ryn");
        }
        if save.snapshot.chapter <= 2 {
            for lib in &opt.optimal_squad.librarians {
                assert!(
                    lib.attributed_passive_ids.is_empty(),
                    "Ch.1-2 should have 0 attributed passives, got {:?}",
                    lib.attributed_passive_ids
                );
            }
        }
        let issues = validate_squad_inventory_for_chapter(
            &opt.optimal_squad.librarians,
            &db,
            &save.snapshot.total_owned_cards,
            save.snapshot.chapter,
        );
        assert!(issues.is_empty(), "Legality issues: {:?}", issues);

        // 3b. Pinned librarian remains untouched across optimization
        let opt_pinned = optimize_floor_squad(
            &db,
            &save.snapshot,
            Sephirah::Keter,
            Playstyle::SmartAuto,
            None,
            &[true],
            false,
        );
        assert_eq!(
            opt_pinned.optimal_squad.librarians[0].deck,
            opt_pinned.current_squad.librarians[0].deck
        );
        assert_eq!(
            opt_pinned.optimal_squad.librarians[0].key_page_instance_id,
            opt_pinned.current_squad.librarians[0].key_page_instance_id
        );

        // 3c. Synthetic Chapter 3 test: never attribute duplicate passives or duplicate donor BookIds
        let mut ch3_snap = save.snapshot.clone();
        ch3_snap.chapter = 3;
        let opt_ch3 = optimize_floor_squad(
            &db,
            &ch3_snap,
            Sephirah::Keter,
            Playstyle::SmartAuto,
            None,
            &[],
            false,
        );
        let ch3_issues = validate_squad_inventory_for_chapter(
            &opt_ch3.optimal_squad.librarians,
            &db,
            &ch3_snap.total_owned_cards,
            ch3_snap.chapter,
        );
        assert!(ch3_issues.is_empty(), "Ch.3 legality issues: {:?}", ch3_issues);

        // 4. Monte Carlo sim
        let sim = simulate_squad_vs_stage(&db, &opt.optimal_squad, None, 100, true);
        assert!(sim.iterations == 100);
        assert!(sim.avg_clash_win_rate >= 0.0 && sim.avg_clash_win_rate <= 1.0);

        // 5. Book Burn Planner (default reserve 1 on uncleared story recipes; non-recipe books burn to 0)
        let plan = plan_book_burns(&db, &save.snapshot, Some(&opt.optimal_squad), 1, false);
        for s in &plan.suggestions {
            let is_reserved = plan
                .reserved_invitations
                .iter()
                .any(|r| r.drop_book_id == s.drop_book_id);
            if is_reserved {
                assert_eq!(s.burnable_copies, s.owned_copies.saturating_sub(1));
                assert!(s.owned_copies > 1);
            } else {
                assert_eq!(s.burnable_copies, s.owned_copies);
            }
        }
        let _ = std::fs::remove_dir_all(&cache_dir);
    }

    #[test]
    fn auto_floor_prefers_higher_librarian_count_and_locks_abno() {
        let (Some(game_dir), Some(save_path)) = (default_game_dir(), default_save_path()) else {
            return;
        };
        let cache_dir = std::env::temp_dir().join("ruina_sim_autofloor_cache");
        let (db, _) = load_or_extract_database(&game_dir, &cache_dir, "en", false).unwrap();
        let save = SaveFile::load(&save_path).unwrap();

        let mut snap = save.snapshot.clone();
        snap.opened_sephirah = vec![Sephirah::Keter, Sephirah::Malkuth];
        snap.floors
            .entry(Sephirah::Malkuth)
            .and_modify(|fl| fl.level = 1)
            .or_insert_with(|| ruina_save::FloorSaveState {
                sephirah: Sephirah::Malkuth,
                level: 1,
                progress: 0,
                mission_counts: std::collections::HashMap::new(),
                units: vec![ruina_save::LibrarianSaveState {
                    unit_index: 0,
                    name: "Malkuth".into(),
                    name_id: -1,
                    book_instance_id: -1,
                    default_deck: vec![],
                }],
            });

        // 1. Multi-enemy story fight (Brotherhood of Iron = stage 6): Keter (2 libs) beats Malkuth (1 lib)
        if let Some(boi) = db.stages.get(&LorId::vanilla(6)) {
            let mut boi_multi = boi.clone();
            boi_multi.floor_num = 2;
            let rec = select_best_floor(&db, &snap, Some(&boi_multi));
            assert_eq!(rec.floor, Sephirah::Keter);
            assert!(!rec.locked_by_abno);
            assert!(rec.reason.contains("Keter"));
            assert_eq!(rec.backup_floor, Some(Sephirah::Malkuth));
        }

        // 2. Floor Abnormality battles lock their exact floor
        if let Some(bb) = db.stages.get(&LorId::vanilla(210001)) {
            let rec = select_best_floor(&db, &snap, Some(bb));
            assert_eq!(rec.floor, Sephirah::Keter);
            assert!(rec.locked_by_abno);
            assert!(rec.backup_floor.is_none());
        }
        if let Some(fl_malk) = db.floor_levels.iter().find(|f| f.sephirah == Sephirah::Malkuth)
            && let Some(malk_abno) = db.stages.get(&LorId::vanilla(fl_malk.stage_id))
        {
            let rec = select_best_floor(&db, &snap, Some(malk_abno));
            assert_eq!(rec.floor, Sephirah::Malkuth);
            assert!(rec.locked_by_abno);
            assert!(rec.backup_floor.is_none());
        }

        let _ = std::fs::remove_dir_all(&cache_dir);
    }

    #[test]
    fn backup_floor_uses_strictly_leftover_gear() {
        let (Some(game_dir), Some(save_path)) = (default_game_dir(), default_save_path()) else {
            return;
        };
        let cache_dir = std::env::temp_dir().join("ruina_sim_backup_cache");
        let (db, _) = load_or_extract_database(&game_dir, &cache_dir, "en", false).unwrap();
        let save = SaveFile::load(&save_path).unwrap();

        let mut snap = save.snapshot.clone();
        snap.opened_sephirah = vec![Sephirah::Keter, Sephirah::Malkuth];
        snap.floors
            .entry(Sephirah::Malkuth)
            .or_insert_with(|| ruina_save::FloorSaveState {
                sephirah: Sephirah::Malkuth,
                level: 1,
                progress: 0,
                mission_counts: std::collections::HashMap::new(),
                units: vec![ruina_save::LibrarianSaveState {
                    unit_index: 0,
                    name: "Malkuth".into(),
                    name_id: -1,
                    book_instance_id: -1,
                    default_deck: vec![],
                }],
            });

        let mut multi_stage = db.stages.get(&LorId::vanilla(6)).cloned();
        if let Some(s) = multi_stage.as_mut() {
            s.floor_num = 2;
        }
        let primary = optimize_floor_squad(
            &db,
            &snap,
            Sephirah::Keter,
            Playstyle::SmartAuto,
            multi_stage.as_ref(),
            &[],
            false,
        )
        .optimal_squad;

        let backup_floors = pick_backup_floors(&db, &snap, Sephirah::Keter, multi_stage.as_ref());
        let backup_squads = optimize_backup_floor_squads(
            &db,
            &snap,
            &primary,
            &backup_floors,
            Playstyle::SmartAuto,
            multi_stage.as_ref(),
            false,
        );
        assert!(!backup_squads.is_empty(), "backup squad generated from leftover gear");

        let mut used_insts: std::collections::HashSet<i32> = primary
            .librarians
            .iter()
            .map(|l| l.key_page_instance_id)
            .collect();
        let mut combined = primary.librarians.clone();
        for bs in &backup_squads {
            for bl in &bs.librarians {
                assert_eq!(bl.deck.len(), 9);
                assert!(
                    used_insts.insert(bl.key_page_instance_id),
                    "Duplicate Key Page instanceId across primary/backup floors"
                );
            }
            combined.extend(bs.librarians.clone());
        }
        let issues = validate_squad_inventory_for_chapter(
            &combined,
            &db,
            &snap.total_owned_cards,
            snap.chapter,
        );
        assert!(issues.is_empty(), "Combined floor issues: {:?}", issues);

        // Verify 3-floor scaling + borrowing from idle floors (Keter+Yesod+Hod vs Malkuth holding gear)
        if let Some(mut three_floor) = multi_stage.clone() {
            three_floor.floor_num = 3;
            let bfs3 = pick_backup_floors(&db, &snap, Sephirah::Yesod, Some(&three_floor));
            assert_eq!(bfs3.len(), 2, "3-floor stage should pick 2 backup floors: {bfs3:?}");
            let opt_p = optimize_floor_squad(
                &db,
                &snap,
                Sephirah::Yesod,
                Playstyle::SmartAuto,
                Some(&three_floor),
                &[],
                false,
            )
            .optimal_squad;
            // Verify 2-die Key Page keeps <= 2 high-cost (3+) cards
            for l in &opt_p.librarians {
                if db.key_pages.get(&l.key_page_id).is_some_and(|k| k.speed_dice >= 2) {
                    let hi = l.deck.iter().filter(|cid| db.combat_pages.get(cid).is_some_and(|c| c.cost >= 3)).count();
                    assert!(hi <= 2, "2-die librarian should keep <=2 3-cost cards, got {hi}");
                }
            }
            let b3 = optimize_backup_floor_squads(
                &db,
                &snap,
                &opt_p,
                &bfs3,
                Playstyle::SmartAuto,
                Some(&three_floor),
                false,
            );
            let mut all3 = opt_p.librarians.clone();
            for s in b3 {
                all3.extend(s.librarians);
            }
            let issues3 = validate_squad_inventory_for_chapter(
                &all3,
                &db,
                &snap.total_owned_cards,
                snap.chapter,
            );
            assert!(issues3.is_empty(), "3-floor combined legality issues: {:?}", issues3);
        }

        // Verify multi-copy story recipe reserve in burn_planner
        let mut fake_db = db.clone();
        if let Some(first_book_id) = snap.unburned_drop_books.keys().next().cloned() {
            fake_db.stages.insert(
                LorId::vanilla(999_123),
                ruina_core::StageDef {
                    id: LorId::vanilla(999_123),
                    name: "Double Book Test".into(),
                    chapter: 2,
                    floor_num: 1,
                    is_creature: false,
                    is_normal_invitation: false,
                    map_info: String::new(),
                    invitation_books: vec![first_book_id.clone(), first_book_id.clone()],
                    invitation_value: None,
                    waves: vec![],
                    reward_books: vec![],
                    floor_only: vec![],
                    except_floor: vec![],
                    condition_stages: vec![],
                },
            );
            let mut fake_snap = snap.clone();
            fake_snap.unburned_drop_books.insert(first_book_id.clone(), 2);
            let bplan = plan_book_burns(&fake_db, &fake_snap, None, 1, false);
            assert!(
                !bplan.suggestions.iter().any(|s| s.drop_book_id == first_book_id),
                "Multi-copy story recipe requiring 2 copies should hold both copies when owned == 2"
            );
        }

        let _ = std::fs::remove_dir_all(&cache_dir);
    }

    #[test]
    fn single_floor_abno_borrows_best_gear_from_idle_floors() {
        let (Some(game_dir), Some(save_path)) = (default_game_dir(), default_save_path()) else {
            return;
        };
        let cache_dir = std::env::temp_dir().join("ruina_sim_borrow_cache");
        let (db, _) = load_or_extract_database(&game_dir, &cache_dir, "en", false).unwrap();
        let save = SaveFile::load(&save_path).unwrap();

        let mut snap = save.snapshot.clone();
        snap.opened_sephirah = vec![Sephirah::Keter, Sephirah::Malkuth];
        snap.floors
            .entry(Sephirah::Malkuth)
            .or_insert_with(|| ruina_save::FloorSaveState {
                sephirah: Sephirah::Malkuth,
                level: 1,
                progress: 0,
                mission_counts: std::collections::HashMap::new(),
                units: vec![ruina_save::LibrarianSaveState {
                    unit_index: 0,
                    name: "Malkuth".into(),
                    name_id: -1,
                    book_instance_id: -1,
                    default_deck: vec![],
                }],
            });

        // Scorched Girl (201001) & Happy Teddy Bear (201002) gimmick callouts
        let sg = db.stages.get(&LorId::vanilla(201001)).expect("Scorched Girl stage");
        assert!(analyze_stage_gimmicks(&db, sg).iter().any(|c| c.severity == "TRAP" && c.text.contains("Burn")));
        let teddy = db.stages.get(&LorId::vanilla(201002)).expect("Happy Teddy Bear stage");
        assert!(analyze_stage_gimmicks(&db, teddy).iter().any(|c| c.severity == "TRAP" && c.text.contains("Nostalgic Embrace")));

        // Keter's #1 Key Page on a single-floor stage should be borrowable by Malkuth for Scorched Girl
        let keter_top = optimize_floor_squad(
            &db,
            &snap,
            Sephirah::Keter,
            Playstyle::SmartAuto,
            Some(sg),
            &[],
            false,
        );
        let malk_sg = optimize_floor_squad(
            &db,
            &snap,
            Sephirah::Malkuth,
            Playstyle::SmartAuto,
            Some(sg),
            &[],
            false,
        );
        assert_eq!(
            malk_sg.optimal_squad.librarians[0].key_page_id,
            keter_top.optimal_squad.librarians[0].key_page_id,
            "1-floor Abno battle should borrow the best owned Key Page across idle floors"
        );
        let issues = validate_squad_inventory_for_chapter(
            &malk_sg.optimal_squad.librarians,
            &db,
            &snap.total_owned_cards,
            snap.chapter,
        );
        assert!(issues.is_empty(), "Legality issues: {:?}", issues);

        let _ = std::fs::remove_dir_all(&cache_dir);
    }

    #[test]
    fn yesod_forsaken_murderer_deck_is_clash_capable() {
        let (Some(game_dir), Some(save_path)) = (default_game_dir(), default_save_path()) else {
            return;
        };
        let cache_dir = std::env::temp_dir().join("ruina_sim_yesod_cache");
        let (db, _) = load_or_extract_database(&game_dir, &cache_dir, "en", false).unwrap();
        let save = SaveFile::load(&save_path).unwrap();

        let Some(fm) = db.stages.get(&LorId::vanilla(202001)) else {
            return;
        };
        let opt = optimize_floor_squad(
            &db,
            &save.snapshot,
            Sephirah::Yesod,
            Playstyle::SmartAuto,
            Some(fm),
            &[],
            false,
        );
        let yesod = &opt.optimal_squad.librarians[0];
        assert_eq!(yesod.deck.len(), 9);
        let setup_count = yesod
            .deck
            .iter()
            .filter(|id| matches!(id.id, 102006 | 103003))
            .count();
        let max_setup = if db
            .key_pages
            .get(&yesod.key_page_id)
            .is_some_and(|k| k.speed_dice >= 2)
        {
            3
        } else {
            2
        };
        assert!(
            setup_count <= max_setup,
            "Yesod deck has too many pure Light/Draw setup cards ({setup_count} > {max_setup}): {:?}",
            yesod.deck
        );
        let atk_dice: usize = yesod
            .deck
            .iter()
            .filter_map(|id| db.combat_pages.get(id))
            .map(|c| {
                c.dice
                    .iter()
                    .filter(|d| d.btype == ruina_core::BehaviourType::Atk)
                    .count()
            })
            .sum();
        assert!(
            atk_dice >= 13,
            "Yesod deck lacks multi-attack clash output (only {atk_dice} Atk dice): {:?}",
            yesod.deck
        );
        let issues = validate_squad_inventory_for_chapter(
            &opt.optimal_squad.librarians,
            &db,
            &save.snapshot.total_owned_cards,
            save.snapshot.chapter,
        );
        assert!(issues.is_empty(), "Legality issues: {:?}", issues);

        let sim = simulate_squad_vs_stage(&db, &opt.optimal_squad, Some(fm), 200, true);
        assert!(
            sim.win_rate > 0.35,
            "Expected clash-capable Yesod deck to beat 35% sim win rate, got {:.1}% (deck={:?}, sim={:?})",
            sim.win_rate * 100.0,
            yesod.deck.iter().map(|id| (id.id, db.card_name(id))).collect::<Vec<_>>(),
            sim
        );

        let _ = std::fs::remove_dir_all(&cache_dir);
    }

    #[test]
    fn detects_keter_dynamic_abno_missions_and_builds_heart_squad() {
        let (Some(game_dir), Some(save_path)) = (default_game_dir(), default_save_path()) else {
            return;
        };
        let cache_dir = std::env::temp_dir().join("ruina_sim_keter_abno_cache");
        let (db, _) = load_or_extract_database(&game_dir, &cache_dir, "en", false).unwrap();
        let save = SaveFile::load(&save_path).unwrap();

        // Simulate Keter Lv2 with all 4 Tier-1 floors opened in Ch.3 (even though save_slot_1 stores 0/0/0)
        let mut snap = save.snapshot.clone();
        snap.chapter = 3;
        snap.opened_sephirah = vec![
            Sephirah::Keter,
            Sephirah::Malkuth,
            Sephirah::Yesod,
            Sephirah::Hod,
            Sephirah::Netzach,
        ];
        if let Some(k) = snap.floors.get_mut(&Sephirah::Keter) {
            k.level = 2;
            k.mission_counts.clear();
        }
        snap.cleared_stages.remove(&LorId::vanilla(210002));
        if let Some(h) = snap.floors.get_mut(&Sephirah::Hod) {
            h.level = 2;
            h.mission_counts.clear();
        }
        if let Some(y) = snap.floors.get_mut(&Sephirah::Yesod) {
            y.level = 2;
        }
        snap.unburned_drop_books.remove(&LorId::vanilla(220009));
        snap.cleared_stages.remove(&LorId::vanilla(203002));

        let (k_ready, k_done, k_total) = floor_abno_readiness(&db, &snap, Sephirah::Keter, 2);
        assert!(k_ready && k_done == 3 && k_total == 3, "Keter Lv2 should be 3/3 ready, got ({k_ready}, {k_done}, {k_total})");

        let (h_ready, h_done, _) = floor_abno_readiness(&db, &snap, Sephirah::Hod, 2);
        assert!(!h_ready && h_done == 0, "Hod Lv2 should stay 0/3 ready, got ({h_ready}, {h_done})");

        let recs = classify_receptions(&db, &snap, false);
        assert!(
            recs.iter()
                .any(|r| r.stage_id == LorId::vanilla(210002) && r.kind == ReceptionKind::AvailableAbno && r.is_next),
            "Heart of Aspiration (210002) must classify as AvailableAbno"
        );
        assert!(
            !recs.iter().any(|r| r.stage_id == LorId::vanilla(203002) && r.kind == ReceptionKind::AvailableAbno),
            "Hod Red Shoes (203002) must NOT classify as AvailableAbno at 0/3"
        );

        let heart = db.stages.get(&LorId::vanilla(210002)).expect("Heart of Aspiration stage");
        let rec = select_best_floor(&db, &snap, Some(heart));
        assert_eq!(rec.floor, Sephirah::Keter);
        assert!(rec.locked_by_abno);
        assert!(rec.backup_floor.is_none());

        let opt = optimize_floor_squad(&db, &snap, Sephirah::Keter, Playstyle::SmartAuto, Some(heart), &[], false);
        assert_eq!(opt.optimal_squad.librarians.len(), 2);
        let issues = validate_squad_inventory_for_chapter(
            &opt.optimal_squad.librarians,
            &db,
            &snap.total_owned_cards,
            snap.chapter,
        );
        assert!(issues.is_empty(), "Heart of Aspiration legality issues: {issues:?}");

        let _ = std::fs::remove_dir_all(&cache_dir);
    }

    #[test]
    fn ch4_ranged_key_page_brawl_stay_calm_only_page_and_passive_cap() {
        let (Some(game_dir), Some(save_path)) = (default_game_dir(), default_save_path()) else {
            return;
        };
        let cache_dir = std::env::temp_dir().join("ruina_sim_ch4_audit_cache");
        let (db, _) = load_or_extract_database(&game_dir, &cache_dir, "en", false).unwrap();
        let save = SaveFile::load(&save_path).unwrap();

        // 1. Brawl (303002) dummy dice stripped of fake Light gain; Stay Calm (302005) discard-only draw zeroed
        let brawl = db.combat_pages.get(&LorId::vanilla(303002)).expect("Brawl");
        assert_eq!(brawl.effective_mechanics().light_gain, 0.0, "Brawl dummy die Light gain must be zeroed");
        assert!(brawl.mechanics.auto_p_unfriendly);

        let stay_calm = db.combat_pages.get(&LorId::vanilla(302005)).expect("Stay Calm");
        assert!(stay_calm.mechanics.discard_trigger);
        assert_eq!(stay_calm.effective_mechanics().draw_cards, 0.0, "Stay Calm drawDiscard must not count as unconditional draw");

        // 2. Range Key Page (Tamaki 230006) allows_ranged() && !allows_melee() and gets a 9-card Ranged deck
        let tamaki = db.key_pages.get(&LorId::vanilla(230006)).expect("Tamaki Key Page");
        assert!(tamaki.allows_ranged() && !tamaki.allows_melee(), "Tamaki RangeType=Range must allow Ranged only");

        let mut ranged_snap = save.snapshot.clone();
        ranged_snap.chapter = 4;
        ranged_snap.total_owned_cards.clear();
        for c in db.combat_pages.values().filter(|c| c.is_collectible && c.range == ruina_core::CardRange::Far && !c.is_only_page()) {
            ranged_snap.total_owned_cards.insert(c.id.clone(), 3);
        }
        ranged_snap.owned_books = vec![ruina_save::OwnedBookInstance {
            book_id: tamaki.id.clone(),
            instance_id: 9001,
            locked: false,
            equipped_to_book_instance_id: -1,
            donor_book_instance_ids: vec![],
            deck: vec![],
            passives: vec![],
            is_black_silence: false,
        }];
        if let Some(yesod) = ranged_snap.floors.get_mut(&Sephirah::Yesod) {
            yesod.units.truncate(1);
            yesod.units[0].book_instance_id = 9001;
        }
        ranged_snap.floors.retain(|k, _| *k == Sephirah::Yesod);

        let ranged_opt = optimize_floor_squad(&db, &ranged_snap, Sephirah::Yesod, Playstyle::SmartAuto, None, &[], false);
        let t_build = &ranged_opt.optimal_squad.librarians[0];
        assert_eq!(t_build.deck.len(), 9, "Tamaki should receive a full 9-card deck");
        assert!(
            t_build.deck.iter().all(|cid| db.combat_pages.get(cid).is_some_and(|c| c.range == ruina_core::CardRange::Far)),
            "Every card on Range Key Page must be CardRange::Far"
        );
        let ranged_issues = validate_squad_inventory_for_chapter(&ranged_opt.optimal_squad.librarians, &db, &ranged_snap.total_owned_cards, 4);
        assert!(ranged_issues.is_empty(), "Tamaki Ranged legality issues: {ranged_issues:?}");

        // 3. Collectible OnlyPage card must NOT be equipped if inventory count == 0
        if let Some(only_kp) = db.key_pages.values().find(|k| !k.is_enemy_only && k.only_cards.iter().any(|cid| db.combat_pages.get(&LorId::vanilla(*cid)).is_some_and(|c| c.is_collectible))) {
            let only_cid = *only_kp.only_cards.iter().find(|cid| db.combat_pages.get(&LorId::vanilla(**cid)).is_some_and(|c| c.is_collectible)).unwrap();
            let mut only_snap = save.snapshot.clone();
            only_snap.owned_books = vec![ruina_save::OwnedBookInstance {
                book_id: only_kp.id.clone(),
                instance_id: 9002,
                locked: false,
                equipped_to_book_instance_id: -1,
                donor_book_instance_ids: vec![],
                deck: vec![],
                passives: vec![],
                is_black_silence: false,
            }];
            only_snap.total_owned_cards.remove(&LorId::vanilla(only_cid));
            if let Some(yesod) = only_snap.floors.get_mut(&Sephirah::Yesod) {
                yesod.units.truncate(1);
                yesod.units[0].book_instance_id = 9002;
            }
            only_snap.floors.retain(|k, _| *k == Sephirah::Yesod);
            let only_opt = optimize_floor_squad(&db, &only_snap, Sephirah::Yesod, Playstyle::SmartAuto, None, &[], false);
            assert!(
                !only_opt.optimal_squad.librarians[0].deck.iter().any(|id| id.id == only_cid),
                "Unowned collectible OnlyPage card {only_cid} must not bypass inventory"
            );
        }

        // 4. Live Ch.4 save attributes legal passives within GetMaxPassiveCost(4) == 6
        if save.snapshot.chapter == 4 {
            let ch4_opt = optimize_floor_squad(&db, &save.snapshot, Sephirah::Yesod, Playstyle::SmartAuto, None, &[], false);
            for lib in &ch4_opt.optimal_squad.librarians {
                let cost: i32 = lib.attributed_passive_ids.iter().filter_map(|pid| db.passives.get(pid)).map(|p| p.cost).sum();
                assert!(cost <= 6, "Ch.4 passive attribution cost {} exceeds 6 on {}", cost, lib.name);
            }
            let ch4_issues = validate_squad_inventory_for_chapter(&ch4_opt.optimal_squad.librarians, &db, &save.snapshot.total_owned_cards, 4);
            assert!(ch4_issues.is_empty(), "Ch.4 squad legality issues: {ch4_issues:?}");
        }

        let _ = std::fs::remove_dir_all(&cache_dir);
    }

    #[test]
    fn qoh_gimmick_tip_tiphereth_3_librarians_c4_cap_and_readiness() {
        let (Some(game_dir), Some(save_path)) = (default_game_dir(), default_save_path()) else {
            return;
        };
        let cache_dir = std::env::temp_dir().join("ruina_sim_qoh_cache");
        let (db, _) = load_or_extract_database(&game_dir, &cache_dir, "en", false).unwrap();
        let save = SaveFile::load(&save_path).unwrap();

        let qoh = db.stages.get(&LorId::vanilla(205001)).expect("Queen of Hatred stage");
        let callouts = analyze_stage_gimmicks(&db, qoh);
        assert!(
            callouts.iter().any(|c| c.severity == "TRAP" && c.text.contains("below 100") && c.text.contains("Serpent")),
            "QoH TRAP warning must explain keeping Hysteria below 100: {callouts:?}"
        );
        assert!(
            !callouts.iter().any(|c| c.text.contains("drop Queen's Hysteria meter to zero")),
            "Inverted QoH warning must be removed"
        );

        let mut tiph_snap = save.snapshot.clone();
        if !tiph_snap.opened_sephirah.contains(&Sephirah::Tiphereth) {
            tiph_snap.opened_sephirah.push(Sephirah::Tiphereth);
        }
        if let Some(tfl) = tiph_snap.floors.get_mut(&Sephirah::Tiphereth) {
            tfl.level = 2;
        }
        if tiph_snap.unlocked_librarians(Sephirah::Tiphereth) >= 3 {
            let opt = optimize_floor_squad(
                &db,
                &tiph_snap,
                Sephirah::Tiphereth,
                Playstyle::SmartAuto,
                Some(qoh),
                &[],
                false,
            );
            assert_eq!(opt.optimal_squad.librarians.len(), 3, "Tiphereth Lv1..2 must equip all 3 librarians");
            let names: Vec<&str> = opt.optimal_squad.librarians.iter().map(|l| l.name.as_str()).collect();
            assert_eq!(names, vec!["Tiphereth", "Ara", "Charlotte"]);
            for lib in &opt.optimal_squad.librarians {
                let c4 = lib
                    .deck
                    .iter()
                    .filter(|cid| db.combat_pages.get(cid).is_some_and(|p| p.cost >= 4))
                    .count();
                assert!(c4 <= 1, "{} has too many 4-cost cards ({c4})", lib.name);
                let kp = db.key_pages.get(&lib.key_page_id).expect("key page exists");
                let has_discard_kp = kp.passives.iter().any(|p| {
                    db.passives.get(&p.id).is_some_and(|pd| {
                        pd.mechanics.discard_trigger || pd.desc.to_ascii_lowercase().contains("discard")
                    })
                });
                if has_discard_kp {
                    let discard_cards = lib
                        .deck
                        .iter()
                        .filter(|cid| {
                            db.combat_pages
                                .get(cid)
                                .is_some_and(|c| c.effective_mechanics().discard_trigger)
                        })
                        .count();
                    assert!(
                        discard_cards > 0,
                        "{} equipped Discard Key Page {} with 0 Discard cards",
                        lib.name,
                        kp.name
                    );
                }
                let opp_spotted_count = lib.deck.iter().filter(|cid| cid.id == 404002).count();
                assert!(
                    opp_spotted_count <= 1,
                    "{} over-padded with Opportunity Spotted ({opp_spotted_count} copies)",
                    lib.name
                );
                let pcost: i32 = lib
                    .attributed_passive_ids
                    .iter()
                    .filter_map(|pid| db.passives.get(pid))
                    .map(|p| p.cost)
                    .sum();
                assert!(pcost <= ruina_core::max_passive_attribution_cost(tiph_snap.chapter));
                if ruina_core::max_passive_attribution_cost(tiph_snap.chapter) >= 6 {
                    assert!(
                        !lib.attributed_passive_ids.is_empty(),
                        "{} should receive attributed passives in Ch.4",
                        lib.name
                    );
                    assert!(
                        pcost >= 5,
                        "{} should utilize passive budget (got cost {pcost}/6)",
                        lib.name
                    );
                }
                let has_summation_answer = lib.deck.iter().any(|cid| {
                    db.combat_pages
                        .get(cid)
                        .is_some_and(|c| crate::progression::card_effective_dice_sum(c) >= 13.0)
                });
                assert!(
                    has_summation_answer,
                    "{} needs >=1 card summing >=13.0 for Arcana Slave (deck={:?})",
                    lib.name,
                    lib.deck.iter().map(|c| db.card_name(c)).collect::<Vec<_>>()
                );
            }
            let burn = plan_book_burns(&db, &tiph_snap, Some(&opt.optimal_squad), 1, false);
            let sim = simulate_squad_vs_stage(&db, &opt.optimal_squad, Some(qoh), 100, true);
            assert!(
                assess_squad_readiness(&db, &tiph_snap, &opt.optimal_squad, qoh, &sim, &burn).is_none(),
                "Well-geared Ch.4 Tiphereth squad should not trigger under-geared warning"
            );
            let mut no_mass_squad = opt.optimal_squad.clone();
            let weak_card = db
                .combat_pages
                .values()
                .find(|c| c.is_collectible && c.chapter == 4 && c.dice.iter().map(|d| d.avg()).sum::<f32>() < 9.0)
                .expect("low-sum Ch.4 card")
                .id
                .clone();
            for l in &mut no_mass_squad.librarians {
                l.deck = vec![weak_card.clone(); 9];
            }
            let mass_warn = assess_squad_readiness(&db, &tiph_snap, &no_mass_squad, qoh, &sim, &burn);
            let thresh = crate::progression::stage_mass_thresholds(&db, qoh);
            assert!(
                mass_warn.as_deref().is_some_and(|w| w.contains("Summation counter")),
                "Expected missing Summation counter warning on Mass Attack boss (thresh={thresh:?}, mass_warn={mass_warn:?})"
            );
        }

        // Synthetic under-geared Ch.1 Key Page facing a Ch.4 stage triggers readiness warning
        let ch1_kp = db
            .key_pages
            .values()
            .find(|k| !k.is_enemy_only && k.chapter == 1)
            .expect("Ch.1 Key Page");
        let ch4_stage = db
            .stages
            .values()
            .find(|s| !s.is_creature && s.chapter >= 4)
            .expect("Ch.4 story stage");
        let weak_squad = ruina_core::FloorSquad {
            sephirah: Sephirah::Keter,
            librarians: vec![ruina_core::LibrarianBuild {
                unit_index: 0,
                name: "Roland".into(),
                pinned: false,
                is_reserve: false,
                is_locked: false,
                key_page_id: ch1_kp.id.clone(),
                key_page_instance_id: 1,
                attributed_donor_instances: vec![],
                attributed_passive_ids: vec![],
                attributed_passive_sources: vec![],
                deck: vec![],
                extra_decks: Vec::new(),
            }],
        };
        let low_sim = SimReport {
            iterations: 100,
            win_rate: 0.25,
            avg_turns_to_win: 10.0,
            avg_hp_remaining_pct: 10.0,
            avg_clash_win_rate: 0.30,
            avg_light_end: 0.5,
            brick_turn_rate: 0.2,
            avg_dmg_per_turn: 3.0,
        };
        let burn = plan_book_burns(&db, &save.snapshot, None, 1, false);
        let warn = assess_squad_readiness(&db, &save.snapshot, &weak_squad, ch4_stage, &low_sim, &burn);
        assert!(
            warn.is_some_and(|w| w.contains("Under-geared")),
            "Expected under-geared warning for Ch.1 Key Page on Ch.4 stage"
        );

        let _ = std::fs::remove_dir_all(&cache_dir);
    }

    #[test]
    fn qoh_ch5_optimizer_includes_light_restore_and_skips_on_kill_passives() {
        let (Some(game_dir), Some(save_path)) = (default_game_dir(), default_save_path()) else {
            return;
        };
        let cache_dir = std::env::temp_dir().join("ruina_sim_test_cache_qoh_ch5");
        let (db, _) = load_or_extract_database(&game_dir, &cache_dir, "en", false).unwrap();
        let save = SaveFile::load(&save_path).unwrap();
        let Some(qoh) = db.stages.get(&LorId::vanilla(205001)) else {
            return;
        };

        let mut tiph_snap = save.snapshot.clone();
        tiph_snap.chapter = tiph_snap.chapter.max(5);
        if !tiph_snap.opened_sephirah.contains(&Sephirah::Tiphereth) {
            tiph_snap.opened_sephirah.push(Sephirah::Tiphereth);
        }
        let opt = optimize_floor_squad(
            &db,
            &tiph_snap,
            Sephirah::Tiphereth,
            Playstyle::SmartAuto,
            Some(qoh),
            &[],
            false,
        );
        let issues = validate_squad_inventory_for_chapter(
            &opt.optimal_squad.librarians,
            &db,
            &tiph_snap.total_owned_cards,
            tiph_snap.chapter,
        );
        assert!(issues.is_empty(), "Legality issues: {:?}", issues);

        for lib in &opt.optimal_squad.librarians {
            let pnames: Vec<String> = lib
                .attributed_passive_ids
                .iter()
                .filter_map(|pid| db.passives.get(pid).map(|p| format!("{}({})", p.name, p.cost)))
                .collect();
            let dnames: Vec<&str> = lib.deck.iter().map(|cid| db.card_name(cid)).collect();
            println!(
                "QOH_CH5 {}: KP={} | Passives=[{}] | Deck=[{}]",
                lib.name,
                db.book_name(&lib.key_page_id),
                pnames.join(", "),
                dnames.join(", ")
            );
            assert_eq!(lib.deck.len(), 9, "{} deck must have 9 cards", lib.name);
            let light_cards = lib
                .deck
                .iter()
                .filter(|cid| {
                    db.combat_pages
                        .get(cid)
                        .is_some_and(|c| c.effective_mechanics().light_gain > 0.0)
                })
                .count();
            let total_light: f32 = lib
                .deck
                .iter()
                .filter_map(|cid| db.combat_pages.get(cid))
                .map(|c| c.effective_mechanics().light_gain)
                .sum();
            assert!(
                light_cards >= 1 && total_light >= 1.0,
                "{} must include Light-restore cards (got {light_cards} cards, +{total_light} Light)",
                lib.name
            );
            for pid in &lib.attributed_passive_ids {
                assert!(
                    pid.id != 210002 && pid.id != 200010,
                    "{} attributed banned on-kill passive {}",
                    lib.name,
                    pid.id
                );
                if let Some(pd) = db.passives.get(pid) {
                    let low = pd.desc.to_ascii_lowercase();
                    assert!(
                        !low.contains("upon defeating") && !low.contains("when defeating"),
                        "{} attributed on-kill passive {}: {}",
                        lib.name,
                        pd.name,
                        pd.desc
                    );
                }
            }
        }

        let _ = std::fs::remove_dir_all(&cache_dir);
    }

    #[test]
    fn knight_of_despair_gimmick_and_ch5_passive_selection() {
        let (Some(game_dir), Some(save_path)) = (default_game_dir(), default_save_path()) else {
            return;
        };
        let cache_dir = std::env::temp_dir().join("ruina_sim_test_cache_kod_ch5");
        let (db, _) = load_or_extract_database(&game_dir, &cache_dir, "en", false).unwrap();
        let save = SaveFile::load(&save_path).unwrap();
        let Some(kod) = db.stages.get(&LorId::vanilla(205002)) else {
            return;
        };

        let callouts = analyze_stage_gimmicks(&db, kod);
        assert!(
            callouts.iter().any(|c| c.severity == "TRAP" && c.text.contains("Blessed"))
                && callouts.iter().any(|c| c.severity == "TIP" && c.text.contains("Fatal")),
            "Knight of Despair gimmicks must mention Blessed & Fatal: {callouts:?}"
        );

        let mut tiph_snap = save.snapshot.clone();
        tiph_snap.chapter = tiph_snap.chapter.max(5);
        if !tiph_snap.opened_sephirah.contains(&Sephirah::Tiphereth) {
            tiph_snap.opened_sephirah.push(Sephirah::Tiphereth);
        }
        let opt = optimize_floor_squad(
            &db,
            &tiph_snap,
            Sephirah::Tiphereth,
            Playstyle::SmartAuto,
            Some(kod),
            &[],
            false,
        );
        let issues = validate_squad_inventory_for_chapter(
            &opt.optimal_squad.librarians,
            &db,
            &tiph_snap.total_owned_cards,
            tiph_snap.chapter,
        );
        assert!(issues.is_empty(), "Legality issues: {:?}", issues);

        for lib in &opt.optimal_squad.librarians {
            let pnames: Vec<String> = lib
                .attributed_passive_ids
                .iter()
                .filter_map(|pid| db.passives.get(pid).map(|p| format!("{}({})", p.name, p.cost)))
                .collect();
            let dnames: Vec<&str> = lib.deck.iter().map(|cid| db.card_name(cid)).collect();
            println!(
                "KOD_CH5 {}: KP={} | Passives=[{}] | Deck=[{}]",
                lib.name,
                db.book_name(&lib.key_page_id),
                pnames.join(", "),
                dnames.join(", ")
            );
            assert_eq!(lib.deck.len(), 9, "{} deck must have 9 cards", lib.name);
            let light_cards = lib
                .deck
                .iter()
                .filter(|cid| {
                    db.combat_pages
                        .get(cid)
                        .is_some_and(|c| c.effective_mechanics().light_gain > 0.0)
                })
                .count();
            assert!(
                light_cards >= 1,
                "{} must carry at least 1 Light-restore card",
                lib.name
            );
            let strong_pierce_cards = lib
                .deck
                .iter()
                .filter(|cid| {
                    cid.id == 408001
                        || cid.id == 408002
                        || db.combat_pages.get(cid).is_some_and(|c| {
                            c.dice
                                .iter()
                                .any(|d| d.detail == ruina_core::BehaviourDetail::Penetrate && d.avg() >= 6.0)
                        })
                })
                .count();
            assert!(
                strong_pierce_cards >= 2,
                "{} should pack Transpierce/Sparking Spear/strong Pierce clashers (got {strong_pierce_cards})",
                lib.name
            );
            let kp = db.key_pages.get(&lib.key_page_id).expect("key page exists");
            let kp_is_discard = kp.passives.iter().any(|p| {
                db.passives.get(&p.id).is_some_and(|pd| {
                    pd.mechanics.discard_trigger || pd.desc.to_ascii_lowercase().contains("discard")
                })
            });
            for pid in &lib.attributed_passive_ids {
                assert_ne!(
                    pid.id, 220008,
                    "{} must not attribute Restfulness in SmartAuto",
                    lib.name
                );
                assert_ne!(
                    pid.id, 200010,
                    "{} must not attribute Hook (only 1 killable enemy on Stage 205002)",
                    lib.name
                );
                assert_ne!(
                    pid.id, 220005,
                    "{} must not attribute Best Choice on a non-Discard build",
                    lib.name
                );
                if let Some(pd) = db.passives.get(pid) {
                    let low = pd.desc.to_ascii_lowercase();
                    assert!(
                        !low.contains("upon defeating") && !low.contains("when defeating"),
                        "{} must not attribute on-kill passive {} on Stage 205002",
                        lib.name,
                        pd.name
                    );
                    if !kp_is_discard {
                        assert!(
                            !pd.mechanics.discard_trigger && !low.contains("discard"),
                            "{} (non-Discard KP {}) must not attribute Discard passive {}",
                            lib.name,
                            kp.name,
                            pd.name
                        );
                    }
                    if !kp.allows_ranged() {
                        assert!(
                            low.contains("from ranged") || (!low.contains("ranged") && !low.contains("bullet")),
                            "{} (melee KP {}) must not attribute Ranged-only passive {}: {}",
                            lib.name,
                            kp.name,
                            pd.name,
                            pd.desc
                        );
                    }
                }
            }
        }

        let _ = std::fs::remove_dir_all(&cache_dir);
    }

    #[test]
    fn burn_planner_reserves_abno_and_transitive_books_and_orders_refarm_chains() {
        use ruina_core::{
            DropBookDef, EnemyUnitDef, FloorLevelStage, GameDatabase, KeyPage, Rarity, ResistSet,
            StageDef, StageWaveDef,
        };
        use ruina_save::{FloorSaveState, SaveSnapshot};

        let mut db = GameDatabase::default();
        let bx = LorId::vanilla(240010); // Book X (Shi)
        let by = LorId::vanilla(240022); // Book Y (Puppet)
        let add_book = |db: &mut GameDatabase, id: &LorId, name: &str| {
            db.drop_books.insert(
                id.clone(),
                DropBookDef {
                    id: id.clone(),
                    name: name.into(),
                    chapter: 5,
                    book_icon: String::new(),
                    equip_drops: Vec::new(),
                    card_drops: Vec::new(),
                    equip_prob: 0.5,
                },
            );
        };
        add_book(&mut db, &bx, "Book of Shi");
        add_book(&mut db, &by, "Book of Puppets");

        let ex = LorId::vanilla(9001);
        let ey = LorId::vanilla(9002);
        let add_enemy = |db: &mut GameDatabase, eid: &LorId, drop_bid: &LorId| {
            db.enemy_units.insert(
                eid.clone(),
                EnemyUnitDef {
                    id: eid.clone(),
                    name: format!("Enemy {}", eid.id),
                    book_id: LorId::vanilla(1),
                    deck_id: LorId::vanilla(1),
                    drop_table: vec![(1.0, drop_bid.clone())],
                },
            );
        };
        add_enemy(&mut db, &ex, &bx);
        add_enemy(&mut db, &ey, &by);

        let mk_stage = |id: LorId, name: &str, is_creature: bool, inv: Vec<LorId>, units: Vec<LorId>| StageDef {
            id,
            name: name.into(),
            chapter: 5,
            floor_num: 1,
            is_creature,
            is_normal_invitation: false,
            map_info: String::new(),
            invitation_books: inv,
            invitation_value: None,
            waves: if units.is_empty() {
                Vec::new()
            } else {
                vec![StageWaveDef {
                    units,
                    available_number: 0,
                }]
            },
            reward_books: Vec::new(),
            floor_only: Vec::new(),
            except_floor: Vec::new(),
            condition_stages: Vec::new(),
        };
        let stg_a = LorId::vanilla(40001);
        let stg_b = LorId::vanilla(40002);
        let abno = LorId::vanilla(206002);
        db.stages.insert(stg_a.clone(), mk_stage(stg_a.clone(), "Shi Association", false, Vec::new(), vec![ex]));
        db.stages.insert(stg_b.clone(), mk_stage(stg_b.clone(), "The Puppets", false, vec![bx.clone()], vec![ey]));
        db.stages.insert(abno.clone(), mk_stage(abno.clone(), "Nosferatu", true, Vec::new(), Vec::new()));
        db.floor_levels.push(FloorLevelStage {
            sephirah: Sephirah::Gebura,
            level: 2,
            stage_id: 206002,
        });
        db.floor_quests.insert((Sephirah::Gebura, 2), vec![(2, 1)]);
        db.key_pages.insert(
            LorId::vanilla(1),
            KeyPage {
                id: LorId::vanilla(1),
                text_id: 1,
                name: "Test".into(),
                book_icon: String::new(),
                character_skin: String::new(),
                rarity: Rarity::Common,
                chapter: 1,
                episode: 1,
                range_type: String::new(),
                hp: 30,
                bp: 15,
                speed_min: 1,
                speed_max: 3,
                speed_dice: 1,
                passive_cost: 0,
                resists: ResistSet::default(),
                passives: Vec::new(),
                only_cards: Vec::new(),
                categories: Vec::new(),
                is_enemy_only: false,
                can_equip: true,
                equip_limit: 5,
            },
        );

        let mut snap = SaveSnapshot {
            version: "1.1.0.6a13".into(),
            chapter: 5,
            opened_sephirah: vec![Sephirah::Gebura],
            cleared_stages: std::collections::HashMap::new(),
            unlocked_stages: Vec::new(),
            unequipped_cards: std::collections::HashMap::new(),
            total_owned_cards: std::collections::HashMap::new(),
            owned_books: Vec::new(),
            unburned_drop_books: std::collections::HashMap::new(),
            drop_boxes: std::collections::HashMap::new(),
            floors: std::collections::HashMap::new(),
            story_seen: Vec::new(),
            blue_primary_active: false,
            locked_ensemble_floors: Vec::new(),
        };
        snap.floors.insert(
            Sephirah::Gebura,
            FloorSaveState {
                sephirah: Sephirah::Gebura,
                level: 2,
                progress: 0,
                mission_counts: std::collections::HashMap::new(),
                units: Vec::new(),
            },
        );
        snap.cleared_stages.insert(stg_a.clone(), 1);
        snap.cleared_stages.insert(stg_b.clone(), 1);

        // (a) Direct Abno book (Book Y) is kept even though Stage B is already cleared
        snap.unburned_drop_books.insert(by.clone(), 1);
        let plan_direct = plan_book_burns(&db, &snap, None, 1, false);
        assert!(plan_direct.suggestions.is_empty(), "Direct Abno book must not be marked safe to burn");
        assert!(plan_direct.reserved_invitations.iter().any(|r| r.drop_book_id == by && r.kept_copies == 1));

        // (b) Burned Book Y, owns Book X -> Book X is transitively reserved (Stage B -> Gebura Lv2 Abno)
        snap.unburned_drop_books.clear();
        snap.unburned_drop_books.insert(bx.clone(), 1);
        let plan_trans = plan_book_burns(&db, &snap, None, 1, false);
        assert!(plan_trans.suggestions.is_empty(), "Transitive invite book for Abno must not be marked safe to burn");
        assert!(
            plan_trans.reserved_invitations.iter().any(|r| {
                r.drop_book_id == bx && r.needed_by_stages.iter().any(|s| s.contains("The Puppets") && s.contains("Nosferatu"))
            }),
            "Reserved reason should show transitive chain: {:?}",
            plan_trans.reserved_invitations
        );

        // (c) Owns neither Book X nor Book Y -> ordered chain is [Shi -> Book of Shi, Puppets -> Book of Puppets]
        snap.unburned_drop_books.clear();
        let chain = resolve_stage_prereq_chain(&db, &snap, &abno).expect("Blocked Abno chain");
        assert_eq!(chain.steps.len(), 2);
        assert_eq!(chain.steps[0].stage_id, stg_a);
        assert_eq!(chain.steps[0].drops_book_id, bx);
        assert_eq!(chain.steps[1].stage_id, stg_b);
        assert_eq!(chain.steps[1].drops_book_id, by);
    }

    #[test]
    fn real_save_full_checkup_snapshot() {
        let (Some(game_dir), Some(save_path)) = (default_game_dir(), default_save_path()) else {
            return;
        };
        let cache_dir = std::env::temp_dir().join("ruina_sim_test_cache");
        let (db, _) = load_or_extract_database(&game_dir, &cache_dir, "en", false).unwrap();
        let save = SaveFile::load(&save_path).unwrap();
        let snap = &save.snapshot;

        println!("=== REAL SAVE CHECKUP ===");
        println!("Chapter={} OpenedFloors={:?} OwnedKPInstances={} UniqueCards={}",
            snap.chapter, snap.opened_sephirah, snap.owned_books.len(), snap.total_owned_cards.len());
        for &seph in &Sephirah::ALL {
            if let Some(f) = snap.floors.get(&seph) {
                let open = snap.opened_sephirah.contains(&seph);
                let libs = snap.unlocked_librarians(seph);
                println!("FLOOR {:?}: open={} lv={} libs={} missions={:?}",
                    seph, open, f.level, libs, f.mission_counts);
            }
        }
        let mut unb: Vec<_> = snap.unburned_drop_books.iter().filter(|(_, n)| **n > 0).collect();
        unb.sort_by_key(|(id, _)| id.id);
        for (id, n) in &unb {
            let name = db.drop_books.get(id).map(|b| b.name.as_str()).unwrap_or("?");
            println!("UNBURNED: {} ({}) x{}", id.id, name, n);
        }
        let mut kp_groups: std::collections::HashMap<i32, (String, usize, i32, i32, i32, i32)> = std::collections::HashMap::new();
        for ob in &snap.owned_books {
            if let Some(kp) = db.key_pages.get(&ob.book_id)
                && (kp.chapter >= 4 || kp.rarity >= ruina_core::Rarity::Unique)
            {
                let e = kp_groups.entry(kp.id.id).or_insert_with(|| (kp.name.clone(), 0, kp.hp, kp.bp, kp.speed_dice, kp.chapter));
                e.1 += 1;
            }
        }
        let mut kps: Vec<_> = kp_groups.into_iter().collect();
        kps.sort_by_key(|(_, (_, _, hp, bp, sd, ch))| (std::cmp::Reverse(*ch), std::cmp::Reverse(*sd), std::cmp::Reverse(*hp + *bp)));
        for (id, (name, cnt, hp, bp, sd, ch)) in kps.iter().take(20) {
            println!("TOP_KP: {} '{}' x{} (Ch.{} HP={} BP={} SpeedDice={})", id, name, cnt, ch, hp, bp, sd);
        }

        let plan = plan_book_burns(&db, snap, None, 1, false);
        println!("BURN_SUGGESTIONS={} RESERVED_BOOKS={}", plan.suggestions.len(), plan.reserved_invitations.len());
        for s in &plan.suggestions {
            println!("  BURN_SAFE: {} x{}/{} ({})", s.book_name, s.burnable_copies, s.owned_copies, s.note);
        }
        for r in &plan.reserved_invitations {
            println!("  KEEP_BOOK: {} ({}/{}) -> {:?}", r.book_name, r.kept_copies, r.owned_copies, r.needed_by_stages);
        }
        println!("BLOCKED_CHAINS={}", plan.blocked_chains.len());
        for ch in &plan.blocked_chains {
            let steps_str: Vec<String> = ch.steps.iter().enumerate().map(|(i, s)| {
                let via = if s.uses_books.is_empty() { String::new() } else { format!(" using {}", s.uses_books.join(" + ")) };
                format!("{}. {}{} -> {}", i + 1, s.stage_name, via, s.drops_book_name)
            }).collect();
            println!("  BLOCKED: [{}] {} | missing={:?} | steps={:?} | note={:?}",
                ch.goal_badge, ch.goal_name, ch.missing_books, steps_str, ch.note);
        }
        for sid in [206001, 201004, 210003, 205002] {
            if let Some(stg) = db.stages.get(&LorId::vanilla(sid)) {
                let seph = db
                    .floor_levels
                    .iter()
                    .find(|f| f.stage_id == sid)
                    .map(|f| f.sephirah)
                    .unwrap_or(Sephirah::Keter);
                let opt = optimize_floor_squad(&db, snap, seph, Playstyle::SmartAuto, Some(stg), &[false; 5], false);
                let sim = simulate_squad_vs_stage(&db, &opt.optimal_squad, Some(stg), 80, true);
                let warn = assess_squad_readiness(&db, snap, &opt.optimal_squad, stg, &sim, &plan);
                let lib_kps: Vec<String> = opt.optimal_squad.librarians.iter().map(|l| {
                    format!("{}:{}", l.name, db.book_name(&l.key_page_id))
                }).collect();
                println!("ABNO_GEAR {}: floor={:?} squad=[{}] warn={:?}", sid, seph, lib_kps.join(", "), warn);
            }
        }
        let _ = std::fs::remove_dir_all(&cache_dir);
    }

    #[test]
    fn shi_hp_penalty_hauler_sustain_and_alriune_chain() {
        let (Some(game_dir), Some(save_path)) = (default_game_dir(), default_save_path()) else {
            return;
        };
        let cache_dir = std::env::temp_dir().join("ruina_sim_test_cache");
        let (db, _) = load_or_extract_database(&game_dir, &cache_dir, "en", false).unwrap();
        let save = SaveFile::load(&save_path).unwrap();
        let snap = &save.snapshot;

        for (sid, seph, label) in [
            (201004, Sephirah::Malkuth, "REBUILT_201004"),
            (206001, Sephirah::Gebura, "REBUILT_206001"),
        ] {
            let stg = db.stages.get(&LorId::vanilla(sid)).expect("Abno stage");
            let opt = optimize_floor_squad(&db, snap, seph, Playstyle::SmartAuto, Some(stg), &[false; 5], false);
            let mut saw_hauler = false;
            for l in &opt.optimal_squad.librarians {
                let mut pnames = Vec::new();
                for pid in &l.attributed_passive_ids {
                    if let Some(pd) = db.passives.get(pid) {
                        let low = pd.desc.to_ascii_lowercase();
                        assert!(
                            !low.contains("less hp"),
                            "{} must not attribute HP-penalty passive {} ({})",
                            l.name,
                            pd.name,
                            pd.desc
                        );
                        if pd.name.contains("Hauler") {
                            saw_hauler = true;
                        }
                        pnames.push(format!("{}({})", pd.name, pd.cost));
                    }
                }
                println!("{}: {}: {} | Passives=[{}]", label, l.name, db.book_name(&l.key_page_id), pnames.join(", "));
            }
            assert!(saw_hauler, "{label} should attribute Health Hauler or Mind Hauler on long Abno fights");
        }

        let mut alriune_snap = snap.clone();
        alriune_snap.cleared_stages.remove(&LorId::vanilla(204004));
        alriune_snap.unburned_drop_books.remove(&LorId::vanilla(240023));
        if let Some(nf) = alriune_snap.floors.get_mut(&Sephirah::Netzach) {
            nf.level = 4;
            nf.mission_counts.insert(3, 0);
        }
        let alriune = resolve_stage_prereq_chain(&db, &alriune_snap, &LorId::vanilla(204004))
            .expect("Alriune blocked chain");
        assert!(
            alriune.steps.iter().any(|s| s.stage_id.id == 40008 && s.drops_book_id.id == 240023),
            "Alriune chain should resolve Unstable Book of the Crying Children to The Crying Children (40008): {:?}",
            alriune.steps
        );
        let _ = std::fs::remove_dir_all(&cache_dir);
    }

    #[test]
    fn keep_one_baseline_and_strengthen_tiers_test() {
        use ruina_core::{
            CardRange, CombatPage, DropBookDef, EnemyUnitDef, GameDatabase, KeyPage, Rarity,
            ResistSet, StageDef, StageWaveDef,
        };
        use ruina_save::SaveSnapshot;

        let mut db = GameDatabase::default();
        let b_idle = LorId::vanilla(210099);
        let b_upg = LorId::vanilla(240099);
        let b_col = LorId::vanilla(210098);
        let kp_upg = LorId::vanilla(240099);
        let kp_col = LorId::vanilla(210098);
        let cp_col = LorId::vanilla(210098);
        db.key_pages.insert(
            kp_upg.clone(),
            KeyPage {
                id: kp_upg.clone(),
                text_id: 240099,
                name: "Boss Carry Page".into(),
                book_icon: String::new(),
                character_skin: String::new(),
                rarity: Rarity::Unique,
                chapter: 5,
                episode: 1,
                range_type: String::new(),
                hp: 90,
                bp: 45,
                speed_min: 2,
                speed_max: 6,
                speed_dice: 2,
                passive_cost: 6,
                resists: ResistSet::default(),
                passives: Vec::new(),
                only_cards: Vec::new(),
                categories: Vec::new(),
                is_enemy_only: false,
                can_equip: true,
                equip_limit: 1,
            },
        );
        db.key_pages.insert(
            kp_col.clone(),
            KeyPage {
                id: kp_col.clone(),
                text_id: 210098,
                name: "Early Fixer Page".into(),
                book_icon: String::new(),
                character_skin: String::new(),
                rarity: Rarity::Common,
                chapter: 1,
                episode: 1,
                range_type: String::new(),
                hp: 30,
                bp: 15,
                speed_min: 1,
                speed_max: 4,
                speed_dice: 1,
                passive_cost: 0,
                resists: ResistSet::default(),
                passives: Vec::new(),
                only_cards: Vec::new(),
                categories: Vec::new(),
                is_enemy_only: false,
                can_equip: true,
                equip_limit: 4,
            },
        );
        db.combat_pages.insert(
            cp_col.clone(),
            CombatPage {
                id: cp_col.clone(),
                name: "Filler Swing".into(),
                artwork: String::new(),
                rarity: Rarity::Common,
                range: CardRange::Near,
                cost: 1,
                chapter: 1,
                priority: 0,
                script: String::new(),
                script_desc: String::new(),
                options: Vec::new(),
                dice: Vec::new(),
                mechanics: ruina_core::CilMechanics::default(),
                is_collectible: true,
                is_ego_or_special: false,
            },
        );
        db.drop_books.insert(
            b_idle.clone(),
            DropBookDef {
                id: b_idle.clone(),
                name: "Book of Old Boss".into(),
                chapter: 1,
                book_icon: String::new(),
                equip_prob: 0.5,
                equip_drops: Vec::new(),
                card_drops: Vec::new(),
            },
        );
        db.drop_books.insert(
            b_upg.clone(),
            DropBookDef {
                id: b_upg.clone(),
                name: "Book of Ch5 Boss".into(),
                chapter: 5,
                book_icon: String::new(),
                equip_prob: 0.5,
                equip_drops: vec![kp_upg.clone()],
                card_drops: Vec::new(),
            },
        );
        db.drop_books.insert(
            b_col.clone(),
            DropBookDef {
                id: b_col.clone(),
                name: "Book of Early Stage".into(),
                chapter: 1,
                book_icon: String::new(),
                equip_prob: 0.5,
                equip_drops: vec![kp_col.clone()],
                card_drops: vec![cp_col.clone()],
            },
        );
        db.enemy_units.insert(
            LorId::vanilla(1),
            EnemyUnitDef {
                id: LorId::vanilla(1),
                name: "E1".into(),
                book_id: kp_col.clone(),
                deck_id: LorId::vanilla(1),
                drop_table: vec![(1.0, b_col.clone())],
            },
        );
        db.enemy_units.insert(
            LorId::vanilla(2),
            EnemyUnitDef {
                id: LorId::vanilla(2),
                name: "E2".into(),
                book_id: kp_upg.clone(),
                deck_id: LorId::vanilla(1),
                drop_table: vec![(1.0, b_upg.clone())],
            },
        );
        let stg_early = LorId::vanilla(10099);
        let stg_boss = LorId::vanilla(40099);
        db.stages.insert(
            stg_early.clone(),
            StageDef {
                id: stg_early.clone(),
                name: "Early Reception".into(),
                chapter: 1,
                floor_num: 1,
                is_creature: false,
                is_normal_invitation: false,
                map_info: String::new(),
                invitation_books: Vec::new(),
                invitation_value: None,
                waves: vec![StageWaveDef {
                    units: vec![LorId::vanilla(1)],
                    available_number: 0,
                }],
                reward_books: Vec::new(),
                floor_only: Vec::new(),
                except_floor: Vec::new(),
                condition_stages: Vec::new(),
            },
        );
        db.stages.insert(
            stg_boss.clone(),
            StageDef {
                id: stg_boss.clone(),
                name: "Late Boss".into(),
                chapter: 5,
                floor_num: 1,
                is_creature: false,
                is_normal_invitation: false,
                map_info: String::new(),
                invitation_books: Vec::new(),
                invitation_value: None,
                waves: vec![StageWaveDef {
                    units: vec![LorId::vanilla(2)],
                    available_number: 0,
                }],
                reward_books: Vec::new(),
                floor_only: Vec::new(),
                except_floor: Vec::new(),
                condition_stages: Vec::new(),
            },
        );

        let mut snap = SaveSnapshot {
            version: "1.1.0.6a13".into(),
            chapter: 5,
            opened_sephirah: vec![Sephirah::Keter],
            cleared_stages: std::collections::HashMap::new(),
            unlocked_stages: Vec::new(),
            unequipped_cards: std::collections::HashMap::new(),
            total_owned_cards: std::collections::HashMap::new(),
            owned_books: Vec::new(),
            unburned_drop_books: std::collections::HashMap::new(),
            drop_boxes: std::collections::HashMap::new(),
            floors: std::collections::HashMap::new(),
            story_seen: Vec::new(),
            blue_primary_active: false,
            locked_ensemble_floors: Vec::new(),
        };
        snap.cleared_stages.insert(stg_early.clone(), 1);
        snap.cleared_stages.insert(stg_boss.clone(), 1);

        // (a) Keep-1 baseline: 1 copy with zero recipes stays unburnable; 3 copies burns only 2
        snap.unburned_drop_books.insert(b_idle.clone(), 1);
        let p1 = plan_book_burns(&db, &snap, None, 1, false);
        assert!(p1.suggestions.is_empty());
        assert!(p1.reserved_invitations.iter().any(|r| {
            r.drop_book_id == b_idle && r.kept_copies == 1 && r.needed_by_stages == vec!["safety reserve".to_string()]
        }));
        snap.unburned_drop_books.insert(b_idle.clone(), 3);
        let p3 = plan_book_burns(&db, &snap, None, 1, false);
        assert_eq!(p3.suggestions[0].burnable_copies, 2);

        // (b) Strengthen Tier 1 (PowerUpgrade) and Tier 2 (Collection)
        snap.owned_books.push(ruina_save::OwnedBookInstance {
            book_id: kp_col.clone(),
            instance_id: 1,
            locked: false,
            equipped_to_book_instance_id: 0,
            donor_book_instance_ids: Vec::new(),
            deck: Vec::new(),
            passives: Vec::new(),
            is_black_silence: false,
        });
        let targets = compute_strengthen_targets(&db, &snap);
        assert_eq!(targets.len(), 2);
        assert_eq!(targets[0].stage_id, stg_boss);
        assert_eq!(targets[0].tier, StrengthenTier::PowerUpgrade);
        assert_eq!(targets[1].stage_id, stg_early);
        assert_eq!(targets[1].tier, StrengthenTier::Collection);

        // (c) Real save check: print top Strengthen recommendations and verify Keep-1 invariant
        if let (Some(game_dir), Some(save_path)) = (default_game_dir(), default_save_path()) {
            let cache_dir = std::env::temp_dir().join("ruina_sim_test_cache");
            let (rdb, _) = load_or_extract_database(&game_dir, &cache_dir, "en", false).unwrap();
            let rsave = SaveFile::load(&save_path).unwrap();
            let rplan = plan_book_burns(&rdb, &rsave.snapshot, None, 1, false);
            for s in &rplan.suggestions {
                assert!(
                    s.owned_copies.saturating_sub(s.burnable_copies) >= 1,
                    "Burn suggestion for {} would burn last copy",
                    s.book_name
                );
            }
            let real_targets = compute_strengthen_targets(&rdb, &rsave.snapshot);
            assert!(!real_targets.is_empty(), "Strengthen list should not be empty");
            for (i, t) in real_targets.iter().take(8).enumerate() {
                println!(
                    "STRENGTHEN_{}: [Ch.{} {:?}] {} ({}/{}) invite_now={} | KP={:?} | CP={:?}",
                    i + 1,
                    t.chapter,
                    t.tier,
                    t.stage_name,
                    t.collected_rewards,
                    t.total_rewards,
                    t.has_invite_now,
                    t.missing_key_pages,
                    t.missing_combat_pages.iter().take(3).collect::<Vec<_>>()
                );
            }
            let _ = std::fs::remove_dir_all(&cache_dir);
        }
    }
}
