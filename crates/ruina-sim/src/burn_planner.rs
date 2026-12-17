use crate::progression::{
    compute_blocked_prereq_chains, required_books_for_progression, BlockedGoalChain,
};
use ruina_core::{DropBookDef, FloorSquad, GameDatabase, LorId};
use ruina_save::SaveSnapshot;
use serde::{Deserialize, Serialize};
use std::collections::{HashMap, HashSet};

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct BurnSuggestion {
    pub drop_book_id: LorId,
    pub book_name: String,
    pub owned_copies: usize,
    pub burnable_copies: usize,
    pub missing_targets: Vec<String>,
    pub expected_hits: f32,
    pub note: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ReservedInvitationBook {
    pub drop_book_id: LorId,
    pub book_name: String,
    pub owned_copies: usize,
    pub kept_copies: usize,
    pub needed_by_stages: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct FarmRecommendation {
    pub stage_id: LorId,
    pub stage_name: String,
    pub drop_book_name: String,
    pub reason: String,
    pub is_general_invitation: bool,
}

#[derive(Debug, Clone, Default)]
pub struct BurnPlan {
    pub min_reserve: usize,
    pub missing_cards: HashMap<LorId, usize>,
    pub missing_books: Vec<LorId>,
    pub suggestions: Vec<BurnSuggestion>,
    pub reserved_invitations: Vec<ReservedInvitationBook>,
    pub farm_targets: Vec<FarmRecommendation>,
    pub blocked_chains: Vec<BlockedGoalChain>,
}

/// Plans which unburned books to burn cleanly:
/// keeps books needed directly or transitively for uncleared story recipes, incomplete floor missions,
/// and uncleared Abnormalities at `min_reserve` (at least 1).
pub fn plan_book_burns(
    db: &GameDatabase,
    snap: &SaveSnapshot,
    target_squad: Option<&FloorSquad>,
    min_reserve: usize,
    theorycraft_missing: bool,
) -> BurnPlan {
    let mut missing_cards: HashMap<LorId, usize> = HashMap::new();
    let mut missing_books: HashSet<LorId> = HashSet::new();

    if let Some(sq) = target_squad
        && theorycraft_missing
    {
        let mut needed_cards: HashMap<LorId, usize> = HashMap::new();
        for l in &sq.librarians {
            if !snap.owned_books.iter().any(|b| b.book_id == l.key_page_id) {
                missing_books.insert(l.key_page_id.clone());
            }
            for c in &l.deck {
                *needed_cards.entry(c.clone()).or_insert(0) += 1;
            }
        }
        for (cid, need) in needed_cards {
            let have = snap.total_owned_cards.get(&cid).copied().unwrap_or(0);
            if need > have {
                missing_cards.insert(cid, need - have);
            }
        }
    }

    // Keep at least `min_reserve` (minimum 1) of every book, plus higher requirement when needed
    // directly or transitively for remaining Story, Abnormality, or Floor missions.
    let required_books = required_books_for_progression(db, snap);
    let reserve_for = |bid: &LorId| {
        if let Some((req, _)) = required_books.get(bid) {
            min_reserve.max(*req).max(1)
        } else {
            1
        }
    };

    let has_uncollected_cur_general = db.stages.values().any(|s| {
        s.is_normal_invitation
            && s.chapter == snap.chapter
            && s.waves.iter().flat_map(|w| w.units.iter()).any(|uid| {
                db.enemy_units.get(uid).is_some_and(|eu| {
                    eu.drop_table.iter().any(|(_, b)| {
                        db.drop_books.get(b).is_some_and(|bd| {
                            bd.equip_drops
                                .iter()
                                .any(|kp| !snap.owned_books.iter().any(|ob| &ob.book_id == kp))
                        })
                    })
                })
            })
    });

    let mut suggestions = Vec::new();
    let mut reserved_invitations = Vec::new();

    for (bid, &owned) in &snap.unburned_drop_books {
        if owned == 0 {
            continue;
        }
        let Some(book_def) = db.drop_books.get(bid) else {
            continue;
        };
        let req_reasons = required_books.get(bid).map(|(_, reasons)| reasons);
        let eff_reserve = reserve_for(bid);
        reserved_invitations.push(ReservedInvitationBook {
            drop_book_id: bid.clone(),
            book_name: book_def.name.clone(),
            owned_copies: owned,
            kept_copies: owned.min(eff_reserve),
            needed_by_stages: req_reasons
                .cloned()
                .unwrap_or_else(|| vec!["safety reserve".to_string()]),
        });

        let burnable = owned.saturating_sub(eff_reserve);
        let (hits, labels) = compute_expected_hits(db, snap, book_def, &missing_cards, &missing_books);
        if burnable > 0 && (hits > 0.0 || req_reasons.is_none() || (missing_cards.is_empty() && missing_books.is_empty())) {
            let note = if req_reasons.is_some() {
                format!("Extra copy above {eff_reserve}-copy story/Abno reserve")
            } else if has_uncollected_cur_general && book_def.chapter == snap.chapter {
                "Surplus duplicate above Keep-1 safety reserve (or hold as General Reception fodder)".to_string()
            } else {
                "Surplus duplicate above Keep-1 safety reserve".to_string()
            };
            suggestions.push(BurnSuggestion {
                drop_book_id: bid.clone(),
                book_name: book_def.name.clone(),
                owned_copies: owned,
                burnable_copies: burnable,
                missing_targets: labels,
                expected_hits: hits * (burnable as f32),
                note,
            });
        }
    }

    suggestions.sort_by(|a, b| {
        b.expected_hits
            .total_cmp(&a.expected_hits)
            .then_with(|| b.burnable_copies.cmp(&a.burnable_copies))
            .then_with(|| a.book_name.cmp(&b.book_name))
    });
    reserved_invitations.sort_by(|a, b| {
        let a_safety = a.needed_by_stages.len() == 1 && a.needed_by_stages[0] == "safety reserve";
        let b_safety = b.needed_by_stages.len() == 1 && b.needed_by_stages[0] == "safety reserve";
        a_safety.cmp(&b_safety).then_with(|| a.book_name.cmp(&b.book_name))
    });

    // Farm recommendations: show General Receptions + already unlocked/cleared/invitable Story stages (no locked future ???)
    let mut farm_targets = Vec::new();
    let mut seen_stages = HashSet::new();
    for stg in db.stages.values() {
        if stg.chapter > snap.chapter || stg.is_creature || stg.id.id <= 1 {
            continue;
        }
        let invitable_story = snap.is_stage_cleared(&stg.id)
            || snap.unlocked_stages.contains(&stg.id)
            || (!stg.invitation_books.is_empty()
                && stg.invitation_books.iter().all(|b| {
                    snap.unburned_drop_books.contains_key(b) || snap.drop_boxes.contains_key(b)
                }));
        if !stg.is_normal_invitation && !invitable_story {
            continue;
        }
        for w in &stg.waves {
            for uid in &w.units {
                let Some(eu) = db.enemy_units.get(uid) else {
                    continue;
                };
                for (_, drop_bid) in &eu.drop_table {
                    let Some(book_def) = db.drop_books.get(drop_bid) else {
                        continue;
                    };
                    let owned = snap.unburned_drop_books.get(drop_bid).copied().unwrap_or(0);
                    let eff_reserve = reserve_for(drop_bid);
                    let (hits, labels) =
                        compute_expected_hits(db, snap, book_def, &missing_cards, &missing_books);
                    let need_for_target = hits > 0.0 && owned <= eff_reserve;
                    let uncollected_equip = book_def
                        .equip_drops
                        .iter()
                        .any(|kp| !snap.owned_books.iter().any(|b| &b.book_id == kp));
                    if (need_for_target || (missing_cards.is_empty() && uncollected_equip && owned <= eff_reserve))
                        && seen_stages.insert(stg.id.clone())
                    {
                        let reason = if !labels.is_empty() {
                            format!("Drops {} (hits: {})", book_def.name, labels.join(", "))
                        } else {
                            format!("Drops {} (uncollected Key Page)", book_def.name)
                        };
                        farm_targets.push(FarmRecommendation {
                            stage_id: stg.id.clone(),
                            stage_name: stg.name.clone(),
                            drop_book_name: book_def.name.clone(),
                            reason,
                            is_general_invitation: stg.is_normal_invitation,
                        });
                    }
                }
            }
        }
    }
    farm_targets.sort_by_key(|f| (f.is_general_invitation, f.stage_id.id));
    farm_targets.truncate(12);

    BurnPlan {
        min_reserve,
        missing_cards,
        missing_books: missing_books.into_iter().collect(),
        suggestions,
        reserved_invitations,
        farm_targets,
        blocked_chains: compute_blocked_prereq_chains(db, snap),
    }
}

fn compute_expected_hits(
    db: &GameDatabase,
    snap: &SaveSnapshot,
    book_def: &DropBookDef,
    missing_cards: &HashMap<LorId, usize>,
    missing_books: &HashSet<LorId>,
) -> (f32, Vec<String>) {
    let mut labels = Vec::new();
    let mut prob_sum = 0.0f32;
    let dbox = snap.drop_boxes.get(&book_def.id);

    // Remaining pool counts in dropBox (or default initial pool size = 1 each)
    let equip_pool: Vec<(LorId, i32)> = if let Some(b) = dbox
        && !b.remaining_equips.is_empty()
    {
        b.remaining_equips
            .iter()
            .filter(|(_, c)| **c > 0)
            .map(|(k, v)| (k.clone(), *v))
            .collect()
    } else {
        book_def.equip_drops.iter().map(|id| (id.clone(), 1)).collect()
    };

    let eq_total: i32 = equip_pool.iter().map(|(_, c)| *c).sum();
    if eq_total > 0 {
        for (eid, cnt) in &equip_pool {
            let wanted = missing_books.contains(eid)
                || (missing_cards.is_empty() && missing_books.is_empty() && !snap.owned_books.iter().any(|ob| &ob.book_id == eid));
            if wanted {
                let p = book_def.equip_prob * (*cnt as f32 / eq_total as f32);
                prob_sum += p;
                labels.push(format!("{} ({:.0}%)", db.book_name(eid), p * 100.0));
            }
        }
    }

    let card_pool: Vec<(LorId, i32)> = if let Some(b) = dbox
        && !b.remaining_cards.is_empty()
    {
        b.remaining_cards
            .iter()
            .filter(|(_, c)| **c > 0)
            .map(|(k, v)| (k.clone(), *v))
            .collect()
    } else {
        book_def.card_drops.iter().map(|id| (id.clone(), 2)).collect()
    };

    let card_total: i32 = card_pool.iter().map(|(_, c)| *c).sum();
    if card_total > 0 {
        for (cid, cnt) in &card_pool {
            let wanted = missing_cards.contains_key(cid)
                || (missing_cards.is_empty()
                    && missing_books.is_empty()
                    && snap.total_owned_cards.get(cid).copied().unwrap_or(0) < 3);
            if wanted {
                let p = (1.0 - book_def.equip_prob) * (*cnt as f32 / card_total as f32);
                prob_sum += p;
                if labels.len() < 4 {
                    labels.push(format!("{} ({:.0}%)", db.card_name(cid), p * 100.0));
                }
            }
        }
    }

    (prob_sum, labels)
}
