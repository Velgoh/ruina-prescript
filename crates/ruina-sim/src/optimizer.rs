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
    stage_id: Option<i32>,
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
    enemy_has_counter_dice: bool,
    enemy_copies_player_deck: bool,
    enemy_avg_top_die: f32,
}

impl Default for TargetProfile {
    fn default() -> Self {
        Self {
            stage_id: None,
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
            enemy_has_counter_dice: false,
            enemy_copies_player_deck: false,
            enemy_avg_top_die: 5.0,
        }
    }
}

pub fn deployable_librarians(
    snap: &SaveSnapshot,
    seph: Sephirah,
    target_stage: Option<&StageDef>,
) -> usize {
    let unlocked = snap.unlocked_librarians(seph).max(1);
    let red_mist_cleared = snap.is_stage_cleared(&LorId::vanilla(50009));
    let selectable = if let Some(stg) = target_stage {
        (0..unlocked)
            .filter(|&idx| !stg.is_unit_locked_in_battle_setting(seph, idx, red_mist_cleared))
            .count()
            .max(1)
    } else {
        unlocked
    };
    if let Some(cap) = target_stage.and_then(|s| s.max_deployable_librarians()) {
        selectable.min(cap).max(1)
    } else {
        selectable
    }
}

pub fn build_current_squad(
    db: &GameDatabase,
    snap: &SaveSnapshot,
    seph: Sephirah,
    pinned_units: &[bool],
) -> FloorSquad {
    build_current_squad_limited(db, snap, seph, pinned_units, None)
}

pub fn build_current_squad_limited(
    db: &GameDatabase,
    snap: &SaveSnapshot,
    seph: Sephirah,
    pinned_units: &[bool],
    max_units: Option<usize>,
) -> FloorSquad {
    let unlocked = snap.unlocked_librarians(seph).max(1);
    let mut librarians = Vec::with_capacity(unlocked);
    if let Some(fl) = snap.floors.get(&seph) {
        for (idx, u) in fl.units.iter().take(unlocked).enumerate() {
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
                    LorId::vanilla(if idx == 0 { seph.csharp_enum() } else { 10 }),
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
                is_reserve: max_units.is_some_and(|cap| idx >= cap),
                is_locked: false,
                key_page_id: kp_id,
                key_page_instance_id: kp_inst,
                attributed_donor_instances: donors,
                attributed_passive_ids: passives,
                attributed_passive_sources: passive_sources,
                deck,
                extra_decks: Vec::new(),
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
    let deploy_cap = target_stage.and_then(|s| s.max_deployable_librarians());
    let current_squad = build_current_squad_limited(db, snap, seph, pinned_units, deploy_cap);
    let target = build_target_profile(db, target_stage);
    let (floor_bias, synergy_note) = sephirah_synergy_bias(db, snap, seph);

    // 1. Track global pool: cards & key pages already locked by pinned librarians, Ensemble-locked floors, or PT stances.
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
        Some(seph),
        &mut locked_instances,
        &mut available_cards,
        theorycraft_all,
    );

    // Reserve pinned librarians, locked Patrons (Binah/Black Silence/fixed decks), and stage-locked units
    let red_mist_cleared = snap.is_stage_cleared(&LorId::vanilla(50009));
    let mut optimal_libs = current_squad.librarians.clone();
    let mut locked_patrons = vec![false; optimal_libs.len()];
    for (idx, lib) in optimal_libs.iter_mut().enumerate() {
        lib.is_locked = target_stage.is_some_and(|stg| {
            stg.is_unit_locked_in_battle_setting(seph, lib.unit_index, red_mist_cleared)
        });
        let locked_patron = is_locked_patron_librarian(db, snap, seph, lib);
        locked_patrons[idx] = locked_patron;
        if lib.pinned || locked_patron || lib.is_locked {
            if lib.key_page_instance_id > 0 {
                locked_instances.insert(lib.key_page_instance_id);
            }
            if lib.pinned {
                for &d in &lib.attributed_donor_instances {
                    locked_instances.insert(d);
                }
            }
            // Do not reserve cards on stage-locked non-fixed units so active deployable allies can use them.
            if !theorycraft_all
                && (lib.pinned || (locked_patron && !lib.is_locked))
                && (lib.pinned || lib.key_page_instance_id > 0)
            {
                for cid in &lib.deck {
                    if let Some(cnt) = available_cards.get_mut(cid) {
                        *cnt = cnt.saturating_sub(1);
                    }
                }
            }
        }
    }

    // 2. Priority-tiered equipping: Active starting slots first, Reserve bench slots second
    // so reserves never steal top Key Pages, Passives, or Combat Pages, and no librarian is left naked.
    let target_dmg_mults = [target.slash_mult, target.pierce_mult, target.blunt_mult];
    for reserve_tier in [false, true] {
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
                if matches!(target.stage_id, Some(206005 | 207005 | 208004 | 209003 | 209004 | 210006 | 210009 | 50014 | 60003 | 60004 | 70002 | 70006)) && b.book_id.id == 250024 {
                    // Reserve Myo strictly as donor for Myongest attribution on endgame Realizations/bosses.
                    return None;
                }
                if target.stage_id == Some(60004) && b.book_id.id == RED_MIST_BOOK_ID {
                    // Reserve Red Mist strictly as The Strongest donor for Yesod's Myongest Purple Tear on 60004.
                    return None;
                }
                if target.stage_id == Some(60003) && seph != Sephirah::Gebura && b.book_id.id == RED_MIST_BOOK_ID {
                    // Reserve Red Mist exclusively for Floor 1 (Gebura) on Black Silence.
                    return None;
                }
                let s = score_key_page(db, kp, &target, &floor_bias, mode, discard_cards_available);
                Some((b, kp, s))
            })
            .collect();
        candidate_books.sort_by(|a, b| b.2.total_cmp(&a.2));

        for (idx, lib) in optimal_libs.iter_mut().enumerate() {
            if lib.is_reserve != reserve_tier || lib.pinned || locked_patrons[idx] || lib.is_locked {
                continue;
            }
            let prefer_red_mist = seph == Sephirah::Gebura && lib.unit_index == 0;
            let prefer_purple_tear = (matches!(target.stage_id, Some(209003 | 209004))
                && seph == Sephirah::Hokma
                && lib.unit_index == 0)
                || (target.stage_id == Some(207005)
                    && seph == Sephirah::Chesed
                    && lib.unit_index == 0);
            let prefer_pluto_carry = target.stage_id == Some(70009)
                && seph == Sephirah::Hokma
                && lib.unit_index == 0;
            if let Some((best_b, _, _)) = candidate_books
                .iter()
                .find(|(b, kp, _)| {
                    prefer_red_mist
                        && b.book_id.id == RED_MIST_BOOK_ID
                        && !locked_instances.contains(&b.instance_id)
                        && can_unit_equip_key_page(kp, seph, lib.unit_index)
                })
                .or_else(|| {
                    candidate_books.iter().find(|(b, kp, _)| {
                        prefer_purple_tear
                            && b.book_id.id == 250035
                            && !locked_instances.contains(&b.instance_id)
                            && can_unit_equip_key_page(kp, seph, lib.unit_index)
                    })
                })
                .or_else(|| {
                    candidate_books.iter().find(|(b, kp, _)| {
                        prefer_pluto_carry
                            && b.book_id.id == 260011
                            && !locked_instances.contains(&b.instance_id)
                            && can_unit_equip_key_page(kp, seph, lib.unit_index)
                    })
                })
                .or_else(|| {
                    candidate_books.iter().find(|(b, kp, _)| {
                        !locked_instances.contains(&b.instance_id)
                            && can_unit_equip_key_page(kp, seph, lib.unit_index)
                    })
                })
            {
                lib.key_page_id = best_b.book_id.clone();
                lib.key_page_instance_id = best_b.instance_id;
                locked_instances.insert(best_b.instance_id);
            }
        }

        for lib in &mut optimal_libs {
            if lib.is_reserve != reserve_tier || lib.pinned || lib.is_locked {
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
                target_dmg_mults,
                mode,
                target.total_enemies,
                target.long_fight,
                discard_ready,
                target.enemy_copies_player_deck,
                target.stage_id,
            );
            lib.attributed_donor_instances = donors;
            lib.attributed_passive_ids = passives;
            lib.attributed_passive_sources = passive_sources;
        }

        for (idx, lib) in optimal_libs.iter_mut().enumerate() {
            if lib.is_reserve != reserve_tier || lib.pinned || locked_patrons[idx] || lib.is_locked {
                continue;
            }
            let kp = db.key_pages.get(&lib.key_page_id);
            if is_purple_tear_key_page(kp) {
                let (slash_deck, extra_stances) = build_purple_tear_stances(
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
                lib.deck = slash_deck;
                lib.extra_decks = extra_stances;
            } else {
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
                lib.extra_decks.clear();
            }
        }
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

fn is_purple_tear_key_page(kp: Option<&KeyPage>) -> bool {
    kp.is_some_and(|k| {
        k.id.package_id.is_empty()
            && (k.id.id == 250035
                || k.passives
                    .iter()
                    .any(|p| p.id.id == 250027 || p.id.id == 250035))
    })
}

/// Generates Purple Tear's 4 stance decks (Slash, Pierce, Blunt, Guard) from the shared
/// global inventory pool, matching vanilla `DeckModel.AddCardFromInventory` rules.
#[allow(clippy::too_many_arguments)]
fn build_purple_tear_stances(
    db: &GameDatabase,
    kp: Option<&KeyPage>,
    passive_ids: &[LorId],
    available_cards: &mut HashMap<LorId, usize>,
    target: &TargetProfile,
    base_bias: &FloorBias,
    mode: Playstyle,
    chapter: i32,
    theorycraft_all: bool,
) -> (Vec<LorId>, Vec<Vec<LorId>>) {
    let stance_biases = [
        // 0: Slash
        FloorBias { slash_w: 2.6, pierce_w: 0.7, blunt_w: 0.7, ..base_bias.clone() },
        // 1: Pierce
        FloorBias { slash_w: 0.7, pierce_w: 2.6, blunt_w: 0.7, ..base_bias.clone() },
        // 2: Blunt
        FloorBias { slash_w: 0.7, pierce_w: 0.7, blunt_w: 2.6, ..base_bias.clone() },
        // 3: Guard / Defense
        FloorBias {
            slash_w: 0.6,
            pierce_w: 0.6,
            blunt_w: 0.6,
            block_w: 2.6,
            evade_w: 2.0,
            ..base_bias.clone()
        },
    ];
    let is_hokma_pt_guard =
        matches!(target.stage_id, Some(208004 | 209003 | 209004 | 210006 | 210009 | 60003 | 60004 | 70007)) && kp.is_some_and(|k| k.id.id == 250035);
    let is_binah_pt =
        matches!(target.stage_id, Some(208004 | 210006 | 210009)) && kp.is_some_and(|k| k.id.id == 250035);
    let build_order: [usize; 4] = if is_binah_pt {
        // Guard FIRST (Overcharge/Bi An/Sturdy for Lamp/Beak/BigEye), Blunt SECOND (Justitia/SmallBeak), Slash THIRD, Pierce FOURTH.
        [3, 2, 0, 1]
    } else if is_hokma_pt_guard {
        // Build Guard Stance first so Blockma gets first pick of Overcharge, Bi An, Sturdy Defense, Energy Conversion.
        [3, 0, 1, 2]
    } else {
        [0, 1, 2, 3]
    };
    let mut decks: Vec<Vec<LorId>> = vec![Vec::new(); 4];
    for idx in build_order {
        decks[idx] = build_optimal_deck(
            db,
            kp,
            passive_ids,
            available_cards,
            target,
            &stance_biases[idx],
            mode,
            chapter,
            theorycraft_all,
        );
    }
    let slash_deck = decks.remove(0);
    (slash_deck, decks)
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
    let opened: Vec<Sephirah> = Sephirah::ALL
        .iter()
        .copied()
        .filter(|s| snap.opened_sephirah.contains(s))
        .collect();
    let mut unlocked: Vec<Sephirah> = opened
        .iter()
        .copied()
        .filter(|s| target_stage.is_none_or(|stg| stg.allows_floor(*s)))
        .collect();
    if unlocked.is_empty() {
        unlocked = opened;
    }
    if unlocked.is_empty() {
        unlocked.push(Sephirah::Keter);
    }

    let target = build_target_profile(db, target_stage);
    let multi_wave = target_stage.is_some_and(|s| s.waves.len() > 1);

    let mut ranked: Vec<RankedFloor> = unlocked
        .into_iter()
        .map(|f| {
            let libs = deployable_librarians(snap, f, target_stage);
            let unlocked_total = snap.unlocked_librarians(f);
            let lvl = snap.floors.get(&f).map(|fl| fl.level).unwrap_or(1);
            let abnos = db
                .abno_cards
                .iter()
                .filter(|a| a.sephirah == f && a.floor_level <= lvl)
                .count();
            let floor_egos = db.ego_cards.iter().filter(|(s, _)| *s == f).count();
            let unlocked_egos = if lvl >= 6 {
                floor_egos
            } else if lvl == 5 {
                floor_egos.div_ceil(2)
            } else {
                0
            };
            let (bias, _) = sephirah_synergy_bias(db, snap, f);
            let dmg_synergy = |w: f32, mult: f32| -> f32 {
                if w <= 1.0 {
                    0.0
                } else if mult < 0.9 {
                    // Penalize floors whose signature damage type is resisted by the target
                    (w - 1.0) * (mult - 0.9) * 60.0
                } else {
                    (w - 1.0) * mult * 14.0
                }
            };
            let synergy = dmg_synergy(bias.slash_w, target.slash_mult)
                + dmg_synergy(bias.pierce_w, target.pierce_mult)
                + dmg_synergy(bias.blunt_w, target.blunt_mult)
                + (bias.block_w - 1.0)
                    * if target.prefer_block_over_evade { 16.0 } else { 6.0 }
                + if multi_wave && f == Sephirah::Netzach {
                    // Netzach's team-wide HP/BP sustain excels in multi-wave DoT/attrition boss fights.
                    12.0
                } else if multi_wave && f == Sephirah::Malkuth {
                    4.0
                } else {
                    0.0
                }
                + if f == Sephirah::Keter { 4.0 } else { 0.0 };
            let realized_bonus = if lvl >= 6 {
                40.0 + (unlocked_egos as f32) * 4.0
            } else if lvl >= 5 {
                15.0
            } else {
                0.0
            };
            let low_lvl_penalty = if lvl <= 1 {
                -45.0
            } else if lvl == 2 {
                -20.0
            } else {
                0.0
            };
            let is_red_mist_stage = target_stage.is_some_and(|s| s.id.id == 50009);
            let is_xiao_stage = target_stage.is_some_and(|s| s.id.id == 50013);
            let is_yan_stage = target_stage.is_some_and(|s| s.id.id == 50014);
            let is_black_silence_stage = target_stage.is_some_and(|s| s.id.id == 60003);
            let is_distorted_ensemble_stage = target_stage.is_some_and(|s| s.id.id == 60004);
            let boss_counter_bonus = if is_red_mist_stage {
                match f {
                    // Keter leads at 5/5 deployables with top KPs to push Kali to/past EGO threshold.
                    Sephirah::Keter => 560.0,
                    // Binah finishes Kali's EGO phase with Degraded Pillar/Lock/Fairy/Shockwave.
                    Sephirah::Binah => 480.0,
                    // Netzach provides 3rd-floor sustain fallback.
                    Sephirah::Netzach => 60.0,
                    _ => 0.0,
                }
            } else if is_yan_stage {
                match f {
                    Sephirah::Gebura => 480.0, // Red Mist + Myo's Prowess shreds Distorted Yan hands and skips Repair loop
                    Sephirah::Yesod => 360.0,
                    Sephirah::Binah => 200.0,
                    _ => 0.0,
                }
            } else if is_xiao_stage {
                match f {
                    // Yesod Blunt burst clears Wave 1 at full HP and enters Wave 2 at E=5 with 4 speed dice.
                    Sephirah::Yesod => 480.0,
                    // Binah Degraded Lock/Fairy/Pillar shreds Xiao Wave 2 without dying to BurnSpread on Yujin/Netzach.
                    Sephirah::Binah => 360.0,
                    // Netzach team-wide HP/BP sustain backs up as 3rd floor.
                    Sephirah::Netzach => 100.0,
                    _ => 0.0,
                }
            } else if is_black_silence_stage {
                match f {
                    // Lead with fresh Myongest Red Mist (Gebura) -> Binah (Lock/Fairy) -> Yesod (PT Blunt + Chained Wrath + Dark Flame).
                    Sephirah::Gebura => 700.0,
                    Sephirah::Binah => 540.0,
                    Sephirah::Yesod => 400.0,
                    _ => 0.0,
                }
            } else if is_distorted_ensemble_stage {
                match f {
                    // Lead with Yesod (Myongest PT Guard) -> Binah (Lock/Fairy) -> Keter (Black Silence Roland) -> Hokma -> Chesed.
                    Sephirah::Yesod => 760.0,
                    Sephirah::Binah => 600.0,
                    Sephirah::Keter => 480.0,
                    Sephirah::Hokma => 300.0,
                    Sephirah::Chesed => 180.0,
                    _ => 0.0,
                }
            } else {
                0.0
            };
            let score = (libs as f32) * 100.0
                + (lvl as f32) * 26.0
                + (abnos as f32) * 3.5
                + realized_bonus
                + low_lvl_penalty
                + (unlocked_total as f32) * 4.0
                + synergy
                + boss_counter_bonus;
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

    if let Some(stg) = target_stage {
        let only = stg.effective_floor_only();
        if only.len() == 1 {
            let f = only[0];
            return FloorRecommendation {
                floor: f,
                backup_floor: None,
                reason: format!("Locked to {} — stage floor restriction", f.short_name()),
                mission_note: None,
                locked_by_abno: true,
            };
        }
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

fn stage_forces_random_floor_teleport(db: &GameDatabase, stg: &StageDef) -> bool {
    if stg.id.id == 50012 {
        return true;
    }
    stg.waves.iter().flat_map(|w| w.units.iter()).any(|uid| {
        db.enemy_units
            .get(uid)
            .and_then(|eu| {
                db.enemy_key_pages
                    .get(&eu.book_id)
                    .or_else(|| db.key_pages.get(&eu.book_id))
            })
            .is_some_and(|kp| kp.passives.iter().any(|p| p.id.id == 250227))
    })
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
    let forces_teleport = stage_forces_random_floor_teleport(db, stg);
    let want = (stg.floor_num - 1).max(0) as usize;
    let iter = rank_unlocked_floors(db, snap, target_stage)
        .into_iter()
        .filter(|r| {
            r.floor != primary_floor
                && !(snap.blue_primary_active && snap.locked_ensemble_floors.contains(&r.floor))
                && !(forces_teleport && matches!(r.floor, Sephirah::Chesed | Sephirah::Hokma))
        })
        .map(|r| r.floor);
    if forces_teleport {
        // PassiveAbility_250227 teleports to any available floor except Chesed/Hokma/current, so equip all of them.
        iter.collect()
    } else {
        iter.take(want).collect()
    }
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
    let target_dmg_mults = [target.slash_mult, target.pierce_mult, target.blunt_mult];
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
        Some(primary_squad.sephirah),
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
        if backup_floor == primary_squad.sephirah
            || !snap.opened_sephirah.contains(&backup_floor)
            || (snap.blue_primary_active && snap.locked_ensemble_floors.contains(&backup_floor))
        {
            continue;
        }
        let (floor_bias, _) = sephirah_synergy_bias(db, snap, backup_floor);
        let template = build_current_squad_limited(
            db,
            snap,
            backup_floor,
            &[],
            target_stage.and_then(|s| s.max_deployable_librarians()),
        );
        let mut equipped_libs = Vec::new();

        let red_mist_cleared = snap.is_stage_cleared(&LorId::vanilla(50009));
        for reserve_tier in [false, true] {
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
                    if matches!(target.stage_id, Some(60003 | 60004)) && b.book_id.id == 250024 {
                        // Reserve Myo strictly as Myongest donor for Gebura's Red Mist.
                        return None;
                    }
                    if target.stage_id == Some(60004) && b.book_id.id == RED_MIST_BOOK_ID {
                        // Reserve Red Mist strictly as The Strongest donor for Yesod's Myongest Purple Tear on 60004.
                        return None;
                    }
                    if target.stage_id == Some(60003) && backup_floor != Sephirah::Gebura && b.book_id.id == RED_MIST_BOOK_ID {
                        // Reserve Red Mist exclusively for Gebura on Black Silence.
                        return None;
                    }
                    Some((b, kp, score_key_page(db, kp, &target, &floor_bias, mode, discard_cards_available)))
                })
                .collect();
            candidate_books.sort_by(|a, b| b.2.total_cmp(&a.2));

            for mut lib in template.librarians.iter().filter(|l| l.is_reserve == reserve_tier).cloned() {
                lib.is_locked = target_stage.is_some_and(|stg| {
                    stg.is_unit_locked_in_battle_setting(backup_floor, lib.unit_index, red_mist_cleared)
                });
                if lib.is_locked {
                    if lib.key_page_instance_id > 0 {
                        locked_instances.insert(lib.key_page_instance_id);
                    }
                    equipped_libs.push(lib);
                    continue;
                }
                if is_locked_patron_librarian(db, snap, backup_floor, &lib) {
                    if !theorycraft_all && lib.key_page_instance_id > 0 {
                        for cid in &lib.deck {
                            if let Some(cnt) = available_cards.get_mut(cid) {
                                *cnt = cnt.saturating_sub(1);
                            }
                        }
                    }
                    if matches!(target.stage_id, Some(60003 | 60004)) && !lib.pinned
                        && let Some(kp) = db.key_pages.get(&lib.key_page_id)
                    {
                        if lib.key_page_instance_id > 0 {
                            locked_instances.insert(lib.key_page_instance_id);
                        }
                        let discard_ready =
                            key_page_is_discard_dependent(db, kp) && discard_cards_available >= 2;
                        let (donors, passives, passive_sources) = pick_best_passives(
                            db,
                            kp,
                            snap.chapter,
                            &snap.owned_books,
                            &mut locked_instances,
                            &floor_bias,
                            target_dmg_mults,
                            mode,
                            target.total_enemies,
                            target.long_fight,
                            discard_ready,
                            target.enemy_copies_player_deck,
                            target.stage_id,
                        );
                        lib.attributed_donor_instances = donors;
                        lib.attributed_passive_ids = passives;
                        lib.attributed_passive_sources = passive_sources;
                        equipped_libs.push(lib);
                    }
                    continue;
                }
                let prefer_red_mist = backup_floor == Sephirah::Gebura && lib.unit_index == 0;
                let Some((best_b, kp, _)) = candidate_books
                    .iter()
                    .find(|(b, kp, _)| {
                        prefer_red_mist
                            && b.book_id.id == RED_MIST_BOOK_ID
                            && !locked_instances.contains(&b.instance_id)
                            && can_unit_equip_key_page(kp, backup_floor, lib.unit_index)
                    })
                    .or_else(|| {
                        candidate_books.iter().find(|(b, kp, _)| {
                            !locked_instances.contains(&b.instance_id)
                                && can_unit_equip_key_page(kp, backup_floor, lib.unit_index)
                        })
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
                    target_dmg_mults,
                    mode,
                    target.total_enemies,
                    target.long_fight,
                    discard_ready,
                    target.enemy_copies_player_deck,
                    target.stage_id,
                );
                let mut trial_cards = available_cards.clone();
                let (deck, extra_decks) = if is_purple_tear_key_page(Some(kp)) {
                    build_purple_tear_stances(
                        db,
                        Some(kp),
                        &passives,
                        &mut trial_cards,
                        &target,
                        &floor_bias,
                        mode,
                        snap.chapter,
                        theorycraft_all,
                    )
                } else {
                    (
                        build_optimal_deck(
                            db,
                            Some(kp),
                            &passives,
                            &mut trial_cards,
                            &target,
                            &floor_bias,
                            mode,
                            snap.chapter,
                            theorycraft_all,
                        ),
                        Vec::new(),
                    )
                };
                if deck.len() == 9 {
                    locked_instances = trial_locked;
                    available_cards = trial_cards;
                    lib.key_page_id = best_b.book_id.clone();
                    lib.key_page_instance_id = best_b.instance_id;
                    lib.attributed_donor_instances = donors;
                    lib.attributed_passive_ids = passives;
                    lib.attributed_passive_sources = passive_sources;
                    lib.deck = deck;
                    lib.extra_decks = extra_decks;
                    equipped_libs.push(lib);
                }
            }
        }
        equipped_libs.sort_by_key(|l| l.unit_index);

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
    let mut enemy_has_counter_dice = false;
    let mut enemy_copies_player_deck = stg.id.id == 209002;
    let mut top_die_avgs: Vec<f32> = Vec::new();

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
                    if kp.passives.iter().any(|p| {
                        matches!(p.id.id, 250222 | 170002 | 240101 | 240025 | 1302012)
                    }) {
                        enemy_has_counter_dice = true;
                    }
                    if kp.passives.iter().any(|p| p.id.id == 902021) {
                        enemy_copies_player_deck = true;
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
                            let mut card_top_atk = 0.0f32;
                            for d in &c.dice {
                                if d.btype == BehaviourType::Standby {
                                    enemy_has_counter_dice = true;
                                }
                                if d.btype == BehaviourType::Atk {
                                    card_top_atk = card_top_atk.max(d.avg());
                                }
                                match d.detail {
                                    BehaviourDetail::Slash => atk_counts[0] += 1.0,
                                    BehaviourDetail::Penetrate => atk_counts[1] += 1.0,
                                    BehaviourDetail::Hit => atk_counts[2] += 1.0,
                                    _ => {}
                                }
                            }
                            if card_top_atk > 0.0 {
                                top_die_avgs.push(card_top_atk);
                            }
                        }
                    }
                }
            } else {
                killable_enemies += 1;
            }
        }
    }

    let enemy_avg_top_die = if top_die_avgs.is_empty() {
        5.0
    } else {
        top_die_avgs.sort_by(|a, b| b.total_cmp(a));
        let take_n = top_die_avgs.len().min(3);
        top_die_avgs[..take_n].iter().sum::<f32>() / take_n as f32
    };
    let total_enemies = if raw_enemies > 0 { killable_enemies } else { 3 };
    let is_kod = stg.id.id == 205002 || stg.map_info.to_ascii_lowercase().contains("knightofdespair");
    if is_kod {
        enemy_has_ranged = true;
    }
    let long_fight = stg.waves.len() >= 3
        || (stg.waves.len() >= 2 && (stg.chapter >= 5 || total_enemy_hp >= 220))
        || (stg.is_creature && (stg.chapter >= 4 || total_enemy_hp >= 180));
    if n == 0.0 {
        return TargetProfile {
            stage_id: Some(stg.id.id),
            long_fight,
            enemy_has_mass_attack,
            enemy_mass_summation_threshold,
            enemy_mass_individual_max,
            enemy_has_ranged,
            enemy_max_speed_dice,
            total_enemies,
            enemy_has_counter_dice,
            enemy_avg_top_die,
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
        stage_id: Some(stg.id.id),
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
        enemy_has_counter_dice,
        enemy_copies_player_deck,
        enemy_avg_top_die,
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
    current_floor: Option<Sephirah>,
    locked_instances: &mut HashSet<i32>,
    available_cards: &mut HashMap<LorId, usize>,
    theorycraft_all: bool,
) {
    let mut ensemble_locked_insts: HashSet<i32> = HashSet::new();
    if snap.blue_primary_active {
        for &locked_floor in &snap.locked_ensemble_floors {
            if Some(locked_floor) == current_floor {
                continue;
            }
            if let Some(fl) = snap.floors.get(&locked_floor) {
                for u in &fl.units {
                    if u.book_instance_id > 0 {
                        locked_instances.insert(u.book_instance_id);
                        ensemble_locked_insts.insert(u.book_instance_id);
                    }
                }
            }
        }
    }

    for b in &snap.owned_books {
        // Reserve cards locked in Purple Tear extra stance decks (deck2..deck4)
        if !theorycraft_all && b.deck.len() > 9 {
            for cid in &b.deck[9..] {
                if let Some(cnt) = available_cards.get_mut(cid) {
                    *cnt = cnt.saturating_sub(1);
                }
            }
        }
        if ensemble_locked_insts.contains(&b.instance_id) {
            for &d in &b.donor_book_instance_ids {
                if d > 0 {
                    locked_instances.insert(d);
                }
            }
            if !theorycraft_all {
                for cid in b.deck.iter().take(9) {
                    if let Some(cnt) = available_cards.get_mut(cid) {
                        *cnt = cnt.saturating_sub(1);
                    }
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

fn is_all_light_cost_card(card: &CombatPage) -> bool {
    if card.id.id == 611005 || card.script.eq_ignore_ascii_case("yanSword") {
        return true;
    }
    let low = card_text_lower(card);
    low.contains("cost equal to")
        || low.contains("cost is equal to")
        || (low.contains("max light") && low.contains("cost"))
        || low.contains("all remaining light")
}

fn is_singleton_payoff_card(card: &CombatPage) -> bool {
    if card.is_singleton_card() {
        return true;
    }
    let sc = card.script.to_ascii_lowercase();
    if sc.contains("highlander") || sc.contains("onlyone") || sc.contains("unlock") {
        return true;
    }
    card_text_lower(card).contains("singleton")
}

fn is_index_singleton_kp(kp: Option<&KeyPage>, passives: &[&PassiveDef]) -> bool {
    kp.is_some_and(|k| {
        matches!(k.id.id, 250015 | 250016 | 250017 | 250051)
            || k.categories
                .iter()
                .any(|c| c.eq_ignore_ascii_case("Index"))
    }) || passives.iter().any(|p| {
        p.name.eq_ignore_ascii_case("Locked Potential")
            || p.desc.to_ascii_lowercase().contains("singleton")
    })
}

fn is_high_value_singleton_payoff(card: &CombatPage) -> bool {
    if !is_singleton_payoff_card(card) {
        return false;
    }
    if card.is_only_page() {
        return true;
    }
    let sc = card.script.to_ascii_lowercase();
    if sc.contains("unlock") || sc.contains("multislash") || sc.contains("highlander") {
        return true;
    }
    let name = card.name.to_ascii_lowercase();
    name.contains("will of the prescript")
        || name.contains("multislash")
        || name.contains("unlock")
        || name.contains("somber procuration")
        || name.contains("execute")
        || name.contains("castigation")
        || name.contains("decapitation")
}

fn is_charge_spender_card(card: &CombatPage) -> bool {
    let m = card.effective_mechanics();
    let sc = card.script.to_ascii_lowercase();
    if m.charge_spend >= 3.0
        || matches!(
            sc.as_str(),
            "warpskill"
                | "drawcardwarp"
                | "drawcardwarponly"
                | "chargeenergy"
                | "chargeprotection"
                | "nicolaicard2"
                | "maximcard"
                | "myocard"
                | "rudolphcard"
                | "badacard"
                | "badacardremake"
                | "power1costcharge"
                | "power3costcharge"
        )
    {
        return true;
    }
    if matches!(card.id.id, 608004 | 608005 | 608006 | 506001 | 506006) {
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

fn is_self_immobilize_card(card: &CombatPage) -> bool {
    let sc = card.script.to_ascii_lowercase();
    if card.id.id == 506004
        || matches!(
            sc.as_str(),
            "warpovercharge" | "selfstunwithabil" | "ozma_forgotten"
        )
    {
        return true;
    }
    let low = card_text_lower(card);
    low.contains("become immobilized")
        || low.contains("immobilized next scene")
        || low.contains("immobilized for this scene")
}

fn is_charge_generator_card(card: &CombatPage) -> bool {
    if is_charge_spender_card(card) || is_self_immobilize_card(card) {
        return false;
    }
    let sc = card.script.to_ascii_lowercase();
    if card.effective_mechanics().charge_gain > 0.0 || sc.starts_with("warpcharge") {
        return true;
    }
    let low = card_text_lower(card);
    low.contains("charge") && (low.contains("gain") || low.contains("recover"))
}

fn key_page_has_innate_charge(passives: &[&PassiveDef]) -> bool {
    passives.iter().any(|p| {
        if p.mechanics.charge_gain > 0.0 {
            return true;
        }
        let low = p.desc.to_ascii_lowercase();
        low.contains("charge")
            && low.contains("gain")
            && !low.contains("spend")
            && !low.contains("consume")
            && !low.contains("overcharge")
            && !low.contains("lose")
    })
}

fn key_page_is_thumb_ammo(kp: Option<&KeyPage>, passives: &[&PassiveDef]) -> bool {
    kp.is_some_and(|k| k.categories.iter().any(|c| c.eq_ignore_ascii_case("Thumb")))
        || passives.iter().any(|p| is_thumb_ammo_passive(p))
}

fn key_page_is_ranged_oriented(kp: Option<&KeyPage>, passives: &[&PassiveDef]) -> bool {
    kp.is_some_and(|k| k.allows_ranged())
        && (key_page_is_thumb_ammo(kp, passives)
            || passives
                .iter()
                .any(|p| p.desc.to_ascii_lowercase().contains("ranged")))
}

fn charge_spender_blocked(gens: usize, spenders: usize) -> bool {
    spenders >= 3 || gens < 2 * (spenders + 1)
}

/// Checks a finished deck for archetype/resource coherence defects.
pub fn deck_coherence_issues(
    db: &GameDatabase,
    kp: Option<&KeyPage>,
    passive_ids: &[LorId],
    deck: &[LorId],
) -> Vec<String> {
    let mut issues = Vec::new();
    let passive_defs: Vec<&PassiveDef> = kp
        .into_iter()
        .flat_map(|k| k.passives.iter().map(|p| &p.id))
        .chain(passive_ids.iter())
        .filter_map(|id| db.passives.get(id))
        .collect();
    let innate_charge = key_page_has_innate_charge(&passive_defs);
    let has_puffy = key_page_has_puffy_brume(kp, &passive_defs);
    let is_thumb = key_page_is_thumb_ammo(kp, &passive_defs);
    let is_reindeer_exempt = kp.is_some_and(|k| k.id.id == 250035);

    let mut charge_gens = usize::from(innate_charge);
    let mut charge_spenders = 0usize;
    let mut smoke_spenders = 0usize;
    let mut ammo_or_ranged = 0usize;
    let mut has_singleton = false;
    let mut counts: HashMap<&LorId, usize> = HashMap::new();
    let mut self_immob = Vec::new();

    for cid in deck {
        *counts.entry(cid).or_insert(0) += 1;
        let Some(c) = db.combat_pages.get(cid) else {
            continue;
        };
        if is_charge_generator_card(c) {
            charge_gens += 1;
        }
        if is_charge_spender_card(c) {
            charge_spenders += 1;
        }
        if is_smoke_spender_card(c) {
            smoke_spenders += 1;
        }
        if is_thumb_ammo_card(c) || c.range == CardRange::Far {
            ammo_or_ranged += 1;
        }
        if c.is_singleton_card() {
            has_singleton = true;
        }
        if is_self_immobilize_card(c) && !is_reindeer_exempt {
            self_immob.push(c.name.as_str());
        }
    }

    if charge_spenders > 0 && charge_gens < 2 * charge_spenders {
        issues.push(format!(
            "Unbacked Charge: {charge_spenders} spender(s) with only {charge_gens} generator credit(s) (need >= {})",
            2 * charge_spenders
        ));
    }
    if smoke_spenders > 0 && !has_puffy {
        issues.push(format!(
            "Unbacked Smoke: {smoke_spenders} Smoke spender(s) without Puffy Brume"
        ));
    }
    if has_singleton && counts.values().any(|&cnt| cnt > 1) {
        issues.push("Broken Singleton: duplicate pages present with a Singleton card".to_string());
    }
    if is_thumb && ammo_or_ranged == 0 && !deck.is_empty() {
        issues.push("Thumb/Ammo Key Page drafted 0 Ammunition/Ranged pages".to_string());
    }
    if !self_immob.is_empty() {
        issues.push(format!(
            "Self-immobilize risk: {}",
            self_immob.join(", ")
        ));
    }
    issues
}

/// Returns `(charge_gens, charge_spenders, ammo_or_ranged)` counts for reporting.
pub fn deck_resource_summary(
    db: &GameDatabase,
    kp: Option<&KeyPage>,
    passive_ids: &[LorId],
    deck: &[LorId],
) -> (usize, usize, usize) {
    let passive_defs: Vec<&PassiveDef> = kp
        .into_iter()
        .flat_map(|k| k.passives.iter().map(|p| &p.id))
        .chain(passive_ids.iter())
        .filter_map(|id| db.passives.get(id))
        .collect();
    let mut gens = usize::from(key_page_has_innate_charge(&passive_defs));
    let mut spenders = 0usize;
    let mut ammo_or_ranged = 0usize;
    for cid in deck {
        let Some(c) = db.combat_pages.get(cid) else {
            continue;
        };
        if is_charge_generator_card(c) {
            gens += 1;
        }
        if is_charge_spender_card(c) {
            spenders += 1;
        }
        if is_thumb_ammo_card(c) || c.range == CardRange::Far {
            ammo_or_ranged += 1;
        }
    }
    (gens, spenders, ammo_or_ranged)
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

fn key_page_has_puffy_brume(kp: Option<&KeyPage>, passives: &[&PassiveDef]) -> bool {
    kp.is_some_and(|k| {
        k.categories
            .iter()
            .any(|c| c.eq_ignore_ascii_case("Smoke1") || c.eq_ignore_ascii_case("Smoke2"))
    }) || passives.iter().any(|p| {
        let low = p.desc.to_ascii_lowercase();
        p.name.eq_ignore_ascii_case("Puffy Brume")
            || low.contains("puffy brume")
            || (low.contains("smoke")
                && (low.contains("deal more damage")
                    || low.contains("increases damage dealt")
                    || low.contains("instead of taking")))
    })
}

fn key_page_is_charge_archetype(kp: Option<&KeyPage>, passives: &[&PassiveDef]) -> bool {
    kp.is_some_and(|k| {
        k.categories
            .iter()
            .any(|c| c.eq_ignore_ascii_case("RCorp") || c.eq_ignore_ascii_case("WCorp"))
    }) || passives.iter().any(|p| {
        let low = p.desc.to_ascii_lowercase();
        p.mechanics.charge_gain > 0.0
            || p.mechanics.charge_spend > 0.0
            || low.contains("charge")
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
        + ((kp.speed_min + kp.speed_max) as f32) * 1.5;
    if max_missing_hp_pct > 0.0 && target.long_fight {
        s -= 6.0 * (max_missing_hp_pct / 0.25);
        // Prevent 67-HP Yujin from displacing healthier SotC/Impuritas Key Pages on long endgame/attrition fights.
        if kp.id.id == 240001 || (max_missing_hp_pct >= 0.50 && eff_hp <= 75.0) {
            s -= 75.0;
        }
    }

    // HP & Stagger resistances against target enemy's damage profile (weights dominant types strongly)
    let res_score = |r: ResistLevel, w: f32, weight: f32| {
        let mult = r.multiplier();
        let dominant_bonus = if w >= 0.45 && mult <= 0.5 {
            16.0 * w
        } else if w >= 0.45 && mult >= 1.5 {
            -14.0 * w
        } else {
            0.0
        };
        dominant_bonus - mult * w * weight
    };
    s += res_score(kp.resists.slash_hp, target.enemy_attack_pref[0], 20.0);
    s += res_score(kp.resists.pierce_hp, target.enemy_attack_pref[1], 20.0);
    s += res_score(kp.resists.blunt_hp, target.enemy_attack_pref[2], 20.0);
    s += res_score(kp.resists.slash_bp, target.enemy_attack_pref[0], 12.0);
    s += res_score(kp.resists.pierce_bp, target.enemy_attack_pref[1], 12.0);
    s += res_score(kp.resists.blunt_bp, target.enemy_attack_pref[2], 12.0);

    let kp_ranged = kp.allows_ranged();
    let kp_melee = kp.allows_melee();
    if target.enemy_copies_player_deck
        && (!kp_melee || kp.categories.iter().any(|c| c.eq_ignore_ascii_case("Thumb")))
    {
        // Avoid giving copy-deck enemies (e.g. Price of Silence Remnants) ranged Key Pages or Thumb ammo filler.
        s -= 140.0;
    }
    if target.enemy_copies_player_deck {
        if kp.passives.iter().any(|p| p.id.id == 10008) {
            // Speed III is decisive on copy-deck attrition fights where extra actions drive kills per round.
            s += 25.0;
        }
        if matches!(kp.id.id, 250023 | 250015) {
            s += 20.0;
        }
    }
    if kp.passives.iter().any(|p| p.id.id == 10008) {
        s += 20.0; // Speed III grants extra action economy at Emotion 0/2.
    } else if kp.passives.iter().any(|p| p.id.id == 10007) {
        s += 10.0;
    }
    let kp_has_discard = key_page_is_discard_dependent(db, kp) && discard_cards_available >= 2;
    let target_dmg_mults = [target.slash_mult, target.pierce_mult, target.blunt_mult];
    let mut slash_spec = 0.0f32;
    let mut pierce_spec = 0.0f32;
    let mut blunt_spec = 0.0f32;
    for p in &kp.passives {
        if let Some(pd) = db.passives.get(&p.id) {
            s += score_passive(
                pd,
                bias,
                target_dmg_mults,
                mode,
                target.total_enemies,
                target.long_fight,
                kp_ranged,
                kp_melee,
                kp_has_discard,
            );
            let low = pd.desc.to_ascii_lowercase();
            slash_spec += pd.mechanics.slash_power;
            pierce_spec += pd.mechanics.pierce_power;
            blunt_spec += pd.mechanics.blunt_power;
            if pd.mechanics.power_bonus > 0.0 && !low.contains("damage") {
                if low.contains("slash") {
                    slash_spec += pd.mechanics.power_bonus;
                }
                if low.contains("pierce") {
                    pierce_spec += pd.mechanics.power_bonus;
                }
                if low.contains("blunt") {
                    blunt_spec += pd.mechanics.power_bonus;
                }
            }
        }
    }
    if slash_spec > 0.0 && target.slash_mult < 0.9 {
        s -= slash_spec * (0.9 - target.slash_mult) * 34.0;
    }
    if pierce_spec > 0.0 && target.pierce_mult < 0.9 {
        s -= pierce_spec * (0.9 - target.pierce_mult) * 34.0;
    }
    if blunt_spec > 0.0 && target.blunt_mult < 0.9 {
        s -= blunt_spec * (0.9 - target.blunt_mult) * 34.0;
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
    if matches!(target.stage_id, Some(206005 | 207005 | 208004 | 209003 | 209004)) {
        match kp.id.id {
            250035 => s += if matches!(target.stage_id, Some(208004 | 209003)) { 280.0 } else { 150.0 }, // Purple Tear
            250036 => s += if target.stage_id == Some(208004) { 250.0 } else { 145.0 }, // Xiao
            250051 => s += if target.stage_id == Some(208004) { 230.0 } else { 115.0 }, // Yan (The Messenger)
            250023 => s += if target.stage_id == Some(208004) { 210.0 } else { 110.0 }, // Nikolai
            250026 if matches!(target.stage_id, Some(208004 | 209003)) => s -= 250.0, // Exclude Rudolph on 208004/209003
            250015 if matches!(target.stage_id, Some(207005 | 209003 | 209004)) => s += 70.0, // Esther
            250024 if matches!(target.stage_id, Some(206005 | 207005 | 208004 | 209003 | 209004)) => s -= 500.0, // Keep Myo as Myongest donor
            _ => {}
        }
    } else if matches!(target.stage_id, Some(50014 | 70001 | 70002 | 70003 | 70004 | 70006 | 70007 | 70008 | 70009)) {
        match target.stage_id {
            Some(50014) => match kp.id.id {
                250022 => s += 300.0, // Red Mist (Gebura)
                250035 => s += 260.0, // Purple Tear
                250051 => s += 220.0, // Yan
                250023 => s += 210.0, // Nikolai
                250024 => s -= 500.0, // Reserve Myo as Myo's Prowess donor for Red Mist!
                250026 => s -= 250.0, // Avoid Speed-I Rudolph
                256001 => s -= 200.0,
                _ => {}
            },
            Some(70001) => match kp.id.id {
                // Malkuth / Philip (Asiyah): reserve PT & Nikolai for Hod (70003), Red Mist/Myo for Yesod (70002)/donor.
                250036 => s += 260.0, // Xiao (Burn/Power-null powerhouse)
                250051 => s += 230.0, // Yan (The Messenger)
                250002 => s += 190.0, // Lowell
                250006 => s += 190.0, // Kalo (Speed II Thumb ranged)
                260002 => s += 180.0, // Mirinae (team Strength buffer!)
                255001 => s += 110.0, // Yae
                250003 => s -= 150.0, // Avoid Speed-I Cecil
                250023 => s -= 260.0, // Reserve Nikolai (+50% Mark & +1/+1 team Power) for Hod (70003) Greta!
                250035 => s -= 260.0, // Save Purple Tear for Hod (70003)
                250022 => s -= 400.0, // Save Red Mist
                250024 => s -= 500.0, // Save Myo as donor
                250026 => s -= 150.0, // Avoid Speed-I Rudolph on Malkuth
                _ => {}
            },
            Some(70002) => match kp.id.id {
                250023 | 250035 => s -= 500.0, // Reserve Nikolai & Purple Tear for Hod (70003) Greta!
                250024 => s -= 500.0,          // Reserve Myo as Myo's Prowess donor!
                240001 => s -= 300.0,          // Avoid Yujin (67/268 HP fragile)
                255001 => s -= 300.0,          // Avoid Yae (innate Madness)
                250026 => s -= 250.0,          // Avoid Speed-I Rudolph on Yesod/Eileen
                256001 => s -= 200.0,          // Avoid Bayard (Vulnerable 3 self-sabotage)
                260004 => s += 220.0,          // Olivier
                252001 => s += 190.0,          // Allen
                243005 => s += 160.0,          // Dong-hwan
                250025 => s += 150.0,          // Maxim
                _ => {}
            },
            Some(70006) => match kp.id.id {
                250022 => s += 300.0, // Gebura Red Mist
                250024 => s -= 500.0, // Reserve Myo as Myo's Prowess donor for Red Mist!
                240001 => s -= 220.0, // Avoid Yujin (67/268 HP fragile against Tanya)
                _ => {}
            },
            Some(70007) => match kp.id.id {
                240001 => s -= 300.0, // Avoid Yujin (67/268 HP fragile against Jae-heon)
                255001 => s -= 250.0, // Avoid Yae (innate Madness)
                _ => {}
            },
            Some(70009) => match kp.id.id {
                250026 => s -= 250.0, // Avoid Speed-I Rudolph on Pluto
                256001 => s -= 200.0, // Avoid Bayard (Vulnerable 3)
                240001 => s -= 300.0, // Avoid Yujin
                255001 => s -= 300.0, // Avoid Yae (innate Madness)
                260011 => s += 260.0, // Tanya (Guts + Nuovo Fabric + Speed III; routed to Unit 0 Hokma)
                260005..=260010 | 260012..=260013 => s -= 260.0, // Avoid Nuovo Fabric on cloned assistants
                260001..=260004 => s += 210.0, // Olivier/Hana/Mirinae/Harold (fast non-Nuovo Fabric)
                250015 | 250016 | 250017 | 250025 => s += 190.0, // Esther/Hubert/Gloria/Kalo
                250002 | 250010 | 250018 | 250021 => s += 160.0, // Fast offensive non-Nuovo Fabric backups
                _ => {}
            },
            Some(70003) => match kp.id.id {
                // Hod / Greta (Asiyah): PT Guard + Nikolai (Mark +50% HP/BP dmg bypassing Resistance + Command + Disposal!).
                250035 => s += 280.0, // Purple Tear
                250023 => s += 260.0, // Nikolai (Mark +50% HP/BP dmg bypassing Resistance + Command +1/+1 Power + Disposal!)
                250015 => s += 220.0, // Esther
                260003 => s += 200.0, // Harold
                250016 => s += 180.0, // Hubert
                250017 => s += 170.0, // Gloria
                250010 => s += 150.0, // Nemo
                250024 => s -= 500.0, // Keep Myo as Myongest donor for PT
                250019 => s -= 180.0, // Avoid generic Speed-I Liu Fixer
                _ => {}
            },
            Some(70004) => {
                // Netzach / Bremen (Asiyah): prioritize remaining Speed-III/II named pages over generic Liu Fixer.
                if kp.speed_dice >= 2 {
                    s += 90.0;
                }
                match kp.id.id {
                    260001..=260004 => s += 200.0,
                    250025 | 250026 | 250015 | 250016 | 250017 | 250023 => s += 180.0,
                    250002 | 250006 | 250010 | 255001 => s += 140.0,
                    250024 => s -= 500.0,
                    250019 => s -= 200.0,
                    _ => {}
                }
            }
            Some(70008) => match kp.id.id {
                // Binah / Elena & Vermilion Cross (Atziluth): proven Binah carry squad.
                250035 => s += 280.0, // Purple Tear
                250036 => s += 250.0, // Xiao
                250051 => s += 230.0, // Yan
                250023 => s += 210.0, // Nikolai
                250024 => s -= 500.0, // Keep Myo as Myongest donor
                250026 | 250006 | 255001 | 250002 => s -= 220.0,
                _ => {}
            },
            _ => {}
        }
    } else if matches!(target.stage_id, Some(210006 | 210009 | 60003 | 60004)) {
        match target.stage_id {
            Some(210006 | 210009) => match kp.id.id {
                // Keter Realization - Heart of Aspiration / Silent Girl: PT (Myongest) + Xiao + Yan + Nikolai (4 assistants alongside fixed Angela).
                250035 => s += 280.0, // Purple Tear
                250036 => s += 250.0, // Xiao
                250051 => s += 230.0, // Yan
                250023 => s += 210.0, // Nikolai
                250022 => s -= 300.0, // Keep Red Mist as The Strongest donor for PT Myongest
                250024 => s -= 500.0, // Keep Myo as Myo's Prowess donor
                250026 => s -= 250.0, // Avoid Rudolph over core quartet
                _ => {}
            },
            Some(60003) => match kp.id.id {
                // Black Silence (Gebura -> Binah -> Yesod): Gebura gets Red Mist; Binah gets Xiao+Yan+Nikolai+Olivier; Yesod gets PT Blunt/Guard+Hana/Index.
                250022 => {
                    if bias.slash_w >= 1.3 && bias.bleed_w <= 1.05 {
                        s += 300.0; // Gebura
                    } else {
                        s -= 500.0;
                    }
                }
                250024 => s -= 500.0, // Reserve Myo as donor for Gebura Red Mist
                260014 => s -= 400.0, // Ban Pluto so contract debuffs never hurt allies
                250035 => {
                    if bias.blunt_w >= 1.4 {
                        s += 290.0; // Save Purple Tear for Yesod Blunt/Guard!
                    } else {
                        s -= 300.0;
                    }
                }
                250036 => s += 260.0, // Xiao (Binah)
                250051 => s += 240.0, // Yan (Binah)
                250023 => s += 225.0, // Nikolai (Binah)
                260004 => s += 210.0, // Olivier (Binah)
                260011 => s += 215.0, // Tanya (Nuovo Fabric + Guts + Speed III)
                260005 => s += 205.0, // Argalia (Nuovo Fabric + Ranged immunity + Speed III)
                260002 => s += 190.0, // Mirinae (Yesod)
                260008 => s += 190.0, // Greta (121 HP + Nuovo Fabric + Speed III)
                260013 => s += 188.0, // Elena (Nuovo Fabric + Bloodfiendish + Speed III)
                260010 => s += 182.0, // Oswald (Nuovo Fabric + Speed III)
                260003 => s += 180.0, // Harold
                260012 => s += 178.0, // Jae-heon (Nuovo Fabric + Speed III)
                260006 => s += 172.0, // Philip (Nuovo Fabric + Speed III)
                260007 => s += 170.0, // Eileen (Nuovo Fabric + Speed III)
                250015 => s += 170.0, // Esther
                260009 => s += 168.0, // Bremen (Nuovo Fabric + Speed III)
                250016 => s += 160.0, // Hubert
                250017 => s += 155.0, // Gloria (Gebura)
                250025 => s += 145.0, // Maxim
                250006 => s += 135.0, // Kalo
                250026 => s -= 150.0, // Keep Speed-II Rudolph off Floor 1 Gebura!
                _ => {}
            },
            Some(60004) => match kp.id.id {
                // Distorted Ensemble (Yesod Myongest PT Guard -> Binah -> Hokma -> Chesed -> Netzach).
                250022 => s -= 500.0, // Reserve Red Mist as The Strongest donor for Yesod's Myongest PT
                250024 => s -= 500.0, // Reserve Myo as Myo's Prowess donor for Yesod's Myongest PT
                260014 => s -= 400.0, // Ban Pluto so contract debuffs never hurt Hokma/Chesed allies
                250035 => s += 360.0, // Purple Tear (Yesod Floor 1 Myongest Guard!)
                250023 => s += 290.0, // Nikolai (Yesod Floor 1: +50% Mark on focused boss + team Str/End!)
                250036 => s += 280.0, // Xiao (Yesod Floor 1: Burn dmg immune!)
                250051 => s += 270.0, // Yan (Yesod Floor 1: Messenger +2 Str/End!)
                260011 => s += 255.0, // Tanya (Yesod Floor 1: Nuovo Fabric + Guts + Speed III!)
                260004 => s += 220.0, // Olivier
                260005 => s += 205.0, // Argalia (Nuovo Fabric + Ranged immunity + Speed III)
                260002 => s += 195.0, // Mirinae
                260008 => s += 190.0, // Greta (121 HP + Nuovo Fabric + Speed III)
                260013 => s += 188.0, // Elena (Nuovo Fabric + Bloodfiendish + Speed III)
                260003 => s += 185.0, // Harold
                260010 => s += 182.0, // Oswald (Nuovo Fabric + Speed III)
                260012 => s += 178.0, // Jae-heon (Nuovo Fabric + Speed III)
                250015 => s += 175.0, // Esther
                260006 => s += 172.0, // Philip (Nuovo Fabric + Speed III)
                260007 => s += 170.0, // Eileen (Nuovo Fabric + Speed III)
                260009 => s += 168.0, // Bremen (Nuovo Fabric + Speed III)
                250016 => s += 165.0, // Hubert
                250017 => s += 155.0, // Gloria
                250025 => s += 145.0, // Maxim
                250006 => s += 135.0, // Kalo
                250026 => s -= 150.0, // Keep Speed-II Rudolph off Floor 1 Yesod!
                250002 => s += 110.0, // Lowell
                250010 => s += 100.0, // Nemo
                _ => {}
            },
            _ => {}
        }
    }
    if matches!(target.stage_id, Some(203005 | 204005 | 205003 | 206001 | 207001)) && kp.id.id == 240001 {
        s -= 450.0; // Avoid 67/268 HP Yujin on Ch.5 Realizations & high-burst Briah Abnos
    }
    if target.stage_id == Some(206001) {
        if kp.hp < 78 {
            s -= 220.0; // Avoid 70/34 HP/BP pages on Little Red; use sturdy 80+ HP Ch.5 pages
        }
        let innate_dot = kp.id.id == 240027
            || kp.passives.iter().any(|pid| {
                matches!(pid.id.id, 240027 | 240127 | 240227)
                    || db.passives.get(&pid.id).is_some_and(|pd| {
                        let low = pd.desc.to_ascii_lowercase();
                        pd.mechanics.burn_inflict > 0.0
                            || pd.mechanics.bleed_inflict > 0.0
                            || low.contains("burn")
                            || low.contains("bleed")
                    })
            });
        if innate_dot {
            s -= 500.0; // Never equip Crying Children (Plumed Escutcheon reflects Burn onto Little Red!) or innate DoT pages
        }
        match kp.id.id {
            240009 => s += 95.0, // Emma: 80/42, 2 Speed Dice, Pierce Endure, +1 Blunt + +1 All Power on 3-cost
            240005 => s += 55.0, // Weighty Puppet: 79/41, 2 Speed Dice, Blunt BP Endure + +1 Blunt Power
            240019 => s += 45.0, // Rose: 87/43, 2 Speed Dice, Blunt HP + Slash BP Endure
            240023..=240026 => s -= 35.0, // Avoid dead Smoke-only passives when no Smoke cards are equipped
            _ => {}
        }
    }
    s
}

fn passive_is_power(pd: &PassiveDef) -> bool {
    let low = pd.desc.to_ascii_lowercase();
    if pd.id.id == 230021
        || low.contains("start of the act")
        || low.contains("at the start of act")
        || (low.contains("lose") && low.contains("power"))
    {
        return false;
    }
    let m = &pd.mechanics;
    if m.slash_power > 0.0
        || m.pierce_power > 0.0
        || m.blunt_power > 0.0
        || m.strength_gain > 0.0
        || matches!(
            pd.id.id,
            250001 | 250024 | 240408 | 240006 | 230124 | 240308 | 230016
        )
    {
        return true;
    }
    let mentions_power_kw = low.contains("power +")
        || low.contains("+1 power")
        || low.contains("+2 power")
        || low.contains("+3 power")
        || low.contains("dice power")
        || low.contains("gain power")
        || low.contains("gain 1 power")
        || low.contains("gain 2 power")
        || low.contains("gain 1 strength")
        || low.contains("gain 2 strength");
    mentions_power_kw
        || (m.power_bonus > 0.0
            && (low.contains("power") || low.contains("strength")))
}

fn passive_is_pure_sustain(pd: &PassiveDef) -> bool {
    if passive_is_power(pd) || pd.mechanics.defense_power > 0.0 {
        return false;
    }
    let low = pd.desc.to_ascii_lowercase();
    pd.mechanics.hp_heal > 0.0
        || pd.mechanics.bp_heal > 0.0
        || (low.contains("recover") && (low.contains("hp") || low.contains("stagger")))
}

#[allow(clippy::too_many_arguments)]
fn score_passive(
    pd: &PassiveDef,
    bias: &FloorBias,
    target_dmg_mults: [f32; 3],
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
    let mentions_real_power = low.contains("power +")
        || low.contains("+1 power")
        || low.contains("+2 power")
        || low.contains("+3 power")
        || low.contains("dice power")
        || low.contains("gain power")
        || low.contains("gain 1 power")
        || low.contains("gain 2 power");
    let rng_chance = low.contains('%') || low.contains("chance");

    let dmg_fit = |mult: f32, bias_w: f32| -> f32 {
        if mult < 0.9 {
            mult * 0.30
        } else {
            mult * bias_w
        }
    };
    let slash_fit = dmg_fit(target_dmg_mults[0], bias.slash_w);
    let pierce_fit = dmg_fit(target_dmg_mults[1], bias.pierce_w);
    let blunt_fit = dmg_fit(target_dmg_mults[2], bias.blunt_w);

    let mut power_score = if m.power_bonus > 0.0 {
        if mentions_real_power {
            if low.contains("defensive") || low.contains("guard") || low.contains("evade") {
                m.power_bonus * 14.0 * bias.block_w
            } else if low.contains("slash") {
                m.power_bonus * 18.0 * slash_fit
            } else if low.contains("pierce") {
                m.power_bonus * 18.0 * pierce_fit
            } else if low.contains("blunt") {
                m.power_bonus * 18.0 * blunt_fit
            } else {
                m.power_bonus * 22.0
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
        if long_fight { 6.8 } else { 2.4 }
    } else if pd.id.id == 250003 || low.contains("emotion level") {
        // Firm as a Great Mountain only heals on Emotion Level up (at most 5x/fight), unlike per-hit Haulers.
        0.40
    } else if long_fight {
        1.8
    } else {
        1.2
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

    let act_start_only = pd.id.id == 230021
        || low.contains("start of the act")
        || low.contains("at the start of act");
    let econ_mult = if act_start_only { 0.40 } else { 1.0 };

    let speed_bonus = if m.extra_speed_die { 25.0 } else { 0.0 };
    let mut off_power_total = power_score
        + m.slash_power * 18.0 * slash_fit
        + m.pierce_power * 18.0 * pierce_fit
        + m.blunt_power * 18.0 * blunt_fit
        + m.strength_gain * 18.0 * econ_mult;
    if pd.id.id == 250001 && off_power_total < 26.0 {
        off_power_total = 26.0; // Fervor: reliable clash Strength scaling
    } else if pd.id.id == 250024 && off_power_total < 42.0 {
        off_power_total = 42.0; // Myo's Prowess: up to +5 Power on speed diff
    }

    let mut s = off_power_total
        + m.defense_power * 13.0 * bias.block_w
        + m.endurance_gain * 12.0 * econ_mult
        + m.haste_gain * 5.0
        + m.light_gain * 10.0 * econ_mult
        + m.draw_cards * 9.0 * econ_mult
        + eff_hp_heal * (if long_fight { sustain_w * 1.12 } else { sustain_w })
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
    // Solo-only passives (e.g. Lone Fixer) are dead on healthy multi-librarian teams.
    if pd.id.id == 230008 || low.contains("no other allies") {
        s *= 0.15;
    }
    s
}

#[derive(Clone)]
struct DonorPassiveEntry {
    id: LorId,
    cost: i32,
    inner_type: i32,
    val: f32,
    is_sustain: bool,
    is_power: bool,
}

#[derive(Clone)]
struct DonorSubset {
    indices: Vec<usize>,
    cost: i32,
    val: f32,
    sustain_cnt: usize,
    has_power: bool,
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
    sustain_used: usize,
    power_used: bool,
    max_sustain: usize,
    first_power_bonus: f32,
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
    let power_slack = if !power_used { first_power_bonus } else { 0.0 };
    if cur_score + suffix_best[idx] + power_slack <= *best_score {
        return;
    }

    let g = &groups[idx];
    for (s_idx, sub) in g.subsets.iter().enumerate() {
        if sub.cost > rem_cost || passives_used + sub.indices.len() > 9 {
            continue;
        }
        if max_sustain > 0 && sustain_used + sub.sustain_cnt > max_sustain {
            continue;
        }
        let bonus = if !power_used && sub.has_power {
            first_power_bonus
        } else {
            0.0
        };
        let sub_score = sub.val + 0.15 * (sub.cost as f32) + bonus;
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
            sustain_used + sub.sustain_cnt,
            power_used || sub.has_power,
            max_sustain,
            first_power_bonus,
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
        sustain_used,
        power_used,
        max_sustain,
        first_power_bonus,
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
    target_dmg_mults: [f32; 3],
    mode: Playstyle,
    total_enemies: usize,
    long_fight: bool,
    kp_has_discard: bool,
    allow_dual_sustain: bool,
    stage_id: Option<i32>,
) -> (Vec<i32>, Vec<LorId>, Vec<(LorId, i32)>) {
    let effective_cap = max_passive_attribution_cost(chapter);
    if effective_cap <= 0 {
        return (Vec::new(), Vec::new(), Vec::new());
    }

    let is_group_a_realization = matches!(stage_id, Some(206005 | 207005 | 208004 | 209003 | 209004));
    let is_group_b_ensemble = matches!(stage_id, Some(50014 | 70001 | 70002 | 70003 | 70004 | 70006 | 70007 | 70008 | 70009));
    let is_group_c_endgame = matches!(stage_id, Some(210006 | 210009 | 60003 | 60004));
    let allow_dual_sustain = allow_dual_sustain || stage_id == Some(206001) || is_group_a_realization || is_group_b_ensemble || is_group_c_endgame;

    let kp_has_innate_power = kp
        .passives
        .iter()
        .filter_map(|p| db.passives.get(&p.id))
        .any(passive_is_power);
    let max_sustain = if effective_cap >= 8 {
        if allow_dual_sustain && effective_cap >= 10 {
            2
        } else {
            1
        }
    } else {
        0
    };
    let first_power_bonus = if effective_cap >= 8 {
        if kp_has_innate_power { 6.0 } else { 12.0 }
    } else {
        0.0
    };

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
        if matches!(stage_id, Some(60003 | 60004)) && (260005..=260013).contains(&b.book_id.id) {
            // Preserve all 9 Impurity Speed-III Nuovo-Fabric Ensemble key pages for equipping across active floors!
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
                let mut val = score_passive(
                    pd,
                    bias,
                    target_dmg_mults,
                    mode,
                    total_enemies,
                    long_fight,
                    kp_ranged,
                    kp_melee,
                    kp_has_discard,
                );
                let is_sustain = passive_is_pure_sustain(pd);
                if allow_dual_sustain && is_sustain {
                    // Remnants copy decks without Key Page passives, so Hauler sustain dominates attrition fights.
                    val += 10.0;
                }
                if is_group_a_realization {
                    let plow = pd.desc.to_ascii_lowercase();
                    match stage_id {
                        Some(206005) => {
                            if kp.id.id == 250022 {
                                match pd.id.id {
                                    250024 => val += 220.0, // Myo's Prowess (Myongest)
                                    240016 => val += 65.0,  // Health Hauler
                                    240015 => val += 55.0,  // Mind Hauler
                                    250001 => val += 45.0,  // Fervor
                                    _ => {}
                                }
                            } else if pd.id.id == 240016 {
                                val += 40.0;
                            } else if pd.id.id == 240015 {
                                val += 30.0;
                            }
                        }
                        Some(207005) => {
                            if kp.id.id == 250035 {
                                match pd.id.id {
                                    250322 => val += 260.0, // The Strongest (Myongest)
                                    250024 => val += 260.0, // Myo's Prowess (Myongest)
                                    240016 => val += 65.0,  // Health Hauler
                                    240015 => val += 55.0,  // Mind Hauler
                                    _ => {}
                                }
                            } else if pd.id.id == 240016 {
                                val += 45.0;
                            } else if pd.id.id == 240015 {
                                val += 40.0;
                            }
                        }
                        Some(208004) => {
                            if matches!(pd.id.id, 255004 | 250026 | 256001 | 255001) {
                                val -= 500.0; // Ban Madness, Rudolph's Survivor, Offensive Position, and useless Smoke Overflow on 208004
                            } else if kp.id.id == 250035 {
                                match pd.id.id {
                                    250322 => val += 260.0, // The Strongest (Myongest on PT: Speed inf + +7 Power across Guard/Blunt/Pierce/Slash!)
                                    250024 => val += 260.0, // Myo's Prowess (Myongest)
                                    240016 => val += 65.0,  // Health Hauler
                                    240015 => val += 55.0,  // Mind Hauler
                                    241002 => val += 45.0,  // Liquified Flesh (+1 Block in Guard Stance)
                                    _ => {}
                                }
                            } else if kp.id.id == 8 {
                                match pd.id.id {
                                    240003 => val += 170.0, // Respiration (+1 Light whenever ending round at 0 Light — fixes SmallBeak L=0 starvation!)
                                    254001 => val += 145.0, // +1 Light when targeted one-sided
                                    240016 => val += 85.0,  // Health Hauler
                                    240015 => val += 75.0,  // Mind Hauler
                                    250001 => val += 60.0,  // Fervor
                                    240001 => val += 45.0,  // +2 Light on origin cost >= 4 (Degraded Shockwave)
                                    _ => {}
                                }
                            } else {
                                match pd.id.id {
                                    240016 => val += 55.0,
                                    240015 => val += 50.0,
                                    250001 => val += 45.0,
                                    240003 => val += 35.0,
                                    254001 => val += 30.0,
                                    _ => {}
                                }
                            }
                        }
                        Some(209003) => {
                            if matches!(pd.id.id, 255004 | 250026 | 256001 | 255001) {
                                val -= 500.0; // Ban Madness, Rudolph's Survivor, Offensive Position, Smoke Overflow on Blue Star
                            } else if kp.id.id == 250035 {
                                match pd.id.id {
                                    250322 => val += 260.0, // The Strongest (Myongest PT Guard)
                                    250024 => val += 260.0, // Myo's Prowess
                                    240015 => val += 140.0, // Mind Hauler (BP==0 at round end = instant death)
                                    241002 => val += 85.0,  // Liquified Flesh (+1 Guard)
                                    220004 => val += 75.0,  // Your Shield (+1 Def)
                                    240016 => val += 35.0,
                                    _ => {}
                                }
                            } else {
                                match pd.id.id {
                                    240015 => val += 150.0, // Mind Hauler mandatory across all 4 allies on Blue Star
                                    250001 => val += 65.0,  // Fervor
                                    241002 => val += 55.0,  // Liquified Flesh
                                    220004 => val += 50.0,  // Your Shield
                                    240016 => val += 30.0,
                                    _ => {}
                                }
                            }
                        }
                        Some(209004) => {
                            if kp.id.id == 250035 {
                                if pd.id.id == 250322 {
                                    val += 260.0; // The Strongest (Myongest Speed inf)
                                } else if pd.id.id == 250024 {
                                    val += 260.0; // Myo's Prowess (Myongest +5 Power)
                                } else if pd.id.id == 241002 {
                                    val += 85.0; // Liquified Flesh (Blockma)
                                } else if pd.mechanics.defense_power > 0.0
                                    || pd.id.id == 220004
                                    || plow.contains("defensive dice")
                                {
                                    val += 75.0; // Your Shield / defensive dice power
                                } else if pd.id.id == 240016 {
                                    val += 60.0;
                                } else if pd.id.id == 240015 {
                                    val += 55.0;
                                }
                            } else if pd.id.id == 240016 {
                                val += 45.0;
                            } else if pd.id.id == 240015 {
                                val += 35.0;
                            }
                        }
                        _ => {}
                    }
                } else if is_group_b_ensemble {
                    match stage_id {
                        Some(70001) => {
                            // Reserve Myo's Prowess for Hod (70003) PT; ban dead Smoke/Rudolph/Vulnerable:3 (256001) passives; keep Haulers on Xiao/Yan (+Mind on Lowell).
                            if matches!(pd.id.id, 250024 | 255004 | 250026 | 256001 | 255001) {
                                val -= 500.0;
                            } else if matches!(pd.id.id, 250210 | 250214 | 250004 | 252001) {
                                val -= 120.0; // Reserve Index/Hana/ensemble donors so 70003 & 70004 payloads stay unchanged.
                            } else if matches!(kp.id.id, 250036 | 250051) {
                                match pd.id.id {
                                    240016 => val += 80.0,
                                    240015 => val += 65.0,
                                    250001 => val += 60.0,
                                    240003 => val += 40.0,
                                    _ => {}
                                }
                            } else {
                                if pd.id.id == 240016 || (pd.id.id == 240015 && kp.id.id != 250002) {
                                    val -= 60.0;
                                }
                                match pd.id.id {
                                    250001 => val += 60.0,
                                    240003 => val += 45.0,
                                    240308 => val += 40.0,
                                    240127 => val += 38.0,
                                    220007 => val += 35.0,
                                    _ => {}
                                }
                            }
                        }
                        Some(50014) => {
                            if matches!(pd.id.id, 255004 | 255001 | 256001 | 250026 | 200010) {
                                val -= 500.0;
                            } else if kp.id.id == 250022 {
                                match pd.id.id {
                                    250024 => val += 240.0, // Myo's Prowess on Red Mist
                                    240016 => val += 90.0,  // Health Hauler
                                    240015 => val += 80.0,  // Mind Hauler
                                    250001 => val += 60.0,  // Fervor
                                    _ => {}
                                }
                            } else {
                                match pd.id.id {
                                    240016 => val += 90.0,
                                    240015 => val += 80.0,
                                    250001 => val += 60.0,
                                    _ => {}
                                }
                            }
                        }
                        Some(70002) => {
                            if matches!(pd.id.id, 250023 | 250223 | 255004 | 255001 | 256001 | 250026 | 200010) {
                                val -= 500.0; // Reserve Nikolai donor for 70003; ban Madness/Smoke Overflow/Offensive Position/Rudolph/Hook
                            } else {
                                match pd.id.id {
                                    250024 => val += 220.0, // Myo's Prowess
                                    240016 => val += 120.0, // Health Hauler
                                    240015 => val += 95.0,  // Mind Hauler
                                    250001 => val += 60.0,  // Fervor
                                    _ => {}
                                }
                            }
                        }
                        Some(70006) => {
                            if matches!(pd.id.id, 255004 | 255001 | 256001) {
                                val -= 500.0;
                            } else if kp.id.id == 250022 {
                                match pd.id.id {
                                    250024 => val += 240.0, // Myo's Prowess on Red Mist
                                    240016 => val += 85.0,  // Health Hauler
                                    240015 => val += 70.0,  // Mind Hauler
                                    250001 => val += 55.0,  // Fervor
                                    _ => {}
                                }
                            } else {
                                match pd.id.id {
                                    240016 => val += 85.0,
                                    240015 => val += 70.0,
                                    250001 => val += 55.0,
                                    _ => {}
                                }
                            }
                        }
                        Some(70007) => {
                            if matches!(pd.id.id, 255004 | 255001 | 256001 | 200010) {
                                val -= 500.0; // Ban Madness/Smoke Overflow/Offensive Position/Hook on Jae-heon
                            } else {
                                match pd.id.id {
                                    240016 => val += 95.0, // Health Hauler
                                    240015 => val += 85.0, // Mind Hauler
                                    241202 => val += 95.0, // Corpse Cleanup fallback sustain
                                    221001 => val += 90.0, // Keeping in Stride fallback sustain
                                    250007 => val += 75.0, // Grit
                                    220004 => val += 70.0, // Your Shield
                                    250001 => val += 60.0, // Fervor
                                    241002 => val += 45.0,
                                    _ => {}
                                }
                            }
                        }
                        Some(70009) => {
                            if kp.id.id == 260011 {
                                if matches!(pd.id.id, 255004 | 255001 | 256001 | 250026) {
                                    val -= 500.0;
                                } else {
                                    match pd.id.id {
                                        240016 => val += 220.0, // Health Hauler
                                        240015 => val += 170.0, // Mind Hauler
                                        220004 => val += 140.0, // Your Shield (+1 Def Power; Hokma is never cloned)
                                        241002 => val += 130.0, // Liquified Flesh (+1 Def Power; Hokma is never cloned)
                                        250001 => val += 110.0, // Fervor
                                        221001 => val += 60.0,  // Keeping in Stride
                                        _ => {}
                                    }
                                }
                            } else if matches!(pd.id.id, 255004 | 255001 | 256001 | 250026 | 241002 | 220004) {
                                val -= 500.0; // Ban Def-Power passives so Phase-1 Shades don't copy them!
                            } else {
                                match pd.id.id {
                                    240016 => val += 220.0, // Health Hauler (must beat Keeping in Stride for max_sustain=2)
                                    240015 => val += 150.0, // Mind Hauler
                                    250001 => val += 90.0,  // Fervor
                                    221001 => val += 40.0,  // Keeping in Stride fallback sustain only
                                    _ => {}
                                }
                            }
                        }
                        Some(70003) => {
                            if matches!(pd.id.id, 255004 | 250026 | 255001) {
                                val -= 500.0;
                            } else if kp.id.id == 250035 && pd.id.id == 250024 {
                                val += 220.0; // Myo's Prowess on PT
                            } else if kp.id.id == 250035 && pd.id.id == 240016 {
                                val -= 120.0; // PT Guard takes ~0 HP dmg; reserve Health Hauler for Nikolai & Esther!
                            }
                            match pd.id.id {
                                241202 => val += 105.0, // Corpse Cleanup (+20% MaxHP per Fresh Meat/unit death!)
                                240016 => val += 95.0,  // Health Hauler
                                220004 => val += 85.0,  // Your Shield (+1 Def Power)
                                240015 => val += 80.0,  // Mind Hauler
                                241002 => val += 75.0,  // Liquified Flesh (+1 Def Power)
                                250001 => val += 70.0,  // Fervor
                                221001 => val += 60.0,  // Keeping in Stride
                                230118 => val += 55.0,  // Dark Cloud Blade
                                250007 => val += 45.0,  // Grit (-1 dmg/BP taken)
                                232001 => val += 45.0,  // +Bleed
                                232002 => val += 35.0,  // Twist Wound (+Bleed)
                                211003 => val += 10.0,  // Open Wound
                                230021 => val += 10.0,  // Meow Meow~
                                200010 => val += 5.0,   // Hook
                                _ => {}
                            }
                        }
                        Some(70004) => {
                            if matches!(pd.id.id, 255004 | 250026 | 256001 | 255001) {
                                val -= 500.0;
                            }
                            match pd.id.id {
                                240016 => val += 75.0, // Health Hauler
                                240015 => val += 65.0, // Mind Hauler
                                250001 => val += 55.0, // Fervor
                                240003 => val += 40.0, // Respiration
                                _ => {}
                            }
                        }
                        Some(70008) => {
                            if matches!(pd.id.id, 255004 | 250026 | 256001 | 255001) {
                                val -= 500.0;
                            } else if kp.id.id == 250035 {
                                match pd.id.id {
                                    250322 => val += 260.0, // The Strongest (Myongest PT)
                                    250024 => val += 260.0, // Myo's Prowess
                                    240016 => val += 65.0,
                                    240015 => val += 55.0,
                                    241002 => val += 45.0,
                                    _ => {}
                                }
                            } else if kp.id.id == 8 {
                                match pd.id.id {
                                    240003 => val += 170.0, // Respiration
                                    254001 => val += 145.0, // Insurance Benefits
                                    240016 => val += 85.0,
                                    240015 => val += 75.0,
                                    250001 => val += 60.0,
                                    _ => {}
                                }
                            } else {
                                match pd.id.id {
                                    240016 => val += 60.0,
                                    240015 => val += 55.0,
                                    250001 => val += 50.0,
                                    240003 => val += 35.0,
                                    _ => {}
                                }
                            }
                        }
                        _ => {}
                    }
                } else if is_group_c_endgame {
                    if matches!(pd.id.id, 255004 | 250026 | 256001 | 255001) {
                        val -= 500.0; // Ban Madness, Rudolph's Survivor, Offensive Position, Smoke Overflow
                    }
                    match stage_id {
                        Some(210006 | 210009) => {
                            if kp.id.id == 250035 {
                                match pd.id.id {
                                    250322 => val += 260.0, // The Strongest (Myongest PT)
                                    250024 => val += 260.0, // Myo's Prowess
                                    240016 => val += 65.0,  // Health Hauler
                                    240015 => val += 55.0,  // Mind Hauler
                                    241002 => val += 45.0,  // Liquified Flesh
                                    _ => {}
                                }
                            } else {
                                if matches!(pd.id.id, 250322 | 250024) {
                                    val -= 500.0; // Reserve Myongest exclusively for PT
                                }
                                match pd.id.id {
                                    240016 => val += 75.0,
                                    240015 => val += 65.0,
                                    250001 => val += 55.0,
                                    240003 => val += 35.0,
                                    254001 => val += 30.0,
                                    _ => {}
                                }
                            }
                        }
                        Some(60003) => {
                            if kp.id.id == 250022 {
                                match pd.id.id {
                                    250024 => val += 280.0, // Myo's Prowess on Gebura's Red Mist!
                                    240016 => val += 75.0,  // Health Hauler
                                    240015 => val += 65.0,  // Mind Hauler
                                    250001 => val += 55.0,  // Fervor
                                    _ => {}
                                }
                            } else {
                                if matches!(pd.id.id, 250322 | 250024) {
                                    val -= 500.0; // Reserve The Strongest & Myo's Prowess strictly for Gebura's Red Mist!
                                }
                                if kp.id.id == 250035 {
                                    match pd.id.id {
                                        241002 => val += 200.0, // Liquified Flesh (Guard)
                                        220004 => val += 180.0, // Your Shield
                                        240016 => val += 90.0,
                                        240015 => val += 80.0,
                                        250001 => val += 60.0,
                                        _ => {}
                                    }
                                } else if kp.id.id == 8 {
                                    match pd.id.id {
                                        240003 => val += 170.0, // Respiration
                                        254001 => val += 145.0,
                                        240016 => val += 85.0,
                                        240015 => val += 75.0,
                                        250001 => val += 60.0,
                                        _ => {}
                                    }
                                } else {
                                    match pd.id.id {
                                        240016 => val += 65.0,
                                        240015 => val += 55.0,
                                        250001 => val += 50.0,
                                        241202 => val += 45.0, // Corpse Cleanup
                                        221001 => val += 40.0, // Keeping in Stride
                                        241002 => val += 40.0, // Liquified Flesh
                                        220004 => val += 38.0, // Your Shield
                                        240003 => val += 35.0,
                                        250007 => val += 35.0, // Grit
                                        254001 => val += 35.0, // Insurance Benefits
                                        _ => {}
                                    }
                                }
                            }
                        }
                        Some(60004) => {
                            if kp.id.id == 250035 {
                                match pd.id.id {
                                    250322 => val += 280.0, // The Strongest (Myongest PT Guard on Yesod!)
                                    250024 => val += 280.0, // Myo's Prowess (with Chained Wrath = Speed inf + +5 Power!)
                                    241002 => val += 220.0, // Liquified Flesh (+1 Def power)
                                    220004 => val += 200.0, // Your Shield (+1 Def power)
                                    240016 => val -= 120.0, // Free Health Hauler for Binah Floor 2
                                    240015 => val -= 120.0, // Free Mind Hauler for Binah Floor 2
                                    _ => {}
                                }
                            } else {
                                if matches!(pd.id.id, 250322 | 250024) {
                                    val -= 500.0; // Reserve The Strongest & Myo's Prowess strictly for Yesod's PT!
                                }
                                if kp.id.id == 8 {
                                    match pd.id.id {
                                        240003 => val += 170.0, // Respiration
                                        254001 => val += 145.0,
                                        240016 => val += 85.0,
                                        240015 => val += 75.0,
                                        250001 => val += 60.0,
                                        _ => {}
                                    }
                                } else {
                                    match pd.id.id {
                                        240016 => val += 65.0,
                                        240015 => val += 55.0,
                                        250001 => val += 50.0,
                                        241202 => val += 45.0, // Corpse Cleanup
                                        221001 => val += 40.0, // Keeping in Stride
                                        241002 => val += 40.0, // Liquified Flesh
                                        220004 => val += 38.0, // Your Shield
                                        240003 => val += 35.0,
                                        250007 => val += 35.0, // Grit
                                        254001 => val += 35.0, // Insurance Benefits
                                        _ => {}
                                    }
                                }
                            }
                        }
                        _ => {}
                    }
                }
                if matches!(stage_id, Some(203005 | 204005 | 205003 | 206001 | 207001)) {
                    match pd.id.id {
                        240016 => val += 110.0, // Health Hauler
                        240015 => val += 100.0, // Mind Hauler
                        240003 => val += 85.0,  // Respiration (+1 Light when ending round at 0 Light)
                        _ => {}
                    }
                }
                if stage_id == Some(206001) {
                    let low_p = pd.desc.to_ascii_lowercase();
                    if pd.mechanics.burn_inflict > 0.0
                        || pd.mechanics.bleed_inflict > 0.0
                        || low_p.contains("burn")
                        || low_p.contains("bleed")
                    {
                        val -= 250.0; // Avoid DoT passives that reflect Burn onto Red or kill-steal Wolf into Red rage
                    }
                    match pd.id.id {
                        240015 => val += 110.0, // Mind Hauler (cost 4): mandatory BP sustain vs Howl & Bullet Shower
                        240016 => val += 65.0,  // Health Hauler (cost 4): pair with Mind Hauler (4+4=8)
                        240003 => val += 25.0,  // Respiration (cost 2): +1 Light at 0 Light (FloorLevel 1 has no Emo 2+ refills)
                        220004 => val += 55.0,  // Your Shield (cost 2): +1 Def Power fallback 2-cost slot
                        _ => {}
                    }
                }
                if val > 1.5 {
                    p_list.push(DonorPassiveEntry {
                        id: pd.id.clone(),
                        cost: pd.cost,
                        inner_type: pd.inner_type,
                        val,
                        is_sustain,
                        is_power: passive_is_power(pd),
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
        let mut best_by_key: HashMap<(i32, usize, bool), DonorSubset> = HashMap::new();
        for mask in 1usize..(1usize << n) {
            let mut cost = 0i32;
            let mut val = 0.0f32;
            let mut sustain_cnt = 0usize;
            let mut has_power = false;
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
                if item.is_sustain {
                    sustain_cnt += 1;
                    if max_sustain > 0 && sustain_cnt > max_sustain {
                        valid = false;
                        break;
                    }
                }
                has_power |= item.is_power;
                val += item.val;
                indices.push(i);
            }
            if valid && !indices.is_empty() {
                let key = (cost, sustain_cnt.min(max_sustain.max(1)), has_power);
                let replace = best_by_key.get(&key).is_none_or(|prev| val > prev.val);
                if replace {
                    best_by_key.insert(
                        key,
                        DonorSubset {
                            indices,
                            cost,
                            val,
                            sustain_cnt,
                            has_power,
                        },
                    );
                }
            }
        }
        let mut subsets: Vec<DonorSubset> = best_by_key.into_values().collect();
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
    groups.truncate(30);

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
        0,
        false,
        max_sustain,
        first_power_bonus,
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
    let atk_type_mult = |enemy_mult: f32, bias_w: f32| -> f32 {
        if enemy_mult < 0.9 {
            // Enemy resists this damage type: floor bias must not mask the penalty.
            enemy_mult * 0.75
        } else {
            enemy_mult * bias_w
        }
    };
    for d in &card.dice {
        let avg = d.avg();
        let mult = match d.btype {
            BehaviourType::Atk => {
                atk_count += 1;
                match d.detail {
                    BehaviourDetail::Slash => atk_type_mult(target.slash_mult, bias.slash_w),
                    BehaviourDetail::Penetrate => atk_type_mult(target.pierce_mult, bias.pierce_w),
                    BehaviourDetail::Hit => atk_type_mult(target.blunt_mult, bias.blunt_w),
                    _ => 1.0,
                }
            }
            BehaviourType::Def => match d.detail {
                BehaviourDetail::Guard => {
                    if target.enemy_copies_player_deck {
                        bias.block_w * 0.25
                    } else {
                        bias.block_w * if target.prefer_block_over_evade { 1.15 } else { 0.72 }
                    }
                }
                BehaviourDetail::Evasion => {
                    bias.evade_w * if target.prefer_block_over_evade { 0.45 } else { 0.65 }
                }
                _ => 0.7,
            },
            BehaviourType::Standby => {
                standby_count += 1;
                match d.detail {
                    BehaviourDetail::Slash => atk_type_mult(target.slash_mult, bias.slash_w) * 1.15,
                    BehaviourDetail::Penetrate => atk_type_mult(target.pierce_mult, bias.pierce_w) * 1.15,
                    BehaviourDetail::Hit => atk_type_mult(target.blunt_mult, bias.blunt_w) * 1.15,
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
        2 => 3.5,
        _ => 5.5,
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
    let has_puffy = key_page_has_puffy_brume(kp, deck_passives);
    let is_charge_kp = key_page_is_charge_archetype(kp, deck_passives);
    let thumb_kp = key_page_is_thumb_ammo(kp, deck_passives);
    let ranged_kp = key_page_is_ranged_oriented(kp, deck_passives);
    let is_all_light = is_all_light_cost_card(card);
    let eff_light_gain = if is_all_light { 0.0 } else { m.light_gain };
    let smoke_econ_val = if has_puffy {
        m.smoke_gain * 1.3 * bias.smoke_w
    } else {
        0.0
    };
    let charge_econ_val = m.charge_gain.min(4.0)
        * if is_charge_kp { 0.85 } else { 0.25 }
        * bias.charge_w;
    let econ_val = eff_light_gain * 3.0 * sustain_mult
        + m.draw_cards * 2.8 * sustain_mult
        + (m.hp_heal + m.bp_heal) * heal_w
        + m.power_bonus * 4.5
        + m.strength_gain * 3.5
        + m.endurance_gain * 2.5
        + m.haste_gain * 2.0
        + m.bleed_inflict * 1.2 * bias.bleed_w * bleed_boss_mult
        + m.burn_inflict * 1.3 * bias.burn_w * burn_boss_mult
        + smoke_econ_val
        + charge_econ_val
        + m.fragile_inflict * 2.2
        + m.paralysis_inflict * 2.0
        + if m.reuse_dice { 4.5 } else { 0.0 };

    let cost_penalty = (card.cost as f32) * 1.15
        + if card.cost >= 3 {
            ((card.cost - 2) as f32) * 2.2
        } else {
            0.0
        };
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
    if target.enemy_has_counter_dice || target.enemy_avg_top_die >= 8.5 {
        if first_die_avg >= 7.5 {
            matchup_adj += 3.5;
        }
        if best_atk_die >= 8.5 {
            matchup_adj += 2.5;
        }
        if card
            .dice
            .iter()
            .any(|d| d.detail == BehaviourDetail::Guard && d.avg() >= 6.0)
        {
            matchup_adj += 2.0;
        }
        if card.cost <= 1
            && m.light_gain == 0.0
            && m.draw_cards == 0.0
            && first_die_avg < 5.0
            && best_atk_die < 5.5
        {
            matchup_adj -= 4.0;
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

    let card_avg_die = {
        let mut sum = 0.0f32;
        let mut cnt = 0usize;
        for d in &card.dice {
            if d.detail != BehaviourDetail::None {
                sum += d.avg();
                cnt += 1;
            }
        }
        if cnt == 0 { 0.0 } else { sum / cnt as f32 }
    };
    if card.cost <= 1 && !is_singleton_payoff_card(card) && card_avg_die < 5.0 && best_atk_die < 6.0 {
        total -= 3.5;
    }

    match mode {
        Playstyle::SmartAuto => {
            // Smart Auto-Battle plays clash/EV cards cleanly, including Singleton; keep gentle
            // guardrails only for fragile conditional/exhaust traps and ultra-swingy 1-min dice.
            total -= swingy_low_floor * 0.67;
            if is_all_light {
                total -= 30.0;
            }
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
                total += if has_discard_passive { 4.5 } else { -10.0 };
            } else if is_thumb_ammo_card(card) && thumb_kp {
                total += 7.0;
            }
            if card.range == CardRange::Far && ranged_kp {
                total += 3.0;
            }
            if !has_puffy {
                if is_smoke_spender_card(card) {
                    total -= 18.0;
                } else if is_smoke_generator_card(card) {
                    total -= 12.0;
                }
            }
            if is_charge_kp && is_charge_generator_card(card) && !is_self_immobilize_card(card) {
                total += 2.0;
            }
            if m.singleton_check {
                total += 3.0;
            }
            if !is_all_light && card.cost <= 1 && (eff_light_gain > 0.0 || m.draw_cards > 0.0) {
                total += 1.5;
            }
            if card.dice.iter().all(|d| d.min >= 3) {
                total += 2.0;
            }
            if card.script.eq_ignore_ascii_case("gyeongmiRemake") || card.id.id == 303002 {
                total -= 12.0;
            }
            if is_self_immobilize_card(card) {
                total -= if kp.is_some_and(|k| k.id.id == 250035) {
                    6.0
                } else {
                    32.0
                };
            }
        }
        Playstyle::Manual => {
            if is_all_light {
                total -= 16.0;
            }
            if m.singleton_check {
                total += 5.0;
            }
            if is_regular_discard_card(card) {
                total += 2.0;
            } else if is_thumb_ammo_card(card) && thumb_kp {
                total += 5.0;
            }
            if card.range == CardRange::Far && ranged_kp {
                total += 3.0;
            }
            if card.script.eq_ignore_ascii_case("gyeongmiRemake") || card.id.id == 303002 {
                total -= 4.0;
            }
            if is_self_immobilize_card(card) && !kp.is_some_and(|k| k.id.id == 250035) {
                total -= 18.0;
            }
        }
    }

    // Avoid handing copy-deck enemies (e.g. Price of Silence Remnants) heavy turtle cards or ranged nukes.
    if target.enemy_copies_player_deck {
        let guard_cnt = card
            .dice
            .iter()
            .filter(|d| d.btype == BehaviourType::Def && d.detail == BehaviourDetail::Guard)
            .count();
        if guard_cnt >= 2 {
            total -= 12.0;
        }
        if card.range == CardRange::Far {
            total -= 28.0;
        }
        // Favor higher-DPS melee pages powered by librarian passives (Remnants copy cards without passives).
        if card.cost == 0 && card.effective_mechanics().draw_cards <= 0.0 {
            let avg = card.dice.iter().filter(|d| d.btype == BehaviourType::Atk).map(|d| d.avg()).sum::<f32>();
            if avg < 6.0 {
                total -= 6.0;
            }
        }
    }

    match target.stage_id {
        Some(206005 | 60003 | 60004) if kp.is_some_and(|k| k.id.id == 250022) => {
            // Red Mist signature cost-reduction engine for Gebura Realization / Black Silence / Distorted Ensemble.
            match card.id.id {
                607003 => total += 52.0, // Upstanding Slash
                607004 => total += 48.0, // Spear
                607005 => total += 42.0, // Level Slash
                607006 => total += 36.0, // Focus Spirit
                607007 => total += 26.0, // Onrush
                _ if card.cost == 0 && card.effective_mechanics().draw_cards <= 0.0 => {
                    total -= 12.0;
                }
                _ => {}
            }
        }
        Some(207005) => {
            // Logging refills everyone to full Light every round; favor 3-4 cost + strong Draw so Light burns to 0 and hand never empties.
            let m = card.effective_mechanics();
            if card.cost >= 3 && card.cost <= 4 {
                total += 26.0;
            } else if card.cost == 2 {
                total += 10.0;
            } else if card.cost == 0 && m.draw_cards <= 0.0 {
                total -= 24.0;
            } else if card.cost == 1 && m.draw_cards <= 0.0 {
                total -= 10.0;
            }
            if m.draw_cards >= 2.0 {
                total += 26.0;
            } else if m.draw_cards > 0.0 {
                total += 16.0;
            }
        }
        Some(208004 | 209004 | 210006 | 210009 | 60003 | 60004) if kp.is_some_and(|k| k.id.id == 250035) && bias.block_w >= 2.5 => {
            // Blockma staples for Purple Tear Guard Stance on Binah/Hokma Realizations.
            let guard_dice: Vec<f32> = card
                .dice
                .iter()
                .filter(|d| d.btype == BehaviourType::Def && d.detail == BehaviourDetail::Guard)
                .map(|d| d.avg())
                .collect();
            if guard_dice.len() >= 2 {
                total += 28.0;
                let avg_g = guard_dice.iter().sum::<f32>() / guard_dice.len() as f32;
                if avg_g >= 7.0 {
                    total += 38.0; // Bi An / Serpentine Barrier / Sturdy Defense tier
                }
            }
            if card.script.eq_ignore_ascii_case("warpOvercharge") {
                // PT Guard Stance is immune to Immobilize (BattleUnitBuf_purpleDefense); offset the global -6 penalty.
                total += 76.0;
            } else if card.id.id == 610002 {
                total += 50.0; // Bi An
            } else if card.id.id == 601004 {
                total += 48.0; // Sturdy Defense
            } else if card.id.id == 603007 {
                total += 42.0; // Energy Conversion
            } else if card.id.id == 611007 {
                total += 32.0; // The Will of the City
            }
        }
        Some(70001) => {
            match card.id.id {
                610008 => total += 36.0, // Chi Wen (3-cost Burn powerhouse)
                601001 => total += 30.0, // Emotional Turbulence (3-cost Liu clash monster, buffed by 240308)
                611007 => total += 28.0, // The Will of the City (+2 Light +1 draw)
                505004 => total += 28.0, // Will of the Prescript (draw 3)
                605008 => total += 26.0, // Unlock-I
                610004 => total += 26.0, // Bi Xi (Burn)
                610010 => total += 24.0, // Fiery Dragon Slash (balanced so 70003/70004 keep FDS copies)
                605007 => total += 24.0, // Multislash (+2 Light)
                601004 => total += 20.0, // Sturdy Defense (+2 draw so Xiao/Lowell/Mirinae never hit H=0!)
                610002 => total += 18.0, // Bi An (Burn/Block)
                611006 => total += 16.0, // Keep Blind Faith copies free for 70003
                608014 => total += 14.0, // Graze the Grass
                409001 | 609006 | 614005 | 602012 => total -= 18.0, // Avoid weak non-draw fillers
                _ => {}
            }
        }
        Some(70003) => {
            match card.id.id {
                611006 => total += 38.0, // Blind Faith
                609010 => total += 36.0, // Serpentine Barrier (3x Guard + Counter for Block-Stagger!)
                609005 => total += 36.0, // Laceration
                610002 => total += 34.0, // Bi An
                601004 => total += 30.0, // Sturdy Defense
                609009 => total += 26.0, // Clean Up / Bleed Slash
                505004 => total += 26.0, // Will of the Prescript
                611007 => total += 28.0, // The Will of the City
                605007 => total += 24.0, // Multislash
                610010 => total += 22.0, // Fiery Dragon Slash
                506007 => total += 14.0, // Energy Cycle
                608014 => total += 12.0, // Graze the Grass
                501007 => total += 12.0, // To Overcome Crisis
                603007 if kp.is_some_and(|k| k.id.id == 250023) => total += 38.0, // Energy Conversion on Nikolai
                603007 if !kp.is_some_and(|k| k.id.id == 250023) => total -= 25.0, // No dead Energy Conversion without Charge!
                608004 if kp.is_some_and(|k| k.id.id == 250023) => total += 40.0, // Disposal on Nikolai
                506006 | 608015 if kp.is_some_and(|k| k.id.id == 250023) => total += 32.0, // Leap / Concentration on Nikolai
                701004 | 701007 => total += 16.0, // Hana staples (Divinatory Impact + Godspeed)
                _ => {}
            }
        }
        Some(205003) => {
            match card.id.id {
                506002 => total -= 200.0, // Never pick Overcharge (self-immobilizes next turn)
                506001 => total += 34.0,  // Rip Space (big clash & Charge payoff)
                505004 => total += 28.0,  // Will of the Prescript (strong draw)
                502003 => total += 28.0,  // Repressed Flesh (Block + Blunt + Slash + Draw)
                505002 => total += 20.0,  // Undertake Prescript (strong 2-cost diamond kill)
                505001 => total += 20.0,  // To Where the Prescript Points (strong 2-cost)
                502006 => total += 20.0,  // Creak (strong 2-cost)
                _ => {}
            }
        }
        Some(206001) => {
            match card.id.id {
                506002 => total -= 200.0, // Never pick Overcharge (self-immobilizes next turn)
                508011 => total -= 35.0,  // Avoid 1-die Fierce Charge vs Wolf
                408002 => total -= 260.0, // Avoid Sparking Spear (inflicts Burn onto Wolf!)
                506001 => total -= 25.0,  // Avoid Rip Space (2-4, 3-6 loses Howl/#901808 without 10 Charge)
                506007 => total -= 12.0,  // Avoid Energy Cycle ([On Hit] Light fails vs Wolf Guard/Counter; use [On Use] Light)
                406007 => total -= 24.0,  // Avoid 1-die Rules of the Backstreets; favor defensive [On Use] econ cards
                502004 => total += 62.0,  // Heavy Peaks (c3: Draw 1 + 4-8 Block + 5-16 Blunt + Feeble/Disarm/Bind)
                502003 => total += 58.0,  // Repressed Flesh (c3: Draw 1 + 4-7 Block, 4-9, 4-9 Blunt)
                505004 => total += 58.0,  // Will of the Prescript (c3: Singleton Draw 3 + high Mass-Sum)
                502002 => total += 52.0,  // Manikin (c2: 4-8 Block, 3-9 Evade, 4-8 Blunt Disarm — shuts down #901808!)
                502006 => total += 38.0,  // Creak (c2: 5-8, 3-7 Blunt, 4-6 Block)
                505001 => total += 30.0,  // To Where the Prescript Points (c2 Singleton +1 Power)
                505002 => total += 28.0,  // Undertake Prescript (c2 Singleton +1 Power, 3 dice vs Bullet Shower)
                505003 => total += 26.0,  // Execute (c2 Singleton +4 Power die 1: 7-9, 3-6)
                502001 => total += 26.0,  // Automated Movement (c3: Haste 2 + Evade + Blunt)
                503001 => total += 24.0,  // Sharp Nails (c3: Block + Blunt + Pierce +5 BP heal)
                502005 => total += 38.0,  // Gigigig (c1: [On Use] +2 Light, 3-6 Block, 3-6 Blunt)
                504005 => total += 34.0,  // Extract Fuel (c1: [On Use] +2 Light, 3-7 Pierce +2 HP, 2-6 Block)
                502007 => total += 26.0,  // Puppet Blockade (c0: [On Use] +1 Light, 2-7 Block, 2-4 Blunt)
                501007 => total += 22.0,  // To Overcome Crisis (c0: [On Use] Draw 1)
                _ => {}
            }
            let cm = card.effective_mechanics();
            let low_c_script = card.script.to_ascii_lowercase();
            let low_c_desc = card.script_desc.to_ascii_lowercase();
            let has_dot_text = low_c_script.contains("burn")
                || low_c_script.contains("bleed")
                || low_c_desc.contains("burn")
                || low_c_desc.contains("bleed")
                || card.dice.iter().any(|d| {
                    let ds = d.script.to_ascii_lowercase();
                    let dd = d.desc.to_ascii_lowercase();
                    ds.contains("burn")
                        || ds.contains("bleed")
                        || dd.contains("burn")
                        || dd.contains("bleed")
                });
            if cm.burn_inflict > 0.0 || cm.bleed_inflict > 0.0 || has_dot_text {
                total -= 260.0; // Avoid Burn/Bleed DoT cards that kill-steal Wolf into Red rage
            }
        }
        Some(207001) => {
            match card.id.id {
                506002 => total -= 200.0, // Never pick Overcharge
                508011 => total -= 40.0,  // Avoid 1-die Fierce Charge vs 3-die Harvest Wisdom
                505004 => total += 58.0,  // Will of the Prescript (mandatory Draw 3)
                502006 => total += 52.0,  // Repressed Flesh (Block farms Wisdom + Draw 1 + 3-die clash)
                505002 => total += 32.0,  // Undertake Prescript (Singleton 2-cost)
                505001 => total += 32.0,  // To Where the Prescript Points (Singleton 2-cost)
                502003 => total += 28.0,  // Creak (strong 2-cost + Def/multi-die)
                506007 => total += 18.0,  // Energy Cycle
                501005 => total -= 35.0,  // Avoid 2-cost 0-draw Endless Battle
                403001 => total -= 35.0,  // Avoid 3-cost 0-draw Crack of Dawn
                502007 => total -= 18.0,  // Avoid duplicate Puppet Blockade breaking Singleton
                _ => {}
            }
            if card.dice.len() >= 2
                && card
                    .dice
                    .iter()
                    .any(|d| d.btype == BehaviourType::Def && d.max >= 6)
            {
                total += 14.0; // Mildly favor multi-die cards with high-roll Defense dice
            }
        }
        Some(203005 | 204005) => {
            match card.id.id {
                506002 => total -= 200.0, // Never pick Overcharge in 4-phase Realizations
                505004 => total += 24.0,  // Will of the Prescript
                504005 => total += 20.0,  // Repressed Flesh
                _ => {}
            }
        }
        Some(70004) => {
            match card.id.id {
                611007 => total += 34.0, // The Will of the City
                611006 => total += 28.0, // Blind Faith (huge clash/damage)
                601004 => total += 26.0, // Sturdy Defense (+2 draw + Block)
                610010 => total += 24.0, // Fiery Dragon Slash
                610002 => total += 22.0, // Bi An
                501007 => total += 26.0, // To Overcome Crisis
                506007 => total += 24.0, // Energy Cycle
                605007 => total += 24.0, // Multislash
                505004 => total += 24.0, // Will of the Prescript
                608014 => total += 22.0, // Graze the Grass (0-cost Charge+Light)
                603007 if !kp.is_some_and(|k| k.id.id == 250025) => total -= 25.0, // Never give dead Energy Conversion to non-Charge Hana Fixers!
                _ => {}
            }
        }
        Some(70009) => {
            if kp.is_some_and(|k| k.id.id == 260011) {
                match card.id.id {
                    // Hokma (Unit 0, never cloned): Blockma + Lean, Bloody Wings deflect carry.
                    610008 => total -= 500.0,
                    610002 => total += 48.0, // Bi An
                    601004 => total += 42.0, // Sturdy Defense
                    601012 => total += 28.0, // Iron Wall
                    611007 => total += 35.0, // The Will of the City
                    608014 => total += 25.0, // Graze the Grass
                    613004 => total += 28.0, // Furusiyya
                    616003 => total += 28.0, // Faultless Strike
                    _ => {}
                }
            } else {
                match card.id.id {
                    // Keep Phase-1 Shades & Phase-2 Pluto DPS brisk: avoid Iron Wall/Sturdy Defense turtle stalemates and Xiao-only 610008.
                    610008 if !kp.is_some_and(|k| k.id.id == 250036) => total -= 500.0,
                    601012 => total -= 80.0, // Iron Wall
                    601004 => total -= 60.0, // Sturdy Defense
                    611007 => total += 35.0, // The Will of the City
                    605007 => total += 35.0, // Multislash
                    614005 => total += 30.0, // Final Stroke
                    605004 => total += 30.0, // Somber Procuration
                    613004 => total += 30.0, // Furusiyya
                    608014 => total += 25.0, // Graze the Grass
                    616003 => total += 25.0, // Faultless Strike
                    505004 => total += 25.0, // Will of the Prescript
                    _ => {}
                }
            }
        }
        Some(210006) => {
            match card.id.id {
                601004 => total += 36.0, // Sturdy Defense (+2 draw + strong Block)
                610002 => total += 34.0, // Bi An
                611007 => total += 32.0, // The Will of the City
                611006 => total += 30.0, // Blind Faith (Beats of Aspiration & LungBuf1 counter)
                605007 => total += 26.0, // Multislash
                610010 => total += 24.0, // Fiery Dragon Slash
                608004 if kp.is_some_and(|k| k.id.id == 250023) => total += 45.0, // Disposal on Nikolai
                603007 if kp.is_some_and(|k| matches!(k.id.id, 250023 | 250035)) => total += 30.0,
                603007 if !kp.is_some_and(|k| matches!(k.id.id, 250023 | 250035)) => total -= 25.0,
                _ => {}
            }
        }
        Some(210009) => {
            match card.id.id {
                601004 => total += 34.0, // Sturdy Defense (+2 draw + strong Block)
                610002 => total += 32.0, // Bi An
                611007 => total += 30.0, // The Will of the City
                605007 => total += 26.0, // Multislash
                505004 => total += 26.0, // Will of the Prescript
                611006 => total += 24.0, // Blind Faith
                610010 => total += 22.0, // Fiery Dragon Slash
                603007 if kp.is_some_and(|k| matches!(k.id.id, 250023 | 250035)) => total += 30.0,
                603007 if !kp.is_some_and(|k| matches!(k.id.id, 250023 | 250035)) => total -= 25.0,
                _ => {}
            }
        }
        Some(60003) => {
            match card.id.id {
                601004 => total += 46.0, // Sturdy Defense (+2 draw + strong Block for Gebura allies)
                610002 => total += 38.0, // Bi An
                611007 => total += 30.0, // Will of the City
                505004 => total += 26.0, // Will of the Prescript
                605007 => total += 24.0, // Multislash
                610010 => total += 22.0, // Fiery Dragon Slash
                611006 => total -= 35.0, // Avoid Blind Faith on Gebura allies (hurts clash/sustain consistency)
                603007 if !kp.is_some_and(|k| matches!(k.id.id, 250023 | 250025 | 250035)) => total -= 25.0,
                _ => {}
            }
        }
        Some(60004) => {
            match card.id.id {
                611007 => total += 30.0, // Will of the City
                601004 => total += 28.0, // Sturdy Defense
                610002 => total += 26.0, // Bi An
                505004 => total += 26.0, // Will of the Prescript
                605007 => total += 24.0, // Multislash
                611006 => total += 22.0, // Blind Faith
                610010 => total += 22.0, // Fiery Dragon Slash
                603007 if !kp.is_some_and(|k| matches!(k.id.id, 250023 | 250025 | 250035)) => total -= 25.0,
                _ => {}
            }
        }
        _ => {}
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

    let mut base_eligible: Vec<(&CombatPage, f32)> = db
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
    if target.stage_id == Some(206001) {
        let non_dot: Vec<(&CombatPage, f32)> = base_eligible
            .iter()
            .copied()
            .filter(|(c, _)| {
                if c.id.id == 408002 {
                    return false;
                }
                let cm = c.effective_mechanics();
                let ls = c.script.to_ascii_lowercase();
                let ld = c.script_desc.to_ascii_lowercase();
                let has_dot = cm.burn_inflict > 0.0
                    || cm.bleed_inflict > 0.0
                    || ls.contains("burn")
                    || ls.contains("bleed")
                    || ld.contains("burn")
                    || ld.contains("bleed")
                    || c.dice.iter().any(|d| {
                        let ds = d.script.to_ascii_lowercase();
                        let dd = d.desc.to_ascii_lowercase();
                        ds.contains("burn")
                            || ds.contains("bleed")
                            || dd.contains("burn")
                            || dd.contains("bleed")
                    });
                !has_dot
            })
            .collect();
        if non_dot.len() >= 9 {
            base_eligible = non_dot;
        }
    }

    let is_gebura_red_mist =
        matches!(target.stage_id, Some(206005 | 50014 | 60003 | 60004)) && kp.is_some_and(|k| k.id.id == 250022);
    let is_hokma_pt_guard =
        matches!(target.stage_id, Some(208004 | 209003 | 209004 | 210006 | 210009 | 60003 | 60004 | 70007)) && kp.is_some_and(|k| k.id.id == 250035) && bias.block_w >= 2.5;
    let is_binah_pt_blunt =
        matches!(target.stage_id, Some(208004 | 210006 | 210009)) && kp.is_some_and(|k| k.id.id == 250035) && bias.blunt_w >= 2.5;
    let is_binah_pt_slash =
        matches!(target.stage_id, Some(208004 | 210006 | 210009)) && kp.is_some_and(|k| k.id.id == 250035) && bias.slash_w >= 2.5;
    let is_binah_sing = matches!(target.stage_id, Some(208004 | 210006 | 210009))
        && kp.is_some_and(|k| matches!(k.id.id, 250036 | 250051));
    let is_group_a_seeded = is_gebura_red_mist
        || is_hokma_pt_guard
        || is_binah_pt_blunt
        || is_binah_pt_slash
        || is_binah_sing
        || (target.stage_id == Some(208004) && kp.is_some_and(|k| matches!(k.id.id, 250026 | 250023)))
        || (target.stage_id == Some(209004) && kp.is_some_and(|k| k.id.id == 250023))
        || (target.stage_id == Some(70003) && kp.is_some_and(|k| matches!(k.id.id, 250035 | 250023)));
    if is_group_a_seeded {
        return build_deck_candidate(
            db,
            kp,
            &passive_defs,
            &base_eligible,
            available_cards,
            target,
            mode,
            max_chapter,
            theorycraft_all,
            is_binah_sing,
            is_hokma_pt_guard,
            is_binah_pt_blunt,
            is_binah_pt_slash,
        );
    }

    let avail_singleton_payoffs = base_eligible
        .iter()
        .filter(|(c, _)| is_singleton_payoff_card(c))
        .count();

    if max_chapter >= 5 && avail_singleton_payoffs >= 2 && base_eligible.len() >= 9 {
        let mut avail_non = available_cards.clone();
        let deck_non = build_deck_candidate(
            db,
            kp,
            &passive_defs,
            &base_eligible,
            &mut avail_non,
            target,
            mode,
            max_chapter,
            theorycraft_all,
            false,
            false,
            false,
            false,
        );
        let mut avail_sing = available_cards.clone();
        let deck_sing = build_deck_candidate(
            db,
            kp,
            &passive_defs,
            &base_eligible,
            &mut avail_sing,
            target,
            mode,
            max_chapter,
            theorycraft_all,
            true,
            false,
            false,
            false,
        );
        let score_non = score_finished_deck(db, kp, &passive_defs, &base_eligible, &deck_non, false);
        let score_sing = score_finished_deck(db, kp, &passive_defs, &base_eligible, &deck_sing, true);
        let force_binah_singleton = (matches!(target.stage_id, Some(208004 | 70001))
            && kp.is_some_and(|k| matches!(k.id.id, 250036 | 250051)))
            || target.stage_id == Some(206001);
        if score_sing > score_non || (force_binah_singleton && deck_sing.len() == 9) {
            *available_cards = avail_sing;
            return deck_sing;
        }
        *available_cards = avail_non;
        return deck_non;
    }

    let top_singleton_payoffs = {
        let mut sorted = base_eligible.clone();
        sorted.sort_by(|a, b| b.1.total_cmp(&a.1));
        sorted
            .iter()
            .take(18)
            .filter(|(c, _)| is_singleton_payoff_card(c))
            .count()
    };
    let use_singleton = top_singleton_payoffs >= 2 && base_eligible.len() >= 9;
    build_deck_candidate(
        db,
        kp,
        &passive_defs,
        &base_eligible,
        available_cards,
        target,
        mode,
        max_chapter,
        theorycraft_all,
        use_singleton,
        false,
        false,
        false,
    )
}

fn score_finished_deck(
    db: &GameDatabase,
    kp: Option<&KeyPage>,
    passive_defs: &[&PassiveDef],
    base_eligible: &[(&CombatPage, f32)],
    deck: &[LorId],
    is_singleton_candidate: bool,
) -> f32 {
    if deck.is_empty() {
        return f32::NEG_INFINITY;
    }
    let score_by_id: HashMap<&LorId, f32> = base_eligible.iter().map(|(c, s)| (&c.id, *s)).collect();
    let mut counts: HashMap<&LorId, usize> = HashMap::new();
    let mut total = 0.0f32;
    let mut die_sum = 0.0f32;
    let mut die_cnt = 0usize;
    let mut draw_cards = 0usize;
    let mut light_cards = 0usize;
    let mut charge_gen_cards = 0usize;
    let mut charge_spenders = 0usize;
    let mut singleton_payoffs = 0usize;
    let mut high_singleton_payoffs = 0usize;

    for cid in deck {
        *counts.entry(cid).or_insert(0) += 1;
        total += score_by_id.get(cid).copied().unwrap_or(0.0);
        if let Some(c) = db.combat_pages.get(cid) {
            let m = c.effective_mechanics();
            if m.draw_cards > 0.0 || (is_singleton_candidate && c.script.to_ascii_lowercase().contains("unlock")) {
                draw_cards += 1;
            }
            if !is_all_light_cost_card(c)
                && (m.light_gain > 0.0 || (is_singleton_candidate && c.script.to_ascii_lowercase().contains("unlock")))
            {
                light_cards += 1;
            }
            if is_charge_generator_card(c) {
                charge_gen_cards += 1;
            }
            if is_charge_spender_card(c) {
                charge_spenders += 1;
            }
            if is_singleton_payoff_card(c) {
                singleton_payoffs += 1;
                if is_high_value_singleton_payoff(c) {
                    high_singleton_payoffs += 1;
                }
            }
            for d in &c.dice {
                if d.detail != BehaviourDetail::None {
                    die_sum += d.avg();
                    die_cnt += 1;
                }
            }
        }
    }

    let valid_singleton = is_singleton_candidate && counts.values().all(|&c| c <= 1);
    if is_singleton_candidate && !valid_singleton && singleton_payoffs > 0 {
        total -= 40.0;
    }
    if valid_singleton && singleton_payoffs >= 2 {
        total += (singleton_payoffs as f32) * 8.0 + (high_singleton_payoffs as f32) * 4.0;
        if is_index_singleton_kp(kp, passive_defs) {
            total += 12.0;
        } else if singleton_payoffs >= 3 && high_singleton_payoffs >= 1 {
            total += 6.0;
        }
    }

    let avg_die = if die_cnt == 0 { 0.0 } else { die_sum / die_cnt as f32 };
    total += (avg_die - 5.5) * 14.0;
    total += (draw_cards.min(3) as f32) * 5.0;
    total += (light_cards.min(3) as f32) * 5.0;
    if charge_spenders == 0 && charge_gen_cards > 3 {
        total -= ((charge_gen_cards - 3) as f32) * 6.0;
    }
    total
}

#[allow(clippy::too_many_arguments)]
fn build_deck_candidate(
    db: &GameDatabase,
    kp: Option<&KeyPage>,
    passive_defs: &[&PassiveDef],
    base_eligible: &[(&CombatPage, f32)],
    available_cards: &mut HashMap<LorId, usize>,
    target: &TargetProfile,
    mode: Playstyle,
    max_chapter: i32,
    theorycraft_all: bool,
    use_singleton: bool,
    is_hokma_pt_guard: bool,
    is_binah_pt_blunt: bool,
    is_binah_pt_slash: bool,
) -> Vec<LorId> {
    let mut eligible: Vec<(&CombatPage, f32)> = base_eligible
        .iter()
        .map(|&(c, mut s)| {
            if use_singleton && is_singleton_payoff_card(c) {
                s += 8.0;
                if is_high_value_singleton_payoff(c) {
                    s += 4.0;
                }
            }
            (c, s)
        })
        .collect();
    eligible.sort_by(|a, b| b.1.total_cmp(&a.1));

    let max_copies_for = |c: &CombatPage| -> usize {
        let cap = if use_singleton { 1 } else { c.rarity.max_deck_copies() };
        if theorycraft_all {
            cap
        } else {
            available_cards.get(&c.id).copied().unwrap_or(0).min(cap)
        }
    };
    let is_unlock_engine = |c: &CombatPage| -> bool {
        use_singleton && c.script.to_ascii_lowercase().contains("unlock")
    };
    let is_all_light_blocked = |c: &CombatPage| -> bool {
        mode == Playstyle::SmartAuto && is_all_light_cost_card(c)
    };

    if !use_singleton {
        let non_singleton_copies: usize = eligible
            .iter()
            .filter(|(c, _)| !is_singleton_payoff_card(c) && !is_all_light_blocked(c))
            .map(|(c, _)| max_copies_for(c))
            .sum();
        if non_singleton_copies >= 9 {
            eligible.retain(|(c, _)| !is_singleton_payoff_card(c));
        }
    }

    // Gate Charge spenders behind generators, and Smoke cards behind actual Puffy Brume / Smoke synergy
    let innate_charge = key_page_has_innate_charge(passive_defs);
    let is_charge_kp = key_page_is_charge_archetype(kp, passive_defs);
    let has_puffy = key_page_has_puffy_brume(kp, passive_defs);
    let innate_smoke = has_puffy && key_page_has_innate_smoke(kp, passive_defs);
    let avail_charge_gens: usize = eligible
        .iter()
        .filter(|(c, _)| {
            is_charge_generator_card(c)
                || (is_hokma_pt_guard && c.script.eq_ignore_ascii_case("warpOvercharge"))
        })
        .map(|(c, _)| max_copies_for(c))
        .sum();
    let avail_smoke_gens: usize = eligible
        .iter()
        .filter(|(c, _)| is_smoke_generator_card(c))
        .map(|(c, _)| max_copies_for(c))
        .sum();
    let allow_charge_spenders = avail_charge_gens + usize::from(innate_charge) >= 2;
    let allow_smoke_spenders = has_puffy && (innate_smoke || avail_smoke_gens >= 2);
    if is_charge_kp && allow_charge_spenders && avail_charge_gens >= 1 {
        for (c, s) in &mut eligible {
            if is_charge_spender_card(c) {
                *s += 5.0;
            }
        }
        eligible.sort_by(|a, b| b.1.total_cmp(&a.1));
    }
    let thumb_kp = key_page_is_thumb_ammo(kp, passive_defs);
    let avail_thumb_ammo: usize = eligible
        .iter()
        .filter(|(c, _)| is_thumb_ammo_card(c) || c.range == CardRange::Far)
        .map(|(c, _)| max_copies_for(c))
        .sum();
    if !allow_charge_spenders || !allow_smoke_spenders || !has_puffy {
        let ungated_copies: usize = eligible
            .iter()
            .filter(|(c, _)| {
                !is_all_light_blocked(c)
                    && (allow_charge_spenders || !is_charge_spender_card(c))
                    && (allow_smoke_spenders || !is_smoke_spender_card(c))
                    && (has_puffy || !is_smoke_generator_card(c))
            })
            .map(|(c, _)| max_copies_for(c))
            .sum();
        if ungated_copies >= 9 {
            eligible.retain(|(c, _)| {
                (allow_charge_spenders || !is_charge_spender_card(c))
                    && (allow_smoke_spenders || !is_smoke_spender_card(c))
                    && (has_puffy || !is_smoke_generator_card(c))
            });
        }
    }
    let mut charge_gens_in_deck = usize::from(innate_charge);
    let mut charge_gen_cards = 0usize;
    let mut charge_spenders_in_deck = 0usize;
    let mut smoke_gens_in_deck = if innate_smoke { 2usize } else { 0usize };
    let charge_gen_soft_cap = if is_charge_kp { 3usize } else { 2usize };

    let mut deck: Vec<LorId> = Vec::with_capacity(9);
    let mut in_deck: HashMap<LorId, usize> = HashMap::new();
    let mut light_sum = 0.0f32;
    let mut draw_sum = 0.0f32;
    let mut draw_cards_in_deck = 0usize;
    let mut cost_sum = 0i32;
    let mut econ_count = 0usize;
    let speed_dice = kp.map_or(1, |k| k.speed_dice);
    let max_econ_cards = if speed_dice <= 1 && max_chapter <= 2 {
        2
    } else if speed_dice >= 3 {
        5
    } else if target.long_fight && speed_dice >= 2 {
        4
    } else {
        3
    };
    let is_gebura_red_mist =
        matches!(target.stage_id, Some(206005 | 50014 | 60003 | 60004)) && kp.is_some_and(|k| k.id.id == 250022);
    let is_chesed_final = target.stage_id == Some(207005);
    let is_hod_greta = target.stage_id == Some(70003);
    let is_malkuth_philip = target.stage_id == Some(70001);
    let max_high_cost: usize = if is_hokma_pt_guard {
        if target.stage_id == Some(60003) { 3 } else { 6 }
    } else if is_chesed_final {
        5
    } else if is_gebura_red_mist || is_hod_greta || is_malkuth_philip {
        4
    } else if speed_dice >= 3 {
        3
    } else {
        2
    };
    let max_four_cost = if is_hokma_pt_guard || is_chesed_final {
        3
    } else if speed_dice >= 3 || mode == Playstyle::Manual {
        2
    } else {
        1
    };
    let max_cost_sum = if is_chesed_final {
        26
    } else if is_hokma_pt_guard {
        24
    } else if is_gebura_red_mist {
        22
    } else if is_hod_greta || is_malkuth_philip {
        20
    } else if speed_dice <= 1 {
        16
    } else if speed_dice == 2 {
        15
    } else {
        18
    };
    let mut high_cost_count = 0usize;
    let mut four_cost_count = 0usize;
    let reserve_high_for_mass = usize::from(target.enemy_has_mass_attack);

    // Stage-gated authentic core engine seeds (Red Mist on 206005; Blockma PT Guard Stance on 209004).
    if is_gebura_red_mist {
        let rm_seed: [(i32, usize); 5] = [
            (607003, 3), // Upstanding Slash
            (607004, 2), // Spear
            (607005, 2), // Level Slash
            (607006, 1), // Focus Spirit
            (607007, 1), // Onrush
        ];
        for (cid, want) in rm_seed {
            if let Some(&(c, _)) = eligible.iter().find(|(c, _)| c.id.id == cid) {
                let max_c = want.min(c.rarity.max_deck_copies());
                while deck.len() < 9
                    && in_deck.get(&c.id).copied().unwrap_or(0) < max_c
                    && (theorycraft_all || available_cards.get(&c.id).copied().unwrap_or(0) > 0)
                {
                    take_card(
                        c,
                        &mut deck,
                        &mut in_deck,
                        available_cards,
                        &mut light_sum,
                        &mut draw_sum,
                        &mut cost_sum,
                        &mut econ_count,
                    );
                    if c.cost >= 3 {
                        high_cost_count += 1;
                    }
                    if c.cost >= 4 {
                        four_cost_count += 1;
                    }
                    if c.effective_mechanics().draw_cards > 0.0 {
                        draw_cards_in_deck += 1;
                    }
                }
            }
        }
    } else if is_hokma_pt_guard {
        let blockma_seed: [(Option<i32>, Option<&str>, usize); 6] = [
            (None, Some("warpOvercharge"), 2), // Overcharge (PT Guard Stance is immune to Immobilize)
            (Some(603007), None, 2),           // Energy Conversion (+3 Light + 1 Draw)
            (Some(611007), None, 2),           // The Will of the City (+2 Light + 1 Draw)
            (Some(608014), None, 1),           // Graze the Grass (0-cost Charge + Light gen)
            (Some(610002), None, 1),           // Bi An (massive Block/Counter)
            (Some(601004), None, 1),           // Sturdy Defense (massive Block + 2 Draw)
        ];
        for (cid_opt, script_opt, want) in blockma_seed {
            if let Some(&(c, _)) = eligible.iter().find(|(c, _)| {
                cid_opt.is_some_and(|cid| c.id.id == cid)
                    || script_opt.is_some_and(|sc| c.script.eq_ignore_ascii_case(sc))
            }) {
                let max_c = want.min(c.rarity.max_deck_copies());
                while deck.len() < 9
                    && in_deck.get(&c.id).copied().unwrap_or(0) < max_c
                    && (theorycraft_all || available_cards.get(&c.id).copied().unwrap_or(0) > 0)
                {
                    take_card(
                        c,
                        &mut deck,
                        &mut in_deck,
                        available_cards,
                        &mut light_sum,
                        &mut draw_sum,
                        &mut cost_sum,
                        &mut econ_count,
                    );
                    if c.cost >= 3 {
                        high_cost_count += 1;
                    }
                    if c.cost >= 4 {
                        four_cost_count += 1;
                    }
                    if c.effective_mechanics().draw_cards > 0.0 {
                        draw_cards_in_deck += 1;
                    }
                    if is_charge_generator_card(c) || c.script.eq_ignore_ascii_case("warpOvercharge") {
                        charge_gens_in_deck += 1;
                        charge_gen_cards += 1;
                    }
                    if is_charge_spender_card(c) {
                        charge_spenders_in_deck += 1;
                    }
                }
            }
        }
    } else if is_binah_pt_blunt {
        let binah_pt_blunt: [(i32, usize); 5] = [
            (610008, 2), // Chi Wen
            (602008, 2), // Steel Knuckles
            (611007, 2), // The Will of the City
            (608014, 2), // Graze the Grass
            (602012, 1), // Class and Respect
        ];
        for (cid, want) in binah_pt_blunt {
            if let Some(&(c, _)) = eligible.iter().find(|(c, _)| c.id.id == cid) {
                let max_c = want.min(c.rarity.max_deck_copies());
                while deck.len() < 9
                    && in_deck.get(&c.id).copied().unwrap_or(0) < max_c
                    && (theorycraft_all || available_cards.get(&c.id).copied().unwrap_or(0) > 0)
                {
                    take_card(c, &mut deck, &mut in_deck, available_cards, &mut light_sum, &mut draw_sum, &mut cost_sum, &mut econ_count);
                    if c.cost >= 3 { high_cost_count += 1; }
                    if c.cost >= 4 { four_cost_count += 1; }
                    if c.effective_mechanics().draw_cards > 0.0 { draw_cards_in_deck += 1; }
                    if is_charge_generator_card(c) { charge_gens_in_deck += 1; charge_gen_cards += 1; }
                    if is_charge_spender_card(c) { charge_spenders_in_deck += 1; }
                }
            }
        }
    } else if is_binah_pt_slash {
        let binah_pt_slash: [(i32, usize); 5] = [
            (610010, 2), // Fiery Dragon Slash
            (601001, 1), // Emotional Turbulence
            (611007, 2), // The Will of the City
            (602012, 2), // Class and Respect
            (608014, 2), // Graze the Grass (2x 0-cost so PT never bricks under SmallBeak +1 Cost)
        ];
        for (cid, want) in binah_pt_slash {
            if let Some(&(c, _)) = eligible.iter().find(|(c, _)| c.id.id == cid) {
                let max_c = want.min(c.rarity.max_deck_copies());
                while deck.len() < 9
                    && in_deck.get(&c.id).copied().unwrap_or(0) < max_c
                    && (theorycraft_all || available_cards.get(&c.id).copied().unwrap_or(0) > 0)
                {
                    take_card(c, &mut deck, &mut in_deck, available_cards, &mut light_sum, &mut draw_sum, &mut cost_sum, &mut econ_count);
                    if c.cost >= 3 { high_cost_count += 1; }
                    if c.cost >= 4 { four_cost_count += 1; }
                    if c.effective_mechanics().draw_cards > 0.0 { draw_cards_in_deck += 1; }
                    if is_charge_generator_card(c) { charge_gens_in_deck += 1; charge_gen_cards += 1; }
                    if is_charge_spender_card(c) { charge_spenders_in_deck += 1; }
                }
            }
        }
    } else if target.stage_id == Some(208004) && kp.is_some_and(|k| k.id.id == 250036) {
        if use_singleton {
            let xiao_sing_seed: [(Option<i32>, Option<&str>, Option<&str>); 9] = [
                (Some(611006), None, None),                                      // Blind Faith
                (Some(610010), None, None),                                      // Fiery Dragon Slash
                (Some(610002), None, None),                                      // Bi An
                (Some(601004), None, None),                                      // Sturdy Defense
                (None, Some("drawCard3highlander"), Some("Will of the Prescript")),
                (None, Some("draw1CardAndHighlanderEnergy"), Some("Multislash")),
                (None, Some("indexRelease1"), Some("Unlock-I")),
                (Some(611007), None, None),                                      // The Will of the City
                (Some(608014), None, None),                                      // Graze the Grass
            ];
            for (cid_opt, sc_opt, name_opt) in xiao_sing_seed {
                if deck.len() >= 9 {
                    break;
                }
                if let Some(&(c, _)) = eligible.iter().find(|(c, _)| {
                    cid_opt.is_some_and(|id| c.id.id == id)
                        || sc_opt.is_some_and(|sc| c.script.eq_ignore_ascii_case(sc))
                        || name_opt.is_some_and(|nm| c.name.eq_ignore_ascii_case(nm))
                }) && in_deck.get(&c.id).copied().unwrap_or(0) == 0
                    && (theorycraft_all || available_cards.get(&c.id).copied().unwrap_or(0) > 0)
                {
                    take_card(c, &mut deck, &mut in_deck, available_cards, &mut light_sum, &mut draw_sum, &mut cost_sum, &mut econ_count);
                    if c.cost >= 3 { high_cost_count += 1; }
                    if c.cost >= 4 { four_cost_count += 1; }
                    if c.effective_mechanics().draw_cards > 0.0 || is_unlock_engine(c) { draw_cards_in_deck += 1; }
                    if is_charge_generator_card(c) { charge_gens_in_deck += 1; charge_gen_cards += 1; }
                    if is_charge_spender_card(c) { charge_spenders_in_deck += 1; }
                }
            }
        } else {
            let xiao_binah_seed: [(i32, usize); 5] = [
                (611006, 2), // Blind Faith (10-15, 10-14, 10-14 crushes Power Null BigEye)
                (610010, 2), // Fiery Dragon Slash
                (611007, 2), // The Will of the City
                (601004, 1), // Sturdy Defense
                (608014, 2), // Graze the Grass
            ];
            for (cid, want) in xiao_binah_seed {
                if let Some(&(c, _)) = eligible.iter().find(|(c, _)| c.id.id == cid) {
                    let max_c = want.min(c.rarity.max_deck_copies());
                    while deck.len() < 9
                        && in_deck.get(&c.id).copied().unwrap_or(0) < max_c
                        && (theorycraft_all || available_cards.get(&c.id).copied().unwrap_or(0) > 0)
                    {
                        take_card(c, &mut deck, &mut in_deck, available_cards, &mut light_sum, &mut draw_sum, &mut cost_sum, &mut econ_count);
                        if c.cost >= 3 { high_cost_count += 1; }
                        if c.cost >= 4 { four_cost_count += 1; }
                        if c.effective_mechanics().draw_cards > 0.0 { draw_cards_in_deck += 1; }
                        if is_charge_generator_card(c) { charge_gens_in_deck += 1; charge_gen_cards += 1; }
                        if is_charge_spender_card(c) { charge_spenders_in_deck += 1; }
                    }
                }
            }
        }
    } else if target.stage_id == Some(208004) && kp.is_some_and(|k| k.id.id == 250051) {
        if use_singleton {
            let yan_sing_seed: [(Option<i32>, Option<&str>, Option<&str>); 9] = [
                (Some(611001), None, None),                                      // Distorted Blade
                (Some(611006), None, None),                                      // Blind Faith
                (Some(610010), None, None),                                      // Fiery Dragon Slash
                (Some(601004), None, None),                                      // Sturdy Defense
                (None, Some("drawCard3highlander"), Some("Will of the Prescript")),
                (None, Some("draw1CardAndHighlanderEnergy"), Some("Multislash")),
                (None, Some("indexRelease1"), Some("Unlock-I")),
                (Some(611007), None, None),                                      // The Will of the City
                (Some(608014), None, None),                                      // Graze the Grass
            ];
            for (cid_opt, sc_opt, name_opt) in yan_sing_seed {
                if deck.len() >= 9 {
                    break;
                }
                if let Some(&(c, _)) = eligible.iter().find(|(c, _)| {
                    cid_opt.is_some_and(|id| c.id.id == id)
                        || sc_opt.is_some_and(|sc| c.script.eq_ignore_ascii_case(sc))
                        || name_opt.is_some_and(|nm| c.name.eq_ignore_ascii_case(nm))
                }) && in_deck.get(&c.id).copied().unwrap_or(0) == 0
                    && (theorycraft_all || available_cards.get(&c.id).copied().unwrap_or(0) > 0)
                {
                    take_card(c, &mut deck, &mut in_deck, available_cards, &mut light_sum, &mut draw_sum, &mut cost_sum, &mut econ_count);
                    if c.cost >= 3 { high_cost_count += 1; }
                    if c.cost >= 4 { four_cost_count += 1; }
                    if c.effective_mechanics().draw_cards > 0.0 || is_unlock_engine(c) { draw_cards_in_deck += 1; }
                    if is_charge_generator_card(c) { charge_gens_in_deck += 1; charge_gen_cards += 1; }
                    if is_charge_spender_card(c) { charge_spenders_in_deck += 1; }
                }
            }
        } else {
            let yan_binah_seed: [(i32, usize); 6] = [
                (611001, 1), // Distorted Blade
                (611006, 1), // Blind Faith (3rd copy for Power Null BigEye)
                (610010, 2), // Fiery Dragon Slash
                (611007, 2), // The Will of the City
                (608014, 2), // Graze the Grass
                (602008, 1), // Steel Knuckles
            ];
            for (cid, want) in yan_binah_seed {
                if let Some(&(c, _)) = eligible.iter().find(|(c, _)| c.id.id == cid) {
                    let max_c = want.min(c.rarity.max_deck_copies());
                    while deck.len() < 9
                        && in_deck.get(&c.id).copied().unwrap_or(0) < max_c
                        && (theorycraft_all || available_cards.get(&c.id).copied().unwrap_or(0) > 0)
                    {
                        take_card(c, &mut deck, &mut in_deck, available_cards, &mut light_sum, &mut draw_sum, &mut cost_sum, &mut econ_count);
                        if c.cost >= 3 { high_cost_count += 1; }
                        if c.cost >= 4 { four_cost_count += 1; }
                        if c.effective_mechanics().draw_cards > 0.0 { draw_cards_in_deck += 1; }
                        if is_charge_generator_card(c) { charge_gens_in_deck += 1; charge_gen_cards += 1; }
                        if is_charge_spender_card(c) { charge_spenders_in_deck += 1; }
                    }
                }
            }
        }
    } else if target.stage_id == Some(208004) && kp.is_some_and(|k| k.id.id == 250026) {
        let rudolph_seed: [(i32, usize); 6] = [
            (608011, 2), // Bulky Impact (c2 Blunt BP burst)
            (608014, 2), // Graze the Grass
            (611007, 2), // The Will of the City
            (506006, 1), // Leap
            (603007, 1), // Energy Conversion
            (608015, 1), // Concentration
        ];
        for (cid, want) in rudolph_seed {
            if let Some(&(c, _)) = eligible.iter().find(|(c, _)| c.id.id == cid) {
                let max_c = want.min(c.rarity.max_deck_copies());
                while deck.len() < 9
                    && in_deck.get(&c.id).copied().unwrap_or(0) < max_c
                    && (theorycraft_all || available_cards.get(&c.id).copied().unwrap_or(0) > 0)
                {
                    take_card(c, &mut deck, &mut in_deck, available_cards, &mut light_sum, &mut draw_sum, &mut cost_sum, &mut econ_count);
                    if c.cost >= 3 { high_cost_count += 1; }
                    if c.cost >= 4 { four_cost_count += 1; }
                    if c.effective_mechanics().draw_cards > 0.0 { draw_cards_in_deck += 1; }
                    if is_charge_generator_card(c) { charge_gens_in_deck += 1; charge_gen_cards += 1; }
                    if is_charge_spender_card(c) { charge_spenders_in_deck += 1; }
                }
            }
        }
    } else if is_hod_greta && kp.is_some_and(|k| k.id.id == 250035) && !use_singleton {
        let hod_pt_seed: [(i32, usize); 6] = [
            (609010, 2), // Serpentine Barrier (2-cost, 3x Guard + Counter)
            (610002, 1), // Bi An (3-cost, Block + Counter + Draw)
            (601004, 1), // Sturdy Defense (3-cost, Block + 2 Draw)
            (611006, 1), // Blind Faith (3-cost, 10-15x3 -> Meat rescue & clash)
            (506007, 2), // Energy Cycle (0-cost, +2 Light!)
            (501007, 2), // To Overcome Crisis (0-cost, Draw/Light!)
        ];
        for (cid, want) in hod_pt_seed {
            if let Some(&(c, _)) = eligible.iter().find(|(c, _)| c.id.id == cid) {
                let max_c = want.min(c.rarity.max_deck_copies());
                while deck.len() < 9
                    && in_deck.get(&c.id).copied().unwrap_or(0) < max_c
                    && (theorycraft_all || available_cards.get(&c.id).copied().unwrap_or(0) > 0)
                {
                    take_card(c, &mut deck, &mut in_deck, available_cards, &mut light_sum, &mut draw_sum, &mut cost_sum, &mut econ_count);
                    if c.cost >= 3 { high_cost_count += 1; }
                    if c.cost >= 4 { four_cost_count += 1; }
                    if c.effective_mechanics().draw_cards > 0.0 { draw_cards_in_deck += 1; }
                    if is_charge_generator_card(c) { charge_gens_in_deck += 1; charge_gen_cards += 1; }
                    if is_charge_spender_card(c) { charge_spenders_in_deck += 1; }
                }
            }
        }
    } else if is_hod_greta && kp.is_some_and(|k| k.id.id == 250023) {
        let hod_nikolai_seed: [(i32, usize); 7] = [
            (608004, 1), // Disposal (execute <= 50% HP!)
            (608014, 2), // Graze the Grass (+Charge +Light)
            (603007, 2), // Energy Conversion (+3 Light)
            (506006, 1), // Leap (+2 Draw)
            (608015, 1), // Concentration (+Charge)
            (611006, 1), // Blind Faith (heavy clash)
            (601004, 1), // Sturdy Defense (+2 Draw + Block)
        ];
        for (cid, want) in hod_nikolai_seed {
            if let Some(&(c, _)) = eligible.iter().find(|(c, _)| c.id.id == cid) {
                let max_c = want.min(c.rarity.max_deck_copies());
                while deck.len() < 9
                    && in_deck.get(&c.id).copied().unwrap_or(0) < max_c
                    && (theorycraft_all || available_cards.get(&c.id).copied().unwrap_or(0) > 0)
                {
                    take_card(c, &mut deck, &mut in_deck, available_cards, &mut light_sum, &mut draw_sum, &mut cost_sum, &mut econ_count);
                    if c.cost >= 3 { high_cost_count += 1; }
                    if c.cost >= 4 { four_cost_count += 1; }
                    if c.effective_mechanics().draw_cards > 0.0 { draw_cards_in_deck += 1; }
                    if is_charge_generator_card(c) { charge_gens_in_deck += 1; charge_gen_cards += 1; }
                    if is_charge_spender_card(c) { charge_spenders_in_deck += 1; }
                }
            }
        }
    } else if target.stage_id == Some(208004) && kp.is_some_and(|k| k.id.id == 250023) {
        type SeedSpec = (Option<i32>, Option<&'static str>, Option<&'static str>, usize);
        let nikolai_binah_seed: [SeedSpec; 6] = [
            (Some(608004), None, None, 1),                                   // Disposal (nicolaiCard2)
            (Some(608014), None, None, 2),                                   // Graze the Grass
            (Some(611007), None, None, 2),                                   // The Will of the City
            (Some(603007), None, None, 2),                                   // Energy Conversion
            (Some(608015), None, None, 1),                                   // Concentration
            (Some(506006), Some("drawCardWarp"), Some("Leap"), 1),           // Leap (fallback by script/name)
        ];
        for (cid_opt, sc_opt, name_opt, want) in nikolai_binah_seed {
            if let Some(&(c, _)) = eligible.iter().find(|(c, _)| {
                cid_opt.is_some_and(|id| c.id.id == id)
                    || sc_opt.is_some_and(|sc| {
                        c.script.eq_ignore_ascii_case(sc)
                            || c.script.eq_ignore_ascii_case("drawCardWarpOnly")
                    })
                    || name_opt.is_some_and(|nm| c.name.eq_ignore_ascii_case(nm))
            }) {
                let max_c = want.min(c.rarity.max_deck_copies());
                while deck.len() < 9
                    && in_deck.get(&c.id).copied().unwrap_or(0) < max_c
                    && (theorycraft_all || available_cards.get(&c.id).copied().unwrap_or(0) > 0)
                {
                    take_card(c, &mut deck, &mut in_deck, available_cards, &mut light_sum, &mut draw_sum, &mut cost_sum, &mut econ_count);
                    if c.cost >= 3 { high_cost_count += 1; }
                    if c.cost >= 4 { four_cost_count += 1; }
                    if c.effective_mechanics().draw_cards > 0.0 { draw_cards_in_deck += 1; }
                    if is_charge_generator_card(c) { charge_gens_in_deck += 1; charge_gen_cards += 1; }
                    if is_charge_spender_card(c) { charge_spenders_in_deck += 1; }
                }
            }
        }
    } else if target.stage_id == Some(209004) && kp.is_some_and(|k| k.id.id == 250023) {
        let nikolai_hokma_seed: [(i32, usize); 7] = [
            (608004, 1), // Disposal (nicolaiCard2)
            (608014, 2), // Graze the Grass
            (611007, 2), // The Will of the City
            (506006, 1), // Leap
            (608015, 1), // Concentration
            (603007, 1), // Energy Conversion
            (610010, 1), // Fiery Dragon Slash
        ];
        for (cid, want) in nikolai_hokma_seed {
            if let Some(&(c, _)) = eligible.iter().find(|(c, _)| c.id.id == cid) {
                let max_c = want.min(c.rarity.max_deck_copies());
                while deck.len() < 9
                    && in_deck.get(&c.id).copied().unwrap_or(0) < max_c
                    && (theorycraft_all || available_cards.get(&c.id).copied().unwrap_or(0) > 0)
                {
                    take_card(c, &mut deck, &mut in_deck, available_cards, &mut light_sum, &mut draw_sum, &mut cost_sum, &mut econ_count);
                    if c.cost >= 3 { high_cost_count += 1; }
                    if c.cost >= 4 { four_cost_count += 1; }
                    if c.effective_mechanics().draw_cards > 0.0 { draw_cards_in_deck += 1; }
                    if is_charge_generator_card(c) { charge_gens_in_deck += 1; charge_gen_cards += 1; }
                    if is_charge_spender_card(c) { charge_spenders_in_deck += 1; }
                }
            }
        }
    } else if target.stage_id == Some(210006) && kp.is_some_and(|k| k.id.id == 250023) {
        let nikolai_heart_seed: [(i32, usize); 7] = [
            (608004, 1), // Disposal (shreds Heart block dice / nukes staggered Heart)
            (608014, 2), // Graze the Grass
            (611007, 2), // The Will of the City
            (506006, 1), // Leap
            (608015, 1), // Concentration
            (603007, 1), // Energy Conversion
            (611006, 1), // Blind Faith
        ];
        for (cid, want) in nikolai_heart_seed {
            if let Some(&(c, _)) = eligible.iter().find(|(c, _)| c.id.id == cid) {
                let max_c = want.min(c.rarity.max_deck_copies());
                while deck.len() < 9
                    && in_deck.get(&c.id).copied().unwrap_or(0) < max_c
                    && (theorycraft_all || available_cards.get(&c.id).copied().unwrap_or(0) > 0)
                {
                    take_card(c, &mut deck, &mut in_deck, available_cards, &mut light_sum, &mut draw_sum, &mut cost_sum, &mut econ_count);
                    if c.cost >= 3 { high_cost_count += 1; }
                    if c.cost >= 4 { four_cost_count += 1; }
                    if c.effective_mechanics().draw_cards > 0.0 { draw_cards_in_deck += 1; }
                    if is_charge_generator_card(c) { charge_gens_in_deck += 1; charge_gen_cards += 1; }
                    if is_charge_spender_card(c) { charge_spenders_in_deck += 1; }
                }
            }
        }
    }

    // Pass 1a: Seed Light-restore cards first so high-scoring Draw/beatdown pages can never starve Light regen
    let is_long_realization_draw =
        matches!(target.stage_id, Some(208004 | 209004)) && !is_hokma_pt_guard;
    let want_light_cards = if is_chesed_final {
        2usize
    } else if speed_dice >= 3 || (speed_dice >= 2 && target.long_fight) {
        3usize
    } else if speed_dice >= 2 || target.long_fight {
        2usize
    } else {
        1usize
    };
    let max_light_cards = if speed_dice >= 3 {
        4usize
    } else if speed_dice >= 2 && target.long_fight {
        3usize
    } else {
        2usize
    };
    let max_light_seed_slots = if is_long_realization_draw
        || (target.long_fight && speed_dice >= 2 && !use_singleton)
    {
        3usize
    } else {
        5usize
    };
    let want_light_sum = if speed_dice >= 3 {
        3.5f32
    } else if speed_dice >= 2 && target.long_fight {
        3.0f32
    } else if speed_dice >= 2 || target.long_fight {
        2.0f32
    } else {
        1.0f32
    };
    let mut light_cards = 0usize;

    for tier in 0u8..=5 {
        let tier_light_cap = if tier == 0 {
            max_light_cards.min(2)
        } else {
            max_light_cards
        };
        if light_cards >= tier_light_cap
            || (light_cards >= want_light_cards && light_sum >= want_light_sum)
            || deck.len() >= max_light_seed_slots
        {
            break;
        }
        if tier == 4 && (light_cards >= want_light_cards || light_sum >= 1.5) {
            continue;
        }
        if tier == 5 && (light_cards > 0 || light_sum >= 1.5) {
            continue;
        }
        for (c, _) in &eligible {
            if light_cards >= tier_light_cap
                || (light_cards >= want_light_cards && light_sum >= want_light_sum)
                || deck.len() >= max_light_seed_slots
            {
                break;
            }
            if is_all_light_cost_card(c) {
                continue;
            }
            let m = c.effective_mechanics();
            let gives_light = m.light_gain > 0.0 || is_unlock_engine(c);
            if !gives_light
                || is_regular_discard_card(c)
                || (is_charge_spender_card(c)
                    && charge_spender_blocked(charge_gens_in_deck, charge_spenders_in_deck))
                || (is_smoke_spender_card(c) && smoke_gens_in_deck < 2)
            {
                continue;
            }
            let eff_light = if is_unlock_engine(c) { m.light_gain.max(1.0) } else { m.light_gain };
            let conditional_light = is_charge_spender_card(c) || is_smoke_spender_card(c);
            let tier_match = match tier {
                // Guarantee unconditional 0-cost Light restore first to prevent L=1 bricked hands.
                // On 207005 Logging refills everyone to full Light each round, so skip 0-cost non-draw Light cards.
                0 => {
                    c.cost == 0
                        && eff_light > 0.0
                        && !conditional_light
                        && (!is_chesed_final || m.draw_cards > 0.0)
                }
                1 => c.cost <= 1 && eff_light > c.cost as f32 && !conditional_light,
                2 => c.cost <= 2 && eff_light > c.cost as f32,
                3 => c.cost <= 2 && eff_light >= c.cost as f32,
                4 => c.cost <= 2,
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
            while light_cards < tier_light_cap
                && !(light_cards >= want_light_cards && light_sum >= want_light_sum)
                && deck.len() < max_light_seed_slots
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
                    Some(max_cost_sum),
                )
            {
                light_cards += 1;
                if m.draw_cards > 0.0 || is_unlock_engine(c) {
                    draw_cards_in_deck += 1;
                }
                if is_charge_generator_card(c) {
                    charge_gens_in_deck += 1;
                    charge_gen_cards += 1;
                }
                if is_charge_spender_card(c) {
                    charge_spenders_in_deck += 1;
                }
                if is_smoke_generator_card(c) {
                    smoke_gens_in_deck += 1;
                }
                if is_charge_spender_card(c)
                    && charge_spender_blocked(charge_gens_in_deck, charge_spenders_in_deck)
                {
                    break;
                }
            }
        }
    }

    // Pass 1b: Seed Page-Draw setup pages second (prefer multi-draw/dual Light+Draw engines first; dual Light+Draw from 1a already counts)
    let want_draw_cards = if is_chesed_final || is_long_realization_draw {
        4usize
    } else if speed_dice >= 3 {
        3usize
    } else if max_chapter >= 5 && speed_dice >= 2 {
        2usize
    } else {
        1usize
    };
    let want_draw_sum = if is_chesed_final || is_long_realization_draw {
        5.0f32
    } else if speed_dice >= 3 {
        3.0f32
    } else if max_chapter >= 5 && speed_dice >= 2 {
        2.5f32
    } else if speed_dice >= 2 || target.long_fight {
        2.0f32
    } else {
        1.0f32
    };
    let max_seed_total = if is_chesed_final || is_long_realization_draw {
        6usize
    } else if speed_dice <= 1 && max_chapter <= 2 {
        2usize
    } else if speed_dice >= 3 || (speed_dice >= 2 && target.long_fight && max_chapter >= 5) {
        5usize
    } else if speed_dice >= 2 {
        4usize
    } else {
        3usize
    }
    .max(
        (light_cards + want_draw_cards).min(
            if is_chesed_final || is_long_realization_draw {
                6
            } else if speed_dice >= 3 || (speed_dice >= 2 && target.long_fight && max_chapter >= 5) {
                5
            } else {
                4
            },
        ),
    )
    .min(
        if is_chesed_final || is_long_realization_draw {
            6
        } else if speed_dice >= 3 || (speed_dice >= 2 && target.long_fight && max_chapter >= 5) {
            5
        } else {
            4
        },
    );

    for draw_pass in 0u8..=2 {
        // 0: strong draw (draw>=2 or dual Light+Draw, cost<=2), 1: remaining cost<=2 draw, 2: cost>=3 draw
        let allow_high_draw = draw_pass == 2;
        if (draw_cards_in_deck >= want_draw_cards && draw_sum >= want_draw_sum)
            || deck.len() >= max_seed_total
        {
            break;
        }
        if allow_high_draw && draw_cards_in_deck >= want_draw_cards {
            break;
        }
        for (c, _) in &eligible {
            if (draw_cards_in_deck >= want_draw_cards && draw_sum >= want_draw_sum)
                || deck.len() >= max_seed_total
            {
                break;
            }
            if is_all_light_blocked(c) {
                continue;
            }
            if (!allow_high_draw && c.cost >= 3) || (allow_high_draw && c.cost < 3) {
                continue;
            }
            let m = c.effective_mechanics();
            let gives_draw = m.draw_cards > 0.0 || is_unlock_engine(c);
            if draw_pass == 0 && !(m.draw_cards >= 2.0 || (gives_draw && (m.light_gain > 0.0 || is_unlock_engine(c)))) {
                continue;
            }
            if !gives_draw
                || is_regular_discard_card(c)
                || (is_charge_spender_card(c)
                    && charge_spender_blocked(charge_gens_in_deck, charge_spenders_in_deck))
                || (is_smoke_spender_card(c) && smoke_gens_in_deck < 2)
            {
                continue;
            }
            let max_c = if use_singleton || c.cost >= 3 {
                1
            } else {
                c.rarity.max_deck_copies().min(2)
            };
            while (draw_cards_in_deck < want_draw_cards || draw_sum < want_draw_sum)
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
                    Some(max_cost_sum),
                )
            {
                draw_cards_in_deck += 1;
                if is_charge_generator_card(c) {
                    charge_gens_in_deck += 1;
                    charge_gen_cards += 1;
                }
                if is_charge_spender_card(c) {
                    charge_spenders_in_deck += 1;
                }
                if is_smoke_generator_card(c) {
                    smoke_gens_in_deck += 1;
                }
                if is_charge_spender_card(c)
                    && charge_spender_blocked(charge_gens_in_deck, charge_spenders_in_deck)
                {
                    break;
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
            if is_all_light_blocked(c)
                || !answers_mass(c)
                || (is_charge_spender_card(c)
                    && charge_spender_blocked(charge_gens_in_deck, charge_spenders_in_deck))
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
                if c.effective_mechanics().draw_cards > 0.0 || is_unlock_engine(c) {
                    draw_cards_in_deck += 1;
                }
                if is_charge_generator_card(c) {
                    charge_gens_in_deck += 1;
                    charge_gen_cards += 1;
                }
                if is_charge_spender_card(c) {
                    charge_spenders_in_deck += 1;
                }
                if is_smoke_generator_card(c) {
                    smoke_gens_in_deck += 1;
                }
                if is_charge_spender_card(c)
                    && charge_spender_blocked(charge_gens_in_deck, charge_spenders_in_deck)
                {
                    break;
                }
            }
        }
    }

    // Pass 1d: Seed Charge / Smoke generators if spenders sit in top eligible picks and generators are short
    let want_charge_gens = if is_charge_kp { 3usize } else { 2usize };
    if allow_charge_spenders
        && charge_gens_in_deck < want_charge_gens
        && (is_charge_kp || eligible.iter().take(15).any(|(c, _)| is_charge_spender_card(c)))
    {
        for (c, _) in &eligible {
            if deck.len() >= 9 || charge_gens_in_deck >= want_charge_gens {
                break;
            }
            if is_all_light_blocked(c) || !is_charge_generator_card(c) {
                continue;
            }
            let max_c = if use_singleton { 1 } else { c.rarity.max_deck_copies() };
            while deck.len() < 9
                && charge_gens_in_deck < want_charge_gens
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
                charge_gen_cards += 1;
                if c.effective_mechanics().draw_cards > 0.0 || is_unlock_engine(c) {
                    draw_cards_in_deck += 1;
                }
                if is_smoke_generator_card(c) {
                    smoke_gens_in_deck += 1;
                }
            }
        }
    }

    // Pass 1e: Second-chance Draw (now that Charge gens are seeded, e.g. Leap) + Charge spender seed
    if draw_cards_in_deck < want_draw_cards && deck.len() < 7 {
        for (c, _) in &eligible {
            if draw_cards_in_deck >= want_draw_cards || deck.len() >= 7 {
                break;
            }
            if is_all_light_blocked(c) || is_regular_discard_card(c) {
                continue;
            }
            let m = c.effective_mechanics();
            if !(m.draw_cards > 0.0 || is_unlock_engine(c)) {
                continue;
            }
            if (is_charge_spender_card(c)
                && charge_spender_blocked(charge_gens_in_deck, charge_spenders_in_deck))
                || (is_smoke_spender_card(c) && smoke_gens_in_deck < 2)
            {
                continue;
            }
            let max_c = if use_singleton || c.cost >= 3 {
                1
            } else {
                c.rarity.max_deck_copies().min(2)
            };
            while draw_cards_in_deck < want_draw_cards
                && deck.len() < 7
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
                draw_cards_in_deck += 1;
                if is_charge_generator_card(c) {
                    charge_gens_in_deck += 1;
                    charge_gen_cards += 1;
                }
                if is_charge_spender_card(c) {
                    charge_spenders_in_deck += 1;
                }
                if is_smoke_generator_card(c) {
                    smoke_gens_in_deck += 1;
                }
                if is_charge_spender_card(c)
                    && charge_spender_blocked(charge_gens_in_deck, charge_spenders_in_deck)
                {
                    break;
                }
            }
        }
    }
    if is_charge_kp && allow_charge_spenders && charge_gens_in_deck >= 2 && charge_spenders_in_deck == 0 {
        for (c, _) in &eligible {
            if deck.len() >= 9 || charge_spenders_in_deck >= 2 {
                break;
            }
            if is_all_light_blocked(c)
                || !is_charge_spender_card(c)
                || charge_spender_blocked(charge_gens_in_deck, charge_spenders_in_deck)
            {
                continue;
            }
            let max_c = if use_singleton { 1 } else { c.rarity.max_deck_copies() };
            while deck.len() < 9
                && charge_spenders_in_deck < 2
                && !charge_spender_blocked(charge_gens_in_deck, charge_spenders_in_deck)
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
                charge_spenders_in_deck += 1;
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
            if is_all_light_blocked(c) || !is_smoke_generator_card(c) {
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
                    charge_gen_cards += 1;
                }
            }
        }
    }

    // Pass 2: Fill remaining slots up to 9 with strongest clash/damage pages, keeping econ, Charge gens, & Light curve balanced
    for (c, _) in &eligible {
        if deck.len() >= 9 {
            break;
        }
        if is_all_light_blocked(c) {
            continue;
        }
        if econ_count >= max_econ_cards && is_pure_econ_card(c) {
            continue;
        }
        let charge_gen_capped = is_charge_generator_card(c)
            && charge_gen_cards >= charge_gen_soft_cap
            && !(charge_spenders_in_deck > 0 && charge_gens_in_deck < 2 * charge_spenders_in_deck + 1);
        if charge_gen_capped {
            continue;
        }
        if (is_charge_spender_card(c)
            && charge_spender_blocked(charge_gens_in_deck, charge_spenders_in_deck))
            || (is_smoke_spender_card(c) && smoke_gens_in_deck < 2)
        {
            continue;
        }
        let max_c = if use_singleton || is_all_light_cost_card(c) {
            1
        } else {
            c.rarity.max_deck_copies()
        };
        while deck.len() < 9
            && !(econ_count >= max_econ_cards && is_pure_econ_card(c))
            && !(is_charge_generator_card(c)
                && charge_gen_cards >= charge_gen_soft_cap
                && !(charge_spenders_in_deck > 0
                    && charge_gens_in_deck < 2 * charge_spenders_in_deck + 1))
            && !(is_charge_spender_card(c)
                && charge_spender_blocked(charge_gens_in_deck, charge_spenders_in_deck))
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
                charge_gen_cards += 1;
            }
            if is_charge_spender_card(c) {
                charge_spenders_in_deck += 1;
            }
            if is_smoke_generator_card(c) {
                smoke_gens_in_deck += 1;
            }
        }
    }

    // Pass 3: Fallback fill if cost guard / econ cap skipped cards and deck < 9; prefer <= 2 cost & non-all-light first
    for allow_all_light in [false, true] {
        for allow_spenders in [false, true] {
            for allow_high in [false, true] {
                if deck.len() >= 9 {
                    break;
                }
                for (c, _) in &eligible {
                    if deck.len() >= 9 {
                        break;
                    }
                    if !allow_all_light && is_all_light_blocked(c) {
                        continue;
                    }
                    if !allow_high && c.cost >= 3 {
                        continue;
                    }
                    if !allow_spenders
                        && ((is_charge_spender_card(c)
                            && charge_spender_blocked(charge_gens_in_deck, charge_spenders_in_deck))
                            || (is_smoke_spender_card(c) && smoke_gens_in_deck < 2))
                    {
                        continue;
                    }
                    let max_c = if use_singleton || is_all_light_cost_card(c) {
                        1
                    } else {
                        c.rarity.max_deck_copies()
                    };
                    while deck.len() < 9
                        && in_deck.get(&c.id).copied().unwrap_or(0) < max_c
                        && available_cards.get(&c.id).copied().unwrap_or(0) > 0
                    {
                        if !allow_spenders
                            && is_charge_spender_card(c)
                            && charge_spender_blocked(charge_gens_in_deck, charge_spenders_in_deck)
                        {
                            break;
                        }
                        take_card(c, &mut deck, &mut in_deck, available_cards, &mut light_sum, &mut draw_sum, &mut cost_sum, &mut econ_count);
                        if is_charge_generator_card(c) {
                            charge_gens_in_deck += 1;
                        }
                        if is_charge_spender_card(c) {
                            charge_spenders_in_deck += 1;
                        }
                        if is_smoke_generator_card(c) {
                            smoke_gens_in_deck += 1;
                        }
                    }
                }
            }
        }
    }

    // Final repair pass: enforce Charge generator:spender ratio and Thumb/Ammo minimum quota.
    let score_by_id: HashMap<LorId, f32> = eligible.iter().map(|(c, s)| (c.id.clone(), *s)).collect();
    while charge_spenders_in_deck > 0 && charge_gens_in_deck < 2 * charge_spenders_in_deck {
        let Some((rm_idx, _)) = deck
            .iter()
            .enumerate()
            .filter(|(_, cid)| db.combat_pages.get(*cid).is_some_and(is_charge_spender_card))
            .min_by(|(_, a), (_, b)| {
                let sa = score_by_id.get(*a).copied().unwrap_or(0.0);
                let sb = score_by_id.get(*b).copied().unwrap_or(0.0);
                sa.total_cmp(&sb)
            })
        else {
            break;
        };
        let Some(repl) = eligible.iter().find(|(c, _)| {
            !is_all_light_blocked(c)
                && !is_charge_spender_card(c)
                && (allow_smoke_spenders || !is_smoke_spender_card(c))
                && (has_puffy || !is_smoke_generator_card(c))
                && in_deck.get(&c.id).copied().unwrap_or(0)
                    < (if use_singleton { 1 } else { c.rarity.max_deck_copies() })
                && available_cards.get(&c.id).copied().unwrap_or(0) > 0
        }) else {
            break;
        };
        let removed_id = deck.swap_remove(rm_idx);
        if let Some(cnt) = in_deck.get_mut(&removed_id) {
            *cnt = cnt.saturating_sub(1);
        }
        *available_cards.entry(removed_id).or_insert(0) += 1;
        charge_spenders_in_deck = charge_spenders_in_deck.saturating_sub(1);
        take_card(
            repl.0,
            &mut deck,
            &mut in_deck,
            available_cards,
            &mut light_sum,
            &mut draw_sum,
            &mut cost_sum,
            &mut econ_count,
        );
        if is_charge_generator_card(repl.0) {
            charge_gens_in_deck += 1;
        }
    }

    if thumb_kp && avail_thumb_ammo >= 3 {
        let mut have_ammo = deck
            .iter()
            .filter(|cid| {
                db.combat_pages
                    .get(*cid)
                    .is_some_and(|c| is_thumb_ammo_card(c) || c.range == CardRange::Far)
            })
            .count();
        while have_ammo < 3 {
            let Some((rm_idx, _)) = deck
                .iter()
                .enumerate()
                .filter(|(_, cid)| {
                    db.combat_pages.get(*cid).is_some_and(|c| {
                        !is_thumb_ammo_card(c)
                            && c.range != CardRange::Far
                            && !is_pure_econ_card(c)
                            && !(charge_spenders_in_deck > 0 && is_charge_generator_card(c))
                    })
                })
                .min_by(|(_, a), (_, b)| {
                    let sa = score_by_id.get(*a).copied().unwrap_or(0.0);
                    let sb = score_by_id.get(*b).copied().unwrap_or(0.0);
                    sa.total_cmp(&sb)
                })
            else {
                break;
            };
            let Some(repl) = eligible.iter().find(|(c, _)| {
                (is_thumb_ammo_card(c) || c.range == CardRange::Far)
                    && !(is_charge_spender_card(c)
                        && charge_spender_blocked(charge_gens_in_deck, charge_spenders_in_deck))
                    && in_deck.get(&c.id).copied().unwrap_or(0)
                        < (if use_singleton { 1 } else { c.rarity.max_deck_copies() })
                    && available_cards.get(&c.id).copied().unwrap_or(0) > 0
            }) else {
                break;
            };
            let removed_id = deck.swap_remove(rm_idx);
            if let Some(cnt) = in_deck.get_mut(&removed_id) {
                *cnt = cnt.saturating_sub(1);
            }
            *available_cards.entry(removed_id).or_insert(0) += 1;
            take_card(
                repl.0,
                &mut deck,
                &mut in_deck,
                available_cards,
                &mut light_sum,
                &mut draw_sum,
                &mut cost_sum,
                &mut econ_count,
            );
            if is_charge_generator_card(repl.0) {
                charge_gens_in_deck += 1;
            }
            if is_charge_spender_card(repl.0) {
                charge_spenders_in_deck += 1;
            }
            have_ammo += 1;
        }
    }

    deck
}

fn is_pure_econ_card(card: &CombatPage) -> bool {
    let m = card.effective_mechanics();
    let has_econ = m.light_gain > 0.0 || m.draw_cards > 0.0;
    if !has_econ && !is_charge_generator_card(card) {
        return false;
    }
    let max_die = card.dice.iter().map(|d| d.avg()).fold(0.0f32, f32::max);
    let sum_dice: f32 = card.dice.iter().map(|d| d.avg()).sum();
    let avg_die = {
        let mut s = 0.0f32;
        let mut n = 0usize;
        for d in &card.dice {
            if d.detail != BehaviourDetail::None {
                s += d.avg();
                n += 1;
            }
        }
        if n == 0 { 0.0 } else { s / n as f32 }
    };
    card.cost <= 1 && ((has_econ && max_die < 5.5 && sum_dice < 9.0) || avg_die < 5.0)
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
    let eff_cost = if is_all_light_cost_card(c) { 4 } else { c.cost };
    if eff_cost >= 4 && *four_cost_count >= max_four_cost {
        return false;
    }
    if eff_cost >= 3 && *high_cost_count >= effective_max_high {
        return false;
    }
    if let Some(max_sum) = max_cost_sum_opt
        && eff_cost >= 2
        && (*cost_sum + eff_cost) > max_sum
    {
        return false;
    }
    if eff_cost >= 3 {
        *high_cost_count += 1;
        if eff_cost >= 4 {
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

pub(crate) fn evaluate_squad_score(
    db: &GameDatabase,
    squad: &FloorSquad,
    snap: &SaveSnapshot,
    target_stage: Option<&StageDef>,
    mode: Playstyle,
) -> f32 {
    let target = build_target_profile(db, target_stage);
    let (floor_bias, _) = sephirah_synergy_bias(db, snap, squad.sephirah);
    let discard_cards = count_discard_cards(db, &snap.total_owned_cards);
    let target_dmg_mults = [target.slash_mult, target.pierce_mult, target.blunt_mult];
    let mut total = 0.0f32;
    for lib in squad.librarians.iter().filter(|l| !l.is_reserve) {
        let kp_opt = db.key_pages.get(&lib.key_page_id);
        if let Some(kp) = kp_opt {
            total += score_key_page(db, kp, &target, &floor_bias, mode, discard_cards);
            let kp_ranged = kp.allows_ranged();
            let kp_melee = kp.allows_melee();
            let kp_discard = key_page_is_discard_dependent(db, kp) && discard_cards >= 2;
            for pid in &lib.attributed_passive_ids {
                if let Some(pd) = db.passives.get(pid) {
                    total += score_passive(
                        pd,
                        &floor_bias,
                        target_dmg_mults,
                        mode,
                        target.total_enemies,
                        target.long_fight,
                        kp_ranged,
                        kp_melee,
                        kp_discard,
                    );
                }
            }
        }
        let passive_defs: Vec<&PassiveDef> = kp_opt
            .into_iter()
            .flat_map(|k| k.passives.iter().map(|p| &p.id))
            .chain(lib.attributed_passive_ids.iter())
            .filter_map(|id| db.passives.get(id))
            .collect();
        for cid in &lib.deck {
            if let Some(card) = db.combat_pages.get(cid) {
                total += score_combat_page(card, &target, &floor_bias, mode, &passive_defs, kp_opt);
            }
        }
    }
    total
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
                    format!("Stronger stats ({} HP / {} BP) & resistances", nk.hp, nk.bp)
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
            let s1 = score_passive(p, &bias, [1.0; 3], Playstyle::SmartAuto, 1, true, false, true, false);
            let s2 = score_passive(p, &bias, [1.0; 3], Playstyle::SmartAuto, 2, true, false, true, false);
            let s3 = score_passive(p, &bias, [1.0; 3], Playstyle::SmartAuto, 3, true, false, true, false);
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
            score_passive(&ranged_passive, &bias, [1.0; 3], Playstyle::SmartAuto, 3, false, false, true, false),
            0.0,
            "Ranged passive must score 0.0 on melee-only Key Page"
        );
        assert!(
            score_passive(&ranged_passive, &bias, [1.0; 3], Playstyle::SmartAuto, 3, false, true, false, false) > 5.0,
            "Ranged passive must retain > 5.0 on ranged Key Page"
        );
        assert!(
            score_passive(&restfulness, &bias, [1.0; 3], Playstyle::SmartAuto, 3, true, false, true, false) < 1.5,
            "Restfulness must fall below the 1.5 attribution threshold in SmartAuto"
        );
        assert_eq!(
            score_passive(&best_choice, &bias, [1.0; 3], Playstyle::SmartAuto, 3, false, false, true, false),
            0.0,
            "Discard passive must score 0.0 without Discard synergy"
        );
        assert!(
            score_passive(&best_choice, &bias, [1.0; 3], Playstyle::SmartAuto, 3, false, false, true, true) > 3.0,
            "Discard passive must keep > 3.0 on Discard Key Page"
        );
        let bf_long = score_passive(&blind_fire, &bias, [1.0; 3], Playstyle::SmartAuto, 4, true, false, true, false);
        let perm_long = score_passive(&perm_power, &bias, [1.0; 3], Playstyle::SmartAuto, 4, true, false, true, false);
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
        assert_eq!(score_passive(&best_choice, &bias, [1.0; 3], Playstyle::SmartAuto, 3, false, true, true, false), 0.0);
        assert_eq!(score_passive(&ammo_supply, &bias, [1.0; 3], Playstyle::SmartAuto, 3, false, false, true, false), 0.0);
        assert!(score_passive(&ammo_supply, &bias, [1.0; 3], Playstyle::SmartAuto, 3, false, true, true, false) > 3.0);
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

        let mut avail_with_gens = HashMap::from([
            (rip_space.id.clone(), 2),
            (smoke_smash.id.clone(), 2),
            (energy_cycle.id.clone(), 3),
            (exhale_smoke.id.clone(), 3),
            (filler_a.id.clone(), 3),
            (filler_b.id.clone(), 3),
            (filler_c.id.clone(), 3),
            (filler_d.id.clone(), 3),
        ]);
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
        assert!(!deck_with_gens.contains(&smoke_smash.id), "Non-Smoke Key Page must not take Smoke Smash without Puffy Brume");
        assert!(!deck_with_gens.contains(&exhale_smoke.id), "Non-Smoke Key Page must not inject Exhale Smoke without Puffy Brume");

        let kp_smoke = make_test_kp(250002, "Smiling Smoke", "Near", vec!["Smoke1"], vec![], vec![]);
        let mut avail_smoke = HashMap::from([
            (rip_space.id.clone(), 2),
            (smoke_smash.id.clone(), 2),
            (energy_cycle.id.clone(), 3),
            (exhale_smoke.id.clone(), 3),
            (filler_a.id.clone(), 3),
            (filler_b.id.clone(), 3),
            (filler_c.id.clone(), 3),
            (filler_d.id.clone(), 3),
        ]);
        let deck_smoke = build_optimal_deck(
            &db,
            Some(&kp_smoke),
            &[],
            &mut avail_smoke,
            &TargetProfile::default(),
            &FloorBias::default(),
            Playstyle::SmartAuto,
            6,
            false,
        );
        assert_eq!(deck_smoke.len(), 9);
        assert!(deck_smoke.contains(&smoke_smash.id), "Smoke-innate Key Page should draft Smoke Smash when generators exist");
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
            blue_primary_active: false,
            locked_ensemble_floors: Vec::new(),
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

    #[test]
    fn ch6_ch7_passive_budget_ignores_rarity_cap_and_overcharge_is_avoided() {
        let mut db = GameDatabase::default();
        let mut stale_common = make_test_kp(240002, "Stale Common Page", "Near", vec![], vec![], vec![]);
        stale_common.passive_cost = 6; // Simulate legacy XML/cached rarity cap

        let mut donor_books = Vec::new();
        for i in 0..4 {
            let p_id = 300_000 + i;
            let p_def = make_test_passive(
                p_id,
                "All Power",
                "Gain +1 Power to all dice.",
                3,
                CilMechanics {
                    power_bonus: 1.0,
                    ..CilMechanics::default()
                },
            );
            db.passives.insert(p_def.id.clone(), p_def);
            let d_kp_id = 310_000 + i;
            let mut d_kp = make_test_kp(d_kp_id, "Donor", "Near", vec![], vec![p_id], vec![]);
            d_kp.rarity = ruina_core::Rarity::Common;
            db.key_pages.insert(d_kp.id.clone(), d_kp);
            donor_books.push(OwnedBookInstance {
                book_id: LorId::vanilla(d_kp_id),
                instance_id: 100 + i,
                locked: false,
                equipped_to_book_instance_id: -1,
                donor_book_instance_ids: vec![],
                deck: vec![],
                passives: vec![],
                is_black_silence: false,
            });
        }
        let target_inst = OwnedBookInstance {
            book_id: stale_common.id.clone(),
            instance_id: 1,
            locked: false,
            equipped_to_book_instance_id: -1,
            donor_book_instance_ids: vec![],
            deck: vec![],
            passives: vec![],
            is_black_silence: false,
        };
        db.key_pages.insert(stale_common.id.clone(), stale_common.clone());

        let bias = FloorBias::default();
        let mut locked6 = HashSet::from([1]);
        let mut all_books = vec![target_inst];
        all_books.extend(donor_books);

        let (_, pass6, _) = pick_best_passives(
            &db,
            &stale_common,
            6,
            &all_books,
            &mut locked6,
            &bias,
            [1.0; 3],
            Playstyle::SmartAuto,
            3,
            false,
            false,
            false,
            None,
        );
        let cost6: i32 = pass6.iter().filter_map(|id| db.passives.get(id)).map(|p| p.cost).sum();
        assert_eq!(cost6, 9, "Ch.6 10pt budget should allow 3x3=9pt even on passive_cost=6 page (got {cost6})");

        let mut locked7 = HashSet::from([1]);
        let (donors7, pass7, sources7) = pick_best_passives(
            &db,
            &stale_common,
            7,
            &all_books,
            &mut locked7,
            &bias,
            [1.0; 3],
            Playstyle::SmartAuto,
            3,
            false,
            false,
            false,
            None,
        );
        let cost7: i32 = pass7.iter().filter_map(|id| db.passives.get(id)).map(|p| p.cost).sum();
        assert_eq!(cost7, 12, "Ch.7 12pt budget should allow 4x3=12pt on passive_cost=6 page (got {cost7})");

        let strike_a = make_test_card(1010, "Strike A", 1, CardRange::Near, "", "", CilMechanics::default(), vec![]);
        let strike_b = make_test_card(1011, "Strike B", 1, CardRange::Near, "", "", CilMechanics { light_gain: 1.0, ..CilMechanics::default() }, vec![]);
        let strike_c = make_test_card(1012, "Strike C", 1, CardRange::Near, "", "", CilMechanics { draw_cards: 1.0, ..CilMechanics::default() }, vec![]);
        let mut owned_for_legality = HashMap::new();
        let mut sample_deck = Vec::with_capacity(9);
        for c in [&strike_a, &strike_b, &strike_c] {
            db.combat_pages.insert(c.id.clone(), c.clone());
            owned_for_legality.insert(c.id.clone(), 3);
            for _ in 0..3 {
                sample_deck.push(c.id.clone());
            }
        }

        let build7 = LibrarianBuild {
            unit_index: 0,
            name: "Lib".into(),
            pinned: false,
            is_reserve: false,
            is_locked: false,
            key_page_id: stale_common.id.clone(),
            key_page_instance_id: 1,
            attributed_donor_instances: donors7,
            attributed_passive_ids: pass7,
            attributed_passive_sources: sources7,
            deck: sample_deck,
                extra_decks: Vec::new(),
        };
        let issues = ruina_core::validate_squad_inventory_for_chapter(
            &[build7],
            &db,
            &owned_for_legality,
            7,
        );
        assert!(issues.is_empty(), "Legality must accept 12pt Ch.7 attribution: {issues:?}");

        let overcharge = make_test_card(
            506004,
            "Overcharge",
            2,
            CardRange::Near,
            "warpOvercharge",
            "[On Use] Gain 10 Charge and become Immobilized next Scene",
            CilMechanics {
                charge_gain: 10.0,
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
        for c in [&overcharge, &energy_cycle] {
            db.combat_pages.insert(c.id.clone(), c.clone());
        }
        assert!(!is_charge_generator_card(&overcharge), "Overcharge must not count as a safe Charge generator");
        let mut avail = HashMap::from([
            (overcharge.id.clone(), 3),
            (energy_cycle.id.clone(), 3),
            (strike_a.id.clone(), 3),
            (strike_b.id.clone(), 3),
            (strike_c.id.clone(), 3),
        ]);
        let deck = build_optimal_deck(
            &db,
            Some(&stale_common),
            &[],
            &mut avail,
            &TargetProfile::default(),
            &bias,
            Playstyle::SmartAuto,
            6,
            false,
        );
        assert_eq!(deck.len(), 9);
        assert!(!deck.contains(&overcharge.id), "Overcharge self-immobilize must be avoided in SmartAuto when alternatives exist");
    }

    #[test]
    fn ch6_two_wave_sustain_light_curve_and_resist_handling() {
        use ruina_core::{DiceBehaviour, StageWaveDef};
        use ruina_save::{FloorSaveState, LibrarianSaveState, SaveSnapshot};

        let mut db = GameDatabase::default();
        let hauler = make_test_passive(
            240016,
            "Health Hauler",
            "Recover 2 HP on a successful attack",
            4,
            CilMechanics {
                hp_heal: 2.0,
                ..CilMechanics::default()
            },
        );
        let speed_p = make_test_passive(10002, "Speed", "Speed Dice +1", 4, CilMechanics { extra_speed_die: true, ..CilMechanics::default() });
        let blunt_p = make_test_passive(
            400001,
            "Puppet Skeleton",
            "Blunt Dice Power +1",
            3,
            CilMechanics {
                blunt_power: 1.0,
                ..CilMechanics::default()
            },
        );
        let filler_p = make_test_passive(
            100010,
            "Skim",
            "Gain 1 Haste on Scene Start",
            2,
            CilMechanics {
                haste_gain: 1.0,
                ..CilMechanics::default()
            },
        );
        for p in [&hauler, &speed_p, &blunt_p, &filler_p] {
            db.passives.insert(p.id.clone(), p.clone());
        }

        // 1. Two-wave Ch.6 stage sets long_fight = true and attributes Health Hauler
        let mut enemy_kp = make_test_kp(150010, "Cane Fixer", "Near", vec![], vec![], vec![]);
        enemy_kp.hp = 120;
        enemy_kp.resists.blunt_hp = ResistLevel::Endure;
        db.enemy_key_pages.insert(enemy_kp.id.clone(), enemy_kp.clone());
        db.enemy_units.insert(
            LorId::vanilla(150010),
            ruina_core::EnemyUnitDef {
                id: LorId::vanilla(150010),
                name: "Cane Fixer".into(),
                book_id: enemy_kp.id.clone(),
                deck_id: LorId::vanilla(150010),
                drop_table: vec![],
            },
        );
        let two_wave_ch6 = StageDef {
            id: LorId::vanilla(50001),
            name: "Liu Sec. 2".into(),
            chapter: 6,
            floor_num: 1,
            is_creature: false,
            is_normal_invitation: false,
            map_info: String::new(),
            invitation_books: vec![],
            invitation_value: None,
            waves: vec![
                StageWaveDef {
                    units: vec![LorId::vanilla(150010), LorId::vanilla(150010)],
                    available_number: 0,
                },
                StageWaveDef {
                    units: vec![LorId::vanilla(150010), LorId::vanilla(150010)],
                    available_number: 0,
                },
            ],
            reward_books: vec![],
            floor_only: vec![],
            except_floor: vec![],
            condition_stages: vec![],
        };
        let prof_ch6 = build_target_profile(&db, Some(&two_wave_ch6));
        assert!(prof_ch6.long_fight, "2-wave Ch.6 reception must trigger long_fight sustain");

        let mut snap = SaveSnapshot {
            version: String::new(),
            chapter: 6,
            opened_sephirah: vec![Sephirah::Yesod, Sephirah::Netzach],
            cleared_stages: HashMap::new(),
            unlocked_stages: Vec::new(),
            unequipped_cards: HashMap::new(),
            total_owned_cards: HashMap::new(),
            owned_books: Vec::new(),
            unburned_drop_books: HashMap::new(),
            drop_boxes: HashMap::new(),
            floors: HashMap::new(),
            story_seen: Vec::new(),
            blue_primary_active: false,
            locked_ensemble_floors: Vec::new(),
        };
        let (yesod_bias, _) = sephirah_synergy_bias(&db, &snap, Sephirah::Yesod);
        assert!(
            score_passive(&hauler, &yesod_bias, [1.0; 3], Playstyle::SmartAuto, 4, prof_ch6.long_fight, false, true, false)
                > score_passive(&filler_p, &yesod_bias, [1.0; 3], Playstyle::SmartAuto, 4, prof_ch6.long_fight, false, true, false),
            "Health Hauler must outscore filler on 2-wave Ch.6"
        );

        // 2. Resist handling: Yesod's Blunt bias must not mask Blunt Endure (0.67x)
        let one_wave_blunt_res = StageDef {
            waves: vec![StageWaveDef {
                units: vec![LorId::vanilla(150010)],
                available_number: 0,
            }],
            ..two_wave_ch6.clone()
        };
        let prof_res = build_target_profile(&db, Some(&one_wave_blunt_res));
        let mut blunt_card = make_test_card(9001, "Heavy Blunt", 2, CardRange::Near, "", "", CilMechanics::default(), vec![]);
        blunt_card.dice = vec![
            DiceBehaviour { btype: BehaviourType::Atk, detail: BehaviourDetail::Hit, min: 5, max: 9, script: String::new(), desc: String::new(), mechanics: CilMechanics::default() },
            DiceBehaviour { btype: BehaviourType::Atk, detail: BehaviourDetail::Hit, min: 5, max: 9, script: String::new(), desc: String::new(), mechanics: CilMechanics::default() },
        ];
        let mut pierce_card = make_test_card(9002, "Sharp Pierce", 2, CardRange::Near, "", "", CilMechanics::default(), vec![]);
        pierce_card.dice = blunt_card.dice.iter().map(|d| DiceBehaviour { detail: BehaviourDetail::Penetrate, ..d.clone() }).collect();
        let s_blunt = score_combat_page(&blunt_card, &prof_res, &yesod_bias, Playstyle::SmartAuto, &[], None);
        let s_pierce = score_combat_page(&pierce_card, &prof_res, &yesod_bias, Playstyle::SmartAuto, &[], None);
        assert!(s_pierce > s_blunt + 5.0, "Unresisted Pierce ({s_pierce}) must beat resisted Blunt ({s_blunt}) even on Yesod");

        // snap already initialized above with chapter=6 and Yesod/Netzach opened
        for seph in [Sephirah::Yesod, Sephirah::Netzach] {
            snap.floors.insert(
                seph,
                FloorSaveState {
                    sephirah: seph,
                    level: 4,
                    progress: 0,
                    mission_counts: HashMap::new(),
                    units: (0..4)
                        .map(|i| LibrarianSaveState {
                            unit_index: i,
                            name: format!("Lib{i}"),
                            name_id: -1,
                            book_instance_id: -1,
                            default_deck: vec![],
                        })
                        .collect(),
                },
            );
        }
        let best_floor = select_best_floor(&db, &snap, Some(&one_wave_blunt_res));
        assert_eq!(best_floor.floor, Sephirah::Netzach, "Comparable Pierce floor must beat Blunt-resisted Yesod");

        // 3. Light economy: 2-speed-dice deck must seed >= 3 Light-restore cards and cap cost_sum <= 15
        let mut two_sd_kp = make_test_kp(250001, "Liu Fixer", "Near", vec![], vec![], vec![]);
        two_sd_kp.speed_dice = 2;
        let light_0 = make_test_card(9010, "Light 0", 0, CardRange::Near, "", "", CilMechanics { light_gain: 1.0, ..CilMechanics::default() }, vec![]);
        let light_1 = make_test_card(9011, "Light 1", 1, CardRange::Near, "", "", CilMechanics { light_gain: 2.0, ..CilMechanics::default() }, vec![]);
        let mut beat_3 = make_test_card(9012, "Cost 3 Beat", 3, CardRange::Near, "", "", CilMechanics::default(), vec![]);
        beat_3.dice = vec![
            DiceBehaviour { btype: BehaviourType::Atk, detail: BehaviourDetail::Penetrate, min: 7, max: 11, script: String::new(), desc: String::new(), mechanics: CilMechanics::default() },
            DiceBehaviour { btype: BehaviourType::Atk, detail: BehaviourDetail::Penetrate, min: 6, max: 10, script: String::new(), desc: String::new(), mechanics: CilMechanics::default() },
            DiceBehaviour { btype: BehaviourType::Atk, detail: BehaviourDetail::Penetrate, min: 6, max: 10, script: String::new(), desc: String::new(), mechanics: CilMechanics::default() },
        ];
        let mut clash_2 = make_test_card(9013, "Cost 2 Clash", 2, CardRange::Near, "", "", CilMechanics { draw_cards: 1.0, ..CilMechanics::default() }, vec![]);
        clash_2.dice = vec![
            DiceBehaviour { btype: BehaviourType::Atk, detail: BehaviourDetail::Penetrate, min: 5, max: 9, script: String::new(), desc: String::new(), mechanics: CilMechanics::default() },
            DiceBehaviour { btype: BehaviourType::Atk, detail: BehaviourDetail::Penetrate, min: 5, max: 8, script: String::new(), desc: String::new(), mechanics: CilMechanics::default() },
        ];
        for c in [&light_0, &light_1, &beat_3, &clash_2] {
            db.combat_pages.insert(c.id.clone(), c.clone());
        }
        let mut avail = HashMap::from([
            (light_0.id.clone(), 3),
            (light_1.id.clone(), 3),
            (beat_3.id.clone(), 3),
            (clash_2.id.clone(), 3),
        ]);
        let deck = build_optimal_deck(
            &db,
            Some(&two_sd_kp),
            &[],
            &mut avail,
            &prof_ch6,
            &yesod_bias,
            Playstyle::SmartAuto,
            6,
            false,
        );
        let light_cards = deck
            .iter()
            .filter(|id| db.combat_pages.get(id).is_some_and(|c| c.effective_mechanics().light_gain > 0.0))
            .count();
        let total_cost: i32 = deck.iter().filter_map(|id| db.combat_pages.get(id).map(|c| c.cost)).sum();
        assert!(light_cards >= 3, "2-speed-dice deck must include >= 3 Light-restore cards (got {light_cards})");
        assert!(total_cost <= 15, "2-speed-dice deck cost sum must be <= 15 (got {total_cost})");
    }

    #[test]
    fn restricted_unit_cap_floor_locks_and_singleton_enforcement() {
        use ruina_core::{validate_librarian_build, DiceBehaviour, LegalityIssue, StageWaveDef};
        use ruina_save::{FloorSaveState, LibrarianSaveState};

        let mut db = GameDatabase::default();
        let mut strong_kp = make_test_kp(250099, "Top Page", "Near", vec![], vec![], vec![]);
        strong_kp.hp = 110;
        strong_kp.bp = 60;
        strong_kp.speed_dice = 2;
        db.key_pages.insert(strong_kp.id.clone(), strong_kp.clone());

        for i in 1..=9 {
            let mut c = make_test_card(
                9500 + i,
                &format!("SingCard {i}"),
                1,
                CardRange::Near,
                "",
                "",
                CilMechanics {
                    singleton_check: i <= 2,
                    light_gain: if i == 3 { 1.0 } else { 0.0 },
                    draw_cards: if i == 4 { 1.0 } else { 0.0 },
                    ..CilMechanics::default()
                },
                vec![],
            );
            c.dice = vec![
                DiceBehaviour {
                    btype: BehaviourType::Atk,
                    detail: BehaviourDetail::Slash,
                    min: 5,
                    max: 9,
                    script: String::new(),
                    desc: String::new(),
                    mechanics: CilMechanics::default(),
                },
                DiceBehaviour {
                    btype: BehaviourType::Atk,
                    detail: BehaviourDetail::Slash,
                    min: 4,
                    max: 8,
                    script: String::new(),
                    desc: String::new(),
                    mechanics: CilMechanics::default(),
                },
            ];
            db.combat_pages.insert(c.id.clone(), c);
        }

        let mut snap = SaveSnapshot {
            version: String::new(),
            chapter: 7,
            opened_sephirah: vec![Sephirah::Keter, Sephirah::Malkuth, Sephirah::Yesod],
            cleared_stages: HashMap::new(),
            unlocked_stages: Vec::new(),
            unequipped_cards: HashMap::new(),
            total_owned_cards: (1..=9).map(|i| (LorId::vanilla(9500 + i), 3)).collect(),
            owned_books: vec![OwnedBookInstance {
                book_id: strong_kp.id.clone(),
                instance_id: 1,
                locked: false,
                equipped_to_book_instance_id: -1,
                donor_book_instance_ids: Vec::new(),
                deck: Vec::new(),
                passives: Vec::new(),
                is_black_silence: false,
            }],
            unburned_drop_books: HashMap::new(),
            drop_boxes: HashMap::new(),
            floors: HashMap::new(),
            story_seen: Vec::new(),
            blue_primary_active: false,
            locked_ensemble_floors: Vec::new(),
        };
        for seph in [Sephirah::Keter, Sephirah::Malkuth, Sephirah::Yesod] {
            snap.floors.insert(
                seph,
                FloorSaveState {
                    sephirah: seph,
                    level: 5,
                    progress: 0,
                    mission_counts: HashMap::new(),
                    units: (0..5)
                        .map(|i| LibrarianSaveState {
                            unit_index: i,
                            name: format!("U{i}"),
                            name_id: -1,
                            book_instance_id: -1,
                            default_deck: vec![],
                        })
                        .collect(),
                },
            );
        }

        // 1. Stage with AvailableUnit=1 and ExceptFloor=[Keter, Yesod]
        let solo_stage = StageDef {
            id: LorId::vanilla(60002),
            name: "Solo Test".into(),
            chapter: 7,
            floor_num: 1,
            is_creature: false,
            is_normal_invitation: false,
            map_info: String::new(),
            invitation_books: vec![],
            invitation_value: None,
            waves: vec![StageWaveDef {
                units: vec![],
                available_number: 1,
            }],
            reward_books: vec![],
            floor_only: vec![],
            except_floor: vec![Sephirah::Keter, Sephirah::Yesod],
            condition_stages: vec![],
        };
        let rec = select_best_floor(&db, &snap, Some(&solo_stage));
        assert_eq!(rec.floor, Sephirah::Malkuth, "ExceptFloor must exclude Keter & Yesod");

        let opt = optimize_floor_squad(
            &db,
            &snap,
            Sephirah::Malkuth,
            Playstyle::SmartAuto,
            Some(&solo_stage),
            &[],
            false,
        );
        assert_eq!(
            opt.optimal_squad.librarians.len(),
            5,
            "All 5 unlocked librarians should be built (1 active + 4 reserves)"
        );
        assert!(!opt.optimal_squad.librarians[0].is_reserve);
        assert!(opt.optimal_squad.librarians[1..].iter().all(|l| l.is_reserve));
        assert_eq!(
            opt.optimal_squad.librarians[0].key_page_instance_id, 1,
            "Active slot must claim top Key Page without reserve theft"
        );
        let issues = validate_librarian_build(
            &opt.optimal_squad.librarians[0],
            &db,
            Some(&strong_kp),
        );
        assert!(
            !issues
                .iter()
                .any(|i| matches!(i, LegalityIssue::BrokenSingleton { .. })),
            "Optimizer must never break Singleton legality: {:?}",
            issues
        );

        // 2. Ensemble stage 70003 locks to Hod even without XML FloorOnly
        let ens_hod = StageDef {
            id: LorId::vanilla(70003),
            name: "Ensemble Hod".into(),
            chapter: 7,
            floor_num: 1,
            is_creature: false,
            is_normal_invitation: false,
            map_info: String::new(),
            invitation_books: vec![],
            invitation_value: None,
            waves: vec![],
            reward_books: vec![],
            floor_only: vec![],
            except_floor: vec![],
            condition_stages: vec![],
        };
        assert_eq!(select_best_floor(&db, &snap, Some(&ens_hod)).floor, Sephirah::Hod);
    }

    #[test]
    fn reserve_slots_equipped_without_stealing_from_active() {
        use ruina_core::{DiceBehaviour, StageWaveDef};
        use ruina_save::{FloorSaveState, LibrarianSaveState};

        let mut db = GameDatabase::default();
        let mut strong_kp = make_test_kp(250050, "Nikolai", "Near", vec![], vec![], vec![]);
        strong_kp.hp = 105;
        strong_kp.bp = 58;
        strong_kp.speed_dice = 2;
        db.key_pages.insert(strong_kp.id.clone(), strong_kp.clone());

        let mut backup_kp = make_test_kp(240050, "Bench Page", "Near", vec![], vec![], vec![]);
        backup_kp.hp = 72;
        backup_kp.bp = 40;
        backup_kp.speed_dice = 1;
        db.key_pages.insert(backup_kp.id.clone(), backup_kp.clone());

        for i in 1..=9 {
            let mut c = make_test_card(
                9600 + i,
                &format!("Card {i}"),
                1,
                CardRange::Near,
                "",
                "",
                CilMechanics {
                    light_gain: if i <= 2 { 1.0 } else { 0.0 },
                    draw_cards: if i == 3 { 1.0 } else { 0.0 },
                    ..CilMechanics::default()
                },
                vec![],
            );
            c.dice = vec![DiceBehaviour {
                btype: BehaviourType::Atk,
                detail: BehaviourDetail::Slash,
                min: 5,
                max: 9,
                script: String::new(),
                desc: String::new(),
                mechanics: CilMechanics::default(),
            }];
            db.combat_pages.insert(c.id.clone(), c);
        }

        let mut owned_books = Vec::new();
        for inst in 1..=4 {
            owned_books.push(OwnedBookInstance {
                book_id: strong_kp.id.clone(),
                instance_id: inst,
                locked: false,
                equipped_to_book_instance_id: -1,
                donor_book_instance_ids: vec![],
                deck: vec![],
                passives: vec![],
                is_black_silence: false,
            });
        }
        owned_books.push(OwnedBookInstance {
            book_id: backup_kp.id.clone(),
            instance_id: 5,
            locked: false,
            equipped_to_book_instance_id: -1,
            donor_book_instance_ids: vec![],
            deck: vec![],
            passives: vec![],
            is_black_silence: false,
        });

        let snap = SaveSnapshot {
            version: String::new(),
            chapter: 6,
            opened_sephirah: vec![Sephirah::Malkuth],
            cleared_stages: HashMap::new(),
            unlocked_stages: Vec::new(),
            unequipped_cards: HashMap::new(),
            total_owned_cards: (1..=9).map(|i| (LorId::vanilla(9600 + i), 6)).collect(),
            owned_books,
            unburned_drop_books: HashMap::new(),
            drop_boxes: HashMap::new(),
            floors: HashMap::from([(
                Sephirah::Malkuth,
                FloorSaveState {
                    sephirah: Sephirah::Malkuth,
                    level: 6,
                    progress: 0,
                    mission_counts: HashMap::new(),
                    units: (0..5)
                        .map(|i| LibrarianSaveState {
                            unit_index: i,
                            name: format!("Lib{i}"),
                            name_id: -1,
                            book_instance_id: -1,
                            default_deck: vec![],
                        })
                        .collect(),
                },
            )]),
            story_seen: Vec::new(),
            blue_primary_active: false,
            locked_ensemble_floors: Vec::new(),
        };

        let cap4_stage = StageDef {
            id: LorId::vanilla(50004),
            name: "Thumb II Test".into(),
            chapter: 6,
            floor_num: 1,
            is_creature: false,
            is_normal_invitation: false,
            map_info: String::new(),
            invitation_books: vec![],
            invitation_value: None,
            waves: vec![StageWaveDef {
                units: vec![],
                available_number: 4,
            }],
            reward_books: vec![],
            floor_only: vec![],
            except_floor: vec![],
            condition_stages: vec![],
        };

        let res = optimize_floor_squad(&db, &snap, Sephirah::Malkuth, Playstyle::SmartAuto, Some(&cap4_stage), &[false; 5], false);
        assert_eq!(res.optimal_squad.librarians.len(), 5);
        for l in &res.optimal_squad.librarians[..4] {
            assert!(!l.is_reserve);
            assert_eq!(l.key_page_id, strong_kp.id, "Active slots must keep strongest Key Pages");
            assert_eq!(l.deck.len(), 9);
        }
        let res_slot = &res.optimal_squad.librarians[4];
        assert!(res_slot.is_reserve, "5th librarian on 4-unit stage must be marked reserve");
        assert_eq!(res_slot.key_page_id, backup_kp.id, "Reserve must equip remaining unallocated Key Page");
        assert_eq!(res_slot.deck.len(), 9, "Reserve must never be left naked");
    }

    #[test]
    fn backup_floors_and_ensemble_locks_never_double_allocate() {
        use ruina_core::{DiceBehaviour, StageWaveDef};
        use ruina_save::{FloorSaveState, LibrarianSaveState};

        let mut db = GameDatabase::default();
        let mut kp = make_test_kp(250060, "Star Fixer", "Near", vec![], vec![], vec![]);
        kp.hp = 100;
        kp.bp = 55;
        kp.speed_dice = 2;
        db.key_pages.insert(kp.id.clone(), kp.clone());

        for i in 1..=9 {
            let mut c = make_test_card(9700 + i, &format!("C{i}"), 1, CardRange::Near, "", "", CilMechanics::default(), vec![]);
            c.dice = vec![DiceBehaviour {
                btype: BehaviourType::Atk,
                detail: BehaviourDetail::Slash,
                min: 4,
                max: 8,
                script: String::new(),
                desc: String::new(),
                mechanics: CilMechanics::default(),
            }];
            db.combat_pages.insert(c.id.clone(), c);
        }

        let owned_books: Vec<_> = (1..=4)
            .map(|inst| OwnedBookInstance {
                book_id: kp.id.clone(),
                instance_id: inst,
                locked: false,
                equipped_to_book_instance_id: -1,
                donor_book_instance_ids: vec![],
                deck: vec![],
                passives: vec![],
                is_black_silence: false,
            })
            .collect();

        let make_floor = |seph: Sephirah, lv: i32, b0: i32| {
            (
                seph,
                FloorSaveState {
                    sephirah: seph,
                    level: lv,
                    progress: 0,
                    mission_counts: HashMap::new(),
                    units: vec![LibrarianSaveState {
                        unit_index: 0,
                        name: "Patron".into(),
                        name_id: -1,
                        book_instance_id: b0,
                        default_deck: vec![],
                    }],
                },
            )
        };

        let snap = SaveSnapshot {
            version: String::new(),
            chapter: 7,
            opened_sephirah: vec![Sephirah::Malkuth, Sephirah::Yesod, Sephirah::Hod],
            cleared_stages: HashMap::new(),
            unlocked_stages: Vec::new(),
            unequipped_cards: HashMap::new(),
            total_owned_cards: (1..=9).map(|i| (LorId::vanilla(9700 + i), 3)).collect(),
            owned_books,
            unburned_drop_books: HashMap::new(),
            drop_boxes: HashMap::new(),
            floors: HashMap::from([
                make_floor(Sephirah::Malkuth, 6, 1), // locked by Ensemble clear below
                make_floor(Sephirah::Yesod, 6, 2),
                make_floor(Sephirah::Hod, 6, 3),
            ]),
            story_seen: Vec::new(),
            blue_primary_active: true,
            locked_ensemble_floors: vec![Sephirah::Malkuth],
        };

        let multi_stage = StageDef {
            id: LorId::vanilla(60099),
            name: "Multi Test".into(),
            chapter: 7,
            floor_num: 2,
            is_creature: false,
            is_normal_invitation: false,
            map_info: String::new(),
            invitation_books: vec![],
            invitation_value: None,
            waves: vec![StageWaveDef {
                units: vec![],
                available_number: 1,
            }],
            reward_books: vec![],
            floor_only: vec![],
            except_floor: vec![],
            condition_stages: vec![],
        };

        let backups = pick_backup_floors(&db, &snap, Sephirah::Yesod, Some(&multi_stage));
        assert!(
            !backups.contains(&Sephirah::Malkuth),
            "Locked Ensemble floor Malkuth must not be picked as backup"
        );
        assert!(backups.contains(&Sephirah::Hod));
        let primary = optimize_floor_squad(&db, &snap, Sephirah::Yesod, Playstyle::SmartAuto, Some(&multi_stage), &[false], false);
        let backup_squads = optimize_backup_floor_squads(
            &db,
            &snap,
            &primary.optimal_squad,
            &[Sephirah::Hod],
            Playstyle::SmartAuto,
            Some(&multi_stage),
            false,
        );
        assert_ne!(
            primary.optimal_squad.librarians[0].key_page_instance_id, 1,
            "Ensemble-locked book instance 1 on Malkuth must never be stolen"
        );
        assert_ne!(
            backup_squads[0].librarians[0].key_page_instance_id,
            primary.optimal_squad.librarians[0].key_page_instance_id,
            "Backup floor must never steal Floor 1 Key Page"
        );
    }

    #[test]
    fn blunt_specialist_penalized_on_blunt_resist_and_charge_rejects_unbacked_smoke() {
        use ruina_core::{DiceBehaviour, StageWaveDef};

        let mut db = GameDatabase::default();
        let blunt_passive = make_test_passive(
            90001,
            "Blunt Mastery",
            "Blunt dice gain +2 Power.",
            3,
            CilMechanics {
                blunt_power: 2.0,
                ..CilMechanics::default()
            },
        );
        let pierce_passive = make_test_passive(
            90002,
            "Pierce Mastery",
            "Pierce dice gain +2 Power.",
            3,
            CilMechanics {
                pierce_power: 2.0,
                ..CilMechanics::default()
            },
        );
        db.passives.insert(blunt_passive.id.clone(), blunt_passive);
        db.passives.insert(pierce_passive.id.clone(), pierce_passive);

        let blunt_kp = make_test_kp(250071, "Emma Style", "Near", vec![], vec![90001], vec![]);
        let pierce_kp = make_test_kp(250072, "Allen Style", "Near", vec![], vec![90002], vec![]);
        let mut enemy_kp = make_test_kp(150070, "Thumb Tank", "Near", vec![], vec![], vec![]);
        enemy_kp.hp = 120;
        enemy_kp.resists.blunt_hp = ResistLevel::Endure;
        enemy_kp.resists.blunt_bp = ResistLevel::Endure;
        db.enemy_key_pages.insert(enemy_kp.id.clone(), enemy_kp.clone());
        db.enemy_units.insert(
            LorId::vanilla(150070),
            ruina_core::EnemyUnitDef {
                id: LorId::vanilla(150070),
                name: "Thumb Tank".into(),
                book_id: enemy_kp.id.clone(),
                deck_id: LorId::vanilla(150070),
                drop_table: vec![],
            },
        );
        let blunt_res_stage = StageDef {
            id: LorId::vanilla(50094),
            name: "Resist Blunt".into(),
            chapter: 6,
            floor_num: 1,
            is_creature: false,
            is_normal_invitation: false,
            map_info: String::new(),
            invitation_books: vec![],
            invitation_value: None,
            waves: vec![StageWaveDef {
                units: vec![LorId::vanilla(150070)],
                available_number: 1,
            }],
            reward_books: vec![],
            floor_only: vec![],
            except_floor: vec![],
            condition_stages: vec![],
        };
        let prof = build_target_profile(&db, Some(&blunt_res_stage));
        let bias = FloorBias::default();
        let s_blunt_kp = score_key_page(&db, &blunt_kp, &prof, &bias, Playstyle::SmartAuto, 0);
        let s_pierce_kp = score_key_page(&db, &pierce_kp, &prof, &bias, Playstyle::SmartAuto, 0);
        assert!(
            s_pierce_kp > s_blunt_kp + 3.0,
            "Pierce Key Page ({s_pierce_kp}) must outscore Blunt-specialist ({s_blunt_kp}) against Blunt-resistant enemies"
        );

        let charge_kp = make_test_kp(250039, "Nikolai's Page", "Near", vec![], vec![], vec![]);
        let gear_smoke = make_test_card(
            615005,
            "Guidance of the Gears",
            1,
            CardRange::Near,
            "smoke",
            "[On Use] Gain 3 Smoke",
            CilMechanics {
                smoke_gain: 3.0,
                draw_cards: 1.0,
                ..CilMechanics::default()
            },
            vec![],
        );
        let vapour = make_test_card(
            615004,
            "Vapour",
            2,
            CardRange::Near,
            "powerup2byselfsmoke9",
            "[On Use] At 9+ Smoke, spend Smoke for power",
            CilMechanics {
                power_bonus: 2.0,
                ..CilMechanics::default()
            },
            vec![],
        );
        let energy_conv = make_test_card(
            506008,
            "Energy Conversion",
            1,
            CardRange::Near,
            "charge",
            "[On Use] Gain Charge/Light",
            CilMechanics {
                charge_gain: 4.0,
                light_gain: 2.0,
                ..CilMechanics::default()
            },
            vec![],
        );
        let mut fillers = Vec::new();
        for i in 1..=5 {
            let mut c = make_test_card(9800 + i, &format!("ChargeFill {i}"), 1, CardRange::Near, "", "", CilMechanics::default(), vec![]);
            c.dice = vec![DiceBehaviour {
                btype: BehaviourType::Atk,
                detail: BehaviourDetail::Slash,
                min: 5,
                max: 9,
                script: String::new(),
                desc: String::new(),
                mechanics: CilMechanics::default(),
            }];
            fillers.push(c);
        }
        for c in [&gear_smoke, &vapour, &energy_conv] {
            db.combat_pages.insert(c.id.clone(), c.clone());
        }
        for c in &fillers {
            db.combat_pages.insert(c.id.clone(), c.clone());
        }
        let mut avail = HashMap::from([
            (gear_smoke.id.clone(), 3),
            (vapour.id.clone(), 3),
            (energy_conv.id.clone(), 3),
        ]);
        for c in &fillers {
            avail.insert(c.id.clone(), 3);
        }
        let deck = build_optimal_deck(
            &db,
            Some(&charge_kp),
            &[],
            &mut avail,
            &prof,
            &bias,
            Playstyle::SmartAuto,
            6,
            false,
        );
        assert!(!deck.contains(&gear_smoke.id), "Charge KP must reject self-harmful Guidance of the Gears");
        assert!(!deck.contains(&vapour.id), "Charge KP must reject Vapour without Puffy Brume");
        assert!(deck.contains(&energy_conv.id), "Charge KP should draft Energy Conversion");
    }

    #[test]
    fn real_floor_level_and_abno_outweigh_low_level_floor() {
        use ruina_core::StageWaveDef;
        use ruina_save::{FloorSaveState, LibrarianSaveState};

        let mut db = GameDatabase::default();
        for i in 1..=6 {
            db.abno_cards.push(ruina_core::AbnormalityCardDef {
                id: format!("Malkuth_{i}"),
                sephirah: Sephirah::Malkuth,
                abnormality: "TestAbno".into(),
                name: format!("Malkuth Abno {i}"),
                desc: "+1 Power".into(),
                state: "Positive".into(),
                emotion_level: i,
                floor_level: i,
                script: String::new(),
                mechanics: CilMechanics::default(),
            });
            if i >= 2 {
                db.ego_cards.push((Sephirah::Malkuth, LorId::vanilla(910000 + i)));
            }
        }
        let mut snap = SaveSnapshot {
            version: String::new(),
            chapter: 6,
            opened_sephirah: vec![Sephirah::Malkuth, Sephirah::Binah],
            cleared_stages: HashMap::new(),
            unlocked_stages: Vec::new(),
            unequipped_cards: HashMap::new(),
            total_owned_cards: HashMap::new(),
            owned_books: Vec::new(),
            unburned_drop_books: HashMap::new(),
            drop_boxes: HashMap::new(),
            floors: HashMap::from([
                (
                    Sephirah::Malkuth,
                    FloorSaveState {
                        sephirah: Sephirah::Malkuth,
                        level: 6,
                        progress: 0,
                        mission_counts: HashMap::new(),
                        units: (0..5)
                            .map(|i| LibrarianSaveState {
                                unit_index: i,
                                name: format!("M{i}"),
                                name_id: -1,
                                book_instance_id: -1,
                                default_deck: vec![],
                            })
                            .collect(),
                    },
                ),
                (
                    Sephirah::Binah,
                    FloorSaveState {
                        sephirah: Sephirah::Binah,
                        level: 1,
                        progress: 0,
                        mission_counts: HashMap::new(),
                        units: (0..4)
                            .map(|i| LibrarianSaveState {
                                unit_index: i,
                                name: format!("B{i}"),
                                name_id: -1,
                                book_instance_id: -1,
                                default_deck: vec![],
                            })
                            .collect(),
                    },
                ),
            ]),
            story_seen: Vec::new(),
            blue_primary_active: false,
            locked_ensemble_floors: Vec::new(),
        };

        let generic_sotc = StageDef {
            id: LorId::vanilla(50002),
            name: "Liu Sec 2 II".into(),
            chapter: 6,
            floor_num: 1,
            is_creature: false,
            is_normal_invitation: false,
            map_info: String::new(),
            invitation_books: vec![],
            invitation_value: None,
            waves: vec![StageWaveDef {
                units: vec![],
                available_number: 5,
            }],
            reward_books: vec![],
            floor_only: vec![],
            except_floor: vec![],
            condition_stages: vec![],
        };
        let rec = select_best_floor(&db, &snap, Some(&generic_sotc));
        assert_eq!(rec.floor, Sephirah::Malkuth, "Lv6 realized Malkuth must beat Lv1 Binah");
        snap.opened_sephirah.push(Sephirah::Yesod);
    }

    #[test]
    fn charge_rcorp_enforces_generator_to_spender_ratio() {
        let mut db = GameDatabase::default();
        let charge_gen = make_test_card(
            607001,
            "Charge Gen",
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
        let energy_conv = make_test_card(
            607010,
            "Energy Conversion",
            1,
            CardRange::Near,
            "chargeEnergy",
            "[On Use] Spend 5 Charge; Restore 3 Light",
            CilMechanics {
                charge_spend: 5.0,
                light_gain: 3.0,
                ..CilMechanics::default()
            },
            vec![],
        );
        let disposal = make_test_card(
            607011,
            "Disposal",
            4,
            CardRange::Near,
            "warpSkill",
            "[On Use] Spend 10 Charge for massive power",
            CilMechanics {
                charge_spend: 10.0,
                power_bonus: 6.0,
                ..CilMechanics::default()
            },
            vec![],
        );
        let leap = make_test_card(
            607012,
            "Leap",
            2,
            CardRange::Near,
            "drawCardWarp",
            "[On Use] Spend 5 Charge; Draw 2 pages",
            CilMechanics {
                charge_spend: 5.0,
                draw_cards: 2.0,
                ..CilMechanics::default()
            },
            vec![],
        );
        for c in [&charge_gen, &energy_conv, &disposal, &leap] {
            db.combat_pages.insert(c.id.clone(), c.clone());
        }
        for i in 1..=6 {
            let f = make_test_card(
                7000 + i,
                &format!("Solid Filler {i}"),
                1,
                CardRange::Near,
                "",
                "",
                CilMechanics::default(),
                vec![],
            );
            db.combat_pages.insert(f.id.clone(), f);
        }
        let start_passive = make_test_passive(
            250099,
            "Bioelectricity",
            "Max Charge +10; at the start of Act gain nothing, spend Charge for +1 Power",
            2,
            CilMechanics::default(),
        );
        db.passives.insert(start_passive.id.clone(), start_passive);
        let rudolph_kp = make_test_kp(
            250035,
            "Rudolph's Page",
            "Near",
            vec!["RCorp"],
            vec![250099],
            vec![],
        );
        db.key_pages.insert(rudolph_kp.id.clone(), rudolph_kp.clone());

        // Case A: 1 gen x1, 3 spenders x3, plenty of filler -> 0 spenders allowed
        let mut avail_low = HashMap::from([
            (charge_gen.id.clone(), 1),
            (energy_conv.id.clone(), 3),
            (disposal.id.clone(), 3),
            (leap.id.clone(), 3),
            (LorId::vanilla(7001), 3),
            (LorId::vanilla(7002), 3),
            (LorId::vanilla(7003), 3),
            (LorId::vanilla(7004), 3),
        ]);
        let deck_low = build_optimal_deck(
            &db,
            Some(&rudolph_kp),
            &[],
            &mut avail_low,
            &TargetProfile::default(),
            &FloorBias::default(),
            Playstyle::SmartAuto,
            6,
            false,
        );
        let (gens_low, spenders_low, _) = deck_resource_summary(&db, Some(&rudolph_kp), &[], &deck_low);
        assert_eq!(spenders_low, 0, "1 gen must block all Charge spenders, got {gens_low}g/{spenders_low}s");
        assert!(deck_coherence_issues(&db, Some(&rudolph_kp), &[], &deck_low).is_empty());

        // Case B: 4+ gens -> spenders <= 2 and gens >= 2 * spenders
        let mut gen2 = charge_gen.clone();
        gen2.id = LorId::vanilla(607002);
        gen2.name = "Charge Gen B".into();
        db.combat_pages.insert(gen2.id.clone(), gen2.clone());
        let mut avail_high = HashMap::from([
            (charge_gen.id.clone(), 3),
            (gen2.id.clone(), 3),
            (energy_conv.id.clone(), 3),
            (disposal.id.clone(), 3),
            (leap.id.clone(), 3),
            (LorId::vanilla(7001), 3),
            (LorId::vanilla(7002), 3),
        ]);
        let deck_high = build_optimal_deck(
            &db,
            Some(&rudolph_kp),
            &[],
            &mut avail_high,
            &TargetProfile::default(),
            &FloorBias::default(),
            Playstyle::SmartAuto,
            6,
            false,
        );
        let (gens_hi, spenders_hi, _) = deck_resource_summary(&db, Some(&rudolph_kp), &[], &deck_high);
        assert!(spenders_hi <= 2, "Expected <= 2 spenders, got {spenders_hi}");
        assert!(
            gens_hi >= 2 * spenders_hi,
            "Expected gens >= 2 * spenders, got {gens_hi}g/{spenders_hi}s"
        );
        assert!(deck_coherence_issues(&db, Some(&rudolph_kp), &[], &deck_high).is_empty());
    }

    #[test]
    fn kalo_thumb_ammo_quota_over_melee_filler() {
        let mut db = GameDatabase::default();
        let ammo_p = make_test_passive(
            260001,
            "Ammunition Supply",
            "Add 1 Ammunition page to hand",
            3,
            CilMechanics::default(),
        );
        db.passives.insert(ammo_p.id.clone(), ammo_p);
        // Intentionally NO "Thumb" category to verify passive-based detection too
        let kalo_kp = make_test_kp(260010, "Kalo Test", "Hybrid", vec![], vec![260001], vec![]);
        let reload = make_test_card(
            602010,
            "Reload",
            1,
            CardRange::Near,
            "addBullet1AndDraw",
            "[On Use] Add 1 Ammunition to hand; Draw 1",
            CilMechanics {
                draw_cards: 1.0,
                ..CilMechanics::default()
            },
            vec![],
        );
        let shot = make_test_card(
            602011,
            "Shock Round",
            1,
            CardRange::Far,
            "thumbBullet1",
            "Ranged shot",
            CilMechanics::default(),
            vec![],
        );
        let strong_melee_a = make_test_card(
            602020,
            "Heavy Bonk A",
            1,
            CardRange::Near,
            "",
            "",
            CilMechanics {
                power_bonus: 3.0,
                ..CilMechanics::default()
            },
            vec![],
        );
        let strong_melee_b = make_test_card(
            602021,
            "Heavy Bonk B",
            1,
            CardRange::Near,
            "",
            "",
            CilMechanics {
                power_bonus: 3.0,
                ..CilMechanics::default()
            },
            vec![],
        );
        let strong_melee_c = make_test_card(
            602022,
            "Heavy Bonk C",
            1,
            CardRange::Near,
            "",
            "",
            CilMechanics {
                power_bonus: 3.0,
                ..CilMechanics::default()
            },
            vec![],
        );
        for c in [&reload, &shot, &strong_melee_a, &strong_melee_b, &strong_melee_c] {
            db.combat_pages.insert(c.id.clone(), c.clone());
        }
        let mut avail = HashMap::from([
            (reload.id.clone(), 2),
            (shot.id.clone(), 2),
            (strong_melee_a.id.clone(), 3),
            (strong_melee_b.id.clone(), 3),
            (strong_melee_c.id.clone(), 3),
        ]);
        let deck = build_optimal_deck(
            &db,
            Some(&kalo_kp),
            &[],
            &mut avail,
            &TargetProfile::default(),
            &FloorBias::default(),
            Playstyle::SmartAuto,
            6,
            false,
        );
        let (_, _, ammo_count) = deck_resource_summary(&db, Some(&kalo_kp), &[], &deck);
        assert!(ammo_count >= 3, "Expected >= 3 ammo/ranged cards on Kalo, got {ammo_count}");
    }

    #[test]
    fn ch1_sparse_save_produces_legal_deck_without_panic() {
        use ruina_save::{FloorSaveState, LibrarianSaveState};
        let mut db = GameDatabase::default();
        for id in [101, 102, 103] {
            let mut basic = make_test_card(
                id,
                &format!("Basic {id}"),
                0,
                CardRange::Near,
                "",
                "",
                CilMechanics::default(),
                vec![],
            );
            basic.options.push("Basic".into());
            basic.is_collectible = true;
            db.combat_pages.insert(basic.id.clone(), basic);
        }
        let basic_kp = make_test_kp(1, "Patron Basic", "Near", vec![], vec![], vec![]);
        db.key_pages.insert(basic_kp.id.clone(), basic_kp);
        let owned_basics: HashMap<LorId, usize> =
            [101, 102, 103].into_iter().map(|id| (LorId::vanilla(id), 3)).collect();

        let snap = SaveSnapshot {
            version: "1.0".into(),
            chapter: 1,
            opened_sephirah: vec![Sephirah::Keter],
            cleared_stages: HashMap::new(),
            unlocked_stages: vec![],
            owned_books: vec![],
            unequipped_cards: owned_basics.clone(),
            total_owned_cards: owned_basics,
            unburned_drop_books: HashMap::new(),
            drop_boxes: HashMap::new(),
            floors: HashMap::from([(
                Sephirah::Keter,
                FloorSaveState {
                    sephirah: Sephirah::Keter,
                    level: 1,
                    progress: 0,
                    mission_counts: HashMap::new(),
                    units: vec![LibrarianSaveState {
                        unit_index: 0,
                        name: "Roland".into(),
                        name_id: -1,
                        book_instance_id: -1,
                        default_deck: vec![],
                    }],
                },
            )]),
            story_seen: vec![],
            blue_primary_active: false,
            locked_ensemble_floors: vec![],
        };
        let res = optimize_floor_squad(&db, &snap, Sephirah::Keter, Playstyle::SmartAuto, None, &[], false);
        assert_eq!(res.optimal_squad.librarians.len(), 1);
        assert!(res.optimal_squad.librarians[0].deck.len() <= 9);
        let errs = ruina_core::validate_squad_inventory_for_chapter(
            &res.optimal_squad.librarians,
            &db,
            &snap.total_owned_cards,
            snap.chapter,
        );
        assert!(errs.is_empty(), "Unexpected legality errors: {errs:?}");
    }

    #[test]
    fn modded_unknown_ids_do_not_panic() {
        use ruina_save::{FloorSaveState, LibrarianSaveState};
        let mut db = GameDatabase::default();
        let kp = make_test_kp(10, "Vanilla KP", "Near", vec![], vec![], vec![]);
        let card = make_test_card(100, "Vanilla Card", 1, CardRange::Near, "", "", CilMechanics::default(), vec![]);
        db.key_pages.insert(kp.id.clone(), kp.clone());
        db.combat_pages.insert(card.id.clone(), card.clone());

        let mod_book_id = LorId {
            id: 999999,
            package_id: "WorkshopMod".into(),
        };
        let mod_card_id = LorId {
            id: 999999,
            package_id: "WorkshopMod".into(),
        };
        let snap = SaveSnapshot {
            version: "1.0".into(),
            chapter: 5,
            opened_sephirah: vec![Sephirah::Keter],
            cleared_stages: HashMap::new(),
            unlocked_stages: vec![],
            owned_books: vec![
                OwnedBookInstance {
                    book_id: mod_book_id.clone(),
                    instance_id: 1,
                    locked: false,
                    equipped_to_book_instance_id: -1,
                    donor_book_instance_ids: vec![],
                    deck: vec![mod_card_id.clone()],
                    passives: vec![],
                    is_black_silence: false,
                },
                OwnedBookInstance {
                    book_id: kp.id.clone(),
                    instance_id: 2,
                    locked: false,
                    equipped_to_book_instance_id: -1,
                    donor_book_instance_ids: vec![],
                    deck: vec![],
                    passives: vec![],
                    is_black_silence: false,
                },
            ],
            unequipped_cards: HashMap::from([(card.id.clone(), 3), (mod_card_id.clone(), 3)]),
            total_owned_cards: HashMap::from([(card.id.clone(), 3), (mod_card_id.clone(), 3)]),
            unburned_drop_books: HashMap::new(),
            drop_boxes: HashMap::new(),
            floors: HashMap::from([(
                Sephirah::Keter,
                FloorSaveState {
                    sephirah: Sephirah::Keter,
                    level: 1,
                    progress: 0,
                    mission_counts: HashMap::new(),
                    units: vec![LibrarianSaveState {
                        unit_index: 0,
                        name: "Roland".into(),
                        name_id: -1,
                        book_instance_id: 1,
                        default_deck: vec![mod_card_id],
                    }],
                },
            )]),
            story_seen: vec![],
            blue_primary_active: false,
            locked_ensemble_floors: vec![],
        };
        let res = optimize_floor_squad(&db, &snap, Sephirah::Keter, Playstyle::SmartAuto, None, &[], false);
        for lib in &res.optimal_squad.librarians {
            for cid in &lib.deck {
                assert!(db.combat_pages.contains_key(cid), "Output deck leaked unknown card {cid:?}");
            }
        }
    }

    #[test]
    fn deck_coherence_issues_flags_unbacked_charge_and_self_immobilize() {
        let mut db = GameDatabase::default();
        let spender = make_test_card(
            506001,
            "Rip Space",
            2,
            CardRange::Near,
            "warpSkill",
            "Spend 10 Charge",
            CilMechanics {
                charge_spend: 10.0,
                ..CilMechanics::default()
            },
            vec![],
        );
        let overcharge = make_test_card(
            506004,
            "Overcharge",
            3,
            CardRange::Near,
            "warpOvercharge",
            "Become Immobilized next Scene",
            CilMechanics::default(),
            vec![],
        );
        db.combat_pages.insert(spender.id.clone(), spender.clone());
        db.combat_pages.insert(overcharge.id.clone(), overcharge.clone());
        let plain_kp = make_test_kp(10, "Plain", "Near", vec![], vec![], vec![]);
        let issues = deck_coherence_issues(&db, Some(&plain_kp), &[], &[spender.id, overcharge.id]);
        assert!(issues.iter().any(|s| s.contains("Unbacked Charge")), "Expected Unbacked Charge, got {issues:?}");
        assert!(issues.iter().any(|s| s.contains("Self-immobilize")), "Expected Self-immobilize, got {issues:?}");
    }

    #[test]
    fn purple_tear_produces_four_distinct_legal_stance_decks() {
        let mut db = GameDatabase::default();
        let pt_kp = make_test_kp(250035, "The Purple Tear's Page", "Hybrid", vec![], vec![], vec![]);
        db.key_pages.insert(pt_kp.id.clone(), pt_kp.clone());

        let mut avail = HashMap::new();
        // 4 distinct families (Slash, Pierce, Blunt, Guard/Block), 3 cards x 3 copies = 9 cards per stance
        for i in 0..3 {
            let mut s = make_test_card(700001 + i, "Slash Card", 1, CardRange::Near, "", "", CilMechanics::default(), vec![]);
            s.dice = vec![ruina_core::DiceBehaviour { btype: BehaviourType::Atk, detail: BehaviourDetail::Slash, min: 5, max: 9, script: String::new(), desc: String::new(), mechanics: CilMechanics::default() }];
            let mut p = make_test_card(700011 + i, "Pierce Card", 1, CardRange::Near, "", "", CilMechanics::default(), vec![]);
            p.dice = vec![ruina_core::DiceBehaviour { btype: BehaviourType::Atk, detail: BehaviourDetail::Penetrate, min: 5, max: 9, script: String::new(), desc: String::new(), mechanics: CilMechanics::default() }];
            let mut b = make_test_card(700021 + i, "Blunt Card", 1, CardRange::Near, "", "", CilMechanics::default(), vec![]);
            b.dice = vec![ruina_core::DiceBehaviour { btype: BehaviourType::Atk, detail: BehaviourDetail::Hit, min: 5, max: 9, script: String::new(), desc: String::new(), mechanics: CilMechanics::default() }];
            let mut g = make_test_card(700031 + i, "Guard Card", 1, CardRange::Near, "", "", CilMechanics::default(), vec![]);
            g.dice = vec![ruina_core::DiceBehaviour { btype: BehaviourType::Def, detail: BehaviourDetail::Guard, min: 5, max: 9, script: String::new(), desc: String::new(), mechanics: CilMechanics::default() }];
            for c in [s, p, b, g] {
                avail.insert(c.id.clone(), 3);
                db.combat_pages.insert(c.id.clone(), c);
            }
        }

        let target = build_target_profile(&db, None);
        let bias = FloorBias {
            slash_w: 1.0,
            pierce_w: 1.0,
            blunt_w: 1.0,
            block_w: 1.0,
            evade_w: 1.0,
            ..FloorBias::default()
        };
        let (slash_deck, extra_decks) = build_purple_tear_stances(
            &db,
            Some(&pt_kp),
            &[],
            &mut avail,
            &target,
            &bias,
            Playstyle::SmartAuto,
            6,
            false,
        );

        assert_eq!(slash_deck.len(), 9, "Slash stance must have 9 cards");
        assert_eq!(extra_decks.len(), 3, "Must generate 3 extra stances (Pierce/Blunt/Guard)");
        for (idx, d) in extra_decks.iter().enumerate() {
            assert_eq!(d.len(), 9, "Extra stance {} must have 9 cards", idx + 1);
        }

        // Verify shared global inventory pool is respected across all 4 stances combined (max 3 copies each).
        let mut combined: HashMap<LorId, usize> = HashMap::new();
        for cid in slash_deck.iter().chain(extra_decks.iter().flatten()) {
            *combined.entry(cid.clone()).or_insert(0) += 1;
        }
        for (cid, cnt) in &combined {
            assert!(*cnt <= 3, "Card {cid:?} exceeded shared copy limit with count {cnt}");
        }
        // Verify each stance is distinct.
        assert_ne!(slash_deck, extra_decks[0]);
        assert_ne!(extra_decks[0], extra_decks[1]);
        assert_ne!(extra_decks[1], extra_decks[2]);
    }

    #[test]
    fn red_mist_50009_locks_netzach_patron_and_equips_four_assistants() {
        use ruina_core::{DiceBehaviour, StageWaveDef};
        use ruina_save::{FloorSaveState, LibrarianSaveState};

        let mut db = GameDatabase::default();
        let mut weak_kp = make_test_kp(100, "Starter", "Near", vec![], vec![], vec![]);
        weak_kp.hp = 40;
        weak_kp.bp = 20;
        weak_kp.speed_dice = 1;
        db.key_pages.insert(weak_kp.id.clone(), weak_kp);

        for i in 1..=4 {
            let mut kp = make_test_kp(200 + i, &format!("TopKP{i}"), "Near", vec![], vec![], vec![]);
            kp.hp = 110 - i;
            kp.bp = 55;
            kp.speed_dice = 2;
            db.key_pages.insert(kp.id.clone(), kp);
        }

        // Populate 18 distinct common cards (3 copies each) so 4 assistants can all build legal 9-card decks.
        let mut total_owned_cards = HashMap::new();
        for cid in 1001..=1018 {
            let mut c = make_test_card(
                cid,
                &format!("Card{cid}"),
                1 + (cid % 2),
                CardRange::Near,
                "",
                "",
                CilMechanics::default(),
                vec![],
            );
            c.dice = vec![DiceBehaviour {
                btype: BehaviourType::Atk,
                detail: BehaviourDetail::Slash,
                min: 4,
                max: 8,
                script: String::new(),
                desc: String::new(),
                mechanics: CilMechanics::default(),
            }];
            db.combat_pages.insert(c.id.clone(), c);
            total_owned_cards.insert(LorId::vanilla(cid), 3);
        }

        let make_book = |inst: i32, id: i32| OwnedBookInstance {
            book_id: LorId::vanilla(id),
            instance_id: inst,
            locked: false,
            equipped_to_book_instance_id: -1,
            donor_book_instance_ids: vec![],
            deck: vec![],
            passives: vec![],
            is_black_silence: false,
        };
        let mut owned_books = vec![make_book(1, 100)]; // Netzach's existing weak book
        for i in 1..=4 {
            owned_books.push(make_book(10 + i, 200 + i));
        }

        let units: Vec<LibrarianSaveState> = (0..5)
            .map(|i| LibrarianSaveState {
                unit_index: i,
                name: if i == 0 {
                    "Netzach".into()
                } else {
                    format!("Asst{i}")
                },
                name_id: -1,
                book_instance_id: if i == 0 { 1 } else { -1 },
                default_deck: vec![],
            })
            .collect();
        let snap = SaveSnapshot {
            version: String::new(),
            chapter: 5,
            opened_sephirah: vec![Sephirah::Netzach],
            cleared_stages: HashMap::new(), // 50009 NOT cleared
            unlocked_stages: vec![LorId::vanilla(50009)],
            unequipped_cards: HashMap::new(),
            total_owned_cards,
            owned_books,
            unburned_drop_books: HashMap::new(),
            drop_boxes: HashMap::new(),
            floors: HashMap::from([(
                Sephirah::Netzach,
                FloorSaveState {
                    sephirah: Sephirah::Netzach,
                    level: 6,
                    progress: 0,
                    mission_counts: HashMap::new(),
                    units,
                },
            )]),
            story_seen: vec![],
            blue_primary_active: false,
            locked_ensemble_floors: vec![],
        };

        let stage_50009 = StageDef {
            id: LorId::vanilla(50009),
            name: "The Red Mist".into(),
            chapter: 5,
            floor_num: 2,
            is_creature: false,
            is_normal_invitation: false,
            map_info: String::new(),
            invitation_books: vec![],
            invitation_value: None,
            waves: vec![StageWaveDef {
                units: vec![],
                available_number: 5,
            }],
            reward_books: vec![],
            floor_only: vec![],
            except_floor: vec![],
            condition_stages: vec![],
        };

        // 1. Deployable count includes Slot 0 Netzach (5/5) so he is not stranded on default 30 HP Page #4.
        assert_eq!(deployable_librarians(&snap, Sephirah::Netzach, Some(&stage_50009)), 5);

        // 2. Optimizer equips all 5 librarians on Netzach (including Slot 0) without locking Netzach.
        let opt = optimize_floor_squad(
            &db,
            &snap,
            Sephirah::Netzach,
            Playstyle::SmartAuto,
            Some(&stage_50009),
            &[],
            false,
        );
        let netzach = &opt.optimal_squad.librarians[0];
        assert!(!netzach.is_locked, "Netzach (Slot 0) must be equippable on 50009");
        assert!(
            netzach.key_page_id.id >= 201 && netzach.key_page_id.id <= 204,
            "Netzach (Slot 0) must upgrade off weak starter KP, got {:?}",
            netzach.key_page_id
        );
        assert_eq!(netzach.deck.len(), 9, "Netzach (Slot 0) must have a legal 9-card deck");

        let active = opt.optimal_squad.active_only();
        assert_eq!(active.librarians.len(), 5, "active_only() must include all 5 equipped librarians");
        let mut seen_inst = HashSet::new();
        for lib in &active.librarians {
            assert!(!lib.is_locked);
            assert!(seen_inst.insert(lib.key_page_instance_id), "Duplicate KP instance across librarians");
            if lib.key_page_id.id >= 201 && lib.key_page_id.id <= 204 {
                assert_eq!(lib.deck.len(), 9, "Librarian {} must have a legal 9-card deck", lib.name);
            }
        }

        // 3. Binah lock rules match vanilla UnitDataModel.IsLockUnit() + LibraryModel.IsBinahLockedInStage().
        assert!(!stage_50009.is_unit_locked_in_battle_setting(Sephirah::Binah, 0, false));
        let normal_stage = StageDef {
            id: LorId::vanilla(50001),
            ..stage_50009.clone()
        };
        assert!(normal_stage.is_unit_locked_in_battle_setting(Sephirah::Binah, 0, false));
        assert!(!normal_stage.is_unit_locked_in_battle_setting(Sephirah::Binah, 0, true));

        // 4. Black Silence (60002) & Keter Ensemble (70010) lock assistants, not Patron.
        for sid in [60002, 70010] {
            let stg = StageDef {
                id: LorId::vanilla(sid),
                ..stage_50009.clone()
            };
            assert!(!stg.is_unit_locked_in_battle_setting(Sephirah::Keter, 0, true));
            assert!(stg.is_unit_locked_in_battle_setting(Sephirah::Keter, 1, true));
        }
    }

    #[test]
    fn red_mist_resistance_matching_and_floor_ordering() {
        use ruina_core::{DiceBehaviour, EnemyUnitDef, ResistSet, StageWaveDef};
        use ruina_save::{FloorSaveState, LibrarianSaveState};

        let mut db = GameDatabase::default();
        let mut kp_endured = make_test_kp(301, "SlashTank", "Near", vec![], vec![], vec![]);
        kp_endured.hp = 90;
        kp_endured.bp = 45;
        kp_endured.speed_dice = 2;
        kp_endured.speed_min = 2;
        kp_endured.speed_max = 6;
        kp_endured.resists = ResistSet {
            slash_hp: ResistLevel::Endure,
            pierce_hp: ResistLevel::Normal,
            blunt_hp: ResistLevel::Normal,
            slash_bp: ResistLevel::Endure,
            pierce_bp: ResistLevel::Normal,
            blunt_bp: ResistLevel::Normal,
        };

        let mut kp_weak = make_test_kp(302, "SlashVictim", "Near", vec![], vec![], vec![]);
        kp_weak.hp = 90;
        kp_weak.bp = 45;
        kp_weak.speed_dice = 2;
        kp_weak.speed_min = 2;
        kp_weak.speed_max = 6;
        kp_weak.resists = ResistSet {
            slash_hp: ResistLevel::Weak,
            pierce_hp: ResistLevel::Normal,
            blunt_hp: ResistLevel::Normal,
            slash_bp: ResistLevel::Weak,
            pierce_bp: ResistLevel::Normal,
            blunt_bp: ResistLevel::Normal,
        };

        let target = TargetProfile {
            enemy_attack_pref: [0.85, 0.10, 0.05],
            ..TargetProfile::default()
        };
        let bias = FloorBias::default();
        let s_endured = score_key_page(&db, &kp_endured, &target, &bias, Playstyle::SmartAuto, 0);
        let s_weak = score_key_page(&db, &kp_weak, &target, &bias, Playstyle::SmartAuto, 0);
        assert!(
            s_endured > s_weak + 40.0,
            "Slash-Endured KP ({s_endured}) must decisively outrank Slash-Weak KP ({s_weak}) vs Slash-dominant boss"
        );

        // Verify deck-level enemy attack preference drives Slash dominance on 50009.
        let mut slash_card = make_test_card(
            607005,
            "Level Slash",
            2,
            CardRange::Near,
            "",
            "",
            CilMechanics::default(),
            vec![],
        );
        slash_card.dice = vec![DiceBehaviour {
            btype: BehaviourType::Atk,
            detail: BehaviourDetail::Slash,
            min: 4,
            max: 8,
            script: String::new(),
            desc: String::new(),
            mechanics: CilMechanics::default(),
        }];
        db.combat_pages.insert(LorId::vanilla(607005), slash_card);
        db.enemy_decks
            .insert(LorId::vanilla(1), vec![LorId::vanilla(607005)]);
        db.enemy_units.insert(
            LorId::vanilla(50009),
            EnemyUnitDef {
                id: LorId::vanilla(50009),
                name: "The Red Mist".into(),
                book_id: LorId::vanilla(250022),
                deck_id: LorId::vanilla(1),
                drop_table: vec![],
            },
        );
        let stage_50009 = StageDef {
            id: LorId::vanilla(50009),
            name: "The Red Mist".into(),
            chapter: 5,
            floor_num: 2,
            is_creature: false,
            is_normal_invitation: false,
            map_info: String::new(),
            invitation_books: vec![],
            invitation_value: None,
            waves: vec![StageWaveDef {
                units: vec![LorId::vanilla(50009)],
                available_number: 5,
            }],
            reward_books: vec![],
            floor_only: vec![],
            except_floor: vec![],
            condition_stages: vec![],
        };
        let prof = build_target_profile(&db, Some(&stage_50009));
        assert!(
            prof.enemy_attack_pref[0] > 0.9,
            "Red Mist profile must be Slash-dominant"
        );

        let make_floor = |seph: Sephirah, level: i32| {
            let units = (0..5)
                .map(|i| LibrarianSaveState {
                    unit_index: i,
                    name: format!("U{i}"),
                    name_id: -1,
                    book_instance_id: -1,
                    default_deck: vec![],
                })
                .collect();
            (
                seph,
                FloorSaveState {
                    sephirah: seph,
                    level,
                    progress: 0,
                    mission_counts: HashMap::new(),
                    units,
                },
            )
        };
        let snap = SaveSnapshot {
            version: "1".into(),
            chapter: 5,
            opened_sephirah: vec![Sephirah::Netzach, Sephirah::Keter, Sephirah::Binah],
            cleared_stages: HashMap::new(),
            unlocked_stages: vec![LorId::vanilla(50009)],
            unequipped_cards: HashMap::new(),
            total_owned_cards: HashMap::new(),
            owned_books: vec![],
            unburned_drop_books: HashMap::new(),
            drop_boxes: HashMap::new(),
            floors: HashMap::from([
                make_floor(Sephirah::Netzach, 6),
                make_floor(Sephirah::Keter, 5),
                make_floor(Sephirah::Binah, 3),
            ]),
            story_seen: vec![],
            blue_primary_active: false,
            locked_ensemble_floors: vec![],
        };
        let ranked = rank_unlocked_floors(&db, &snap, Some(&stage_50009));
        assert_eq!(ranked[0].floor, Sephirah::Keter, "Keter must rank #1 on 50009");
        assert_eq!(ranked[1].floor, Sephirah::Binah, "Binah must rank #2 on 50009");
        assert_eq!(ranked[2].floor, Sephirah::Netzach, "Netzach must rank #3 on 50009");
    }

    #[test]
    fn sword_of_volition_not_spammed_as_fake_zero_cost() {
        let mut db = GameDatabase::default();
        let volition = make_test_card(
            611005,
            "Sword of Volition",
            0,
            CardRange::Near,
            "yanSword",
            "[On Use] Cost equal to Max Light; restore Light equal to Max Light",
            CilMechanics {
                light_gain: 5.0,
                power_bonus: 1.0,
                ..CilMechanics::default()
            },
            vec![],
        );
        db.combat_pages.insert(volition.id.clone(), volition.clone());
        let mut avail = HashMap::from([(volition.id.clone(), 3)]);
        for i in 1..=6 {
            let c = make_test_card(
                8100 + i,
                &format!("Solid Page {i}"),
                if i <= 2 { 1 } else { 2 },
                CardRange::Near,
                "",
                "",
                CilMechanics {
                    light_gain: if i <= 2 { 2.0 } else { 0.0 },
                    draw_cards: if (3..=4).contains(&i) { 1.0 } else { 0.0 },
                    ..CilMechanics::default()
                },
                vec![],
            );
            avail.insert(c.id.clone(), 3);
            db.combat_pages.insert(c.id.clone(), c);
        }
        let kp = make_test_kp(250026, "Carry", "Near", vec![], vec![], vec![]);
        assert!(is_all_light_cost_card(&volition));
        let deck = build_optimal_deck(
            &db,
            Some(&kp),
            &[],
            &mut avail,
            &TargetProfile::default(),
            &FloorBias::default(),
            Playstyle::SmartAuto,
            6,
            false,
        );
        assert_eq!(deck.len(), 9);
        assert!(
            !deck.contains(&volition.id),
            "Sword of Volition must not be drafted as fake 0-cost filler in SmartAuto: {deck:?}"
        );
    }

    #[test]
    fn ch6_passive_attribution_prioritizes_power_over_triple_sustain() {
        let mut db = GameDatabase::default();
        let kp = make_test_kp(250026, "Carry", "Near", vec![], vec![], vec![]);
        db.key_pages.insert(kp.id.clone(), kp.clone());

        let donors = vec![
            (10, make_test_passive(240015, "Mind Hauler", "Recover 2 Stagger Resist on a successful attack", 2, CilMechanics { bp_heal: 2.0, ..CilMechanics::default() })),
            (11, make_test_passive(240016, "Health Hauler", "Recover 2 HP on a successful attack", 2, CilMechanics { hp_heal: 2.0, ..CilMechanics::default() })),
            (12, make_test_passive(250003, "Firm as a Great Mountain", "Recover 3 HP and 3 Stagger Resist", 3, CilMechanics { hp_heal: 3.0, bp_heal: 3.0, ..CilMechanics::default() })),
            (13, make_test_passive(230018, "Battle Ready", "Draw 2 pages at the start of the Act", 2, CilMechanics { draw_cards: 2.0, ..CilMechanics::default() })),
            (14, make_test_passive(250001, "Fervor", "Gain Strength at Emotion Level 3", 4, CilMechanics::default())),
            (15, make_test_passive(240408, "Lion's Fist", "Blunt Dice Power +1", 4, CilMechanics { blunt_power: 1.0, ..CilMechanics::default() })),
            (16, make_test_passive(240006, "Puppet Skeleton", "Blunt Dice Power +1", 4, CilMechanics { blunt_power: 1.0, ..CilMechanics::default() })),
        ];
        let mut owned_books = vec![OwnedBookInstance {
            book_id: kp.id.clone(),
            instance_id: 1,
            locked: false,
            equipped_to_book_instance_id: -1,
            donor_book_instance_ids: vec![],
            deck: vec![],
            passives: vec![],
            is_black_silence: false,
        }];
        for (inst, pd) in donors {
            let dkp = make_test_kp(350000 + inst, &pd.name, "Near", vec![], vec![pd.id.id], vec![]);
            db.passives.insert(pd.id.clone(), pd);
            db.key_pages.insert(dkp.id.clone(), dkp.clone());
            owned_books.push(OwnedBookInstance {
                book_id: dkp.id.clone(),
                instance_id: inst,
                locked: false,
                equipped_to_book_instance_id: -1,
                donor_book_instance_ids: vec![],
                deck: vec![],
                passives: vec![],
                is_black_silence: false,
            });
        }
        let mut locked = HashSet::from([1]);
        let (_, picked, _) = pick_best_passives(
            &db,
            &kp,
            6,
            &owned_books,
            &mut locked,
            &FloorBias { blunt_w: 1.45, ..FloorBias::default() },
            [1.0; 3],
            Playstyle::SmartAuto,
            3,
            true,
            false,
            false,
            None,
        );
        let power_cnt = picked.iter().filter_map(|id| db.passives.get(id)).filter(|p| passive_is_power(p)).count();
        let sustain_cnt = picked.iter().filter_map(|id| db.passives.get(id)).filter(|p| passive_is_pure_sustain(p)).count();
        assert!(power_cnt >= 1, "Expected >= 1 offensive Power passive, got {picked:?}");
        assert!(sustain_cnt <= 1, "Expected <= 1 pure sustain passive, got {picked:?}");
    }

    #[test]
    fn ch6_charge_diminishing_returns_and_draw_floor() {
        use ruina_core::DiceBehaviour;
        let mut db = GameDatabase::default();
        let kp = make_test_kp(250026, "Charge Carry", "Near", vec!["RCorp"], vec![], vec![]);
        let mut avail = HashMap::new();
        for i in 0..5 {
            let mut g = make_test_card(
                8200 + i,
                &format!("Charge Gen {i}"),
                1,
                CardRange::Near,
                "warpCharge3",
                "[On Use] Gain 3 Charge",
                CilMechanics { charge_gain: 3.0, ..CilMechanics::default() },
                vec![],
            );
            g.dice = vec![DiceBehaviour { btype: BehaviourType::Atk, detail: BehaviourDetail::Slash, min: 2, max: 6, script: String::new(), desc: String::new(), mechanics: CilMechanics::default() }];
            avail.insert(g.id.clone(), 3);
            db.combat_pages.insert(g.id.clone(), g);
        }
        for i in 0..3 {
            let mut strong = make_test_card(
                8300 + i,
                &format!("Strong Clasher {i}"),
                2,
                CardRange::Near,
                "",
                "",
                CilMechanics {
                    light_gain: if i == 0 { 2.0 } else { 0.0 },
                    draw_cards: if i >= 1 { 1.0 } else { 0.0 },
                    ..CilMechanics::default()
                },
                vec![],
            );
            strong.dice = vec![
                DiceBehaviour { btype: BehaviourType::Atk, detail: BehaviourDetail::Slash, min: 5, max: 9, script: String::new(), desc: String::new(), mechanics: CilMechanics::default() },
                DiceBehaviour { btype: BehaviourType::Atk, detail: BehaviourDetail::Slash, min: 5, max: 9, script: String::new(), desc: String::new(), mechanics: CilMechanics::default() },
            ];
            avail.insert(strong.id.clone(), 3);
            db.combat_pages.insert(strong.id.clone(), strong);
        }
        let deck = build_optimal_deck(
            &db,
            Some(&kp),
            &[],
            &mut avail,
            &TargetProfile::default(),
            &FloorBias::default(),
            Playstyle::SmartAuto,
            6,
            false,
        );
        let charge_gen_cards = deck.iter().filter(|id| db.combat_pages.get(*id).is_some_and(is_charge_generator_card)).count();
        let draw_cards = deck.iter().filter(|id| db.combat_pages.get(*id).is_some_and(|c| c.effective_mechanics().draw_cards > 0.0)).count();
        assert!(charge_gen_cards <= 3, "Charge generators must cap at <= 3 without spenders (got {charge_gen_cards})");
        assert!(draw_cards >= 2, "Ch.6 deck must maintain draw >= 2 (got {draw_cards})");
    }

    #[test]
    fn ch6_singleton_dual_candidate_activates_with_index_payoffs() {
        use ruina_core::{validate_librarian_build, DiceBehaviour, LegalityIssue};
        let mut db = GameDatabase::default();
        let esther = make_test_kp(250015, "Esther's Page", "Near", vec!["Index"], vec![], vec![605001]);
        db.key_pages.insert(esther.id.clone(), esther.clone());
        let mut avail = HashMap::new();
        let payoffs = [
            (605002, "Will of the Prescript", 3, "highlander", 0.0, 3.0, 5, 9),
            (605003, "Multislash", 2, "multislash", 1.0, 1.0, 4, 8),
            (605004, "Unlock-I", 0, "unlock", 1.0, 1.0, 3, 7),
            (605005, "Somber Procuration", 2, "highlander", 0.0, 0.0, 5, 10),
        ];
        for (id, name, cost, script, light, draw, min, max) in payoffs {
            let mut c = make_test_card(
                id,
                name,
                cost,
                CardRange::Near,
                script,
                "[On Use] If Singleton, trigger bonus",
                CilMechanics {
                    singleton_check: true,
                    light_gain: light,
                    draw_cards: draw,
                    ..CilMechanics::default()
                },
                vec![],
            );
            c.dice = vec![
                DiceBehaviour { btype: BehaviourType::Atk, detail: BehaviourDetail::Slash, min, max, script: String::new(), desc: String::new(), mechanics: CilMechanics::default() },
                DiceBehaviour { btype: BehaviourType::Atk, detail: BehaviourDetail::Slash, min, max, script: String::new(), desc: String::new(), mechanics: CilMechanics::default() },
            ];
            avail.insert(c.id.clone(), 3);
            db.combat_pages.insert(c.id.clone(), c);
        }
        for i in 0..6 {
            let mut c = make_test_card(
                8400 + i,
                &format!("SotC Clasher {i}"),
                if i < 2 { 1 } else { 2 },
                CardRange::Near,
                "",
                "",
                CilMechanics {
                    light_gain: if i < 2 { 2.0 } else { 0.0 },
                    draw_cards: if i == 2 { 1.0 } else { 0.0 },
                    ..CilMechanics::default()
                },
                vec![],
            );
            c.dice = vec![
                DiceBehaviour { btype: BehaviourType::Atk, detail: BehaviourDetail::Slash, min: 5, max: 9, script: String::new(), desc: String::new(), mechanics: CilMechanics::default() },
                DiceBehaviour { btype: BehaviourType::Atk, detail: BehaviourDetail::Slash, min: 4, max: 8, script: String::new(), desc: String::new(), mechanics: CilMechanics::default() },
            ];
            avail.insert(c.id.clone(), 3);
            db.combat_pages.insert(c.id.clone(), c);
        }
        let deck = build_optimal_deck(
            &db,
            Some(&esther),
            &[],
            &mut avail,
            &TargetProfile::default(),
            &FloorBias::default(),
            Playstyle::SmartAuto,
            6,
            false,
        );
        assert_eq!(deck.len(), 9);
        let unique: HashSet<_> = deck.iter().collect();
        assert_eq!(unique.len(), 9, "Singleton deck must have 0 duplicate cards: {deck:?}");
        let singleton_cnt = deck.iter().filter(|id| db.combat_pages.get(*id).is_some_and(is_singleton_payoff_card)).count();
        assert!(singleton_cnt >= 3, "Expected >= 3 Singleton payoffs on Esther, got {singleton_cnt}");
        let lib = LibrarianBuild {
            unit_index: 0,
            name: "Esther".into(),
            pinned: false,
            is_reserve: false,
            is_locked: false,
            key_page_id: esther.id.clone(),
            key_page_instance_id: 1,
            attributed_donor_instances: vec![],
            attributed_passive_ids: vec![],
            attributed_passive_sources: vec![],
            deck,
            extra_decks: vec![],
        };
        let issues = validate_librarian_build(&lib, &db, Some(&esther));
        assert!(
            !issues.iter().any(|i| matches!(i, LegalityIssue::BrokenSingleton { .. })),
            "Unexpected Singleton legality issues: {issues:?}"
        );
    }

    #[test]
    fn pick_backup_floors_equips_all_valid_floors_for_teleport_boss() {
        use ruina_core::{EnemyUnitDef, StageWaveDef};
        use ruina_save::FloorSaveState;

        let mut db = GameDatabase::default();
        let kp = make_test_kp(250027, "Purple Tear", "Near", vec![], vec![250227], vec![]);
        db.enemy_key_pages.insert(kp.id.clone(), kp.clone());
        db.enemy_units.insert(
            LorId::vanilla(5001201),
            EnemyUnitDef {
                id: LorId::vanilla(5001201),
                name: "Iori".into(),
                book_id: kp.id.clone(),
                deck_id: LorId::vanilla(5001201),
                drop_table: vec![],
            },
        );
        let stage = StageDef {
            id: LorId::vanilla(50012),
            name: "The Purple Tear".into(),
            chapter: 6,
            floor_num: 3,
            is_creature: false,
            is_normal_invitation: false,
            map_info: String::new(),
            invitation_books: vec![],
            invitation_value: None,
            waves: vec![StageWaveDef {
                units: vec![LorId::vanilla(5001201)],
                available_number: 5,
            }],
            reward_books: vec![],
            floor_only: vec![],
            except_floor: vec![],
            condition_stages: vec![],
        };
        let mut snap = SaveSnapshot {
            version: "1".into(),
            chapter: 6,
            opened_sephirah: vec![
                Sephirah::Keter,
                Sephirah::Malkuth,
                Sephirah::Yesod,
                Sephirah::Hod,
                Sephirah::Netzach,
                Sephirah::Tiphereth,
                Sephirah::Chesed,
                Sephirah::Hokma,
            ],
            cleared_stages: HashMap::new(),
            unlocked_stages: vec![],
            unequipped_cards: HashMap::new(),
            total_owned_cards: HashMap::new(),
            owned_books: vec![],
            unburned_drop_books: HashMap::new(),
            drop_boxes: HashMap::new(),
            floors: HashMap::new(),
            story_seen: vec![],
            blue_primary_active: false,
            locked_ensemble_floors: vec![],
        };
        for &f in &snap.opened_sephirah.clone() {
            snap.floors.insert(
                f,
                FloorSaveState {
                    sephirah: f,
                    level: 5,
                    progress: 0,
                    mission_counts: HashMap::new(),
                    units: vec![],
                },
            );
        }
        let backups = pick_backup_floors(&db, &snap, Sephirah::Yesod, Some(&stage));
        for expected in [Sephirah::Keter, Sephirah::Malkuth, Sephirah::Hod, Sephirah::Netzach, Sephirah::Tiphereth] {
            assert!(backups.contains(&expected), "Expected teleport backup floor {expected:?} in {backups:?}");
        }
        assert!(!backups.contains(&Sephirah::Chesed), "Chesed is excluded by PassiveAbility_250227");
        assert!(!backups.contains(&Sephirah::Hokma), "Hokma is excluded by PassiveAbility_250227");
        assert!(!backups.contains(&Sephirah::Yesod), "Primary floor must not appear in backups");
    }

    #[test]
    fn copy_deck_stage_allows_dual_hauler_sustain() {
        let mut db = GameDatabase::default();
        let kp = make_test_kp(250026, "Carry", "Near", vec![], vec![], vec![]);
        db.key_pages.insert(kp.id.clone(), kp.clone());
        let donors = vec![
            (10, make_test_passive(240015, "Mind Hauler", "Recover 2 Stagger Resist on a successful attack", 2, CilMechanics { bp_heal: 2.0, ..CilMechanics::default() })),
            (11, make_test_passive(240016, "Health Hauler", "Recover 2 HP on a successful attack", 2, CilMechanics { hp_heal: 2.0, ..CilMechanics::default() })),
            (12, make_test_passive(250001, "Fervor", "Gain Strength at Emotion Level 3", 4, CilMechanics::default())),
        ];
        let mut owned_books = vec![OwnedBookInstance {
            book_id: kp.id.clone(),
            instance_id: 1,
            locked: false,
            equipped_to_book_instance_id: -1,
            donor_book_instance_ids: vec![],
            deck: vec![],
            passives: vec![],
            is_black_silence: false,
        }];
        for (inst, pd) in donors {
            let dkp = make_test_kp(350000 + inst, &pd.name, "Near", vec![], vec![pd.id.id], vec![]);
            db.passives.insert(pd.id.clone(), pd);
            db.key_pages.insert(dkp.id.clone(), dkp.clone());
            owned_books.push(OwnedBookInstance {
                book_id: dkp.id.clone(),
                instance_id: inst,
                locked: false,
                equipped_to_book_instance_id: -1,
                donor_book_instance_ids: vec![],
                deck: vec![],
                passives: vec![],
                is_black_silence: false,
            });
        }
        let mut locked = HashSet::from([1]);
        let (_, picked, _) = pick_best_passives(
            &db,
            &kp,
            6,
            &owned_books,
            &mut locked,
            &FloorBias::default(),
            [1.0; 3],
            Playstyle::SmartAuto,
            4,
            true,
            false,
            true,
            None,
        );
        let sustain_cnt = picked.iter().filter_map(|id| db.passives.get(id)).filter(|p| passive_is_pure_sustain(p)).count();
        assert_eq!(sustain_cnt, 2, "Expected both Health+Mind Hauler on dual-sustain copy-deck fight, got {picked:?}");
    }
}
