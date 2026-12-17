use crate::burn_planner::BurnPlan;
use crate::monte_carlo::SimReport;
use ruina_core::{CombatPage, FloorSquad, GameDatabase, LorId, Sephirah, StageDef};
use ruina_save::SaveSnapshot;
use serde::{Deserialize, Serialize};
use std::collections::{HashMap, HashSet};

#[derive(Debug, Clone)]
pub struct HighlightedReception {
    pub stage_id: LorId,
    pub name: String,
    pub invitation_hint: String,
    pub kind: ReceptionKind,
    pub sephirah: Option<Sephirah>,
    pub chapter: i32,
    pub is_next: bool,
    pub is_cleared: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ReceptionKind {
    NextStory,
    AvailableAbno,
    ClearedStory,
    GeneralInvitation,
    LockedFuture,
}

impl ReceptionKind {
    pub fn badge(self) -> &'static str {
        match self {
            Self::NextStory => "NEXT STORY",
            Self::AvailableAbno => "ABNO READY",
            Self::ClearedStory => "CLEARED",
            Self::GeneralInvitation => "GENERAL",
            Self::LockedFuture => "LOCKED",
        }
    }
}

fn floor_level(snap: &SaveSnapshot, seph: Sephirah) -> i32 {
    snap.floors.get(&seph).map(|f| f.level).unwrap_or(1)
}

fn mission_target_book_id(seph: Sephirah, level: i32, mission_id: i32) -> Option<i32> {
    use Sephirah::*;
    match (seph, level, mission_id) {
        (Keter, 1, 2) => Some(200004),
        (Malkuth, 1, 1) => Some(200008),
        (Malkuth, 2, 3) => Some(99999),
        (Malkuth, 3, 1) => Some(230001),
        (Malkuth, 3, 2) => Some(230009),
        (Malkuth, 3, 3) => Some(230010),
        (Malkuth, 4, 1) => Some(240010),
        (Malkuth, 4, 2) => Some(240014),
        (Yesod, 1, 1) => Some(210002),
        (Yesod, 1, 2) => Some(210001),
        (Yesod, 2, 2) => Some(220007),
        (Yesod, 3, 1) => Some(230002),
        (Yesod, 3, 2) => Some(230003),
        (Yesod, 3, 3) => Some(230009),
        (Yesod, 4, 1) => Some(230013),
        (Yesod, 4, 2) => Some(240005),
        (Yesod, 4, 3) => Some(240018),
        (Hod, 1, 1) => Some(210004),
        (Hod, 2, 2) => Some(220009),
        (Hod, 3, 1) => Some(230001),
        (Hod, 3, 2) => Some(230007),
        (Hod, 4, 1) => Some(240001),
        (Hod, 4, 2) => Some(240022),
        (Netzach, 1, 1) => Some(220003),
        (Netzach, 2, 2) => Some(220013),
        (Netzach, 3, 1) => Some(230002),
        (Netzach, 3, 2) => Some(230007),
        (Netzach, 4, 1) => Some(230022),
        (Netzach, 4, 2) => Some(240008),
        (Netzach, 4, 3) => Some(240023),
        (Tiphereth, 1, 1) => Some(230015),
        (Tiphereth, 1, 2) => Some(230019),
        (Tiphereth, 2, 1) => Some(230013),
        (Tiphereth, 2, 2) => Some(230023),
        (Tiphereth, 3, 1) => Some(240023),
        (Tiphereth, 4, 2) => Some(250020),
        (Tiphereth, 4, 3) => Some(250021),
        (Gebura, 1, 1) => Some(240010),
        (Gebura, 1, 2) => Some(240001),
        (Gebura, 1, 3) => Some(240002),
        (Gebura, 2, 1) => Some(240014),
        (Gebura, 2, 2) => Some(240022),
        (Gebura, 2, 3) => Some(240019),
        (Gebura, 3, 2) => Some(250015),
        (Gebura, 4, 1) => Some(250022),
        (Chesed, 1, 1) => Some(240005),
        (Chesed, 1, 2) => Some(240006),
        (Chesed, 1, 3) => Some(240008),
        (Chesed, 2, 1) => Some(240014),
        (Chesed, 2, 2) => Some(240018),
        (Chesed, 2, 3) => Some(240015),
        (Chesed, 3, 1) => Some(250012),
        (Chesed, 3, 2) => Some(250013),
        (Chesed, 3, 3) => Some(250014),
        (Chesed, 4, 1) => Some(250016),
        (Chesed, 4, 2) => Some(250017),
        (Chesed, 4, 3) => Some(250026),
        (Binah, 1, 1) => Some(250003),
        (Binah, 1, 2) => Some(250005),
        (Binah, 1, 3) => Some(250004),
        (Binah, 2, 1) => Some(250020),
        (Binah, 2, 2) => Some(250021),
        (Binah, 3, 1) => Some(250022),
        (Binah, 3, 2) => Some(250026),
        (Binah, 3, 3) => Some(250027),
        (Binah, 4, 1) => Some(250035),
        (Binah, 4, 2) => Some(260001),
        (Hokma, 1, 1) => Some(250007),
        (Hokma, 1, 2) => Some(250010),
        (Hokma, 1, 3) => Some(250009),
        (Hokma, 1, 4) => Some(250008),
        (Hokma, 2, 1) => Some(250017),
        (Hokma, 2, 2) => Some(250018),
        (Hokma, 2, 3) => Some(250019),
        (Hokma, 3, 1) => Some(250029),
        (Hokma, 3, 2) => Some(250028),
        (Hokma, 4, 1) => Some(250037),
        (Hokma, 4, 2) => Some(260001),
        _ => None,
    }
}

fn mission_target_stage_id(seph: Sephirah, level: i32, mission_id: i32) -> Option<i32> {
    use Sephirah::*;
    match (seph, level, mission_id) {
        (Tiphereth, 2, 3) => Some(30008),
        (Tiphereth, 4, 1) => Some(50008),
        (Gebura, 3, 1) => Some(50006),
        _ => None,
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PrereqStep {
    pub stage_id: LorId,
    pub stage_name: String,
    pub drops_book_id: LorId,
    pub drops_book_name: String,
    pub uses_books: Vec<String>,
    pub already_owned_invite: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct BlockedGoalChain {
    pub goal_stage_id: LorId,
    pub goal_name: String,
    pub goal_badge: String,
    pub missing_books: Vec<String>,
    pub steps: Vec<PrereqStep>,
    pub note: Option<String>,
}

fn find_best_book_source<'a>(
    db: &'a GameDatabase,
    snap: &SaveSnapshot,
    book_id: &LorId,
) -> Option<&'a StageDef> {
    let rank = |s: &StageDef| {
        let inv_owned = s
            .invitation_books
            .iter()
            .all(|b| snap.unburned_drop_books.get(b).copied().unwrap_or(0) > 0);
        let reachable =
            snap.is_stage_cleared(&s.id) || snap.unlocked_stages.contains(&s.id);
        (
            u8::from(s.is_normal_invitation),
            u8::from(!inv_owned),
            u8::from(!reachable),
            s.chapter,
            s.id.id,
        )
    };
    if let Some(stg) = db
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
        .min_by_key(|s| rank(s))
    {
        return Some(stg);
    }

    // Fallback for multi-phase boss drops absent from Wave 1 static enemy drop tables
    if book_id.package_id.is_empty() && book_id.id == 240023
        && let Some(stg) = db.stages.get(&LorId::vanilla(40008))
    {
        return Some(stg);
    }
    if let Some(book_def) = db.drop_books.get(book_id) {
        let bname = book_def.name.to_ascii_lowercase();
        if let Some(stg) = db
            .stages
            .values()
            .filter(|s| {
                !s.is_creature
                    && s.id.id > 1
                    && s.name.len() >= 5
                    && bname.contains(&s.name.to_ascii_lowercase())
            })
            .min_by_key(|s| rank(s))
        {
            return Some(stg);
        }
    }
    None
}

fn collect_book_prereq_steps(
    db: &GameDatabase,
    snap: &SaveSnapshot,
    target_book: &LorId,
    visiting: &mut HashSet<LorId>,
    steps: &mut Vec<PrereqStep>,
) {
    if snap.unburned_drop_books.get(target_book).copied().unwrap_or(0) > 0
        || !visiting.insert(target_book.clone())
    {
        return;
    }
    if let Some(src) = find_best_book_source(db, snap, target_book) {
        let mut unique_invites: Vec<LorId> = Vec::new();
        for inv_bid in &src.invitation_books {
            if !unique_invites.contains(inv_bid) {
                unique_invites.push(inv_bid.clone());
            }
        }
        for inv_bid in &unique_invites {
            if snap.unburned_drop_books.get(inv_bid).copied().unwrap_or(0) == 0 {
                collect_book_prereq_steps(db, snap, inv_bid, visiting, steps);
            }
        }
        let uses_books = unique_invites
            .iter()
            .map(|b| {
                db.drop_books
                    .get(b)
                    .map(|d| d.name.clone())
                    .unwrap_or_else(|| format!("Book #{}", b.id))
            })
            .collect();
        let already_owned_invite = src
            .invitation_books
            .iter()
            .all(|b| snap.unburned_drop_books.get(b).copied().unwrap_or(0) > 0);
        if !steps
            .iter()
            .any(|st| st.stage_id == src.id && st.drops_book_id == *target_book)
        {
            steps.push(PrereqStep {
                stage_id: src.id.clone(),
                stage_name: src.name.clone(),
                drops_book_id: target_book.clone(),
                drops_book_name: db
                    .drop_books
                    .get(target_book)
                    .map(|d| d.name.clone())
                    .unwrap_or_else(|| format!("Book #{}", target_book.id)),
                uses_books,
                already_owned_invite,
            });
        }
    }
    visiting.remove(target_book);
}

/// Computes all books needed directly OR transitively for remaining story receptions,
/// incomplete floor missions, and uncleared Abnormality battles.
pub fn required_books_for_progression(
    db: &GameDatabase,
    snap: &SaveSnapshot,
) -> HashMap<LorId, (usize, Vec<String>)> {
    let mut reqs: HashMap<LorId, (usize, Vec<String>)> = HashMap::new();
    let add_req =
        |map: &mut HashMap<LorId, (usize, Vec<String>)>, bid: LorId, copies: usize, reason: String| {
            let entry = map.entry(bid).or_insert_with(|| (copies.max(1), Vec::new()));
            if copies > entry.0 {
                entry.0 = copies;
            }
            if !entry.1.contains(&reason) {
                entry.1.push(reason);
            }
        };

    // 1. Direct uncleared story invitations
    for stg in db.stages.values() {
        if stg.is_creature || stg.is_normal_invitation || stg.id.id <= 1 || snap.is_stage_cleared(&stg.id) {
            continue;
        }
        let mut counts: HashMap<&LorId, usize> = HashMap::new();
        for bid in &stg.invitation_books {
            *counts.entry(bid).or_insert(0) += 1;
        }
        let reason = format!("{} (Ch.{} Story)", stg.name, stg.chapter);
        for (bid, cnt) in counts {
            add_req(&mut reqs, bid.clone(), cnt, reason.clone());
        }
    }

    // 2. Incomplete floor missions & uncleared Abnormalities on unlocked floors
    for &seph in &Sephirah::ALL {
        if !snap.opened_sephirah.contains(&seph) {
            continue;
        }
        let cur_lvl = floor_level(snap, seph);
        for fl in &db.floor_levels {
            if fl.sephirah != seph || fl.level < cur_lvl {
                continue;
            }
            let abno_id = LorId::vanilla(fl.stage_id);
            if snap.is_stage_cleared(&abno_id) {
                continue;
            }
            if seph == Sephirah::Malkuth && fl.level >= 5 {
                continue;
            }
            let Some(quests) = db.floor_quests.get(&(seph, fl.level)) else {
                continue;
            };
            let abno_name = db
                .stages
                .get(&abno_id)
                .map(|s| s.name.as_str())
                .unwrap_or("Abnormality");
            let reason = format!("{} Lv{} Abno ({})", seph.short_name(), fl.level, abno_name);
            for (mid, goal) in quests {
                let saved = if fl.level == cur_lvl {
                    snap.floors
                        .get(&seph)
                        .and_then(|f| f.mission_counts.get(mid))
                        .copied()
                        .unwrap_or(0)
                } else {
                    0
                };
                if saved >= *goal {
                    continue;
                }
                if let Some(bid) = mission_target_book_id(seph, fl.level, *mid) {
                    if bid != 99999 {
                        add_req(&mut reqs, LorId::vanilla(bid), (*goal).max(1) as usize, reason.clone());
                    }
                } else if let Some(req_sid) = mission_target_stage_id(seph, fl.level, *mid)
                    && let Some(req_stg) = db.stages.get(&LorId::vanilla(req_sid))
                    && !snap.is_stage_cleared(&req_stg.id)
                {
                    let mut counts: HashMap<&LorId, usize> = HashMap::new();
                    for inv_bid in &req_stg.invitation_books {
                        *counts.entry(inv_bid).or_insert(0) += 1;
                    }
                    let stg_reason = format!("{} -> {}", req_stg.name, reason);
                    for (inv_bid, cnt) in counts {
                        add_req(&mut reqs, inv_bid.clone(), cnt, stg_reason.clone());
                    }
                }
            }
        }
    }

    // 3. Transitive upstream invitation books for any required book not yet owned in enough copies
    for _ in 0..8 {
        let mut keys: Vec<LorId> = reqs.keys().cloned().collect();
        keys.sort_by_key(|k| k.id);
        let mut changed = false;
        for bid in keys {
            let Some((need, reasons)) = reqs.get(&bid).cloned() else {
                continue;
            };
            let owned = snap.unburned_drop_books.get(&bid).copied().unwrap_or(0);
            if owned >= need {
                continue;
            }
            let Some(src) = find_best_book_source(db, snap, &bid) else {
                continue;
            };
            let Some(primary_reason) = reasons.first() else {
                continue;
            };
            let mut counts: HashMap<&LorId, usize> = HashMap::new();
            for inv_bid in &src.invitation_books {
                *counts.entry(inv_bid).or_insert(0) += 1;
            }
            let chain_reason = format!("{} -> {}", src.name, primary_reason);
            for (inv_bid, cnt) in counts {
                let prev = reqs.get(inv_bid).map(|(c, r)| (*c, r.len()));
                add_req(&mut reqs, inv_bid.clone(), cnt, chain_reason.clone());
                let now = reqs.get(inv_bid).map(|(c, r)| (*c, r.len()));
                if now != prev {
                    changed = true;
                }
            }
        }
        if !changed {
            break;
        }
    }

    for (_, reasons) in reqs.values_mut() {
        reasons.sort();
        reasons.dedup();
    }
    reqs
}

/// Resolves ordered re-farm steps if `stage_id` (Abnormality or Story) is missing required books.
pub fn resolve_stage_prereq_chain(
    db: &GameDatabase,
    snap: &SaveSnapshot,
    stage_id: &LorId,
) -> Option<BlockedGoalChain> {
    let stg = db.stages.get(stage_id)?;
    if snap.is_stage_cleared(stage_id) {
        return None;
    }

    if let Some(fl) = db.floor_levels.iter().find(|f| f.stage_id == stage_id.id) {
        let cur_lvl = floor_level(snap, fl.sephirah);
        if !snap.opened_sephirah.contains(&fl.sephirah) || fl.level != cur_lvl {
            return None;
        }
        if fl.sephirah == Sephirah::Malkuth && fl.level >= 5 {
            return None;
        }
        let quests = db.floor_quests.get(&(fl.sephirah, fl.level))?;
        let mut missing_books = Vec::new();
        let mut steps = Vec::new();
        let mut visiting = HashSet::new();
        let mut non_book_incomplete = false;
        for (mid, goal) in quests {
            let saved = snap
                .floors
                .get(&fl.sephirah)
                .and_then(|f| f.mission_counts.get(mid))
                .copied()
                .unwrap_or(0);
            let cur = effective_mission_count(snap, fl.sephirah, fl.level, *mid, saved, *goal);
            if cur >= *goal {
                continue;
            }
            if let Some(bid) = mission_target_book_id(fl.sephirah, fl.level, *mid) {
                if bid == 99999 {
                    non_book_incomplete = true;
                } else {
                    let b_lor = LorId::vanilla(bid);
                    let bname = db
                        .drop_books
                        .get(&b_lor)
                        .map(|d| d.name.clone())
                        .unwrap_or_else(|| format!("Book #{bid}"));
                    if !missing_books.contains(&bname) {
                        missing_books.push(bname);
                    }
                    collect_book_prereq_steps(db, snap, &b_lor, &mut visiting, &mut steps);
                }
            } else if let Some(req_sid) = mission_target_stage_id(fl.sephirah, fl.level, *mid)
                && let Some(req_stg) = db.stages.get(&LorId::vanilla(req_sid))
            {
                missing_books.push(format!("Clear {}", req_stg.name));
                for inv_bid in &req_stg.invitation_books {
                    collect_book_prereq_steps(db, snap, inv_bid, &mut visiting, &mut steps);
                }
            } else {
                non_book_incomplete = true;
            }
        }
        if missing_books.is_empty() && steps.is_empty() && !non_book_incomplete {
            return None;
        }
        let note = non_book_incomplete.then(|| {
            format!(
                "{} Lv{} also has non-book floor/chapter missions incomplete.",
                fl.sephirah.short_name(),
                fl.level
            )
        });
        return Some(BlockedGoalChain {
            goal_stage_id: stage_id.clone(),
            goal_name: format!("{} ({})", stg.name, fl.sephirah.short_name()),
            goal_badge: format!("{} Lv{} Abno", fl.sephirah.short_name(), fl.level),
            missing_books,
            steps,
            note,
        });
    }

    if stg.is_creature || stg.is_normal_invitation || stg.id.id <= 1 || stg.invitation_books.is_empty() {
        return None;
    }
    let mut missing_books = Vec::new();
    let mut steps = Vec::new();
    let mut visiting = HashSet::new();
    for bid in &stg.invitation_books {
        if snap.unburned_drop_books.get(bid).copied().unwrap_or(0) == 0 {
            let bname = db
                .drop_books
                .get(bid)
                .map(|d| d.name.clone())
                .unwrap_or_else(|| format!("Book #{}", bid.id));
            if !missing_books.contains(&bname) {
                missing_books.push(bname);
            }
            collect_book_prereq_steps(db, snap, bid, &mut visiting, &mut steps);
        }
    }
    if missing_books.is_empty() {
        return None;
    }
    Some(BlockedGoalChain {
        goal_stage_id: stage_id.clone(),
        goal_name: stg.name.clone(),
        goal_badge: format!("Ch.{} Story", stg.chapter),
        missing_books,
        steps,
        note: None,
    })
}

/// Lists blocked current-floor Abnormalities and current-chapter Story fights missing required books.
pub fn compute_blocked_prereq_chains(
    db: &GameDatabase,
    snap: &SaveSnapshot,
) -> Vec<BlockedGoalChain> {
    let mut out = Vec::new();
    for &seph in &Sephirah::ALL {
        if !snap.opened_sephirah.contains(&seph) {
            continue;
        }
        let cur_lvl = floor_level(snap, seph);
        if let Some(fl) = db
            .floor_levels
            .iter()
            .find(|f| f.sephirah == seph && f.level == cur_lvl)
            && let Some(chain) = resolve_stage_prereq_chain(db, snap, &LorId::vanilla(fl.stage_id))
            && (!chain.missing_books.is_empty() || !chain.steps.is_empty())
        {
            out.push(chain);
        }
    }

    let mut story: Vec<&StageDef> = db
        .stages
        .values()
        .filter(|s| {
            !s.is_creature
                && !s.is_normal_invitation
                && s.id.id > 1
                && s.chapter <= snap.chapter
                && !snap.is_stage_cleared(&s.id)
        })
        .collect();
    story.sort_by_key(|s| (s.chapter, s.id.id));
    for s in story {
        if let Some(chain) = resolve_stage_prereq_chain(db, snap, &s.id)
            && !chain.steps.is_empty()
        {
            out.push(chain);
        }
    }
    out
}

/// Resolves missing invitation book chains for any stage (including already-cleared Strengthen fights).
pub fn resolve_invite_chain_for_stage(
    db: &GameDatabase,
    snap: &SaveSnapshot,
    stage_id: &LorId,
) -> Option<BlockedGoalChain> {
    if let Some(ch) = resolve_stage_prereq_chain(db, snap, stage_id) {
        return Some(ch);
    }
    let stg = db.stages.get(stage_id)?;
    if stg.is_creature || stg.is_normal_invitation || stg.id.id <= 1 || stg.invitation_books.is_empty() {
        return None;
    }
    let mut missing_books = Vec::new();
    let mut steps = Vec::new();
    let mut visiting = HashSet::new();
    for bid in &stg.invitation_books {
        if snap.unburned_drop_books.get(bid).copied().unwrap_or(0) == 0 {
            let bname = db
                .drop_books
                .get(bid)
                .map(|d| d.name.clone())
                .unwrap_or_else(|| format!("Book #{}", bid.id));
            if !missing_books.contains(&bname) {
                missing_books.push(bname);
            }
            collect_book_prereq_steps(db, snap, bid, &mut visiting, &mut steps);
        }
    }
    if missing_books.is_empty() {
        return None;
    }
    Some(BlockedGoalChain {
        goal_stage_id: stage_id.clone(),
        goal_name: stg.name.clone(),
        goal_badge: format!("Ch.{} Re-Invite", stg.chapter),
        missing_books,
        steps,
        note: None,
    })
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum StrengthenTier {
    PowerUpgrade,
    Collection,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct StrengthenTarget {
    pub stage_id: LorId,
    pub stage_name: String,
    pub chapter: i32,
    pub tier: StrengthenTier,
    pub is_general_invitation: bool,
    pub missing_key_pages: Vec<String>,
    pub missing_combat_pages: Vec<String>,
    pub collected_rewards: usize,
    pub total_rewards: usize,
    pub has_invite_now: bool,
    pub invite_hint: String,
}

fn stage_drop_books(db: &GameDatabase, s: &StageDef) -> Vec<LorId> {
    let mut out = Vec::new();
    for bid in &s.reward_books {
        if !out.contains(bid) {
            out.push(bid.clone());
        }
    }
    for w in &s.waves {
        for uid in &w.units {
            if let Some(eu) = db.enemy_units.get(uid) {
                for (_, bid) in &eu.drop_table {
                    if !out.contains(bid) {
                        out.push(bid.clone());
                    }
                }
            }
        }
    }
    if s.id.package_id.is_empty() && s.id.id == 40008 {
        let crying_book = LorId::vanilla(240023);
        if db.drop_books.contains_key(&crying_book) && !out.contains(&crying_book) {
            out.push(crying_book);
        }
    }
    out
}

/// Lists unlocked/cleared/available receptions that still drop unowned Key Pages or Combat Pages
/// across two tiers: Tier 1 (Power Upgrades) and Tier 2 (Complete Collection until 100%).
pub fn compute_strengthen_targets(
    db: &GameDatabase,
    snap: &SaveSnapshot,
) -> Vec<StrengthenTarget> {
    let mut out = Vec::new();
    for s in db.stages.values() {
        if s.is_creature || s.id.id <= 1 {
            continue;
        }
        let inv_owned_or_seen = !s.invitation_books.is_empty()
            && s.invitation_books
                .iter()
                .all(|b| snap.unburned_drop_books.contains_key(b) || snap.drop_boxes.contains_key(b));
        let available = snap.is_stage_cleared(&s.id)
            || snap.unlocked_stages.contains(&s.id)
            || (s.is_normal_invitation && s.chapter <= snap.chapter)
            || (s.chapter <= snap.chapter && inv_owned_or_seen);
        if !available {
            continue;
        }

        let mut eq_ids = Vec::new();
        let mut cp_ids = Vec::new();
        for bid in stage_drop_books(db, s) {
            let Some(bdef) = db.drop_books.get(&bid) else {
                continue;
            };
            for kp_id in &bdef.equip_drops {
                if !eq_ids.contains(kp_id) {
                    eq_ids.push(kp_id.clone());
                }
            }
            for cp_id in &bdef.card_drops {
                if !cp_ids.contains(cp_id) {
                    cp_ids.push(cp_id.clone());
                }
            }
        }

        let mut total_rewards = 0usize;
        let mut collected_rewards = 0usize;
        let mut missing_key_pages = Vec::new();
        let mut missing_combat_pages = Vec::new();
        let mut has_power_upgrade = false;

        for kp_id in &eq_ids {
            total_rewards += 1;
            if snap.owned_books.iter().any(|ob| &ob.book_id == kp_id) {
                collected_rewards += 1;
            } else {
                let (name, is_upgrade) = db.key_pages.get(kp_id).map_or_else(
                    || (format!("Key Page #{}", kp_id.id), false),
                    |kp| {
                        (
                            kp.name.clone(),
                            kp.chapter >= (snap.chapter - 1).max(1)
                                || kp.rarity >= ruina_core::Rarity::Rare
                                || kp.speed_dice >= 2,
                        )
                    },
                );
                missing_key_pages.push(name);
                if is_upgrade {
                    has_power_upgrade = true;
                }
            }
        }

        for cp_id in &cp_ids {
            total_rewards += 1;
            let owned_cnt = snap.total_owned_cards.get(cp_id).copied().unwrap_or(0);
            let cp_opt = db.combat_pages.get(cp_id);
            let cap = cp_opt.map(|c| c.rarity.max_deck_copies()).unwrap_or(3);
            if owned_cnt == 0 {
                let (name, is_upgrade) = cp_opt.map_or_else(
                    || (format!("Page #{}", cp_id.id), false),
                    |c| {
                        (
                            c.name.clone(),
                            c.chapter >= (snap.chapter - 1).max(1)
                                && c.rarity >= ruina_core::Rarity::Uncommon,
                        )
                    },
                );
                missing_combat_pages.push(name);
                if is_upgrade {
                    has_power_upgrade = true;
                }
            } else if owned_cnt < cap
                && let Some(c) = cp_opt
                && c.chapter >= snap.chapter
                && c.rarity >= ruina_core::Rarity::Rare
            {
                missing_combat_pages.push(format!("{} ({}/{})", c.name, owned_cnt, cap));
                has_power_upgrade = true;
            } else {
                collected_rewards += 1;
            }
        }

        if total_rewards == 0 || (missing_key_pages.is_empty() && missing_combat_pages.is_empty()) {
            continue;
        }
        let tier = if has_power_upgrade && s.chapter >= (snap.chapter - 1).max(1) {
            StrengthenTier::PowerUpgrade
        } else {
            StrengthenTier::Collection
        };
        let has_invite_now = s.is_normal_invitation
            || s.invitation_books
                .iter()
                .all(|b| snap.unburned_drop_books.get(b).copied().unwrap_or(0) > 0);
        out.push(StrengthenTarget {
            stage_id: s.id.clone(),
            stage_name: s.name.clone(),
            chapter: s.chapter,
            tier,
            is_general_invitation: s.is_normal_invitation,
            missing_key_pages,
            missing_combat_pages,
            collected_rewards,
            total_rewards,
            has_invite_now,
            invite_hint: format_invitation_hint(db, s, &format!("Ch.{}", s.chapter)),
        });
    }

    out.sort_by_key(|t| {
        (
            u8::from(t.tier == StrengthenTier::Collection),
            std::cmp::Reverse(t.chapter),
            std::cmp::Reverse(t.missing_key_pages.len()),
            std::cmp::Reverse(t.missing_combat_pages.len()),
            t.stage_id.id,
        )
    });
    out
}

/// Evaluates LoR's dynamic `QuestMissionScript_*` logic alongside saved mission counters.
fn effective_mission_count(
    snap: &SaveSnapshot,
    seph: Sephirah,
    level: i32,
    mission_id: i32,
    saved: i32,
    goal: i32,
) -> i32 {
    use Sephirah::*;
    match (seph, level, mission_id) {
        // Keter rank & floor-unlock missions (compute live in QuestMissionScript_keter*)
        (Keter, 2, 1) => [Malkuth, Yesod, Hod, Netzach]
            .iter()
            .filter(|s| snap.opened_sephirah.contains(s))
            .count() as i32,
        (Keter, 2, 2) => i32::from(snap.chapter >= 2),
        (Keter, 2, 3) => i32::from(snap.chapter >= 3),
        (Keter, 3, 1) => [Tiphereth, Gebura, Chesed]
            .iter()
            .filter(|s| snap.opened_sephirah.contains(s))
            .count() as i32,
        (Keter, 3, 2) => i32::from(snap.chapter >= 4),
        (Keter, 3, 3) => i32::from(snap.chapter >= 5),
        (Keter, 4, 1) => [Binah, Hokma]
            .iter()
            .filter(|s| snap.opened_sephirah.contains(s))
            .count() as i32,
        (Keter, 4, 2) => i32::from(snap.chapter >= 6),
        (Keter, 5, 1) => i32::from(snap.chapter >= 1000),

        // Cross-floor level prerequisites
        (Yesod, 2, 3) => i32::from(floor_level(snap, Malkuth) >= 3),
        (Hod, 2, 3) => i32::from(floor_level(snap, Yesod) >= 3),
        (Netzach, 2, 3) => i32::from(floor_level(snap, Hod) >= 3),
        (Yesod, 5, 1) => i32::from(floor_level(snap, Malkuth) >= 6),
        (Hod, 5, 1) => i32::from(floor_level(snap, Yesod) >= 6),
        (Netzach, 5, 1) => i32::from(floor_level(snap, Hod) >= 6),
        (Tiphereth, 5, 1) => i32::from(floor_level(snap, Malkuth) >= 6),
        (Gebura, 5, 1) => i32::from(floor_level(snap, Tiphereth) >= 6),
        (Chesed, 5, 1) => i32::from(floor_level(snap, Gebura) >= 6),
        (Binah, 4, 3) => i32::from(floor_level(snap, Chesed) >= 6),
        (Binah, 4, 4) => i32::from(floor_level(snap, Keter) >= 5),
        (Hokma, 4, 3) => i32::from(floor_level(snap, Netzach) >= 6),
        (Hokma, 4, 4) => i32::from(floor_level(snap, Keter) >= 5),

        // Dynamic battle clear missions (QuestMissionScriptBase_Battle)
        (seph, level, mission_id) if mission_target_stage_id(seph, level, mission_id).is_some() => {
            let req_sid = mission_target_stage_id(seph, level, mission_id).unwrap_or(0);
            let clears = snap.cleared_stages.get(&LorId::vanilla(req_sid)).copied().unwrap_or(0);
            saved.min(goal).max(clears)
        }

        _ => {
            if let Some(book_id) = mission_target_book_id(seph, level, mission_id) {
                let owned = snap
                    .unburned_drop_books
                    .get(&LorId::vanilla(book_id))
                    .copied()
                    .unwrap_or(0) as i32;
                saved.min(goal).max(owned)
            } else {
                saved
            }
        }
    }
}

/// Returns `(ready, done_missions, total_missions)` for a floor's current Abnormality stage.
pub fn floor_abno_readiness(
    db: &GameDatabase,
    snap: &SaveSnapshot,
    seph: Sephirah,
    level: i32,
) -> (bool, usize, usize) {
    let Some(quests) = db.floor_quests.get(&(seph, level)) else {
        return (true, 0, 0);
    };
    if seph == Sephirah::Malkuth && level >= 5 {
        return (true, quests.len(), quests.len());
    }
    let counts = snap
        .floors
        .get(&seph)
        .map(|f| &f.mission_counts);
    let mut done = 0usize;
    for (mid, goal) in quests {
        let saved = counts.and_then(|c| c.get(mid)).copied().unwrap_or(0);
        let cur = effective_mission_count(snap, seph, level, *mid, saved, *goal);
        if cur >= *goal {
            done += 1;
        }
    }
    (done == quests.len(), done, quests.len())
}

/// Returns a short status string for the next uncompleted Abnormality battle on `seph` if any.
pub fn next_floor_abno_note(
    db: &GameDatabase,
    snap: &SaveSnapshot,
    seph: Sephirah,
) -> Option<String> {
    if !snap.opened_sephirah.contains(&seph) {
        return None;
    }
    let cur_lvl = snap.floors.get(&seph).map(|f| f.level).unwrap_or(1);
    let fl = db
        .floor_levels
        .iter()
        .find(|f| f.sephirah == seph && f.level == cur_lvl)?;
    let stg = db.stages.get(&LorId::vanilla(fl.stage_id))?;
    let (ready, done, total) = floor_abno_readiness(db, snap, seph, cur_lvl);
    if ready {
        Some(format!("{} Abnormality Ready: {}", seph.short_name(), stg.name))
    } else if total > 0 {
        Some(format!(
            "{} Lv{} Abno ({}) — {}/{} floor missions complete",
            seph.short_name(),
            cur_lvl,
            stg.name,
            done,
            total
        ))
    } else {
        None
    }
}

fn format_invitation_hint(db: &GameDatabase, s: &StageDef, prefix: &str) -> String {
    if !s.invitation_books.is_empty() {
        let names: Vec<&str> = s
            .invitation_books
            .iter()
            .map(|bid| {
                db.drop_books
                    .get(bid)
                    .map(|b| b.name.as_str())
                    .unwrap_or("Required Book")
            })
            .collect();
        return format!("{prefix} · Needs {}", names.join(" + "));
    }
    if let Some((val, num)) = s.invitation_value {
        return format!("{prefix} · General Invitation ({num} book(s), value {val}+)");
    }
    prefix.to_string()
}

pub fn classify_receptions(
    db: &GameDatabase,
    snap: &SaveSnapshot,
    show_spoilers: bool,
) -> Vec<HighlightedReception> {
    let mut out = Vec::new();

    // Index all creature stages by stage_id -> (sephirah, required_floor_level)
    let mut abno_map: HashMap<i32, (Sephirah, i32)> = HashMap::new();
    for fl in &db.floor_levels {
        abno_map.insert(fl.stage_id, (fl.sephirah, fl.level));
    }

    let mut stages: Vec<&StageDef> = db.stages.values().collect();
    stages.sort_by_key(|s| (s.is_creature, s.is_normal_invitation, s.chapter, s.id.id));

    let mut first_next_story_assigned = false;

    for s in stages {
        // 1. Abnormality / Floor Realization stages: progression is tracked via floor.level + QuestInfo
        if s.is_creature || abno_map.contains_key(&s.id.id) {
            if let Some(&(seph, req_lvl)) = abno_map.get(&s.id.id) {
                let opened = snap.opened_sephirah.contains(&seph);
                let cur_lvl = snap.floors.get(&seph).map(|f| f.level).unwrap_or(1);

                if opened && (req_lvl < cur_lvl || snap.is_stage_cleared(&s.id)) {
                    out.push(HighlightedReception {
                        stage_id: s.id.clone(),
                        name: format!("{} ({})", s.name, seph.short_name()),
                        invitation_hint: format!("{} Lv{req_lvl} Abnormality (Cleared)", seph.short_name()),
                        kind: ReceptionKind::ClearedStory,
                        sephirah: Some(seph),
                        chapter: s.chapter,
                        is_next: false,
                        is_cleared: true,
                    });
                } else if opened && req_lvl == cur_lvl {
                    let (ready, done, total) = floor_abno_readiness(db, snap, seph, req_lvl);
                    if ready {
                        let kind_lbl = if req_lvl >= 5
                            || (matches!(seph, Sephirah::Binah | Sephirah::Hokma) && req_lvl == 4)
                        {
                            "Realization"
                        } else {
                            "Abnormality"
                        };
                        out.push(HighlightedReception {
                            stage_id: s.id.clone(),
                            name: format!("{} ({})", s.name, seph.short_name()),
                            invitation_hint: format!("{} Lv{req_lvl} {kind_lbl} — Ready!", seph.short_name()),
                            kind: ReceptionKind::AvailableAbno,
                            sephirah: Some(seph),
                            chapter: s.chapter,
                            is_next: true,
                            is_cleared: false,
                        });
                    } else if show_spoilers {
                        out.push(HighlightedReception {
                            stage_id: s.id.clone(),
                            name: format!("{} ({})", s.name, seph.short_name()),
                            invitation_hint: format!(
                                "{} Lv{req_lvl} — Needs {done}/{total} floor missions",
                                seph.short_name()
                            ),
                            kind: ReceptionKind::LockedFuture,
                            sephirah: Some(seph),
                            chapter: s.chapter,
                            is_next: false,
                            is_cleared: false,
                        });
                    }
                } else if show_spoilers {
                    out.push(HighlightedReception {
                        stage_id: s.id.clone(),
                        name: format!("{} ({})", s.name, seph.short_name()),
                        invitation_hint: format!("{} Lv{req_lvl} (Locked)", seph.short_name()),
                        kind: ReceptionKind::LockedFuture,
                        sephirah: Some(seph),
                        chapter: s.chapter,
                        is_next: false,
                        is_cleared: false,
                    });
                }
            } else if snap.is_stage_cleared(&s.id) || show_spoilers {
                let cleared = snap.is_stage_cleared(&s.id);
                out.push(HighlightedReception {
                    stage_id: s.id.clone(),
                    name: s.name.clone(),
                    invitation_hint: "Abnormality / Realization".into(),
                    kind: if cleared {
                        ReceptionKind::ClearedStory
                    } else {
                        ReceptionKind::LockedFuture
                    },
                    sephirah: None,
                    chapter: s.chapter,
                    is_next: false,
                    is_cleared: cleared,
                });
            }
            continue;
        }

        let cleared = snap.is_stage_cleared(&s.id);

        if s.is_normal_invitation {
            if s.chapter <= snap.chapter || show_spoilers {
                out.push(HighlightedReception {
                    stage_id: s.id.clone(),
                    name: s.name.clone(),
                    invitation_hint: format_invitation_hint(db, s, &format!("Ch.{}", s.chapter)),
                    kind: ReceptionKind::GeneralInvitation,
                    sephirah: None,
                    chapter: s.chapter,
                    is_next: false,
                    is_cleared: cleared,
                });
            }
            continue;
        }

        // Story stage (id >= 2; id=1 is intro/Roland tutorial)
        if s.id.id <= 1 {
            continue;
        }

        let explicitly_unlocked = snap.unlocked_stages.contains(&s.id);
        let inv_books_owned = !s.invitation_books.is_empty()
            && s.invitation_books
                .iter()
                .all(|b| snap.unburned_drop_books.contains_key(b) || snap.drop_boxes.contains_key(b));

        let is_next_story = !cleared
            && s.chapter <= snap.chapter + 1
            && (explicitly_unlocked || inv_books_owned || !first_next_story_assigned);

        if is_next_story && !first_next_story_assigned {
            first_next_story_assigned = true;
            out.push(HighlightedReception {
                stage_id: s.id.clone(),
                name: s.name.clone(),
                invitation_hint: format_invitation_hint(db, s, &format!("Ch.{}", s.chapter)),
                kind: ReceptionKind::NextStory,
                sephirah: None,
                chapter: s.chapter,
                is_next: true,
                is_cleared: false,
            });
        } else if cleared {
            out.push(HighlightedReception {
                stage_id: s.id.clone(),
                name: s.name.clone(),
                invitation_hint: format_invitation_hint(db, s, &format!("Ch.{}", s.chapter)),
                kind: ReceptionKind::ClearedStory,
                sephirah: None,
                chapter: s.chapter,
                is_next: false,
                is_cleared: true,
            });
        } else if s.chapter <= snap.chapter || explicitly_unlocked || inv_books_owned {
            out.push(HighlightedReception {
                stage_id: s.id.clone(),
                name: s.name.clone(),
                invitation_hint: format_invitation_hint(db, s, &format!("Ch.{}", s.chapter)),
                kind: ReceptionKind::NextStory,
                sephirah: None,
                chapter: s.chapter,
                is_next: true,
                is_cleared: false,
            });
        } else if show_spoilers {
            out.push(HighlightedReception {
                stage_id: s.id.clone(),
                name: s.name.clone(),
                invitation_hint: format_invitation_hint(db, s, &format!("Ch.{}", s.chapter)),
                kind: ReceptionKind::LockedFuture,
                sephirah: None,
                chapter: s.chapter,
                is_next: false,
                is_cleared: false,
            });
        }
    }

    out.sort_by_key(|r| match r.kind {
        ReceptionKind::AvailableAbno => (0, r.chapter, r.stage_id.id),
        ReceptionKind::NextStory => (1, r.chapter, r.stage_id.id),
        ReceptionKind::ClearedStory => (2, r.chapter, r.stage_id.id),
        ReceptionKind::GeneralInvitation => (3, r.chapter, r.stage_id.id),
        ReceptionKind::LockedFuture => (4, r.chapter, r.stage_id.id),
    });

    out
}

fn effective_stage_chapter(db: &GameDatabase, stage: &StageDef) -> i32 {
    if !stage.is_creature || stage.chapter > 1 {
        return stage.chapter.max(1);
    }
    if let Some(fl) = db.floor_levels.iter().find(|f| f.stage_id == stage.id.id) {
        return match fl.sephirah {
            Sephirah::Keter => match fl.level {
                1 => 1,
                2 => 3,
                3 => 4,
                4 => 5,
                _ => 7,
            },
            Sephirah::Tiphereth | Sephirah::Gebura | Sephirah::Chesed => match fl.level {
                1..=2 => 4,
                3..=4 => 5,
                _ => 6,
            },
            Sephirah::Binah | Sephirah::Hokma => if fl.level >= 4 { 7 } else { 6 },
            _ => fl.level.clamp(1, 6),
        };
    }
    stage.chapter.max(1)
}

/// Returns `(summation_threshold, individual_max_die)` for any explicit or scripted enemy Mass Attacks in `stage`.
pub fn stage_mass_thresholds(db: &GameDatabase, stage: &StageDef) -> (f32, f32) {
    let mut sum_threshold = 0.0f32;
    let mut ind_threshold = 0.0f32;
    let mut deck_prefixes = Vec::new();
    for w in &stage.waves {
        for uid in &w.units {
            if let Some(eu) = db.enemy_units.get(uid)
                && let Some(deck) = db.enemy_decks.get(&eu.deck_id)
            {
                for cid in deck {
                    if stage.is_creature && cid.id >= 900_000 {
                        let pfx = cid.id / 10;
                        if !deck_prefixes.contains(&pfx) {
                            deck_prefixes.push(pfx);
                        }
                    }
                    if let Some(c) = db.combat_pages.get(cid) {
                        if c.range == ruina_core::CardRange::FarArea {
                            let s: f32 = c.dice.iter().map(|d| d.avg()).sum();
                            sum_threshold = sum_threshold.max(s);
                        } else if c.range == ruina_core::CardRange::FarAreaEach {
                            let m = c.dice.iter().map(|d| d.avg()).fold(0.0f32, f32::max);
                            ind_threshold = ind_threshold.max(m);
                        }
                    }
                }
            }
        }
    }
    if stage.is_creature && sum_threshold == 0.0 && ind_threshold == 0.0 && !deck_prefixes.is_empty() {
        for c in db.combat_pages.values() {
            if !deck_prefixes.contains(&(c.id.id / 10)) {
                continue;
            }
            if c.range == ruina_core::CardRange::FarArea {
                let s: f32 = c.dice.iter().map(|d| d.avg()).sum();
                if s > 0.0 {
                    sum_threshold = if sum_threshold == 0.0 { s } else { sum_threshold.min(s) };
                }
            } else if c.range == ruina_core::CardRange::FarAreaEach {
                let m = c.dice.iter().map(|d| d.avg()).fold(0.0f32, f32::max);
                if m > 0.0 {
                    ind_threshold = if ind_threshold == 0.0 { m } else { ind_threshold.min(m) };
                }
            }
        }
    }
    (sum_threshold, ind_threshold)
}

/// Expected dice sum after any self-power penalty (e.g., `power_2` on Scratch That!).
pub fn card_effective_dice_sum(c: &CombatPage) -> f32 {
    let neg = c.mechanics.power_bonus.min(0.0);
    c.dice.iter().map(|d| (d.avg() + neg).max(0.0)).sum()
}

/// Checks if the optimized squad is under-geared for `stage` and suggests concrete book burns or farm stages.
pub fn assess_squad_readiness(
    db: &GameDatabase,
    snap: &SaveSnapshot,
    squad: &FloorSquad,
    stage: &StageDef,
    sim: &SimReport,
    burn: &BurnPlan,
) -> Option<String> {
    if squad.librarians.is_empty() {
        return None;
    }
    let kp_ch_sum: f32 = squad
        .librarians
        .iter()
        .map(|l| {
            db.key_pages
                .get(&l.key_page_id)
                .map(|k| k.chapter as f32)
                .unwrap_or(1.0)
        })
        .sum();
    let avg_kp_ch = kp_ch_sum / squad.librarians.len() as f32;

    let (sum_threshold, ind_threshold) = stage_mass_thresholds(db, stage);
    let stage_has_mass = sum_threshold > 0.0 || ind_threshold > 0.0;

    let mut card_ch_sum = 0.0f32;
    let mut card_cnt = 0usize;
    let mut mass_covered_libs = 0usize;
    for l in &squad.librarians {
        let mut lib_covered = false;
        for cid in &l.deck {
            if let Some(c) = db.combat_pages.get(cid) {
                card_ch_sum += c.chapter as f32;
                card_cnt += 1;
                if sum_threshold > 0.0 {
                    if card_effective_dice_sum(c) >= sum_threshold.max(12.0) - 0.5 {
                        lib_covered = true;
                    }
                } else if ind_threshold > 0.0 {
                    let neg = c.mechanics.power_bonus.min(0.0);
                    let best_d = c
                        .dice
                        .iter()
                        .map(|d| (d.avg() + neg).max(0.0))
                        .fold(0.0f32, f32::max);
                    if best_d >= ind_threshold.max(7.0) - 0.5 {
                        lib_covered = true;
                    }
                }
            }
        }
        if lib_covered {
            mass_covered_libs += 1;
        }
    }
    let avg_card_ch = if card_cnt > 0 {
        card_ch_sum / card_cnt as f32
    } else {
        avg_kp_ch
    };

    let target_ch = effective_stage_chapter(db, stage);
    let behind_kp = target_ch >= 2 && (avg_kp_ch + 0.5) < (target_ch - 1) as f32;
    let behind_deck = target_ch >= 3 && card_cnt >= 9 && (avg_card_ch + 0.8) < (target_ch - 1) as f32;
    let missing_mass_prep = stage_has_mass && card_cnt >= 9 && mass_covered_libs < squad.librarians.len();
    let low_normal_sim = !stage.is_creature && sim.win_rate < 0.45;
    if !behind_kp && !behind_deck && !missing_mass_prep && !low_normal_sim {
        return None;
    }

    let mut hints = Vec::new();
    if !burn.suggestions.is_empty() {
        hints.push(format!("burn {} safe book(s) in Book Burn", burn.suggestions.len()));
    }
    if let Some(farm) = burn.farm_targets.first() {
        hints.push(format!("farm {}", farm.stage_name));
    } else {
        let mut farm_stages: Vec<&StageDef> = db
            .stages
            .values()
            .filter(|s| {
                !s.is_creature
                    && !s.is_normal_invitation
                    && s.chapter <= snap.chapter.min(target_ch)
                    && (snap.is_stage_cleared(&s.id) || snap.unlocked_stages.contains(&s.id))
            })
            .collect();
        farm_stages.sort_by_key(|s| {
            (
                std::cmp::Reverse(s.chapter),
                snap.is_stage_cleared(&s.id), // prefer unlocked new fights before repeats
                std::cmp::Reverse(s.id.id),
            )
        });
        let top_names: Vec<&str> = farm_stages.iter().take(2).map(|s| s.name.as_str()).collect();
        if !top_names.is_empty() {
            hints.push(format!("clear/farm {}", top_names.join(" / ")));
        }
    }
    if missing_mass_prep {
        if sum_threshold > 0.0 {
            hints.push(format!(
                "only {}/{} librarians carry a {:.0}+ Summation counter",
                mass_covered_libs,
                squad.librarians.len(),
                sum_threshold.max(12.0)
            ));
        } else {
            hints.push("pack higher-roll single dice for Mass Individual".to_string());
        }
    }
    let action = if hints.is_empty() {
        "upgrade Key Pages/decks first".to_string()
    } else {
        hints.join(" or ")
    };
    Some(format!(
        "Under-geared for {} (Ch.{}): avg Key Page Ch.{:.1}, deck Ch.{:.1}, dice sim {:.0}% — consider {action}.",
        stage.name,
        target_ch,
        avg_kp_ch,
        avg_card_ch,
        sim.win_rate * 100.0
    ))
}
