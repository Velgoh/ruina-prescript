use crate::optimizer::{
    deck_coherence_issues, deployable_librarians, evaluate_squad_score, optimize_floor_squad,
};
use ruina_core::{
    FloorSquad, GameDatabase, KeyPage, LorId, Playstyle, Rarity, Sephirah, StageDef,
};
use ruina_save::{OwnedBookInstance, SaveSnapshot};
use serde::{Deserialize, Serialize};
use std::collections::{HashMap, HashSet};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum GearGapVerdict {
    Ready,
    UpgradesAvailable,
    GearGapFarmRecommended,
}

impl GearGapVerdict {
    pub fn badge(self) -> &'static str {
        match self {
            Self::Ready => "READY",
            Self::UpgradesAvailable => "UPGRADES AVAILABLE",
            Self::GearGapFarmRecommended => "GEAR GAP — FARM RECOMMENDED",
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DropSource {
    pub book_id: LorId,
    pub book_name: String,
    pub stage_id: Option<LorId>,
    pub stage_name: String,
    pub chapter: i32,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct MissingKeyPage {
    pub id: LorId,
    pub name: String,
    pub chapter: i32,
    pub have: usize,
    pub need: usize,
    pub sources: Vec<DropSource>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct MissingPassive {
    pub passive_id: LorId,
    pub passive_name: String,
    pub cost: i32,
    pub source_kp_id: LorId,
    pub source_kp_name: String,
    pub sources: Vec<DropSource>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct MissingCombatPage {
    pub id: LorId,
    pub name: String,
    pub chapter: i32,
    pub have: usize,
    pub need: usize,
    pub missing: usize,
    pub sources: Vec<DropSource>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct GearGapReport {
    pub stage_id: LorId,
    pub stage_name: String,
    pub floor: Sephirah,
    pub deployable_librarians: usize,
    pub verdict: GearGapVerdict,
    pub verdict_summary: String,
    pub owned_score: f32,
    pub ideal_farmable_score: f32,
    pub score_delta: f32,
    pub gap_pct: f32,
    pub missing_key_pages: Vec<MissingKeyPage>,
    pub missing_passives: Vec<MissingPassive>,
    pub missing_combat_pages: Vec<MissingCombatPage>,
    pub future_locked_notes: Vec<String>,
    pub coherence_issues: Vec<String>,
}

fn find_stages_for_drop_book<'a>(db: &'a GameDatabase, book_id: &LorId) -> Vec<&'a StageDef> {
    let mut out: Vec<&'a StageDef> = db
        .stages
        .values()
        .filter(|s| {
            !s.is_creature
                && s.id.id > 1
                && (s.reward_books.contains(book_id)
                    || s.waves.iter().flat_map(|w| w.units.iter()).any(|uid| {
                        db.enemy_units
                            .get(uid)
                            .is_some_and(|eu| eu.drop_table.iter().any(|(_, b)| b == book_id))
                    }))
        })
        .collect();

    if out.is_empty()
        && book_id.package_id.is_empty()
        && book_id.id == 240023
        && let Some(stg) = db.stages.get(&LorId::vanilla(40008))
    {
        out.push(stg);
    }

    if out.is_empty()
        && let Some(bdef) = db.drop_books.get(book_id)
    {
        let bname = bdef.name.to_ascii_lowercase();
        let icon = bdef.book_icon.to_ascii_lowercase();
        for s in db.stages.values() {
            if s.is_creature || s.id.id <= 1 || s.chapter != bdef.chapter {
                continue;
            }
            let sname = s.name.to_ascii_lowercase();
            if (sname.len() >= 4 && bname.contains(&sname))
                || (!icon.is_empty()
                    && icon.len() >= 4
                    && s.map_info.to_ascii_lowercase().contains(&icon))
            {
                out.push(s);
            }
        }
    }

    out.sort_by_key(|s| (s.chapter, s.id.id));
    out.dedup_by_key(|s| s.id.clone());
    out
}

pub fn resolve_key_page_sources(db: &GameDatabase, kp_id: &LorId) -> Vec<DropSource> {
    let mut sources = Vec::new();
    for b in db.drop_books.values() {
        if !b.equip_drops.contains(kp_id) {
            continue;
        }
        let stages = find_stages_for_drop_book(db, &b.id);
        if stages.is_empty() {
            sources.push(DropSource {
                book_id: b.id.clone(),
                book_name: b.name.clone(),
                stage_id: None,
                stage_name: format!("Ch.{} Reception", b.chapter),
                chapter: b.chapter,
            });
        } else {
            for s in stages {
                sources.push(DropSource {
                    book_id: b.id.clone(),
                    book_name: b.name.clone(),
                    stage_id: Some(s.id.clone()),
                    stage_name: s.name.clone(),
                    chapter: s.chapter,
                });
            }
        }
    }
    for s in db.stages.values() {
        if s.id.is_vanilla()
            && (70001..=70010).contains(&s.id.id)
            && s.reward_books.contains(kp_id)
        {
            sources.push(DropSource {
                book_id: kp_id.clone(),
                book_name: format!("{} Reward", s.name),
                stage_id: Some(s.id.clone()),
                stage_name: s.name.clone(),
                chapter: s.chapter,
            });
        }
    }
    if sources.is_empty()
        && let Some(kp) = db.key_pages.get(kp_id)
        && kp.episode > 1
        && let Some(s) = db.stages.get(&LorId::vanilla(kp.episode))
    {
        sources.push(DropSource {
            book_id: kp_id.clone(),
            book_name: format!("Book of {}", kp.name),
            stage_id: Some(s.id.clone()),
            stage_name: s.name.clone(),
            chapter: s.chapter,
        });
    }
    sources.sort_by_key(|src| (src.chapter, src.stage_id.as_ref().map_or(i32::MAX, |id| id.id)));
    sources.dedup_by(|a, b| a.book_id == b.book_id && a.stage_id == b.stage_id);
    sources
}

pub fn resolve_combat_page_sources(db: &GameDatabase, cp_id: &LorId) -> Vec<DropSource> {
    let mut sources = Vec::new();
    for b in db.drop_books.values() {
        if !b.card_drops.contains(cp_id) {
            continue;
        }
        let stages = find_stages_for_drop_book(db, &b.id);
        if stages.is_empty() {
            sources.push(DropSource {
                book_id: b.id.clone(),
                book_name: b.name.clone(),
                stage_id: None,
                stage_name: format!("Ch.{} Reception", b.chapter),
                chapter: b.chapter,
            });
        } else {
            for s in stages {
                sources.push(DropSource {
                    book_id: b.id.clone(),
                    book_name: b.name.clone(),
                    stage_id: Some(s.id.clone()),
                    stage_name: s.name.clone(),
                    chapter: s.chapter,
                });
            }
        }
    }
    for s in db.stages.values() {
        if s.id.is_vanilla()
            && (70001..=70010).contains(&s.id.id)
            && s.reward_books.contains(cp_id)
        {
            sources.push(DropSource {
                book_id: cp_id.clone(),
                book_name: format!("{} Reward", s.name),
                stage_id: Some(s.id.clone()),
                stage_name: s.name.clone(),
                chapter: s.chapter,
            });
        }
    }
    sources.sort_by_key(|src| (src.chapter, src.stage_id.as_ref().map_or(i32::MAX, |id| id.id)));
    sources.dedup_by(|a, b| a.book_id == b.book_id && a.stage_id == b.stage_id);
    sources
}

pub fn format_drop_sources(sources: &[DropSource]) -> String {
    if sources.is_empty() {
        return "Check Book Burn / General Invitations".to_string();
    }
    sources
        .iter()
        .take(2)
        .map(|s| format!("{} ({})", s.book_name, s.stage_name))
        .collect::<Vec<_>>()
        .join(" / ")
}

fn key_page_copy_cap(kp: &KeyPage) -> usize {
    if kp.equip_limit > 0 {
        return kp.equip_limit as usize;
    }
    match kp.rarity {
        Rarity::Unique => 1,
        Rarity::Rare => 2,
        _ => 3,
    }
}

fn is_farmable_stage_for_target(
    snap: &SaveSnapshot,
    s: &StageDef,
    target_stage: &StageDef,
    known_farmable_books: &HashSet<LorId>,
) -> bool {
    if s.is_creature || s.id.id <= 1 {
        return false;
    }
    if s.id == target_stage.id && !snap.is_stage_cleared(&s.id) {
        return false;
    }
    if s.chapter > snap.chapter {
        return false;
    }
    if snap.is_stage_cleared(&s.id) || snap.unlocked_stages.contains(&s.id) {
        return true;
    }
    if s.is_normal_invitation {
        return true;
    }
    if !s
        .condition_stages
        .iter()
        .all(|cond| snap.is_stage_cleared(cond))
    {
        return false;
    }
    s.invitation_books.iter().all(|ib| {
        snap.unburned_drop_books.contains_key(ib)
            || snap.drop_boxes.contains_key(ib)
            || known_farmable_books.contains(ib)
    })
}

fn farmable_drop_books(
    db: &GameDatabase,
    snap: &SaveSnapshot,
    target_stage: &StageDef,
) -> HashSet<LorId> {
    let mut farmable: HashSet<LorId> = snap
        .unburned_drop_books
        .keys()
        .chain(snap.drop_boxes.keys())
        .filter(|id| db.drop_books.get(*id).is_none_or(|b| b.chapter <= snap.chapter))
        .cloned()
        .collect();

    for _ in 0..4 {
        let mut added = false;
        for b in db.drop_books.values() {
            if b.chapter > snap.chapter || farmable.contains(&b.id) {
                continue;
            }
            let reachable = find_stages_for_drop_book(db, &b.id)
                .into_iter()
                .any(|s| is_farmable_stage_for_target(snap, s, target_stage, &farmable));
            if reachable {
                farmable.insert(b.id.clone());
                added = true;
            }
        }
        if !added {
            break;
        }
    }
    farmable
}

const SYNTHETIC_BOOK_BASE: i32 = 900_000_000;

fn build_synthetic_snapshot(
    db: &GameDatabase,
    snap: &SaveSnapshot,
    farmable_books: Option<&HashSet<LorId>>,
    deploy_count: usize,
) -> (SaveSnapshot, HashMap<i32, LorId>) {
    let mut syn = snap.clone();
    let mut syn_kp_map = HashMap::new();
    let mut next_inst = syn
        .owned_books
        .iter()
        .map(|b| b.instance_id)
        .max()
        .unwrap_or(0)
        .saturating_add(1)
        .max(SYNTHETIC_BOOK_BASE);

    let mut owned_kp_counts: HashMap<LorId, usize> = HashMap::new();
    for b in &snap.owned_books {
        *owned_kp_counts.entry(b.book_id.clone()).or_insert(0) += 1;
    }

    let mut allowed_kps: HashSet<LorId> = HashSet::new();
    let mut allowed_cps: HashSet<LorId> = HashSet::new();
    if let Some(books) = farmable_books {
        for bid in books {
            if let Some(bdef) = db.drop_books.get(bid) {
                for kp_id in &bdef.equip_drops {
                    allowed_kps.insert(kp_id.clone());
                }
                for cp_id in &bdef.card_drops {
                    allowed_cps.insert(cp_id.clone());
                }
            }
        }
    } else {
        for kp in db.key_pages.values() {
            if kp.can_equip && !kp.is_enemy_only && kp.chapter <= 7 {
                allowed_kps.insert(kp.id.clone());
            }
        }
        for cp in db.combat_pages.values() {
            if cp.is_collectible {
                allowed_cps.insert(cp.id.clone());
            }
        }
    }

    let mut sorted_kps: Vec<&KeyPage> = allowed_kps
        .iter()
        .filter_map(|id| db.key_pages.get(id))
        .filter(|kp| kp.can_equip && !kp.is_enemy_only && !kp.options_fixed())
        .collect();
    sorted_kps.sort_by_key(|kp| kp.id.id);

    for kp in sorted_kps {
        let have = owned_kp_counts.get(&kp.id).copied().unwrap_or(0);
        let cap = key_page_copy_cap(kp);
        for _ in have..cap {
            let inst = next_inst;
            next_inst += 1;
            syn_kp_map.insert(inst, kp.id.clone());
            syn.owned_books.push(OwnedBookInstance {
                book_id: kp.id.clone(),
                instance_id: inst,
                locked: false,
                equipped_to_book_instance_id: -1,
                donor_book_instance_ids: Vec::new(),
                deck: Vec::new(),
                passives: Vec::new(),
                is_black_silence: false,
            });
        }
    }

    for cp_id in allowed_cps {
        if let Some(cp) = db.combat_pages.get(&cp_id)
            && cp.is_collectible
        {
            let target_cnt = cp.rarity.max_deck_copies() * deploy_count.max(1);
            let entry = syn.total_owned_cards.entry(cp_id).or_insert(0);
            if *entry < target_cnt {
                *entry = target_cnt;
            }
        }
    }

    (syn, syn_kp_map)
}

trait KeyPageFixedExt {
    fn options_fixed(&self) -> bool;
}

impl KeyPageFixedExt for KeyPage {
    fn options_fixed(&self) -> bool {
        matches!(self.id.id, 8 | 102)
    }
}

pub fn analyze_gear_gap(
    db: &GameDatabase,
    snap: &SaveSnapshot,
    owned_squad: &FloorSquad,
    seph: Sephirah,
    mode: Playstyle,
    target_stage: &StageDef,
    pinned_units: &[bool],
) -> GearGapReport {
    let deploy_count = deployable_librarians(snap, seph, Some(target_stage));
    let farmable_books = farmable_drop_books(db, snap, target_stage);
    let (farmable_snap, syn_kp_map) =
        build_synthetic_snapshot(db, snap, Some(&farmable_books), deploy_count);
    let ideal_opt = optimize_floor_squad(
        db,
        &farmable_snap,
        seph,
        mode,
        Some(target_stage),
        pinned_units,
        false,
    );

    let owned_score = evaluate_squad_score(db, owned_squad, snap, Some(target_stage), mode);
    let ideal_farmable_score = evaluate_squad_score(
        db,
        &ideal_opt.optimal_squad,
        &farmable_snap,
        Some(target_stage),
        mode,
    );
    let score_delta = (ideal_farmable_score - owned_score).max(0.0);
    let gap_pct = if ideal_farmable_score > 0.0 {
        (score_delta / ideal_farmable_score) * 100.0
    } else {
        0.0
    };

    let mut owned_kp_counts: HashMap<LorId, usize> = HashMap::new();
    let mut inst_to_kp: HashMap<i32, LorId> = HashMap::new();
    for b in &snap.owned_books {
        *owned_kp_counts.entry(b.book_id.clone()).or_insert(0) += 1;
        inst_to_kp.insert(b.instance_id, b.book_id.clone());
    }
    for (inst, kp_id) in &syn_kp_map {
        inst_to_kp.insert(*inst, kp_id.clone());
    }

    let mut needed_kp_counts: HashMap<LorId, usize> = HashMap::new();
    for lib in ideal_opt.optimal_squad.librarians.iter().filter(|l| !l.is_reserve) {
        *needed_kp_counts.entry(lib.key_page_id.clone()).or_insert(0) += 1;
    }

    let mut missing_key_pages = Vec::new();
    for (kp_id, need) in &needed_kp_counts {
        let have = owned_kp_counts.get(kp_id).copied().unwrap_or(0);
        if *need > have {
            let (name, chapter) = db
                .key_pages
                .get(kp_id)
                .map_or((format!("Key Page #{}", kp_id.id), 1), |kp| {
                    (kp.name.clone(), kp.chapter)
                });
            missing_key_pages.push(MissingKeyPage {
                id: kp_id.clone(),
                name,
                chapter,
                have,
                need: *need,
                sources: resolve_key_page_sources(db, kp_id),
            });
        }
    }
    missing_key_pages.sort_by(|a, b| b.chapter.cmp(&a.chapter).then(a.name.cmp(&b.name)));

    // Missing Passives: any attributed passive sourced from a synthetic (unowned/extra) donor instance
    let mut seen_passives: HashSet<(LorId, LorId)> = HashSet::new();
    let mut missing_passives = Vec::new();
    for lib in ideal_opt.optimal_squad.librarians.iter().filter(|l| !l.is_reserve) {
        for (pid, donor_inst) in &lib.attributed_passive_sources {
            if *donor_inst < SYNTHETIC_BOOK_BASE {
                continue;
            }
            let Some(donor_kp_id) = inst_to_kp.get(donor_inst) else {
                continue;
            };
            if !seen_passives.insert((pid.clone(), donor_kp_id.clone())) {
                continue;
            }
            let (passive_name, cost) = db
                .passives
                .get(pid)
                .map_or((format!("Passive #{}", pid.id), 2), |p| {
                    (p.name.clone(), p.cost)
                });
            let source_kp_name = db.book_name(donor_kp_id).to_string();
            missing_passives.push(MissingPassive {
                passive_id: pid.clone(),
                passive_name,
                cost,
                source_kp_id: donor_kp_id.clone(),
                source_kp_name,
                sources: resolve_key_page_sources(db, donor_kp_id),
            });
        }
    }
    missing_passives.sort_by(|a, b| b.cost.cmp(&a.cost).then(a.passive_name.cmp(&b.passive_name)));

    let mut needed_cards: HashMap<LorId, usize> = HashMap::new();
    for lib in ideal_opt.optimal_squad.librarians.iter().filter(|l| !l.is_reserve) {
        for cid in &lib.deck {
            *needed_cards.entry(cid.clone()).or_insert(0) += 1;
        }
    }
    let mut missing_combat_pages = Vec::new();
    for (cid, need) in needed_cards {
        let have = snap.total_owned_cards.get(&cid).copied().unwrap_or(0);
        if need > have {
            let (name, chapter) = db
                .combat_pages
                .get(&cid)
                .map_or((format!("Page #{}", cid.id), 1), |c| {
                    (c.name.clone(), c.chapter)
                });
            missing_combat_pages.push(MissingCombatPage {
                id: cid.clone(),
                name,
                chapter,
                have,
                need,
                missing: need - have,
                sources: resolve_combat_page_sources(db, &cid),
            });
        }
    }
    missing_combat_pages.sort_by(|a, b| {
        b.missing
            .cmp(&a.missing)
            .then(b.chapter.cmp(&a.chapter))
            .then(a.name.cmp(&b.name))
    });

    // Optional future-locked endgame upgrades note (strictly separated from farmable-now)
    let (endgame_snap, _) = build_synthetic_snapshot(db, snap, None, deploy_count);
    let endgame_opt = optimize_floor_squad(
        db,
        &endgame_snap,
        seph,
        mode,
        Some(target_stage),
        pinned_units,
        true,
    );
    let farmable_kp_ids: HashSet<LorId> = farmable_books
        .iter()
        .filter_map(|bid| db.drop_books.get(bid))
        .flat_map(|b| b.equip_drops.iter().cloned())
        .collect();
    let farmable_cp_ids: HashSet<LorId> = farmable_books
        .iter()
        .filter_map(|bid| db.drop_books.get(bid))
        .flat_map(|b| b.card_drops.iter().cloned())
        .collect();
    let mut future_locked_notes = Vec::new();
    for lib in endgame_opt.optimal_squad.librarians.iter().filter(|l| !l.is_reserve) {
        if !owned_kp_counts.contains_key(&lib.key_page_id)
            && !farmable_kp_ids.contains(&lib.key_page_id)
            && let Some(kp) = db.key_pages.get(&lib.key_page_id)
        {
            let note = format!("Key Page: {} (Ch.{})", kp.name, kp.chapter);
            if !future_locked_notes.contains(&note) {
                future_locked_notes.push(note);
            }
        }
        for cid in &lib.deck {
            if snap.total_owned_cards.get(cid).copied().unwrap_or(0) == 0
                && !farmable_cp_ids.contains(cid)
                && let Some(cp) = db.combat_pages.get(cid)
                && cp.is_collectible
                && !cp.is_only_page()
                && cp.chapter > snap.chapter
            {
                let note = format!("Combat Page: {} (Ch.{})", cp.name, cp.chapter);
                if !future_locked_notes.contains(&note) {
                    future_locked_notes.push(note);
                }
            }
        }
        if future_locked_notes.len() >= 5 {
            break;
        }
    }
    future_locked_notes.truncate(5);

    let mut coherence_issues = Vec::new();
    for lib in owned_squad.librarians.iter().filter(|l| !l.is_reserve) {
        let kp_opt = db.key_pages.get(&lib.key_page_id);
        for issue in deck_coherence_issues(db, kp_opt, &lib.attributed_passive_ids, &lib.deck) {
            coherence_issues.push(format!("{}: {issue}", lib.name));
        }
    }

    let nothing_missing = missing_key_pages.is_empty()
        && missing_passives.is_empty()
        && missing_combat_pages.is_empty();
    let base_verdict = if nothing_missing || gap_pct < 6.0 {
        GearGapVerdict::Ready
    } else if gap_pct < 18.0 {
        GearGapVerdict::UpgradesAvailable
    } else {
        GearGapVerdict::GearGapFarmRecommended
    };
    let verdict = if base_verdict == GearGapVerdict::Ready && !coherence_issues.is_empty() {
        GearGapVerdict::UpgradesAvailable
    } else {
        base_verdict
    };

    let verdict_summary = match verdict {
        GearGapVerdict::Ready => format!(
            "Your owned build scores {:.0} vs ideal farmable {:.0} ({:.1}% gap) — ready to fight with current gear.",
            owned_score, ideal_farmable_score, gap_pct
        ),
        GearGapVerdict::UpgradesAvailable if !coherence_issues.is_empty() => format!(
            "Owned score {:.0} vs ideal farmable {:.0} ({:.1}% gap) — {} deck coherence issue(s) detected: {}.",
            owned_score,
            ideal_farmable_score,
            gap_pct,
            coherence_issues.len(),
            coherence_issues.join("; ")
        ),
        GearGapVerdict::UpgradesAvailable => format!(
            "Owned score {:.0} vs ideal farmable {:.0} ({:.1}% gap, +{:.0} pts) — optional farm upgrades below.",
            owned_score, ideal_farmable_score, gap_pct, score_delta
        ),
        GearGapVerdict::GearGapFarmRecommended => format!(
            "Owned score {:.0} vs ideal farmable {:.0} ({:.1}% gap, +{:.0} pts) — farming the missing pages below is recommended before retrying.",
            owned_score, ideal_farmable_score, gap_pct, score_delta
        ),
    };

    GearGapReport {
        stage_id: target_stage.id.clone(),
        stage_name: target_stage.name.clone(),
        floor: seph,
        deployable_librarians: deploy_count,
        verdict,
        verdict_summary,
        owned_score,
        ideal_farmable_score,
        score_delta,
        gap_pct,
        missing_key_pages,
        missing_passives,
        missing_combat_pages,
        future_locked_notes,
        coherence_issues,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ruina_core::{
        BehaviourDetail, BehaviourType, CardRange, CilMechanics, CombatPage, DiceBehaviour,
        DropBookDef, EnemyUnitDef, PassiveDef, PassiveSlotSpec, ResistSet, StageWaveDef,
    };
    use ruina_save::{FloorSaveState, LibrarianSaveState};

    #[test]
    fn gear_gap_detects_missing_pages_and_excludes_uncleared_target_drops() {
        let mut db = GameDatabase::default();
        let p_str = PassiveDef {
            id: LorId::vanilla(8801),
            name: "Power Passive".into(),
            desc: "Slash Dice Power +2".into(),
            rarity: Rarity::Rare,
            cost: 4,
            inner_type: -1,
            can_give: true,
            is_enemy_only: false,
            mechanics: CilMechanics {
                slash_power: 2.0,
                ..CilMechanics::default()
            },
        };
        db.passives.insert(p_str.id.clone(), p_str.clone());

        let mk_kp = |id: i32, name: &str, ch: i32, hp: i32, sd: i32, passives: Vec<i32>| KeyPage {
            id: LorId::vanilla(id),
            text_id: id,
            name: name.into(),
            book_icon: String::new(),
            character_skin: String::new(),
            rarity: Rarity::Rare,
            chapter: ch,
            episode: 0,
            range_type: "Near".into(),
            hp,
            bp: 45,
            speed_min: 2,
            speed_max: 6,
            speed_dice: sd,
            passive_cost: 12,
            resists: ResistSet::default(),
            passives: passives
                .into_iter()
                .map(|pid| PassiveSlotSpec {
                    id: LorId::vanilla(pid),
                    unlock_level: 1,
                })
                .collect(),
            only_cards: vec![],
            categories: vec![],
            is_enemy_only: false,
            can_equip: true,
            equip_limit: 2,
        };
        let weak_kp = mk_kp(210001, "Weak Starter", 1, 35, 1, vec![]);
        let farm_kp = mk_kp(250001, "Farmable Carry", 6, 95, 2, vec![8801]);
        let target_kp = mk_kp(250099, "Target Boss Page", 6, 120, 2, vec![8801]);
        for k in [&weak_kp, &farm_kp, &target_kp] {
            db.key_pages.insert(k.id.clone(), k.clone());
        }

        let mk_card = |id: i32, name: &str, ch: i32, min: i32, max: i32, light: f32, draw: f32| CombatPage {
            id: LorId::vanilla(id),
            name: name.into(),
            artwork: String::new(),
            rarity: Rarity::Common,
            range: CardRange::Near,
            cost: 1,
            chapter: ch,
            priority: 0,
            script: String::new(),
            script_desc: String::new(),
            options: vec![],
            dice: vec![
                DiceBehaviour {
                    btype: BehaviourType::Atk,
                    detail: BehaviourDetail::Slash,
                    min,
                    max,
                    script: String::new(),
                    desc: String::new(),
                    mechanics: CilMechanics::default(),
                },
                DiceBehaviour {
                    btype: BehaviourType::Atk,
                    detail: BehaviourDetail::Slash,
                    min,
                    max,
                    script: String::new(),
                    desc: String::new(),
                    mechanics: CilMechanics::default(),
                },
            ],
            mechanics: CilMechanics {
                light_gain: light,
                draw_cards: draw,
                ..CilMechanics::default()
            },
            is_collectible: true,
            is_ego_or_special: false,
        };
        let weak_card = mk_card(100001, "Starter Slash", 1, 2, 4, 1.0, 1.0);
        let farm_card = mk_card(600001, "Ch6 Heavy Slash", 6, 6, 10, 0.0, 0.0);
        let farm_econ = mk_card(600002, "Ch6 Draw", 6, 5, 8, 1.0, 1.0);
        for c in [&weak_card, &farm_card, &farm_econ] {
            db.combat_pages.insert(c.id.clone(), c.clone());
        }

        let farm_book = DropBookDef {
            id: LorId::vanilla(250001),
            name: "Book of Farmable".into(),
            chapter: 6,
            book_icon: String::new(),
            equip_prob: 0.5,
            equip_drops: vec![farm_kp.id.clone()],
            card_drops: vec![farm_card.id.clone(), farm_econ.id.clone()],
        };
        let target_book = DropBookDef {
            id: LorId::vanilla(250099),
            name: "Book of Target Boss".into(),
            chapter: 6,
            book_icon: String::new(),
            equip_prob: 0.5,
            equip_drops: vec![target_kp.id.clone()],
            card_drops: vec![],
        };
        db.drop_books.insert(farm_book.id.clone(), farm_book.clone());
        db.drop_books.insert(target_book.id.clone(), target_book.clone());

        db.enemy_units.insert(
            LorId::vanilla(50001),
            EnemyUnitDef {
                id: LorId::vanilla(50001),
                name: "Farm Enemy".into(),
                book_id: farm_kp.id.clone(),
                deck_id: LorId::vanilla(0),
                drop_table: vec![(1.0, farm_book.id.clone())],
            },
        );
        db.enemy_units.insert(
            LorId::vanilla(50099),
            EnemyUnitDef {
                id: LorId::vanilla(50099),
                name: "Target Boss".into(),
                book_id: target_kp.id.clone(),
                deck_id: LorId::vanilla(0),
                drop_table: vec![(1.0, target_book.id.clone())],
            },
        );

        let farm_stage = StageDef {
            id: LorId::vanilla(50001),
            name: "Farm Reception".into(),
            chapter: 6,
            floor_num: 1,
            is_creature: false,
            is_normal_invitation: false,
            map_info: String::new(),
            invitation_books: vec![],
            invitation_value: None,
            waves: vec![StageWaveDef {
                units: vec![LorId::vanilla(50001)],
                available_number: 5,
            }],
            reward_books: vec![],
            floor_only: vec![],
            except_floor: vec![],
            condition_stages: vec![],
        };
        let target_stage = StageDef {
            id: LorId::vanilla(50099),
            name: "Target Wall".into(),
            chapter: 6,
            floor_num: 1,
            is_creature: false,
            is_normal_invitation: false,
            map_info: String::new(),
            invitation_books: vec![],
            invitation_value: None,
            waves: vec![StageWaveDef {
                units: vec![LorId::vanilla(50099)],
                available_number: 1,
            }],
            reward_books: vec![],
            floor_only: vec![],
            except_floor: vec![],
            condition_stages: vec![],
        };
        db.stages.insert(farm_stage.id.clone(), farm_stage);
        db.stages.insert(target_stage.id.clone(), target_stage.clone());

        let mut snap = SaveSnapshot {
            version: String::new(),
            chapter: 6,
            opened_sephirah: vec![Sephirah::Keter],
            cleared_stages: HashMap::from([(LorId::vanilla(50001), 1)]),
            unlocked_stages: vec![LorId::vanilla(50099)],
            unequipped_cards: HashMap::new(),
            total_owned_cards: HashMap::from([
                (weak_card.id.clone(), 9),
                (farm_card.id.clone(), 1),
            ]),
            owned_books: vec![OwnedBookInstance {
                book_id: weak_kp.id.clone(),
                instance_id: 10,
                locked: false,
                equipped_to_book_instance_id: -1,
                donor_book_instance_ids: vec![],
                deck: vec![],
                passives: vec![],
                is_black_silence: false,
            }],
            unburned_drop_books: HashMap::new(),
            drop_boxes: HashMap::new(),
            floors: HashMap::from([(
                Sephirah::Keter,
                FloorSaveState {
                    sephirah: Sephirah::Keter,
                    level: 4,
                    progress: 0,
                    mission_counts: HashMap::new(),
                    units: vec![LibrarianSaveState {
                        unit_index: 0,
                        name: "Roland".into(),
                        name_id: -1,
                        book_instance_id: 10,
                        default_deck: vec![],
                    }],
                },
            )]),
            story_seen: vec![],
            blue_primary_active: false,
            locked_ensemble_floors: vec![],
        };

        let owned_opt = optimize_floor_squad(
            &db,
            &snap,
            Sephirah::Keter,
            Playstyle::SmartAuto,
            Some(&target_stage),
            &[],
            false,
        );
        let report = analyze_gear_gap(
            &db,
            &snap,
            &owned_opt.optimal_squad,
            Sephirah::Keter,
            Playstyle::SmartAuto,
            &target_stage,
            &[],
        );
        assert_eq!(report.verdict, GearGapVerdict::GearGapFarmRecommended);
        assert!(
            report.missing_key_pages.iter().any(|k| k.id == farm_kp.id
                && k.sources.iter().any(|s| s.stage_name == "Farm Reception")),
            "Expected Farmable Carry with Farm Reception source, got {:?}",
            report.missing_key_pages
        );
        assert!(
            !report.missing_key_pages.iter().any(|k| k.id == target_kp.id),
            "Must NOT recommend farming the uncleared target stage itself"
        );
        assert!(
            report
                .missing_combat_pages
                .iter()
                .any(|c| c.id == farm_card.id && c.have == 1 && c.need == 3 && c.missing == 2),
            "Expected Ch6 Heavy Slash have=1/need=3/missing=2, got {:?}",
            report.missing_combat_pages
        );

        // Once player farms farm_kp + cards, verdict becomes Ready
        snap.owned_books.push(OwnedBookInstance {
            book_id: farm_kp.id.clone(),
            instance_id: 11,
            locked: false,
            equipped_to_book_instance_id: -1,
            donor_book_instance_ids: vec![],
            deck: vec![],
            passives: vec![],
            is_black_silence: false,
        });
        snap.total_owned_cards.insert(farm_card.id.clone(), 3);
        snap.total_owned_cards.insert(farm_econ.id.clone(), 3);
        let owned_after = optimize_floor_squad(
            &db,
            &snap,
            Sephirah::Keter,
            Playstyle::SmartAuto,
            Some(&target_stage),
            &[],
            false,
        );
        let rep_after = analyze_gear_gap(
            &db,
            &snap,
            &owned_after.optimal_squad,
            Sephirah::Keter,
            Playstyle::SmartAuto,
            &target_stage,
            &[],
        );
        assert_eq!(rep_after.verdict, GearGapVerdict::Ready);
    }

    #[test]
    fn farmable_drop_books_strictly_clamped_to_save_chapter() {
        let mut db = GameDatabase::default();
        let kp_ch5 = KeyPage {
            id: LorId::vanilla(240001),
            text_id: 240001,
            name: "Ch5 Page".into(),
            book_icon: String::new(),
            character_skin: String::new(),
            rarity: Rarity::Rare,
            chapter: 5,
            episode: 0,
            range_type: "Near".into(),
            hp: 90,
            bp: 45,
            speed_min: 2,
            speed_max: 6,
            speed_dice: 2,
            passive_cost: 10,
            resists: ResistSet::default(),
            passives: vec![],
            only_cards: vec![],
            categories: vec![],
            is_enemy_only: false,
            can_equip: true,
            equip_limit: 1,
        };
        let kp_ch6 = KeyPage {
            id: LorId::vanilla(250010),
            text_id: 250010,
            name: "Ch6 Future Page".into(),
            chapter: 6,
            hp: 130,
            ..kp_ch5.clone()
        };
        db.key_pages.insert(kp_ch5.id.clone(), kp_ch5.clone());
        db.key_pages.insert(kp_ch6.id.clone(), kp_ch6.clone());

        let book_ch5 = DropBookDef {
            id: LorId::vanilla(240001),
            name: "Book Ch5".into(),
            chapter: 5,
            book_icon: String::new(),
            equip_prob: 1.0,
            equip_drops: vec![kp_ch5.id.clone()],
            card_drops: vec![],
        };
        let book_ch6 = DropBookDef {
            id: LorId::vanilla(250010),
            name: "Book Ch6".into(),
            chapter: 6,
            book_icon: String::new(),
            equip_prob: 1.0,
            equip_drops: vec![kp_ch6.id.clone()],
            card_drops: vec![],
        };
        db.drop_books.insert(book_ch5.id.clone(), book_ch5.clone());
        db.drop_books.insert(book_ch6.id.clone(), book_ch6.clone());

        let mk_stage = |id: i32, name: &str, ch: i32, reward: LorId| StageDef {
            id: LorId::vanilla(id),
            name: name.into(),
            chapter: ch,
            floor_num: 1,
            is_creature: false,
            is_normal_invitation: false,
            map_info: String::new(),
            invitation_books: vec![],
            invitation_value: None,
            waves: vec![StageWaveDef {
                units: vec![],
                available_number: 3,
            }],
            reward_books: vec![reward],
            floor_only: vec![],
            except_floor: vec![],
            condition_stages: vec![],
        };
        let st_ch5 = mk_stage(40001, "Ch5 Stage", 5, book_ch5.id.clone());
        let st_ch6 = mk_stage(50001, "Ch6 Stage", 6, book_ch6.id.clone());
        db.stages.insert(st_ch5.id.clone(), st_ch5.clone());
        db.stages.insert(st_ch6.id.clone(), st_ch6.clone());

        let snap = SaveSnapshot {
            version: String::new(),
            chapter: 5,
            opened_sephirah: vec![Sephirah::Keter],
            cleared_stages: HashMap::from([(st_ch5.id.clone(), 1)]),
            unlocked_stages: vec![st_ch6.id.clone()],
            unequipped_cards: HashMap::new(),
            total_owned_cards: HashMap::new(),
            owned_books: vec![],
            unburned_drop_books: HashMap::from([(book_ch6.id.clone(), 1)]),
            drop_boxes: HashMap::new(),
            floors: HashMap::new(),
            story_seen: vec![],
            blue_primary_active: false,
            locked_ensemble_floors: vec![],
        };

        let farmable = farmable_drop_books(&db, &snap, &st_ch5);
        assert!(farmable.contains(&book_ch5.id));
        assert!(
            !farmable.contains(&book_ch6.id),
            "Ch.6 drop book must be clamped out when snap.chapter == 5"
        );
        assert!(!is_farmable_stage_for_target(&snap, &st_ch6, &st_ch5, &farmable));
    }
}
