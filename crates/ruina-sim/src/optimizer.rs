use crate::progression::floor_abno_readiness;
use ruina_core::{
    max_passive_attribution_cost, BehaviourDetail, BehaviourType, CardRange, CombatPage,
    FloorSquad, GameDatabase, KeyPage, LibrarianBuild, LorId, PassiveDef, Playstyle, ResistLevel,
    Sephirah, StageDef,
};
use ruina_save::{OwnedBookInstance, SaveSnapshot};
use serde::{Deserialize, Serialize};
use std::collections::{HashMap, HashSet};

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DiffLine {
    pub librarian: String,
    pub category: &'static str, // "Key Page" | "Passive" | "Card Swap"
    pub summary: String,
    pub reason: String,
}

#[derive(Debug, Clone)]
pub struct OptimizationResult {
    pub current_squad: FloorSquad,
    pub optimal_squad: FloorSquad,
    pub diffs: Vec<DiffLine>,
    pub floor_synergy_note: String,
}

#[derive(Debug, Clone)]
struct TargetProfile {
    slash_mult: f32,
    pierce_mult: f32,
    blunt_mult: f32,
    avg_stagger_resist_mult: f32,
    enemy_attack_pref: [f32; 3], // slash, pierce, blunt incoming weights
    prefer_block_over_evade: bool,
    long_fight: bool,
    enemy_has_mass_attack: bool,
    enemy_mass_summation_threshold: f32,
    enemy_mass_individual_max: f32,
    enemy_has_ranged: bool,
    enemy_max_speed_dice: i32,
    total_enemies: usize,
}

impl Default for TargetProfile {
    fn default() -> Self {
        Self {
            slash_mult: 1.0,
            pierce_mult: 1.0,
            blunt_mult: 1.0,
            avg_stagger_resist_mult: 1.0,
            enemy_attack_pref: [1.0, 1.0, 1.0],
            prefer_block_over_evade: false,
            long_fight: false,
            enemy_has_mass_attack: false,
            enemy_mass_summation_threshold: 0.0,
            enemy_mass_individual_max: 0.0,
            enemy_has_ranged: false,
            enemy_max_speed_dice: 1,
            total_enemies: 3,
        }
    }
}

pub fn build_current_squad(
    db: &GameDatabase,
    snap: &SaveSnapshot,
    seph: Sephirah,
    pinned_units: &[bool],
) -> FloorSquad {
    let count = snap.unlocked_librarians(seph).max(1);
    let mut librarians = Vec::with_capacity(count);
    if let Some(fl) = snap.floors.get(&seph) {
        for (idx, u) in fl.units.iter().take(count).enumerate() {
            let book = snap
                .owned_books
                .iter()
                .find(|b| b.instance_id == u.book_instance_id);
            let (kp_id, kp_inst, donors, passives, passive_sources, deck) = if let Some(b) = book {
                let ps: Vec<LorId> = b
                    .passives
                    .iter()
                    .filter(|p| {
                        p.current_id.id > 0
                            && p.current_id.id != 9_999_999
                            && (p.prev_id.id == 9_999_999 || p.receive_instance_id != b.instance_id)
                    })
                    .map(|p| p.current_id.clone())
                    .collect();
                let p_src: Vec<(LorId, i32)> = b
                    .passives
                    .iter()
                    .filter(|p| {
                        p.current_id.id > 0
                            && p.current_id.id != 9_999_999
                            && (p.prev_id.id == 9_999_999 || p.receive_instance_id != b.instance_id)
                    })
                    .map(|p| (p.current_id.clone(), p.receive_instance_id))
                    .collect();
                (
                    b.book_id.clone(),
                    b.instance_id,
                    b.donor_book_instance_ids.clone(),
                    ps,
                    p_src,
                    b.deck.iter().take(9).cloned().collect(),
                )
            } else {
                (
                    LorId::vanilla(10),
                    -1,
                    Vec::new(),
                    Vec::new(),
                    Vec::new(),
                    u.default_deck.clone(),
                )
            };
            let resolved_name = if u.name_id >= 0
                && (u.name.is_empty() || u.name == "Unknown")
            {
                db.librarian_name_presets
                    .get(&u.name_id)
                    .cloned()
                    .unwrap_or_else(|| format!("Librarian {}", idx + 1))
            } else {
                u.name.clone()
            };
            librarians.push(LibrarianBuild {
                unit_index: idx,
                name: resolved_name,
                pinned: pinned_units.get(idx).copied().unwrap_or(false),
                key_page_id: kp_id,
                key_page_instance_id: kp_inst,
                attributed_donor_instances: donors,
                attributed_passive_ids: passives,
                attributed_passive_sources: passive_sources,
                deck,
            });
        }
    }
    FloorSquad {
        sephirah: seph,
        librarians,
    }
}

pub fn optimize_floor_squad(
    db: &GameDatabase,
    snap: &SaveSnapshot,
    seph: Sephirah,
    mode: Playstyle,
    target_stage: Option<&StageDef>,
    pinned_units: &[bool],
    theorycraft_all: bool,
) -> OptimizationResult {
    let current_squad = build_current_squad(db, snap, seph, pinned_units);
    let target = build_target_profile(db, target_stage);
    let (floor_bias, synergy_note) = sephirah_synergy_bias(db, snap, seph);

    // 1. Track global pool: cards & key pages already locked by pinned librarians or equipped on OTHER floors.
    let mut available_cards = if theorycraft_all {
        let mut all = HashMap::new();
        for (id, c) in &db.combat_pages {
            if c.is_collectible && (c.chapter <= snap.chapter || theorycraft_all) {
                all.insert(id.clone(), c.rarity.max_deck_copies() * 5);
            }
        }
        all
    } else {
        snap.total_owned_cards.clone()
    };

    // Every reception may borrow the best gear from non-participating idle floors and unequipped books;
    // only pinned librarians, locked Patron Key Pages, and Purple Tear extra stances lock gear/cards up front.
    let mut locked_instances: HashSet<i32> = HashSet::new();
    reserve_locked_books_and_extra_stances(
        db,
        snap,
        &mut locked_instances,
        &mut available_cards,
        theorycraft_all,
    );

    // Reserve pinned librarians and locked Patrons (Binah/Black Silence/fixed decks) on this floor
    let mut optimal_libs = current_squad.librarians.clone();
    let mut locked_patrons = vec![false; optimal_libs.len()];
    for (idx, lib) in optimal_libs.iter().enumerate() {
        let locked_patron = is_locked_patron_librarian(db, snap, seph, lib);
        locked_patrons[idx] = locked_patron;
        if lib.pinned || locked_patron {
            if lib.key_page_instance_id > 0 {
                locked_instances.insert(lib.key_page_instance_id);
            }
            if lib.pinned {
                for &d in &lib.attributed_donor_instances {
                    locked_instances.insert(d);
                }
            }
            if !theorycraft_all && (lib.pinned || lib.key_page_instance_id > 0) {
                for cid in &lib.deck {
                    if let Some(cnt) = available_cards.get_mut(cid) {
                        *cnt = cnt.saturating_sub(1);
                    }
                }
            }
        }
    }

    // 2. Assign best Key Pages to unpinned, unlocked librarians
    let discard_cards_available = count_discard_cards(db, &available_cards);
    let mut candidate_books: Vec<(&OwnedBookInstance, &KeyPage, f32)> = snap
        .owned_books
        .iter()
        .filter(|b| !b.is_black_silence && b.instance_id > 0 && !locked_instances.contains(&b.instance_id))
        .filter_map(|b| {
            let kp = db.key_pages.get(&b.book_id)?;
            if !kp.can_equip || is_fixed_deck_kp(kp) {
                return None;
            }
            let s = score_key_page(db, kp, &target, &floor_bias, mode, discard_cards_available);
            Some((b, kp, s))
        })
        .collect();
    candidate_books.sort_by(|a, b| b.2.total_cmp(&a.2));

    for (idx, lib) in optimal_libs.iter_mut().enumerate() {
        if lib.pinned || locked_patrons[idx] {
            continue;
        }
        if let Some((best_b, _, _)) = candidate_books
            .iter()
            .find(|(b, kp, _)| {
                !locked_instances.contains(&b.instance_id)
                    && can_unit_equip_key_page(kp, seph, lib.unit_index)
            })
        {
            lib.key_page_id = best_b.book_id.clone();
            lib.key_page_instance_id = best_b.instance_id;
            locked_instances.insert(best_b.instance_id);
        }
    }

    // 3. Attribute best Passives from remaining unused donor books
    for lib in &mut optimal_libs {
        if lib.pinned {
            continue;
        }
        let Some(kp) = db.key_pages.get(&lib.key_page_id) else {
            continue;
        };
        let discard_ready = key_page_is_discard_dependent(db, kp) && discard_cards_available >= 2;
        let (donors, passives, passive_sources) = pick_best_passives(
            db,
            kp,
            snap.chapter,
            &snap.owned_books,
            &mut locked_instances,
            &floor_bias,
            mode,
            target.total_enemies,
            target.long_fight,
            discard_ready,
        );
        lib.attributed_donor_instances = donors;
        lib.attributed_passive_ids = passives;
        lib.attributed_passive_sources = passive_sources;
    }

    // 4. Build optimal 9-card decks simultaneously across unpinned, non-fixed librarians
    for (idx, lib) in optimal_libs.iter_mut().enumerate() {
        if lib.pinned || locked_patrons[idx] {
            continue;
        }
        let kp = db.key_pages.get(&lib.key_page_id);
        let deck = build_optimal_deck(
            db,
            kp,
            &lib.attributed_passive_ids,
            &mut available_cards,
            &target,
            &floor_bias,
            mode,
            snap.chapter,
            theorycraft_all,
        );
        lib.deck = deck;
    }

    let optimal_squad = FloorSquad {
        sephirah: seph,
        librarians: optimal_libs,
    };
    let diffs = compute_squad_diffs(db, &current_squad, &optimal_squad, &target, mode);

    OptimizationResult {
        current_squad,
        optimal_squad,
        diffs,
        floor_synergy_note: synergy_note,
    }
}

#[derive(Debug, Clone, Default)]
struct FloorBias {
    slash_w: f32,
    pierce_w: f32,
    blunt_w: f32,
    block_w: f32,
    evade_w: f32,
    burn_w: f32,
    bleed_w: f32,
    smoke_w: f32,
    charge_w: f32,
}

fn sephirah_synergy_bias(db: &GameDatabase, snap: &SaveSnapshot, seph: Sephirah) -> (FloorBias, String) {
    let mut b = FloorBias {
        slash_w: 1.0,
        pierce_w: 1.0,
        blunt_w: 1.0,
        block_w: 1.0,
        evade_w: 1.0,
        burn_w: 1.0,
        bleed_w: 1.0,
        smoke_w: 1.0,
        charge_w: 1.0,
    };
    let fl_lvl = snap.floors.get(&seph).map(|f| f.level).unwrap_or(1);
    let abno_count = db
        .abno_cards
        .iter()
        .filter(|a| a.sephirah == seph && a.floor_level <= fl_lvl)
        .count();

    match seph {
        Sephirah::Malkuth => b.burn_w = 1.35,
        Sephirah::Yesod => b.blunt_w = 1.45,
        Sephirah::Hod => {
            b.slash_w = 1.25;
            b.bleed_w = 1.45;
        }
        Sephirah::Netzach => {
            b.pierce_w = 1.35;
            b.evade_w = 1.25;
        }
        Sephirah::Gebura => b.slash_w = 1.35,
        Sephirah::Binah => b.pierce_w = 1.25,
        Sephirah::Hokma => b.block_w = 1.5,
        _ => {}
    }

    let note = format!(
        "{} Lv{} ({} Abno pages): {}",
        seph.short_name(),
        fl_lvl,
        abno_count,
        seph.plain_english_guide()
    );
    (b, note)
}

#[derive(Debug, Clone)]
pub struct FloorRecommendation {
    pub floor: Sephirah,
    pub backup_floor: Option<Sephirah>,
    pub reason: String,
    pub mission_note: Option<String>,
    pub locked_by_abno: bool,
}

#[derive(Debug, Clone)]
struct RankedFloor {
    floor: Sephirah,
    libs: usize,
    lvl: i32,
    synergy: f32,
    score: f32,
}

fn rank_unlocked_floors(
    db: &GameDatabase,
    snap: &SaveSnapshot,
    target_stage: Option<&StageDef>,
) -> Vec<RankedFloor> {
    let mut unlocked: Vec<Sephirah> = Sephirah::ALL
        .iter()
        .copied()
        .filter(|s| snap.opened_sephirah.contains(s))
        .collect();
    if unlocked.is_empty() {
        unlocked.push(Sephirah::Keter);
    }

    let target = build_target_profile(db, target_stage);
    let multi_wave = target_stage.is_some_and(|s| s.waves.len() > 1);

    let mut ranked: Vec<RankedFloor> = unlocked
        .into_iter()
        .map(|f| {
            let libs = snap.unlocked_librarians(f).max(1);
            let lvl = snap.floors.get(&f).map(|fl| fl.level).unwrap_or(1);
            let abnos = db
                .abno_cards
                .iter()
                .filter(|a| a.sephirah == f && a.floor_level <= lvl)
                .count();
            let (bias, _) = sephirah_synergy_bias(db, snap, f);
            let synergy = (bias.slash_w - 1.0) * target.slash_mult * 14.0
                + (bias.pierce_w - 1.0) * target.pierce_mult * 14.0
                + (bias.blunt_w - 1.0) * target.blunt_mult * 14.0
                + (bias.block_w - 1.0)
                    * if target.prefer_block_over_evade { 16.0 } else { 6.0 }
                + if multi_wave && matches!(f, Sephirah::Netzach | Sephirah::Malkuth) {
                    4.0
                } else {
                    0.0
                }
                + if f == Sephirah::Keter { 4.0 } else { 0.0 };
            let score = (libs as f32) * 100.0 + (lvl as f32) * 18.0 + (abnos as f32) * 2.5 + synergy;
            RankedFloor {
                floor: f,
                libs,
                lvl,
                synergy,
                score,
            }
        })
        .collect();

    ranked.sort_by(|a, b| b.score.total_cmp(&a.score));
    ranked
}

pub fn select_best_floor(
    db: &GameDatabase,
    snap: &SaveSnapshot,
    target_stage: Option<&StageDef>,
) -> FloorRecommendation {
    if let Some(stg) = target_stage
        && let Some(fl) = db.floor_levels.iter().find(|f| f.stage_id == stg.id.id)
    {
        return FloorRecommendation {
            floor: fl.sephirah,
            backup_floor: None,
            reason: format!("Locked to {} — Floor Abnormality battle", fl.sephirah.short_name()),
            mission_note: None,
            locked_by_abno: true,
        };
    }

    let ranked = rank_unlocked_floors(db, snap, target_stage);
    let best = &ranked[0];
    let second = ranked.get(1);
    let enemy_count = target_stage
        .map(|s| s.waves.iter().map(|w| w.units.len()).max().unwrap_or(0))
        .unwrap_or(0);
    let allow_backup = target_stage.is_some_and(|s| s.floor_num > 1 && !s.is_creature);
    let backup_floor = if allow_backup { second.map(|s| s.floor) } else { None };

    let reason = if let Some(sec) = second
        && best.libs > sec.libs
    {
        if enemy_count >= 2 {
            format!(
                "Auto-picked {}: {} librarians vs {}'s {} — best for {}-enemy fight",
                best.floor.short_name(),
                best.libs,
                sec.floor.short_name(),
                sec.libs,
                enemy_count
            )
        } else {
            format!(
                "Auto-picked {}: {} librarians vs {}'s {} — strongest squad",
                best.floor.short_name(),
                best.libs,
                sec.floor.short_name(),
                sec.libs
            )
        }
    } else if let Some(sec) = second
        && best.synergy > sec.synergy + 1.0
    {
        let fit = match best.floor {
            Sephirah::Yesod => "Blunt advantage",
            Sephirah::Hod | Sephirah::Gebura => "Slash/Bleed advantage",
            Sephirah::Netzach | Sephirah::Binah => "Pierce/sustain advantage",
            Sephirah::Malkuth => "Burn/sustain fit",
            Sephirah::Hokma => "Block/defense advantage",
            _ => "all-round power",
        };
        format!(
            "Auto-picked {}: {} ({} librarians, Lv{})",
            best.floor.short_name(),
            fit,
            best.libs,
            best.lvl
        )
    } else {
        format!(
            "Auto-picked {}: {} librarian(s), Lv{}",
            best.floor.short_name(),
            best.libs,
            best.lvl
        )
    };

    let mut mission_note = None;
    if let Some(stg) = target_stage {
        let easy_or_farm = snap.is_stage_cleared(&stg.id)
            || stg.chapter < snap.chapter
            || (stg.chapter == 1 && enemy_count <= 2);
        if easy_or_farm {
            for r in &ranked {
                if r.floor == best.floor {
                    continue;
                }
                let (ready, done, total) = floor_abno_readiness(db, snap, r.floor, r.lvl);
                if !ready && total > 0 {
                    mission_note = Some(format!(
                        "Tip: Easy/farmable stage — good chance to bring {} to progress its floor missions ({done}/{total}).",
                        r.floor.short_name()
                    ));
                    break;
                }
            }
        }
    }

    FloorRecommendation {
        floor: best.floor,
        backup_floor,
        reason,
        mission_note,
        locked_by_abno: false,
    }
}

pub fn pick_backup_floors(
    db: &GameDatabase,
    snap: &SaveSnapshot,
    primary_floor: Sephirah,
    target_stage: Option<&StageDef>,
) -> Vec<Sephirah> {
    let Some(stg) = target_stage else {
        return Vec::new();
    };
    if stg.floor_num <= 1 || stg.is_creature {
        return Vec::new();
    }
    let want = (stg.floor_num - 1).max(0) as usize;
    rank_unlocked_floors(db, snap, target_stage)
        .into_iter()
        .filter(|r| r.floor != primary_floor)
        .take(want)
        .map(|r| r.floor)
        .collect()
}

/// Equips `backup_floors` (up to `stage.floor_num - 1`) strictly from leftover gear not used
/// by `primary_squad` or prior backup floors, borrowing freely from idle non-participating floors.
pub fn optimize_backup_floor_squads(
    db: &GameDatabase,
    snap: &SaveSnapshot,
    primary_squad: &FloorSquad,
    backup_floors: &[Sephirah],
    mode: Playstyle,
    target_stage: Option<&StageDef>,
    theorycraft_all: bool,
) -> Vec<FloorSquad> {
    if backup_floors.is_empty() {
        return Vec::new();
    }

    let target = build_target_profile(db, target_stage);
    let mut available_cards = if theorycraft_all {
        let mut all = HashMap::new();
        for (id, c) in &db.combat_pages {
            if c.is_collectible && (c.chapter <= snap.chapter || theorycraft_all) {
                all.insert(id.clone(), c.rarity.max_deck_copies() * 5);
            }
        }
        all
    } else {
        snap.total_owned_cards.clone()
    };

    let mut locked_instances: HashSet<i32> = HashSet::new();
    reserve_locked_books_and_extra_stances(
        db,
        snap,
        &mut locked_instances,
        &mut available_cards,
        theorycraft_all,
    );
    let lock_squad = |sq: &FloorSquad,
                      locked: &mut HashSet<i32>,
                      cards: &mut HashMap<LorId, usize>| {
        for lib in &sq.librarians {
            if lib.key_page_instance_id > 0 {
                locked.insert(lib.key_page_instance_id);
            }
            for &d in &lib.attributed_donor_instances {
                locked.insert(d);
            }
            if !theorycraft_all {
                for cid in &lib.deck {
                    if let Some(cnt) = cards.get_mut(cid) {
                        *cnt = cnt.saturating_sub(1);
                    }
                }
            }
        }
    };
    lock_squad(primary_squad, &mut locked_instances, &mut available_cards);

    let mut out = Vec::new();
    for &backup_floor in backup_floors {
        if backup_floor == primary_squad.sephirah || !snap.opened_sephirah.contains(&backup_floor) {
            continue;
        }
        let (floor_bias, _) = sephirah_synergy_bias(db, snap, backup_floor);
        let discard_cards_available = count_discard_cards(db, &available_cards);
        let mut candidate_books: Vec<(&OwnedBookInstance, &KeyPage, f32)> = snap
            .owned_books
            .iter()
            .filter(|b| !b.is_black_silence && b.instance_id > 0 && !locked_instances.contains(&b.instance_id))
            .filter_map(|b| {
                let kp = db.key_pages.get(&b.book_id)?;
                if !kp.can_equip || is_fixed_deck_kp(kp) {
                    return None;
                }
                Some((b, kp, score_key_page(db, kp, &target, &floor_bias, mode, discard_cards_available)))
            })
            .collect();
        candidate_books.sort_by(|a, b| b.2.total_cmp(&a.2));

        let template = build_current_squad(db, snap, backup_floor, &[]);
        let mut equipped_libs = Vec::new();

        for mut lib in template.librarians {
            if is_locked_patron_librarian(db, snap, backup_floor, &lib) {
                if !theorycraft_all && lib.key_page_instance_id > 0 {
                    for cid in &lib.deck {
                        if let Some(cnt) = available_cards.get_mut(cid) {
                            *cnt = cnt.saturating_sub(1);
                        }
                    }
                }
                continue;
            }
            let Some((best_b, kp, _)) = candidate_books
                .iter()
                .find(|(b, kp, _)| {
                    !locked_instances.contains(&b.instance_id)
                        && can_unit_equip_key_page(kp, backup_floor, lib.unit_index)
                })
                .copied()
            else {
                break;
            };

            let mut trial_locked = locked_instances.clone();
            trial_locked.insert(best_b.instance_id);
            let discard_ready = key_page_is_discard_dependent(db, kp) && discard_cards_available >= 2;
            let (donors, passives, passive_sources) = pick_best_passives(
                db,
                kp,
                snap.chapter,
                &snap.owned_books,
                &mut trial_locked,
                &floor_bias,
                mode,
                target.total_enemies,
                target.long_fight,
                discard_ready,
            );
            let mut trial_cards = available_cards.clone();
            let deck = build_optimal_deck(
                db,
                Some(kp),
                &passives,
                &mut trial_cards,
                &target,
                &floor_bias,
                mode,
                snap.chapter,
                theorycraft_all,
            );
            if deck.len() == 9 {
                locked_instances = trial_locked;
                available_cards = trial_cards;
                lib.key_page_id = best_b.book_id.clone();
                lib.key_page_instance_id = best_b.instance_id;
                lib.attributed_donor_instances = donors;
                lib.attributed_passive_ids = passives;
                lib.attributed_passive_sources = passive_sources;
                lib.deck = deck;
                equipped_libs.push(lib);
            }
        }

        if !equipped_libs.is_empty() {
            out.push(FloorSquad {
                sephirah: backup_floor,
                librarians: equipped_libs,
            });
        }
    }

    out
}

fn is_immortal_enemy_kp(db: &GameDatabase, kp: &KeyPage) -> bool {
    kp.passives.iter().any(|p| {
        p.id.id == 502022
            || db.passives.get(&p.id).is_some_and(|pd| {
                let low = pd.desc.to_ascii_lowercase();
                low.contains("immortal")
                    || low.contains("cannot die")
                    || low.contains("state of suspension")
                    || low.contains("revives after")
            })
    })
}

fn build_target_profile(db: &GameDatabase, stage: Option<&StageDef>) -> TargetProfile {
    let Some(stg) = stage else {
        return TargetProfile::default();
    };
    let mut s_sum = 0.0f32;
    let mut p_sum = 0.0f32;
    let mut b_sum = 0.0f32;
    let mut bp_sum = 0.0f32;
    let mut n = 0.0f32;
    let mut atk_counts = [0.0f32; 3];
    let (enemy_mass_summation_threshold, enemy_mass_individual_max) =
        crate::progression::stage_mass_thresholds(db, stg);
    let enemy_has_mass_attack =
        enemy_mass_summation_threshold > 0.0 || enemy_mass_individual_max > 0.0;
    let mut enemy_has_ranged = false;
    let mut enemy_max_speed_dice = 1i32;
    let mut raw_enemies = 0usize;
    let mut killable_enemies = 0usize;
    let mut total_enemy_hp = 0i32;

    for w in &stg.waves {
        for uid in &w.units {
            raw_enemies += 1;
            if let Some(eu) = db.enemy_units.get(uid) {
                let kp_opt = db
                    .enemy_key_pages
                    .get(&eu.book_id)
                    .or_else(|| db.key_pages.get(&eu.book_id));
                if let Some(kp) = kp_opt {
                    total_enemy_hp += kp.hp;
                    if !is_immortal_enemy_kp(db, kp) {
                        killable_enemies += 1;
                    }
                    s_sum += kp.resists.slash_hp.multiplier();
                    p_sum += kp.resists.pierce_hp.multiplier();
                    b_sum += kp.resists.blunt_hp.multiplier();
                    bp_sum += (kp.resists.slash_bp.multiplier()
                        + kp.resists.pierce_bp.multiplier()
                        + kp.resists.blunt_bp.multiplier())
                        / 3.0;
                    n += 1.0;

                    let extra_dice = kp
                        .passives
                        .iter()
                        .map(|p| match p.id.id {
                            10004 => 2,
                            10002 => 1,
                            _ => db
                                .passives
                                .get(&p.id)
                                .map(|pd| i32::from(pd.mechanics.extra_speed_die))
                                .unwrap_or(0),
                        })
                        .sum::<i32>();
                    enemy_max_speed_dice = enemy_max_speed_dice.max(kp.speed_dice.max(1) + extra_dice);
                } else {
                    killable_enemies += 1;
                }
                if let Some(deck) = db.enemy_decks.get(&eu.deck_id) {
                    for cid in deck {
                        if let Some(c) = db.combat_pages.get(cid) {
                            if c.range == CardRange::Far {
                                enemy_has_ranged = true;
                            }
                            for d in &c.dice {
                                match d.detail {
                                    BehaviourDetail::Slash => atk_counts[0] += 1.0,
                                    BehaviourDetail::Penetrate => atk_counts[1] += 1.0,
                                    BehaviourDetail::Hit => atk_counts[2] += 1.0,
                                    _ => {}
                                }
                            }
                        }
                    }
                }
            } else {
                killable_enemies += 1;
            }
        }
    }

    let total_enemies = if raw_enemies > 0 { killable_enemies } else { 3 };
    let is_kod = stg.id.id == 205002 || stg.map_info.to_ascii_lowercase().contains("knightofdespair");
    if is_kod {
        enemy_has_ranged = true;
    }
    let long_fight = stg.waves.len() >= 3
        || (stg.is_creature && (stg.chapter >= 4 || total_enemy_hp >= 180));
    if n == 0.0 {
        return TargetProfile {
            long_fight,
            enemy_has_mass_attack,
            enemy_mass_summation_threshold,
            enemy_mass_individual_max,
            enemy_has_ranged,
            enemy_max_speed_dice,
            total_enemies,
            ..TargetProfile::default()
        };
    }
    let tot_atk = (atk_counts[0] + atk_counts[1] + atk_counts[2]).max(1.0);
    let prefer_block = stg.map_info.to_ascii_lowercase().contains("bloodbath");
    let (slash_mult, pierce_mult, blunt_mult) = if is_kod {
        // Blessed Sword gets KnightOfDespair_Blessing: Pierce Weak (2.0x), Slash/Blunt Resist (0.25x)
        (0.55, 1.85, 0.55)
    } else {
        (s_sum / n, p_sum / n, b_sum / n)
    };
    TargetProfile {
        slash_mult,
        pierce_mult,
        blunt_mult,
        avg_stagger_resist_mult: bp_sum / n,
        enemy_attack_pref: [
            atk_counts[0] / tot_atk,
            atk_counts[1] / tot_atk,
            atk_counts[2] / tot_atk,
        ],
        prefer_block_over_evade: prefer_block,
        long_fight,
        enemy_has_mass_attack,
        enemy_mass_summation_threshold,
        enemy_mass_individual_max,
        enemy_has_ranged,
        enemy_max_speed_dice,
        total_enemies,
    }
}

const BINAH_BOOK_ID: i32 = 8;
const BLACK_SILENCE_BOOK_ID: i32 = 102;
const RED_MIST_BOOK_ID: i32 = 250022;

fn is_fixed_deck_book_id(id: i32) -> bool {
    matches!(
        id,
        BINAH_BOOK_ID | BLACK_SILENCE_BOOK_ID | 180003 | 180004 | 180005 | 9100501
    )
}

fn is_fixed_deck_kp(kp: &KeyPage) -> bool {
    is_fixed_deck_book_id(kp.id.id)
        || kp.categories.iter().any(|c| c.eq_ignore_ascii_case("DeckFixed"))
}

fn is_locked_patron_librarian(
    db: &GameDatabase,
    snap: &SaveSnapshot,
    seph: Sephirah,
    lib: &LibrarianBuild,
) -> bool {
    if seph == Sephirah::Binah && lib.unit_index == 0 {
        return true;
    }
    if seph == Sephirah::Keter
        && lib.unit_index == 0
        && (lib.key_page_id.id == BLACK_SILENCE_BOOK_ID
            || snap
                .owned_books
                .iter()
                .any(|b| b.is_black_silence && b.instance_id == lib.key_page_instance_id))
    {
        return true;
    }
    is_fixed_deck_book_id(lib.key_page_id.id)
        || db.key_pages.get(&lib.key_page_id).is_some_and(is_fixed_deck_kp)
}

fn can_unit_equip_key_page(kp: &KeyPage, seph: Sephirah, unit_index: usize) -> bool {
    if !kp.can_equip || is_fixed_deck_kp(kp) {
        return false;
    }
    if kp.id.id == RED_MIST_BOOK_ID {
        return seph == Sephirah::Gebura && unit_index == 0;
    }
    true
}

fn reserve_locked_books_and_extra_stances(
    db: &GameDatabase,
    snap: &SaveSnapshot,
    locked_instances: &mut HashSet<i32>,
    available_cards: &mut HashMap<LorId, usize>,
    theorycraft_all: bool,
) {
    for b in &snap.owned_books {
        // Reserve cards locked in Purple Tear extra stance decks (deck2..deck4)
        if !theorycraft_all && b.deck.len() > 9 {
            for cid in &b.deck[9..] {
                if let Some(cnt) = available_cards.get_mut(cid) {
                    *cnt = cnt.saturating_sub(1);
                }
            }
        }
        let is_fixed = b.is_black_silence
            || is_fixed_deck_book_id(b.book_id.id)
            || db.key_pages.get(&b.book_id).is_some_and(is_fixed_deck_kp);
        if is_fixed && b.instance_id > 0 {
            locked_instances.insert(b.instance_id);
        }
    }
}

fn card_text_lower(card: &CombatPage) -> String {
    let mut s = card.script_desc.to_ascii_lowercase();
    for d in &card.dice {
        if !d.desc.is_empty() {
            s.push(' ');
            s.push_str(&d.desc.to_ascii_lowercase());
        }
    }
    s
}

fn is_thumb_ammo_card(card: &CombatPage) -> bool {
    let sc = card.script.to_ascii_lowercase();
    if matches!(
        sc.as_str(),
        "discard1" | "discard2draw1" | "discard4bullet" | "addbullet1anddraw" | "addbullet2"
    ) || sc.starts_with("thumbbullet")
    {
        return true;
    }
    let low = card.script_desc.to_ascii_lowercase();
    low.contains("ammunition") || low.contains("bullet")
}

fn is_regular_discard_card(card: &CombatPage) -> bool {
    !is_thumb_ammo_card(card)
        && (card.effective_mechanics().discard_trigger
            || card.script_desc.to_ascii_lowercase().contains("discard"))
}

fn is_thumb_ammo_passive(pd: &PassiveDef) -> bool {
    let low = pd.desc.to_ascii_lowercase();
    low.contains("ammunition") || low.contains("bullet") || low.contains("reload")
}

fn is_regular_discard_passive(pd: &PassiveDef) -> bool {
    if is_thumb_ammo_passive(pd) {
        return false;
    }
    let low = pd.desc.to_ascii_lowercase();
    pd.mechanics.discard_trigger
        || low.contains("discards a page")
        || low.contains("when discarding")
        || low.contains("discard a page")
        || low.contains("discarded")
        || low.contains("discard")
}

fn is_thumb_key_page(db: &GameDatabase, kp: &KeyPage) -> bool {
    kp.categories.iter().any(|c| c.eq_ignore_ascii_case("Thumb"))
        || kp.passives
            .iter()
            .any(|p| db.passives.get(&p.id).is_some_and(is_thumb_ammo_passive))
}

fn is_charge_spender_card(card: &CombatPage) -> bool {
    let m = card.effective_mechanics();
    let sc = card.script.to_ascii_lowercase();
    if m.charge_spend >= 3.0
        || matches!(
            sc.as_str(),
            "warpskill" | "drawcardwarp" | "chargeenergy" | "chargeprotection"
        )
    {
        return true;
    }
    let low = card_text_lower(card);
    low.contains("charge")
        && (low.contains("spend")
            || low.contains("consume")
            || low.contains("use ")
            || low.contains("at 11+")
            || low.contains("at least")
            || low.contains("have 10")
            || low.contains("10 or more"))
}

fn is_charge_generator_card(card: &CombatPage) -> bool {
    if is_charge_spender_card(card) {
        return false;
    }
    let sc = card.script.to_ascii_lowercase();
    if card.effective_mechanics().charge_gain > 0.0
        || sc.starts_with("warpcharge")
        || sc == "warpovercharge"
    {
        return true;
    }
    let low = card_text_lower(card);
    low.contains("charge") && (low.contains("gain") || low.contains("recover"))
}

fn key_page_has_innate_charge(passives: &[&PassiveDef]) -> bool {
    passives.iter().any(|p| {
        let low = p.desc.to_ascii_lowercase();
        p.mechanics.charge_gain > 0.0
            || (low.contains("charge")
                && (low.contains("gain") || low.contains("start"))
                && !low.contains("spend"))
    })
}

fn is_smoke_spender_card(card: &CombatPage) -> bool {
    let sc = card.script.to_ascii_lowercase();
    if matches!(
        sc.as_str(),
        "smokeonly2" | "smokepowerup" | "powerup2byselfsmoke9" | "vapor"
    ) || card.name.eq_ignore_ascii_case("Loss of Senses")
        || card.name.eq_ignore_ascii_case("Vapor")
    {
        return true;
    }
    let low = card_text_lower(card);
    low.contains("smoke")
        && (low.contains("spend")
            || low.contains("consume")
            || low.contains("remove")
            || low.contains("lose")
            || low.contains("if target has")
            || low.contains("9 or more")
            || low.contains("7 or more")
            || low.contains("5 or more")
            || low.contains("at least")
            || low.contains("has 7")
            || low.contains("has 9"))
}

fn is_smoke_generator_card(card: &CombatPage) -> bool {
    if is_smoke_spender_card(card) {
        return false;
    }
    let sc = card.script.to_ascii_lowercase();
    if card.effective_mechanics().smoke_gain > 0.0
        || sc.starts_with("smokeself")
        || sc.starts_with("energysmoke")
        || sc == "smokeonly1"
    {
        return true;
    }
    let low = card_text_lower(card);
    low.contains("smoke") && (low.contains("gain") || low.contains("inflict") || low.contains("apply"))
}

fn key_page_has_innate_smoke(kp: Option<&KeyPage>, passives: &[&PassiveDef]) -> bool {
    kp.is_some_and(|k| {
        k.categories
            .iter()
            .any(|c| c.eq_ignore_ascii_case("Smoke1") || c.eq_ignore_ascii_case("Smoke2"))
    }) || passives.iter().any(|p| {
        let low = p.desc.to_ascii_lowercase();
        p.mechanics.smoke_gain > 0.0
            || (low.contains("smoke")
                && (low.contains("gain") || low.contains("inflict") || low.contains("apply")))
    })
}

fn count_discard_cards(db: &GameDatabase, available_cards: &HashMap<LorId, usize>) -> usize {
    available_cards
        .iter()
        .filter(|(cid, cnt)| {
            **cnt > 0
                && db
                    .combat_pages
                    .get(*cid)
                    .is_some_and(is_regular_discard_card)
        })
        .map(|(_, cnt)| *cnt)
        .sum()
}

fn key_page_is_discard_dependent(db: &GameDatabase, kp: &KeyPage) -> bool {
    if is_thumb_key_page(db, kp) {
        return false;
    }
    kp.passives
        .iter()
        .any(|p| db.passives.get(&p.id).is_some_and(is_regular_discard_passive))
}

fn passive_starts_missing_hp_pct(pd: &PassiveDef) -> f32 {
    let low = pd.desc.to_ascii_lowercase();
    if (low.contains("start") || low.contains("starts")) && low.contains("less hp") {
        if low.contains("75%") {
            0.75
        } else {
            0.25
        }
    } else if low.contains("starts the battle with 25% hp")
        || low.contains("start the act with 25% hp")
    {
        0.75
    } else {
        0.0
    }
}

fn score_key_page(
    db: &GameDatabase,
    kp: &KeyPage,
    target: &TargetProfile,
    bias: &FloorBias,
    mode: Playstyle,
    discard_cards_available: usize,
) -> f32 {
    let max_missing_hp_pct = kp
        .passives
        .iter()
        .filter_map(|p| db.passives.get(&p.id))
        .map(passive_starts_missing_hp_pct)
        .fold(0.0f32, f32::max);
    let eff_hp = (kp.hp as f32) * (1.0 - max_missing_hp_pct);

    let mut s = eff_hp * 0.45
        + (kp.bp as f32) * 0.65
        + (kp.speed_dice as f32) * 45.0
        + ((kp.speed_min + kp.speed_max) as f32) * 1.5
        + (kp.passive_cost as f32) * 2.5;
    if max_missing_hp_pct > 0.0 && target.long_fight {
        s -= 6.0 * (max_missing_hp_pct / 0.25);
    }

    // Resistances against target enemy's damage profile
    let res_penalty = |r: ResistLevel, w: f32| r.multiplier() * w * 18.0;
    s -= res_penalty(kp.resists.slash_hp, target.enemy_attack_pref[0]);
    s -= res_penalty(kp.resists.pierce_hp, target.enemy_attack_pref[1]);
    s -= res_penalty(kp.resists.blunt_hp, target.enemy_attack_pref[2]);

    let kp_ranged = kp.allows_ranged();
    let kp_melee = kp.allows_melee();
    let kp_has_discard = key_page_is_discard_dependent(db, kp) && discard_cards_available >= 2;
    for p in &kp.passives {
        if let Some(pd) = db.passives.get(&p.id) {
            s += score_passive(
                pd,
                bias,
                mode,
                target.total_enemies,
                target.long_fight,
                kp_ranged,
                kp_melee,
                kp_has_discard,
            );
        }
    }
    if key_page_is_discard_dependent(db, kp) {
        if mode == Playstyle::SmartAuto {
            s -= if discard_cards_available < 4 { 26.0 } else { 16.0 };
        } else if discard_cards_available < 4 {
            s -= 18.0;
        }
    }
    if mode == Playstyle::SmartAuto && kp.allows_ranged() && !kp.allows_melee() && target.long_fight {
        // Ranged exhaust pages can run dry on longer multi-wave/Boss fights unless backed by strong sustain
        s -= 2.5;
    }
    s
}

#[allow(clippy::too_many_arguments)]
fn score_passive(
    pd: &PassiveDef,
    bias: &FloorBias,
    mode: Playstyle,
    total_enemies: usize,
    long_fight: bool,
    kp_allows_ranged: bool,
    kp_allows_melee: bool,
    kp_has_discard: bool,
) -> f32 {
    let m = &pd.mechanics;
    let low = pd.desc.to_ascii_lowercase();
    let is_on_kill = low.contains("upon defeating")
        || low.contains("when defeating")
        || low.contains("defeating an enemy")
        || low.contains("defeat an enemy")
        || low.contains("on kill");
    if is_on_kill && total_enemies <= 1 {
        return 0.0;
    }
    let is_discard_passive = is_regular_discard_passive(pd);
    if is_discard_passive && !kp_has_discard {
        return 0.0;
    }
    let ranged_only = !low.contains("from ranged")
        && (low.contains("ranged") || low.contains("bullet") || low.contains("ammunition"));
    if ranged_only && !kp_allows_ranged {
        return 0.0;
    }
    if low.contains("melee") && !kp_allows_melee {
        return 0.0;
    }
    if passive_starts_missing_hp_pct(pd) > 0.0 {
        return 0.0;
    }
    let mentions_real_power = (low.contains("power +")
        || low.contains("+1 power")
        || low.contains("+2 power")
        || low.contains("+3 power")
        || low.contains("dice power")
        || low.contains("gain power")
        || low.contains("gain 1 power")
        || low.contains("gain 2 power"))
        && !low.contains("damage");
    let rng_chance = low.contains('%') || low.contains("chance");

    let mut power_score = if m.power_bonus > 0.0 {
        if mentions_real_power {
            if low.contains("defensive") || low.contains("guard") || low.contains("evade") {
                m.power_bonus * 10.5 * bias.block_w
            } else if low.contains("slash") {
                m.power_bonus * 11.5 * bias.slash_w
            } else if low.contains("pierce") {
                m.power_bonus * 11.5 * bias.pierce_w
            } else if low.contains("blunt") {
                m.power_bonus * 11.5 * bias.blunt_w
            } else {
                m.power_bonus * 14.0
            }
        } else {
            // ApplyDiceStatBonus without "Power" text = +1 damage / +max roll filler (e.g., Grade 9 Fixer / Yun's Hunch)
            m.power_bonus * 2.4
        }
    } else {
        0.0
    };
    if low.contains("lose") && low.contains("power") {
        power_score *= 0.35;
    }

    let on_hit_sustain = (low.contains("on a successful attack")
        || low.contains("upon a successful attack")
        || low.contains("on hit")
        || low.contains("each hit"))
        && (m.hp_heal > 0.0
            || m.bp_heal > 0.0
            || (low.contains("recover") && (low.contains("hp") || low.contains("stagger"))));
    let sustain_w = if on_hit_sustain {
        if long_fight { 5.5 } else { 2.8 }
    } else if long_fight {
        2.0
    } else {
        1.4
    };
    let eff_hp_heal = if on_hit_sustain && m.hp_heal == 0.0 && low.contains("hp") {
        2.0
    } else {
        m.hp_heal
    };
    let eff_bp_heal = if on_hit_sustain && m.bp_heal == 0.0 && low.contains("stagger") {
        2.0
    } else {
        m.bp_heal
    };

    let speed_bonus = if m.extra_speed_die { 25.0 } else { 0.0 };
    let mut s = power_score
        + m.slash_power * 10.5 * bias.slash_w
        + m.pierce_power * 10.5 * bias.pierce_w
        + m.blunt_power * 10.5 * bias.blunt_w
        + m.defense_power * 8.5 * bias.block_w
        + m.strength_gain * 8.5
        + m.endurance_gain * 7.5
        + m.haste_gain * 5.0
        + m.light_gain * 10.0
        + m.draw_cards * 9.0
        + eff_hp_heal * sustain_w
        + eff_bp_heal * sustain_w
        + m.bleed_inflict * 2.2 * bias.bleed_w
        + m.burn_inflict * 2.2 * bias.burn_w
        + m.paralysis_inflict * 2.5;

    if m.bleed_inflict == 0.0 && low.contains("bleed") && (low.contains("inflict") || low.contains("apply")) {
        s += 3.5 * bias.bleed_w;
    }
    if m.burn_inflict == 0.0 && low.contains("burn") && (low.contains("inflict") || low.contains("apply")) {
        s += 3.5 * bias.burn_w;
    }
    if low.contains("all allies") || low.contains("random allies") || low.contains("other allies") {
        s += 5.5;
    }
    if rng_chance {
        let chance_w = if low.contains("25%") {
            0.30
        } else if low.contains("30%") {
            0.35
        } else if low.contains("40%") {
            0.45
        } else if low.contains("50%") {
            0.55
        } else {
            0.50
        };
        s *= chance_w;
    }
    s += speed_bonus;
    if s > 0.0 {
        s += (pd.cost as f32) * 1.1;
    } else {
        s = (pd.cost as f32) * 1.5;
    }

    let strict_condition = low.contains("if the hand is empty")
        || low.contains("0 pages in hand")
        || low.contains("no pages in hand")
        || low.contains("only surviving")
        || low.contains("no other allies")
        || low.contains("ally has died")
        || low.contains("an ally dies");
    if strict_condition {
        s *= if mode == Playstyle::SmartAuto { 0.30 } else { 0.55 };
    } else if mode == Playstyle::SmartAuto && m.auto_p_unfriendly {
        s *= 0.75;
    }
    if is_on_kill && total_enemies == 2 {
        s *= 0.25;
    }
    if low.contains("only 1 die")
        || low.contains("with 1 die")
        || low.contains("single die")
        || low.contains("one die")
        || low.contains("one non-counter die")
        || low.contains("1 non-counter die")
    {
        s *= 0.40;
    }
    let first_scene_only = low.contains("for the first scene")
        || low.contains("on the first scene")
        || low.contains("first scene only");
    if first_scene_only {
        s *= if long_fight { 0.18 } else { 0.35 };
    }
    let no_pages_used = low.contains("did not use any")
        || low.contains("didn't use any")
        || low.contains("not use any pages");
    if no_pages_used {
        s *= if mode == Playstyle::SmartAuto { 0.10 } else { 0.35 };
    }
    s
}

#[derive(Clone)]
struct DonorPassiveEntry {
    id: LorId,
    cost: i32,
    inner_type: i32,
    val: f32,
}

#[derive(Clone)]
struct DonorSubset {
    indices: Vec<usize>,
    cost: i32,
    val: f32,
}

#[derive(Clone)]
struct DonorGroup {
    instance_id: i32,
    passives: Vec<DonorPassiveEntry>,
    subsets: Vec<DonorSubset>,
    max_val: f32,
}

#[allow(clippy::too_many_arguments)]
fn search_passive_subsets(
    groups: &[DonorGroup],
    idx: usize,
    donors_used: usize,
    passives_used: usize,
    rem_cost: i32,
    cur_score: f32,
    used_ids: &mut HashSet<LorId>,
    used_inner: &mut HashSet<i32>,
    cur_pick: &mut Vec<(usize, usize)>,
    suffix_best: &[f32],
    best_score: &mut f32,
    best_pick: &mut Vec<(usize, usize)>,
) {
    if cur_score > *best_score {
        *best_score = cur_score;
        *best_pick = cur_pick.clone();
    }
    if idx >= groups.len() || donors_used >= 4 || passives_used >= 9 || rem_cost <= 0 {
        return;
    }
    if cur_score + suffix_best[idx] <= *best_score {
        return;
    }

    let g = &groups[idx];
    for (s_idx, sub) in g.subsets.iter().enumerate() {
        if sub.cost > rem_cost || passives_used + sub.indices.len() > 9 {
            continue;
        }
        let sub_score = sub.val + 0.15 * (sub.cost as f32);
        let mut ok = true;
        for &pi in &sub.indices {
            let p = &g.passives[pi];
            if used_ids.contains(&p.id) || (p.inner_type > 0 && used_inner.contains(&p.inner_type)) {
                ok = false;
                break;
            }
        }
        if !ok {
            continue;
        }
        for &pi in &sub.indices {
            let p = &g.passives[pi];
            used_ids.insert(p.id.clone());
            if p.inner_type > 0 {
                used_inner.insert(p.inner_type);
            }
        }
        cur_pick.push((idx, s_idx));
        search_passive_subsets(
            groups,
            idx + 1,
            donors_used + 1,
            passives_used + sub.indices.len(),
            rem_cost - sub.cost,
            cur_score + sub_score,
            used_ids,
            used_inner,
            cur_pick,
            suffix_best,
            best_score,
            best_pick,
        );
        cur_pick.pop();
        for &pi in &sub.indices {
            let p = &g.passives[pi];
            used_ids.remove(&p.id);
            if p.inner_type > 0 {
                used_inner.remove(&p.inner_type);
            }
        }
    }

    // Also explore skipping this donor book
    search_passive_subsets(
        groups,
        idx + 1,
        donors_used,
        passives_used,
        rem_cost,
        cur_score,
        used_ids,
        used_inner,
        cur_pick,
        suffix_best,
        best_score,
        best_pick,
    );
}

#[allow(clippy::too_many_arguments)]
fn pick_best_passives(
    db: &GameDatabase,
    kp: &KeyPage,
    chapter: i32,
    owned_books: &[OwnedBookInstance],
    locked_instances: &mut HashSet<i32>,
    bias: &FloorBias,
    mode: Playstyle,
    total_enemies: usize,
    long_fight: bool,
    kp_has_discard: bool,
) -> (Vec<i32>, Vec<LorId>, Vec<(LorId, i32)>) {
    let chapter_cap = max_passive_attribution_cost(chapter);
    let effective_cap = kp.passive_cost.min(chapter_cap);
    if effective_cap <= 0 {
        return (Vec::new(), Vec::new(), Vec::new());
    }

    let mut used_inner: HashSet<i32> = kp
        .passives
        .iter()
        .filter_map(|p| db.passives.get(&p.id))
        .filter(|pd| pd.inner_type > 0)
        .map(|pd| pd.inner_type)
        .collect();
    let mut used_passive_ids: HashSet<LorId> = kp.passives.iter().map(|p| p.id.clone()).collect();

    let kp_ranged = kp.allows_ranged();
    let kp_melee = kp.allows_melee();
    // Group at most 1 unlocked donor instance per unique donor book_id (only 1 instance of a Key Page ID can be attributed at once)
    let mut seen_donor_book_ids: HashSet<LorId> = HashSet::from([kp.id.clone()]);
    let mut groups: Vec<DonorGroup> = Vec::new();
    for b in owned_books {
        if b.is_black_silence
            || b.instance_id <= 0
            || locked_instances.contains(&b.instance_id)
            || !seen_donor_book_ids.insert(b.book_id.clone())
        {
            continue;
        }
        let Some(dkp) = db.key_pages.get(&b.book_id) else {
            continue;
        };
        let mut p_list: Vec<DonorPassiveEntry> = Vec::new();
        for ps in &dkp.passives {
            if used_passive_ids.contains(&ps.id) {
                continue;
            }
            if let Some(pd) = db.passives.get(&ps.id)
                && pd.can_give
                && !pd.is_enemy_only
                && pd.cost > 0
                && pd.cost <= effective_cap
                && (pd.inner_type <= 0 || !used_inner.contains(&pd.inner_type))
            {
                let val = score_passive(
                    pd,
                    bias,
                    mode,
                    total_enemies,
                    long_fight,
                    kp_ranged,
                    kp_melee,
                    kp_has_discard,
                );
                if val > 1.5 {
                    p_list.push(DonorPassiveEntry {
                        id: pd.id.clone(),
                        cost: pd.cost,
                        inner_type: pd.inner_type,
                        val,
                    });
                }
            }
        }
        if p_list.is_empty() {
            continue;
        }
        p_list.sort_by(|a, b| b.val.total_cmp(&a.val));
        p_list.truncate(5);
        let n = p_list.len();
        let mut best_by_cost: HashMap<i32, DonorSubset> = HashMap::new();
        for mask in 1usize..(1usize << n) {
            let mut cost = 0i32;
            let mut val = 0.0f32;
            let mut indices = Vec::new();
            let mut local_ids = HashSet::new();
            let mut local_inner = HashSet::new();
            let mut valid = true;
            for (i, item) in p_list.iter().enumerate() {
                if (mask & (1 << i)) == 0 {
                    continue;
                }
                if !local_ids.insert(&item.id)
                    || (item.inner_type > 0 && !local_inner.insert(item.inner_type))
                {
                    valid = false;
                    break;
                }
                cost += item.cost;
                if cost > effective_cap {
                    valid = false;
                    break;
                }
                val += item.val;
                indices.push(i);
            }
            if valid && !indices.is_empty() {
                let replace = best_by_cost
                    .get(&cost)
                    .is_none_or(|prev| val > prev.val);
                if replace {
                    best_by_cost.insert(cost, DonorSubset { indices, cost, val });
                }
            }
        }
        let mut subsets: Vec<DonorSubset> = best_by_cost.into_values().collect();
        if subsets.is_empty() {
            continue;
        }
        subsets.sort_by(|a, b| {
            (b.val + 0.15 * b.cost as f32).total_cmp(&(a.val + 0.15 * a.cost as f32))
        });
        let max_val = subsets
            .iter()
            .map(|s| s.val + 0.15 * s.cost as f32)
            .fold(0.0f32, f32::max);
        groups.push(DonorGroup {
            instance_id: b.instance_id,
            passives: p_list,
            subsets,
            max_val,
        });
    }

    groups.sort_by(|a, b| b.max_val.total_cmp(&a.max_val));
    groups.truncate(22);

    let mut suffix_best = vec![0.0f32; groups.len() + 1];
    for i in (0..groups.len()).rev() {
        suffix_best[i] = suffix_best[i + 1] + groups[i].max_val;
    }

    let mut best_score = 0.0f32;
    let mut best_pick: Vec<(usize, usize)> = Vec::new();
    let mut cur_pick: Vec<(usize, usize)> = Vec::new();
    search_passive_subsets(
        &groups,
        0,
        0,
        0,
        effective_cap,
        0.0,
        &mut used_passive_ids,
        &mut used_inner,
        &mut cur_pick,
        &suffix_best,
        &mut best_score,
        &mut best_pick,
    );

    let mut chosen_donors = Vec::new();
    let mut chosen_passives = Vec::new();
    let mut chosen_sources = Vec::new();
    for (g_idx, s_idx) in best_pick {
        let g = &groups[g_idx];
        let sub = &g.subsets[s_idx];
        chosen_donors.push(g.instance_id);
        locked_instances.insert(g.instance_id);
        for &pi in &sub.indices {
            let pid = g.passives[pi].id.clone();
            chosen_sources.push((pid.clone(), g.instance_id));
            chosen_passives.push(pid);
        }
    }

    (chosen_donors, chosen_passives, chosen_sources)
}

fn score_combat_page(
    card: &CombatPage,
    target: &TargetProfile,
    bias: &FloorBias,
    mode: Playstyle,
    deck_passives: &[&PassiveDef],
    kp: Option<&KeyPage>,
) -> f32 {
    let m = card.effective_mechanics();
    let mut dice_val = 0.0f32;
    let mut atk_count = 0usize;
    let mut standby_count = 0usize;
    let mut swingy_low_floor = 0.0f32;
    for d in &card.dice {
        let avg = d.avg();
        let mult = match d.btype {
            BehaviourType::Atk => {
                atk_count += 1;
                match d.detail {
                    BehaviourDetail::Slash => target.slash_mult * bias.slash_w,
                    BehaviourDetail::Penetrate => target.pierce_mult * bias.pierce_w,
                    BehaviourDetail::Hit => target.blunt_mult * bias.blunt_w,
                    _ => 1.0,
                }
            }
            BehaviourType::Def => match d.detail {
                BehaviourDetail::Guard => {
                    bias.block_w * if target.prefer_block_over_evade { 1.15 } else { 0.72 }
                }
                BehaviourDetail::Evasion => {
                    bias.evade_w * if target.prefer_block_over_evade { 0.45 } else { 0.65 }
                }
                _ => 0.7,
            },
            BehaviourType::Standby => {
                standby_count += 1;
                match d.detail {
                    BehaviourDetail::Slash => target.slash_mult * bias.slash_w * 1.15,
                    BehaviourDetail::Penetrate => target.pierce_mult * bias.pierce_w * 1.15,
                    BehaviourDetail::Hit => target.blunt_mult * bias.blunt_w * 1.15,
                    BehaviourDetail::Guard => bias.block_w * 0.95,
                    BehaviourDetail::Evasion => bias.evade_w * 0.95,
                    _ => 1.0,
                }
            }
        };
        if d.min == 1 && (d.max - d.min) >= 7 {
            swingy_low_floor += 1.5;
        }
        dice_val += avg * mult;
    }

    // Passive synergy bonuses
    let mut passive_synergy = 0.0f32;
    for p in deck_passives {
        if p.mechanics.slash_power > 0.0
            && card.dice.iter().any(|d| d.detail == BehaviourDetail::Slash)
        {
            passive_synergy += 3.5;
        }
        if p.mechanics.pierce_power > 0.0
            && card.dice.iter().any(|d| d.detail == BehaviourDetail::Penetrate)
        {
            passive_synergy += 3.5;
        }
        if p.mechanics.blunt_power > 0.0
            && card.dice.iter().any(|d| d.detail == BehaviourDetail::Hit)
        {
            passive_synergy += 3.5;
        }
    }

    let best_atk_die = card
        .dice
        .iter()
        .filter(|d| d.btype == BehaviourType::Atk)
        .map(|d| d.avg())
        .fold(0.0f32, f32::max);
    let best_def_die = card
        .dice
        .iter()
        .filter(|d| d.btype == BehaviourType::Def)
        .map(|d| d.avg())
        .fold(0.0f32, f32::max);
    let multi_atk_bonus = match atk_count {
        0 if standby_count > 0 => 0.0,
        0 => -2.5,
        1 => 0.0,
        2 => 2.2,
        _ => 3.5,
    };
    let sustain_mult = if target.long_fight { 1.35 } else { 1.0 };
    let heal_w = if target.long_fight { 1.4 } else { 0.35 };
    let bleed_boss_mult = if target.avg_stagger_resist_mult <= 0.65 || target.enemy_max_speed_dice >= 3 {
        2.4
    } else {
        1.0
    };
    let burn_boss_mult = if target.long_fight || target.avg_stagger_resist_mult <= 0.65 {
        1.35
    } else {
        1.0
    };
    let econ_val = m.light_gain * 3.0 * sustain_mult
        + m.draw_cards * 2.8 * sustain_mult
        + (m.hp_heal + m.bp_heal) * heal_w
        + m.power_bonus * 4.5
        + m.strength_gain * 3.5
        + m.endurance_gain * 2.5
        + m.haste_gain * 2.0
        + m.bleed_inflict * 1.2 * bias.bleed_w * bleed_boss_mult
        + m.burn_inflict * 1.3 * bias.burn_w * burn_boss_mult
        + m.smoke_gain * 1.1 * bias.smoke_w
        + m.charge_gain * 0.9 * bias.charge_w
        + m.fragile_inflict * 2.2
        + m.paralysis_inflict * 2.0
        + if m.reuse_dice { 4.5 } else { 0.0 };

    let cost_penalty = (card.cost as f32) * 1.15;
    let first_active = card.dice.iter().find(|d| d.btype != BehaviourType::Standby);
    let first_die_avg = first_active.map(|d| d.avg()).unwrap_or(0.0);
    let dice_sum: f32 = card
        .dice
        .iter()
        .filter(|d| d.btype != BehaviourType::Standby)
        .map(|d| d.avg())
        .sum();
    let has_discard_passive = deck_passives
        .iter()
        .any(|p| is_regular_discard_passive(p));
    let mut matchup_adj = 0.0f32;
    if first_die_avg >= 6.5 {
        matchup_adj += 3.5;
    } else if first_die_avg >= 5.5 {
        matchup_adj += 2.0;
    }
    if target.enemy_has_ranged && card.range == CardRange::Near
        && let Some(d0) = first_active
    {
        if d0.btype == BehaviourType::Atk {
            if d0.avg() >= 10.0 {
                matchup_adj += 8.0;
            } else if d0.avg() >= 6.5 {
                matchup_adj += 3.5;
            }
        } else if d0.btype == BehaviourType::Def && d0.detail == BehaviourDetail::Guard && d0.avg() < 6.0 {
            matchup_adj -= 2.5;
        }
    }
    if card.cost >= 2
        && card.dice.first().is_some_and(|d| d.min <= 1 && d.max <= 5)
        && (target.enemy_has_ranged || target.enemy_max_speed_dice >= 3)
    {
        matchup_adj -= 2.5;
    }
    if target.enemy_has_mass_attack {
        if dice_sum >= 13.0 {
            matchup_adj += 4.0;
        } else if dice_sum >= 11.0 {
            matchup_adj += 2.0;
        } else if card.cost <= 1 && dice_sum < 8.0 && m.light_gain == 0.0 && m.draw_cards == 0.0 {
            matchup_adj -= 1.5;
        }
    }

    let mut total = dice_val * 1.35
        + best_atk_die * 1.25
        + best_def_die * 0.35
        + multi_atk_bonus
        + econ_val
        + passive_synergy
        + matchup_adj
        - cost_penalty;

    match mode {
        Playstyle::SmartAuto => {
            // Smart Auto-Battle plays clash/EV cards cleanly, including Singleton; keep gentle
            // guardrails only for fragile conditional/exhaust traps and ultra-swingy 1-min dice.
            total -= swingy_low_floor * 0.67;
            if m.auto_p_unfriendly {
                total -= 4.0;
            }
            if m.exhaust_on_use {
                if card.range == CardRange::Far && kp.is_some_and(|k| !k.allows_melee()) {
                    total += 2.0;
                } else if card.range == CardRange::Far && kp.is_some_and(|k| k.allows_ranged()) {
                    if target.long_fight {
                        total -= 1.5;
                    }
                } else {
                    total -= 3.5;
                }
            }
            if is_regular_discard_card(card) {
                total += if has_discard_passive { 4.5 } else { -1.5 };
            } else if is_thumb_ammo_card(card)
                && kp.is_some_and(|k| k.categories.iter().any(|c| c.eq_ignore_ascii_case("Thumb")))
            {
                total += 2.0;
            }
            if m.singleton_check {
                total += 3.0;
            }
            if card.cost <= 1 && (m.light_gain > 0.0 || m.draw_cards > 0.0) {
                total += 1.5;
            }
            if card.dice.iter().all(|d| d.min >= 3) {
                total += 2.0;
            }
            if card.script.eq_ignore_ascii_case("gyeongmiRemake") || card.id.id == 303002 {
                total -= 12.0;
            }
        }
        Playstyle::Manual => {
            if m.singleton_check {
                total += 5.0;
            }
            if is_regular_discard_card(card)
                || (is_thumb_ammo_card(card)
                    && kp.is_some_and(|k| k.categories.iter().any(|c| c.eq_ignore_ascii_case("Thumb"))))
            {
                total += 2.0;
            }
            if card.script.eq_ignore_ascii_case("gyeongmiRemake") || card.id.id == 303002 {
                total -= 4.0;
            }
        }
    }

    total
}

#[allow(clippy::too_many_arguments)]
fn build_optimal_deck(
    db: &GameDatabase,
    kp: Option<&KeyPage>,
    passive_ids: &[LorId],
    available_cards: &mut HashMap<LorId, usize>,
    target: &TargetProfile,
    bias: &FloorBias,
    mode: Playstyle,
    max_chapter: i32,
    theorycraft_all: bool,
) -> Vec<LorId> {
    let passive_defs: Vec<&PassiveDef> = kp
        .into_iter()
        .flat_map(|k| k.passives.iter().map(|p| &p.id))
        .chain(passive_ids.iter())
        .filter_map(|id| db.passives.get(id))
        .collect();

    let mut eligible: Vec<(&CombatPage, f32)> = db
        .combat_pages
        .values()
        .filter(|c| {
            let kp_owns_only = kp.is_some_and(|k| k.only_cards.contains(&c.id.id));
            if !c.is_collectible && !c.is_only_page() && !kp_owns_only {
                return false;
            }
            let is_free_innate = !c.is_collectible
                || c.options
                    .iter()
                    .any(|o| o.eq_ignore_ascii_case("Basic") || o.eq_ignore_ascii_case("Personal"));
            if !theorycraft_all
                && !is_free_innate
                && available_cards.get(&c.id).copied().unwrap_or(0) == 0
            {
                return false;
            }
            if theorycraft_all && c.chapter > max_chapter + 1 && !c.is_collectible && !kp_owns_only {
                return false;
            }
            if let Some(k) = kp {
                if c.range == CardRange::Far && !k.allows_ranged() {
                    return false;
                }
                if c.range == CardRange::Near && !k.allows_melee() {
                    return false;
                }
                if c.is_only_page() && !k.only_cards.contains(&c.id.id) {
                    return false;
                }
            } else if c.range == CardRange::Far || c.is_only_page() {
                return false;
            }
            true
        })
        .map(|c| (c, score_combat_page(c, target, bias, mode, &passive_defs, kp)))
        .collect();

    eligible.sort_by(|a, b| b.1.total_cmp(&a.1));

    // Use Singleton when >= 2 singleton payoff cards exist (Smart Auto-Battle plays Singleton cleanly)
    let singleton_payoffs = eligible
        .iter()
        .filter(|(c, _)| c.mechanics.singleton_check)
        .count();
    let use_singleton = singleton_payoffs >= 2 && eligible.len() >= 9;

    // Gate heavy Charge / Smoke spenders behind available or innate generators (>= 2)
    let innate_charge = key_page_has_innate_charge(&passive_defs);
    let innate_smoke = key_page_has_innate_smoke(kp, &passive_defs);
    let max_copies_for = |c: &CombatPage| -> usize {
        let cap = if use_singleton { 1 } else { c.rarity.max_deck_copies() };
        if theorycraft_all {
            cap
        } else {
            available_cards.get(&c.id).copied().unwrap_or(0).min(cap)
        }
    };
    let avail_charge_gens: usize = eligible
        .iter()
        .filter(|(c, _)| is_charge_generator_card(c))
        .map(|(c, _)| max_copies_for(c))
        .sum();
    let avail_smoke_gens: usize = eligible
        .iter()
        .filter(|(c, _)| is_smoke_generator_card(c))
        .map(|(c, _)| max_copies_for(c))
        .sum();
    let allow_charge_spenders = innate_charge || avail_charge_gens >= 2;
    let allow_smoke_spenders = innate_smoke || avail_smoke_gens >= 2;
    if !allow_charge_spenders || !allow_smoke_spenders {
        let ungated_copies: usize = eligible
            .iter()
            .filter(|(c, _)| {
                (allow_charge_spenders || !is_charge_spender_card(c))
                    && (allow_smoke_spenders || !is_smoke_spender_card(c))
            })
            .map(|(c, _)| max_copies_for(c))
            .sum();
        if ungated_copies >= 9 {
            eligible.retain(|(c, _)| {
                (allow_charge_spenders || !is_charge_spender_card(c))
                    && (allow_smoke_spenders || !is_smoke_spender_card(c))
            });
        }
    }
    let mut charge_gens_in_deck = if innate_charge { 2usize } else { 0usize };
    let mut smoke_gens_in_deck = if innate_smoke { 2usize } else { 0usize };

    let mut deck: Vec<LorId> = Vec::with_capacity(9);
    let mut in_deck: HashMap<LorId, usize> = HashMap::new();
    let mut light_sum = 0.0f32;
    let mut draw_sum = 0.0f32;
    let mut cost_sum = 0i32;
    let mut econ_count = 0usize;
    let speed_dice = kp.map_or(1, |k| k.speed_dice);
    let max_econ_cards = if speed_dice <= 1 && max_chapter <= 2 {
        2
    } else if target.long_fight && speed_dice >= 2 {
        4
    } else {
        3
    };
    let max_high_cost: usize = if speed_dice >= 3 { 3 } else { 2 };
    let max_four_cost = if speed_dice >= 3 || mode == Playstyle::Manual { 2 } else { 1 };
    let max_cost_sum = if speed_dice <= 1 {
        16
    } else if speed_dice == 2 {
        17
    } else {
        19
    };
    let mut high_cost_count = 0usize;
    let mut four_cost_count = 0usize;
    let reserve_high_for_mass = usize::from(target.enemy_has_mass_attack);

    // Pass 1a: Seed Light-restore cards first so high-scoring Draw pages can never starve Light regen
    let want_light_cards = if speed_dice >= 2 || target.long_fight { 2usize } else { 1usize };
    let max_light_cards = if speed_dice >= 2 && target.long_fight { 3usize } else { 2usize };
    let want_light_sum = if speed_dice >= 2 || target.long_fight { 2.5f32 } else { 1.0f32 };
    let mut light_cards = 0usize;

    for tier in 0u8..=3 {
        if light_cards >= max_light_cards
            || (light_cards >= want_light_cards && light_sum >= want_light_sum)
            || deck.len() >= 5
        {
            break;
        }
        if tier == 2 && (light_cards >= want_light_cards || light_sum >= 1.5) {
            continue;
        }
        if tier == 3 && (light_cards > 0 || light_sum >= 1.5) {
            continue;
        }
        for (c, _) in &eligible {
            if light_cards >= max_light_cards
                || (light_cards >= want_light_cards && light_sum >= want_light_sum)
                || deck.len() >= 5
            {
                break;
            }
            let m = c.effective_mechanics();
            if m.light_gain <= 0.0
                || is_regular_discard_card(c)
                || (is_charge_spender_card(c) && charge_gens_in_deck < 2)
                || (is_smoke_spender_card(c) && smoke_gens_in_deck < 2)
            {
                continue;
            }
            let tier_match = match tier {
                0 => c.cost <= 2 && m.light_gain > c.cost as f32,
                1 => c.cost <= 2 && m.light_gain >= c.cost as f32,
                2 => c.cost <= 2,
                _ => c.cost >= 3,
            };
            if !tier_match {
                continue;
            }
            let max_c = if use_singleton || c.cost >= 3 {
                1
            } else {
                c.rarity.max_deck_copies().min(2)
            };
            while light_cards < max_light_cards
                && !(light_cards >= want_light_cards && light_sum >= want_light_sum)
                && deck.len() < 5
                && in_deck.get(&c.id).copied().unwrap_or(0) < max_c
                && available_cards.get(&c.id).copied().unwrap_or(0) > 0
                && try_take_guarded(
                    c,
                    &mut deck,
                    &mut in_deck,
                    available_cards,
                    &mut light_sum,
                    &mut draw_sum,
                    &mut cost_sum,
                    &mut econ_count,
                    &mut high_cost_count,
                    &mut four_cost_count,
                    max_high_cost.saturating_sub(reserve_high_for_mass),
                    max_four_cost,
                    None,
                )
            {
                light_cards += 1;
                if is_charge_generator_card(c) {
                    charge_gens_in_deck += 1;
                }
                if is_smoke_generator_card(c) {
                    smoke_gens_in_deck += 1;
                }
            }
        }
    }

    // Pass 1b: Seed Page-Draw setup pages second (prefer cost <= 2 first; dual Light+Draw from 1a already counts)
    let want_draw_sum = if speed_dice >= 2 || target.long_fight { 2.0f32 } else { 1.0f32 };
    let max_seed_total = if speed_dice <= 1 && max_chapter <= 2 {
        2usize
    } else if speed_dice >= 2 {
        4usize
    } else {
        3usize
    }
    .max(light_cards + usize::from(speed_dice >= 2 || target.long_fight))
    .min(if target.enemy_has_mass_attack { 5 } else { 6 });

    for allow_high_draw in [false, true] {
        if draw_sum >= want_draw_sum || deck.len() >= max_seed_total {
            break;
        }
        if allow_high_draw && draw_sum >= 1.0 {
            break;
        }
        for (c, _) in &eligible {
            if draw_sum >= want_draw_sum || deck.len() >= max_seed_total {
                break;
            }
            if (!allow_high_draw && c.cost >= 3) || (allow_high_draw && c.cost < 3) {
                continue;
            }
            let m = c.effective_mechanics();
            if m.draw_cards <= 0.0
                || is_regular_discard_card(c)
                || (is_charge_spender_card(c) && charge_gens_in_deck < 2)
                || (is_smoke_spender_card(c) && smoke_gens_in_deck < 2)
            {
                continue;
            }
            let max_c = if use_singleton || c.cost >= 3 {
                1
            } else {
                c.rarity.max_deck_copies().min(2)
            };
            while draw_sum < want_draw_sum
                && deck.len() < max_seed_total
                && in_deck.get(&c.id).copied().unwrap_or(0) < max_c
                && available_cards.get(&c.id).copied().unwrap_or(0) > 0
                && try_take_guarded(
                    c,
                    &mut deck,
                    &mut in_deck,
                    available_cards,
                    &mut light_sum,
                    &mut draw_sum,
                    &mut cost_sum,
                    &mut econ_count,
                    &mut high_cost_count,
                    &mut four_cost_count,
                    max_high_cost.saturating_sub(reserve_high_for_mass),
                    max_four_cost,
                    None,
                )
            {
                if is_charge_generator_card(c) {
                    charge_gens_in_deck += 1;
                }
                if is_smoke_generator_card(c) {
                    smoke_gens_in_deck += 1;
                }
            }
        }
    }

    // Pass 1c: Reserve Mass Attack answers when the target stage uses FarArea / FarAreaEach pages
    if target.enemy_has_mass_attack {
        let want_mass = if speed_dice >= 2 { 2usize } else { 1usize };
        let answers_mass = |c: &CombatPage| -> bool {
            if target.enemy_mass_summation_threshold > 0.0 {
                crate::progression::card_effective_dice_sum(c)
                    >= target.enemy_mass_summation_threshold.max(12.0)
            } else {
                let neg = c.mechanics.power_bonus.min(0.0);
                let max_d = c
                    .dice
                    .iter()
                    .map(|d| (d.avg() + neg).max(0.0))
                    .fold(0.0f32, f32::max);
                max_d >= target.enemy_mass_individual_max.max(7.0)
            }
        };
        let mut mass_have = deck
            .iter()
            .filter(|cid| db.combat_pages.get(*cid).is_some_and(answers_mass))
            .count();
        for (c, _) in &eligible {
            if deck.len() >= 9 || mass_have >= want_mass {
                break;
            }
            if !answers_mass(c)
                || (is_charge_spender_card(c) && charge_gens_in_deck < 2)
                || (is_smoke_spender_card(c) && smoke_gens_in_deck < 2)
            {
                continue;
            }
            let max_c = if use_singleton { 1 } else { c.rarity.max_deck_copies() };
            while deck.len() < 9
                && mass_have < want_mass
                && in_deck.get(&c.id).copied().unwrap_or(0) < max_c
                && available_cards.get(&c.id).copied().unwrap_or(0) > 0
                && try_take_guarded(
                    c,
                    &mut deck,
                    &mut in_deck,
                    available_cards,
                    &mut light_sum,
                    &mut draw_sum,
                    &mut cost_sum,
                    &mut econ_count,
                    &mut high_cost_count,
                    &mut four_cost_count,
                    max_high_cost,
                    max_four_cost,
                    Some(max_cost_sum),
                )
            {
                mass_have += 1;
                if is_charge_generator_card(c) {
                    charge_gens_in_deck += 1;
                }
                if is_smoke_generator_card(c) {
                    smoke_gens_in_deck += 1;
                }
            }
        }
    }

    // Pass 1d: Seed Charge / Smoke generators if spenders sit in top eligible picks and generators are short
    if allow_charge_spenders
        && charge_gens_in_deck < 2
        && eligible.iter().take(15).any(|(c, _)| is_charge_spender_card(c))
    {
        for (c, _) in &eligible {
            if deck.len() >= 9 || charge_gens_in_deck >= 2 {
                break;
            }
            if !is_charge_generator_card(c) {
                continue;
            }
            let max_c = if use_singleton { 1 } else { c.rarity.max_deck_copies() };
            while deck.len() < 9
                && charge_gens_in_deck < 2
                && in_deck.get(&c.id).copied().unwrap_or(0) < max_c
                && available_cards.get(&c.id).copied().unwrap_or(0) > 0
                && try_take_guarded(
                    c,
                    &mut deck,
                    &mut in_deck,
                    available_cards,
                    &mut light_sum,
                    &mut draw_sum,
                    &mut cost_sum,
                    &mut econ_count,
                    &mut high_cost_count,
                    &mut four_cost_count,
                    max_high_cost,
                    max_four_cost,
                    Some(max_cost_sum),
                )
            {
                charge_gens_in_deck += 1;
                if is_smoke_generator_card(c) {
                    smoke_gens_in_deck += 1;
                }
            }
        }
    }
    if allow_smoke_spenders
        && smoke_gens_in_deck < 2
        && eligible.iter().take(15).any(|(c, _)| is_smoke_spender_card(c))
    {
        for (c, _) in &eligible {
            if deck.len() >= 9 || smoke_gens_in_deck >= 2 {
                break;
            }
            if !is_smoke_generator_card(c) {
                continue;
            }
            let max_c = if use_singleton { 1 } else { c.rarity.max_deck_copies() };
            while deck.len() < 9
                && smoke_gens_in_deck < 2
                && in_deck.get(&c.id).copied().unwrap_or(0) < max_c
                && available_cards.get(&c.id).copied().unwrap_or(0) > 0
                && try_take_guarded(
                    c,
                    &mut deck,
                    &mut in_deck,
                    available_cards,
                    &mut light_sum,
                    &mut draw_sum,
                    &mut cost_sum,
                    &mut econ_count,
                    &mut high_cost_count,
                    &mut four_cost_count,
                    max_high_cost,
                    max_four_cost,
                    Some(max_cost_sum),
                )
            {
                smoke_gens_in_deck += 1;
                if is_charge_generator_card(c) {
                    charge_gens_in_deck += 1;
                }
            }
        }
    }

    // Pass 2: Fill remaining slots up to 9 with strongest clash/damage pages, keeping econ & Light curve balanced
    for (c, _) in &eligible {
        if deck.len() >= 9 {
            break;
        }
        if econ_count >= max_econ_cards && is_pure_econ_card(c) {
            continue;
        }
        if (is_charge_spender_card(c) && charge_gens_in_deck < 2)
            || (is_smoke_spender_card(c) && smoke_gens_in_deck < 2)
        {
            continue;
        }
        let max_c = if use_singleton { 1 } else { c.rarity.max_deck_copies() };
        while deck.len() < 9
            && !(econ_count >= max_econ_cards && is_pure_econ_card(c))
            && in_deck.get(&c.id).copied().unwrap_or(0) < max_c
            && available_cards.get(&c.id).copied().unwrap_or(0) > 0
            && try_take_guarded(
                c,
                &mut deck,
                &mut in_deck,
                available_cards,
                &mut light_sum,
                &mut draw_sum,
                &mut cost_sum,
                &mut econ_count,
                &mut high_cost_count,
                &mut four_cost_count,
                max_high_cost,
                max_four_cost,
                Some(max_cost_sum),
            )
        {
            if is_charge_generator_card(c) {
                charge_gens_in_deck += 1;
            }
            if is_smoke_generator_card(c) {
                smoke_gens_in_deck += 1;
            }
        }
    }

    // Pass 3: Fallback fill if cost guard / econ cap skipped cards and deck < 9; prefer <= 2 cost first
    for allow_high in [false, true] {
        if deck.len() >= 9 {
            break;
        }
        for (c, _) in &eligible {
            if deck.len() >= 9 {
                break;
            }
            if !allow_high && c.cost >= 3 {
                continue;
            }
            let max_c = if use_singleton { 1 } else { c.rarity.max_deck_copies() };
            while deck.len() < 9
                && in_deck.get(&c.id).copied().unwrap_or(0) < max_c
                && available_cards.get(&c.id).copied().unwrap_or(0) > 0
            {
                take_card(c, &mut deck, &mut in_deck, available_cards, &mut light_sum, &mut draw_sum, &mut cost_sum, &mut econ_count);
            }
        }
    }

    deck
}

fn is_pure_econ_card(card: &CombatPage) -> bool {
    let m = card.effective_mechanics();
    if m.light_gain <= 0.0 && m.draw_cards <= 0.0 {
        return false;
    }
    let max_die = card.dice.iter().map(|d| d.avg()).fold(0.0f32, f32::max);
    let sum_dice: f32 = card.dice.iter().map(|d| d.avg()).sum();
    card.cost <= 1 && max_die < 5.5 && sum_dice < 9.0
}

#[allow(clippy::too_many_arguments)]
fn try_take_guarded(
    c: &CombatPage,
    deck: &mut Vec<LorId>,
    in_deck: &mut HashMap<LorId, usize>,
    available: &mut HashMap<LorId, usize>,
    light_sum: &mut f32,
    draw_sum: &mut f32,
    cost_sum: &mut i32,
    econ_count: &mut usize,
    high_cost_count: &mut usize,
    four_cost_count: &mut usize,
    effective_max_high: usize,
    max_four_cost: usize,
    max_cost_sum_opt: Option<i32>,
) -> bool {
    if c.cost >= 4 && *four_cost_count >= max_four_cost {
        return false;
    }
    if c.cost >= 3 && *high_cost_count >= effective_max_high {
        return false;
    }
    if let Some(max_sum) = max_cost_sum_opt
        && c.cost >= 2
        && (*cost_sum + c.cost) > max_sum
    {
        return false;
    }
    if c.cost >= 3 {
        *high_cost_count += 1;
        if c.cost >= 4 {
            *four_cost_count += 1;
        }
    }
    take_card(c, deck, in_deck, available, light_sum, draw_sum, cost_sum, econ_count);
    true
}

#[allow(clippy::too_many_arguments)]
fn take_card(
    c: &CombatPage,
    deck: &mut Vec<LorId>,
    in_deck: &mut HashMap<LorId, usize>,
    available: &mut HashMap<LorId, usize>,
    light_sum: &mut f32,
    draw_sum: &mut f32,
    cost_sum: &mut i32,
    econ_count: &mut usize,
) {
    if let Some(cnt) = available.get_mut(&c.id)
        && *cnt > 0
    {
        *cnt -= 1;
        *in_deck.entry(c.id.clone()).or_insert(0) += 1;
        deck.push(c.id.clone());
        let m = c.effective_mechanics();
        *light_sum += m.light_gain;
        *draw_sum += m.draw_cards;
        *cost_sum += c.cost;
        if is_pure_econ_card(c) {
            *econ_count += 1;
        }
    }
}

fn compute_squad_diffs(
    db: &GameDatabase,
    cur: &FloorSquad,
    opt: &FloorSquad,
    target: &TargetProfile,
    mode: Playstyle,
) -> Vec<DiffLine> {
    let mut diffs = Vec::new();
    for (c, o) in cur.librarians.iter().zip(&opt.librarians) {
        if o.pinned {
            continue;
        }
        if c.key_page_id != o.key_page_id {
            let old_name = db.book_name(&c.key_page_id);
            let new_name = db.book_name(&o.key_page_id);
            let reason = match (db.key_pages.get(&c.key_page_id), db.key_pages.get(&o.key_page_id)) {
                (Some(ok), Some(nk)) if nk.speed_dice > ok.speed_dice => {
                    format!("+{} Speed Die & higher HP/BP ({}/{} vs {}/{})", nk.speed_dice - ok.speed_dice, nk.hp, nk.bp, ok.hp, ok.bp)
                }
                (_, Some(nk)) => {
                    format!("Stronger stats ({} HP / {} BP / {} Cost) & resistances", nk.hp, nk.bp, nk.passive_cost)
                }
                _ => "Higher overall Key Page value".to_string(),
            };
            diffs.push(DiffLine {
                librarian: o.name.clone(),
                category: "Key Page",
                summary: format!("{old_name} -> {new_name}"),
                reason,
            });
        }

        let mut old_counts: HashMap<&LorId, usize> = HashMap::new();
        for id in &c.deck {
            *old_counts.entry(id).or_insert(0) += 1;
        }
        let mut new_counts: HashMap<&LorId, usize> = HashMap::new();
        for id in &o.deck {
            *new_counts.entry(id).or_insert(0) += 1;
        }

        let mut removed = Vec::new();
        let mut added = Vec::new();
        for (id, &cnt) in &old_counts {
            let nc = new_counts.get(id).copied().unwrap_or(0);
            for _ in 0..cnt.saturating_sub(nc) {
                removed.push((*id).clone());
            }
        }
        for (id, &cnt) in &new_counts {
            let oc = old_counts.get(id).copied().unwrap_or(0);
            for _ in 0..cnt.saturating_sub(oc) {
                added.push((*id).clone());
            }
        }

        for (rem, add) in removed.into_iter().zip(added) {
            let rname = db.card_name(&rem);
            let aname = db.card_name(&add);
            let reason = explain_card_swap(db, &rem, &add, target, mode);
            diffs.push(DiffLine {
                librarian: o.name.clone(),
                category: "Card Swap",
                summary: format!("-{rname}  +{aname}"),
                reason,
            });
        }

        if c.attributed_passive_ids != o.attributed_passive_ids && !o.attributed_passive_ids.is_empty() {
            let names: Vec<String> = o
                .attributed_passive_ids
                .iter()
                .filter_map(|id| db.passives.get(id).map(|p| p.name.clone()))
                .collect();
            diffs.push(DiffLine {
                librarian: o.name.clone(),
                category: "Passive",
                summary: format!("Attribute: {}", names.join(", ")),
                reason: "Best passive power/economy within Key Page cost cap".into(),
            });
        }
    }
    diffs
}

fn explain_card_swap(
    db: &GameDatabase,
    old_id: &LorId,
    new_id: &LorId,
    target: &TargetProfile,
    mode: Playstyle,
) -> String {
    let old_c = db.combat_pages.get(old_id);
    let new_c = db.combat_pages.get(new_id);
    if let (Some(oc), Some(nc)) = (old_c, new_c) {
        let nm = nc.effective_mechanics();
        let om = oc.effective_mechanics();
        if nm.light_gain > om.light_gain {
            return format!("Improves Light economy (+{:.0} Light) at cost {}", nm.light_gain, nc.cost);
        }
        if nm.draw_cards > om.draw_cards {
            return format!("Adds page draw (+{:.0} draw) to prevent hand bricking", nm.draw_cards);
        }
        if mode == Playstyle::SmartAuto && om.auto_p_unfriendly && !nm.auto_p_unfriendly {
            return "More reliable under Smart Auto-Battle (fewer conditional/exhaust traps)".into();
        }
        if target.slash_mult > 1.25 && nc.dice.iter().any(|d| d.detail == BehaviourDetail::Slash) {
            return "Exploits enemy Slash weakness".into();
        }
        if target.blunt_mult > 1.25 && nc.dice.iter().any(|d| d.detail == BehaviourDetail::Hit) {
            return "Exploits enemy Blunt weakness".into();
        }
        let o_avg: f32 = oc.dice.iter().map(|d| d.avg()).sum();
        let n_avg: f32 = nc.dice.iter().map(|d| d.avg()).sum();
        if n_avg > o_avg + 0.5 {
            return format!("Higher average dice output ({n_avg:.1} vs {o_avg:.1})");
        }
        return format!("Better clash & cost efficiency (Cost {} vs {})", nc.cost, oc.cost);
    }
    "Upgrades deck consistency".into()
}

#[cfg(test)]
mod tests {
    use super::*;
    use ruina_core::CilMechanics;

    #[test]
    fn on_kill_passives_keep_value_on_multi_enemy_stage() {
        let bias = FloorBias {
            slash_w: 1.0,
            pierce_w: 1.0,
            blunt_w: 1.0,
            block_w: 1.0,
            evade_w: 1.0,
            burn_w: 1.0,
            bleed_w: 1.0,
            smoke_w: 1.0,
            charge_w: 1.0,
        };
        let instant_cooking = PassiveDef {
            id: LorId::vanilla(210002),
            name: "Instant Cooking".into(),
            desc: "Recover 10% HP upon defeating an enemy. (Max. 12)".into(),
            rarity: ruina_core::Rarity::Common,
            cost: 4,
            can_give: true,
            is_enemy_only: false,
            inner_type: -1,
            mechanics: CilMechanics {
                hp_heal: 12.0,
                ..CilMechanics::default()
            },
        };
        let hook = PassiveDef {
            id: LorId::vanilla(200010),
            name: "Hook".into(),
            desc: "Upon defeating an enemy, gain 1 Strength next Scene.".into(),
            rarity: ruina_core::Rarity::Common,
            cost: 1,
            can_give: true,
            is_enemy_only: false,
            inner_type: -1,
            mechanics: CilMechanics {
                strength_gain: 1.0,
                ..CilMechanics::default()
            },
        };

        for p in [&instant_cooking, &hook] {
            let s1 = score_passive(p, &bias, Playstyle::SmartAuto, 1, true, false, true, false);
            let s2 = score_passive(p, &bias, Playstyle::SmartAuto, 2, true, false, true, false);
            let s3 = score_passive(p, &bias, Playstyle::SmartAuto, 3, true, false, true, false);
            assert_eq!(s1, 0.0, "{} must score 0.0 on 1-enemy stage", p.name);
            assert!(
                s2 > 0.0 && s2 < s3 * 0.35,
                "{} on 2-enemy stage ({s2}) should be discounted vs 3-enemy ({s3})",
                p.name
            );
            assert!(s3 > 5.0, "{} must retain strong value on 3+ enemy stages ({s3})", p.name);
        }
    }

    #[test]
    fn passive_scoring_filters_ranged_restfulness_discard_and_discounts_scene1() {
        let bias = FloorBias {
            slash_w: 1.0,
            pierce_w: 1.0,
            blunt_w: 1.0,
            block_w: 1.0,
            evade_w: 1.0,
            burn_w: 1.0,
            bleed_w: 1.0,
            smoke_w: 1.0,
            charge_w: 1.0,
        };
        let ranged_passive = PassiveDef {
            id: LorId::vanilla(250008),
            name: "Bulls-eye".into(),
            desc: "Ranged Combat Pages deal +2 damage and gain +1 Power.".into(),
            rarity: ruina_core::Rarity::Common,
            cost: 3,
            can_give: true,
            is_enemy_only: false,
            inner_type: -1,
            mechanics: CilMechanics {
                power_bonus: 1.0,
                ..CilMechanics::default()
            },
        };
        let restfulness = PassiveDef {
            id: LorId::vanilla(220008),
            name: "Restfulness".into(),
            desc: "Restore 1 Light at the end of a Scene if the character did not use any pages that Scene".into(),
            rarity: ruina_core::Rarity::Common,
            cost: 2,
            can_give: true,
            is_enemy_only: false,
            inner_type: -1,
            mechanics: CilMechanics {
                light_gain: 1.0,
                ..CilMechanics::default()
            },
        };
        let best_choice = PassiveDef {
            id: LorId::vanilla(220005),
            name: "Best Choice".into(),
            desc: "Recover 3 HP whenever the character discards a page".into(),
            rarity: ruina_core::Rarity::Common,
            cost: 1,
            can_give: true,
            is_enemy_only: false,
            inner_type: -1,
            mechanics: CilMechanics {
                hp_heal: 3.0,
                discard_trigger: true,
                ..CilMechanics::default()
            },
        };
        let blind_fire = PassiveDef {
            id: LorId::vanilla(230005),
            name: "Blind Fire".into(),
            desc: "Gain +2 Power for the first Scene".into(),
            rarity: ruina_core::Rarity::Rare,
            cost: 3,
            can_give: true,
            is_enemy_only: false,
            inner_type: -1,
            mechanics: CilMechanics {
                power_bonus: 2.0,
                ..CilMechanics::default()
            },
        };
        let perm_power = PassiveDef {
            id: LorId::vanilla(240006),
            name: "Permanent Power".into(),
            desc: "Gain +1 Power to all dice.".into(),
            rarity: ruina_core::Rarity::Rare,
            cost: 4,
            can_give: true,
            is_enemy_only: false,
            inner_type: -1,
            mechanics: CilMechanics {
                power_bonus: 1.0,
                ..CilMechanics::default()
            },
        };

        assert_eq!(
            score_passive(&ranged_passive, &bias, Playstyle::SmartAuto, 3, false, false, true, false),
            0.0,
            "Ranged passive must score 0.0 on melee-only Key Page"
        );
        assert!(
            score_passive(&ranged_passive, &bias, Playstyle::SmartAuto, 3, false, true, false, false) > 5.0,
            "Ranged passive must retain > 5.0 on ranged Key Page"
        );
        assert!(
            score_passive(&restfulness, &bias, Playstyle::SmartAuto, 3, true, false, true, false) < 1.5,
            "Restfulness must fall below the 1.5 attribution threshold in SmartAuto"
        );
        assert_eq!(
            score_passive(&best_choice, &bias, Playstyle::SmartAuto, 3, false, false, true, false),
            0.0,
            "Discard passive must score 0.0 without Discard synergy"
        );
        assert!(
            score_passive(&best_choice, &bias, Playstyle::SmartAuto, 3, false, false, true, true) > 3.0,
            "Discard passive must keep > 3.0 on Discard Key Page"
        );
        let bf_long = score_passive(&blind_fire, &bias, Playstyle::SmartAuto, 4, true, false, true, false);
        let perm_long = score_passive(&perm_power, &bias, Playstyle::SmartAuto, 4, true, false, true, false);
        assert!(
            bf_long < perm_long,
            "Scene-1 Blind Fire ({bf_long}) must score below permanent +1 Power ({perm_long}) on long fights"
        );
    }

    #[test]
    fn standby_dice_score_resists_and_exclude_from_mass_sum() {
        let bias = FloorBias {
            slash_w: 1.0,
            pierce_w: 1.0,
            blunt_w: 1.0,
            block_w: 1.0,
            evade_w: 1.0,
            bleed_w: 1.0,
            burn_w: 1.0,
            smoke_w: 1.0,
            charge_w: 1.0,
        };
        let make_card = |cost, dice| CombatPage {
            id: LorId::vanilla(990101),
            name: "Counter Test".into(),
            artwork: String::new(),
            rarity: ruina_core::Rarity::Uncommon,
            range: CardRange::Near,
            cost,
            chapter: 5,
            priority: 0,
            script: String::new(),
            script_desc: String::new(),
            options: Vec::new(),
            dice,
            mechanics: CilMechanics::default(),
            is_collectible: true,
            is_ego_or_special: false,
        };
        let make_die = |min, max, btype, detail| ruina_core::DiceBehaviour {
            min,
            max,
            btype,
            detail,
            script: String::new(),
            desc: String::new(),
            mechanics: CilMechanics::default(),
        };
        let standby_pierce = make_card(1, vec![make_die(6, 10, BehaviourType::Standby, BehaviourDetail::Penetrate)]);
        let target_weak = TargetProfile {
            pierce_mult: 2.0,
            ..Default::default()
        };
        let target_endured = TargetProfile {
            pierce_mult: 0.5,
            ..Default::default()
        };
        let weak_score = score_combat_page(&standby_pierce, &target_weak, &bias, Playstyle::SmartAuto, &[], None);
        let end_score = score_combat_page(&standby_pierce, &target_endured, &bias, Playstyle::SmartAuto, &[], None);
        assert!(weak_score > end_score + 10.0, "Standby Pierce score should track enemy resistance ({weak_score} vs {end_score})");

        let target_mass = TargetProfile {
            enemy_has_mass_attack: true,
            ..Default::default()
        };
        let double_standby = make_card(2, vec![
            make_die(7, 9, BehaviourType::Standby, BehaviourDetail::Slash),
            make_die(7, 9, BehaviourType::Standby, BehaviourDetail::Slash),
        ]);
        let mass_off = score_combat_page(&double_standby, &TargetProfile::default(), &bias, Playstyle::SmartAuto, &[], None);
        let mass_on = score_combat_page(&double_standby, &target_mass, &bias, Playstyle::SmartAuto, &[], None);
        assert!((mass_on - mass_off).abs() < 0.01, "Standby dice must not receive Mass Summation bonus ({mass_off} vs {mass_on})");
    }

    #[allow(clippy::too_many_arguments)]
    fn make_test_card(id: i32, name: &str, cost: i32, range: CardRange, script: &str, desc: &str, mech: CilMechanics, opts: Vec<&str>) -> CombatPage {
        CombatPage {
            id: LorId::vanilla(id),
            name: name.into(),
            artwork: String::new(),
            rarity: ruina_core::Rarity::Uncommon,
            range,
            cost,
            chapter: 6,
            priority: 0,
            script: script.into(),
            script_desc: desc.into(),
            options: opts.into_iter().map(String::from).collect(),
            dice: vec![ruina_core::DiceBehaviour {
                min: 4,
                max: 8,
                btype: BehaviourType::Atk,
                detail: BehaviourDetail::Slash,
                script: String::new(),
                desc: String::new(),
                mechanics: CilMechanics::default(),
            }],
            mechanics: mech,
            is_collectible: true,
            is_ego_or_special: false,
        }
    }

    fn make_test_kp(id: i32, name: &str, range_type: &str, categories: Vec<&str>, passives: Vec<i32>, only_cards: Vec<i32>) -> KeyPage {
        KeyPage {
            id: LorId::vanilla(id),
            text_id: id,
            name: name.into(),
            book_icon: String::new(),
            character_skin: String::new(),
            rarity: ruina_core::Rarity::Unique,
            chapter: 6,
            episode: 0,
            range_type: range_type.into(),
            hp: 90,
            bp: 50,
            speed_min: 2,
            speed_max: 6,
            speed_dice: 2,
            passive_cost: 10,
            resists: ruina_core::ResistSet::default(),
            passives: passives
                .into_iter()
                .map(|p| ruina_core::PassiveSlotSpec {
                    id: LorId::vanilla(p),
                    unlock_level: 1,
                })
                .collect(),
            only_cards,
            categories: categories.into_iter().map(String::from).collect(),
            is_enemy_only: false,
            can_equip: true,
            equip_limit: 1,
        }
    }

    fn make_test_passive(id: i32, name: &str, desc: &str, cost: i32, mech: CilMechanics) -> PassiveDef {
        PassiveDef {
            id: LorId::vanilla(id),
            name: name.into(),
            desc: desc.into(),
            rarity: ruina_core::Rarity::Common,
            cost,
            inner_type: -1,
            can_give: true,
            is_enemy_only: false,
            mechanics: mech,
        }
    }

    #[test]
    fn thumb_ammo_separated_from_regular_discard() {
        let mut db = GameDatabase::default();
        let shock_round = make_test_card(
            602004,
            "Shock Round",
            2,
            CardRange::Near,
            "discard2draw1",
            "[On Use] Randomly discard 2 pages; for each Ammunition discarded, +1 Power",
            CilMechanics {
                discard_trigger: true,
                draw_cards: 1.0,
                ..CilMechanics::default()
            },
            vec!["OnlyPage"],
        );
        let regular_discard = make_test_card(
            504004,
            "Daring Decision",
            3,
            CardRange::Near,
            "discardall",
            "[On Use] Discard all pages in hand; gain Strength next Scene",
            CilMechanics {
                discard_trigger: true,
                ..CilMechanics::default()
            },
            vec![],
        );
        let best_choice = make_test_passive(
            220005,
            "Best Choice",
            "Recover 3 HP whenever the character discards a page",
            1,
            CilMechanics {
                hp_heal: 3.0,
                discard_trigger: true,
                ..CilMechanics::default()
            },
        );
        let ammo_supply = make_test_passive(
            250005,
            "Ammunition Supply",
            "Add 1 random Ammunition page to hand every 3 Melee hits",
            3,
            CilMechanics {
                power_bonus: 1.0,
                ..CilMechanics::default()
            },
        );
        let kalo_kp = make_test_kp(
            250006,
            "Kalo's Page",
            "Hybrid",
            vec!["Thumb"],
            vec![250005],
            vec![602004],
        );

        db.combat_pages.insert(shock_round.id.clone(), shock_round.clone());
        db.combat_pages.insert(regular_discard.id.clone(), regular_discard.clone());
        db.passives.insert(best_choice.id.clone(), best_choice.clone());
        db.passives.insert(ammo_supply.id.clone(), ammo_supply.clone());

        let mut avail = HashMap::new();
        avail.insert(shock_round.id.clone(), 3);
        assert_eq!(count_discard_cards(&db, &avail), 0, "Thumb ammo-discard must not count as regular Discard");
        assert!(!key_page_is_discard_dependent(&db, &kalo_kp), "Thumb Key Page must not trigger regular Discard passives");

        avail.insert(regular_discard.id.clone(), 2);
        assert_eq!(count_discard_cards(&db, &avail), 2);

        let bias = FloorBias::default();
        assert_eq!(score_passive(&best_choice, &bias, Playstyle::SmartAuto, 3, false, true, true, false), 0.0);
        assert_eq!(score_passive(&ammo_supply, &bias, Playstyle::SmartAuto, 3, false, false, true, false), 0.0);
        assert!(score_passive(&ammo_supply, &bias, Playstyle::SmartAuto, 3, false, true, true, false) > 3.0);
    }

    #[test]
    fn charge_and_smoke_spenders_require_generators() {
        let mut db = GameDatabase::default();
        let rip_space = make_test_card(
            506001,
            "Rip Space",
            2,
            CardRange::Near,
            "warpSkill",
            "[On Use] Spend all Charge for +8 Power",
            CilMechanics {
                charge_spend: 10.0,
                power_bonus: 8.0,
                ..CilMechanics::default()
            },
            vec![],
        );
        let smoke_smash = make_test_card(
            615003,
            "Smoke Smash",
            2,
            CardRange::Near,
            "powerup2byselfsmoke9",
            "[On Use] At 9+ Smoke, all dice gain +2 Power",
            CilMechanics {
                power_bonus: 2.0,
                ..CilMechanics::default()
            },
            vec![],
        );
        let energy_cycle = make_test_card(
            506002,
            "Energy Cycle",
            1,
            CardRange::Near,
            "warpCharge4",
            "[On Use] Gain 4 Charge",
            CilMechanics {
                charge_gain: 4.0,
                ..CilMechanics::default()
            },
            vec![],
        );
        let exhale_smoke = make_test_card(
            615006,
            "Exhale Smoke",
            1,
            CardRange::Near,
            "smokeSelf8",
            "[On Use] Gain 8 Smoke",
            CilMechanics {
                smoke_gain: 8.0,
                ..CilMechanics::default()
            },
            vec![],
        );
        let filler_a = make_test_card(1001, "Filler A", 1, CardRange::Near, "", "", CilMechanics::default(), vec![]);
        let filler_b = make_test_card(1002, "Filler B", 1, CardRange::Near, "", "", CilMechanics::default(), vec![]);
        let filler_c = make_test_card(1003, "Filler C", 0, CardRange::Near, "", "", CilMechanics { light_gain: 1.0, ..CilMechanics::default() }, vec![]);
        let filler_d = make_test_card(1004, "Filler D", 1, CardRange::Near, "", "", CilMechanics { draw_cards: 1.0, ..CilMechanics::default() }, vec![]);

        for c in [&rip_space, &smoke_smash, &energy_cycle, &exhale_smoke, &filler_a, &filler_b, &filler_c, &filler_d] {
            db.combat_pages.insert(c.id.clone(), c.clone());
        }

        let kp_plain = make_test_kp(250001, "Plain Fixer", "Near", vec![], vec![], vec![]);
        let mut avail_no_gens = HashMap::from([
            (rip_space.id.clone(), 2),
            (smoke_smash.id.clone(), 2),
            (filler_a.id.clone(), 3),
            (filler_b.id.clone(), 3),
            (filler_c.id.clone(), 3),
            (filler_d.id.clone(), 3),
        ]);
        let deck_no_gens = build_optimal_deck(
            &db,
            Some(&kp_plain),
            &[],
            &mut avail_no_gens,
            &TargetProfile::default(),
            &FloorBias::default(),
            Playstyle::SmartAuto,
            6,
            false,
        );
        assert_eq!(deck_no_gens.len(), 9);
        assert!(!deck_no_gens.contains(&rip_space.id), "Rip Space must be gated out without Charge generators");
        assert!(!deck_no_gens.contains(&smoke_smash.id), "Smoke Smash must be gated out without Smoke generators");

        let mut avail_with_gens = avail_no_gens.clone();
        avail_with_gens.insert(rip_space.id.clone(), 2);
        avail_with_gens.insert(smoke_smash.id.clone(), 2);
        avail_with_gens.insert(energy_cycle.id.clone(), 3);
        avail_with_gens.insert(exhale_smoke.id.clone(), 3);
        let deck_with_gens = build_optimal_deck(
            &db,
            Some(&kp_plain),
            &[],
            &mut avail_with_gens,
            &TargetProfile::default(),
            &FloorBias::default(),
            Playstyle::SmartAuto,
            6,
            false,
        );
        assert_eq!(deck_with_gens.len(), 9);
        assert!(deck_with_gens.contains(&rip_space.id), "Rip Space should be allowed when >= 2 Charge generators exist");
        assert!(deck_with_gens.contains(&smoke_smash.id), "Smoke Smash should be allowed when >= 2 Smoke generators exist");
    }

    #[test]
    fn locked_patrons_red_mist_and_purple_tear_stances_protected() {
        let mut db = GameDatabase::default();
        let binah_kp = make_test_kp(8, "Binah's Page", "Near", vec!["DeckFixed"], vec![], vec![]);
        let red_mist_kp = make_test_kp(250022, "The Red Mist's Page", "Near", vec![], vec![], vec![]);
        let purple_tear_kp = make_test_kp(250035, "The Purple Tear's Page", "Hybrid", vec![], vec![], vec![]);
        let extra_kp = make_test_kp(250010, "Fixer Page", "Near", vec![], vec![], vec![]);
        for k in [&binah_kp, &red_mist_kp, &purple_tear_kp, &extra_kp] {
            db.key_pages.insert(k.id.clone(), k.clone());
        }

        let stance_card = make_test_card(609001, "Stance Exclusive", 2, CardRange::Near, "", "", CilMechanics::default(), vec![]);
        let backup_card = make_test_card(1005, "Backup Strike", 1, CardRange::Near, "", "", CilMechanics { light_gain: 1.0, draw_cards: 1.0, ..CilMechanics::default() }, vec![]);
        let filler_a = make_test_card(1006, "Slash A", 1, CardRange::Near, "", "", CilMechanics::default(), vec![]);
        let filler_b = make_test_card(1007, "Slash B", 1, CardRange::Near, "", "", CilMechanics::default(), vec![]);
        for c in [&stance_card, &backup_card, &filler_a, &filler_b] {
            db.combat_pages.insert(c.id.clone(), c.clone());
        }

        let pt_deck: Vec<LorId> = std::iter::repeat_n(backup_card.id.clone(), 9)
            .chain(std::iter::repeat_n(stance_card.id.clone(), 2))
            .collect();
        let binah_deck: Vec<LorId> = std::iter::repeat_n(filler_a.id.clone(), 9).collect();

        let snap = SaveSnapshot {
            version: "1".into(),
            chapter: 6,
            opened_sephirah: vec![Sephirah::Binah, Sephirah::Gebura],
            cleared_stages: HashMap::new(),
            unlocked_stages: Vec::new(),
            unequipped_cards: HashMap::new(),
            total_owned_cards: HashMap::from([
                (stance_card.id.clone(), 2), // ALL 2 copies held inside Purple Tear deck2
                (backup_card.id.clone(), 9),
                (filler_a.id.clone(), 12),
                (filler_b.id.clone(), 3),
            ]),
            owned_books: vec![
                OwnedBookInstance {
                    book_id: LorId::vanilla(8),
                    instance_id: 1,
                    locked: true,
                    equipped_to_book_instance_id: -1,
                    donor_book_instance_ids: vec![],
                    deck: binah_deck.clone(),
                    passives: vec![],
                    is_black_silence: false,
                },
                OwnedBookInstance {
                    book_id: LorId::vanilla(250022),
                    instance_id: 2,
                    locked: false,
                    equipped_to_book_instance_id: -1,
                    donor_book_instance_ids: vec![],
                    deck: vec![],
                    passives: vec![],
                    is_black_silence: false,
                },
                OwnedBookInstance {
                    book_id: LorId::vanilla(250035),
                    instance_id: 3,
                    locked: false,
                    equipped_to_book_instance_id: -1,
                    donor_book_instance_ids: vec![],
                    deck: pt_deck,
                    passives: vec![],
                    is_black_silence: false,
                },
                OwnedBookInstance {
                    book_id: LorId::vanilla(250010),
                    instance_id: 4,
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
            floors: HashMap::from([
                (
                    Sephirah::Binah,
                    ruina_save::FloorSaveState {
                        sephirah: Sephirah::Binah,
                        level: 1,
                        progress: 0,
                        mission_counts: HashMap::new(),
                        units: vec![
                            ruina_save::LibrarianSaveState {
                                unit_index: 0,
                                name: "Binah".into(),
                                name_id: -1,
                                book_instance_id: 1,
                                default_deck: vec![],
                            },
                            ruina_save::LibrarianSaveState {
                                unit_index: 1,
                                name: "Asst".into(),
                                name_id: -1,
                                book_instance_id: 4,
                                default_deck: vec![],
                            },
                        ],
                    },
                ),
                (
                    Sephirah::Gebura,
                    ruina_save::FloorSaveState {
                        sephirah: Sephirah::Gebura,
                        level: 1,
                        progress: 0,
                        mission_counts: HashMap::new(),
                        units: vec![
                            ruina_save::LibrarianSaveState {
                                unit_index: 0,
                                name: "Gebura".into(),
                                name_id: -1,
                                book_instance_id: 2,
                                default_deck: vec![],
                            },
                        ],
                    },
                ),
            ]),
            story_seen: Vec::new(),
        };

        assert!(can_unit_equip_key_page(&red_mist_kp, Sephirah::Gebura, 0));
        assert!(!can_unit_equip_key_page(&red_mist_kp, Sephirah::Gebura, 1));
        assert!(!can_unit_equip_key_page(&red_mist_kp, Sephirah::Binah, 1));

        let binah_res = optimize_floor_squad(&db, &snap, Sephirah::Binah, Playstyle::SmartAuto, None, &[false, false], false);
        assert_eq!(binah_res.optimal_squad.librarians[0].key_page_instance_id, 1, "Binah Patron fixed Key Page must stay pinned");
        assert_eq!(binah_res.optimal_squad.librarians[0].deck, binah_deck, "Binah Patron fixed deck must remain untouched");
        assert_ne!(binah_res.optimal_squad.librarians[1].key_page_id.id, 250022, "Red Mist must never be equipped on Binah floor");
        assert!(
            !binah_res.optimal_squad.librarians[1].deck.contains(&stance_card.id),
            "Cards in Purple Tear stances 1..3 must remain reserved and never double-allocated"
        );
    }
}
