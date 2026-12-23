use crate::types::{max_passive_attribution_cost, CardRange, GameDatabase, KeyPage, LibrarianBuild, LorId};
use std::collections::{HashMap, HashSet};

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LegalityIssue {
    WrongDeckSize {
        librarian: String,
        count: usize,
    },
    UnknownCard {
        librarian: String,
        card_id: LorId,
    },
    TooManyCopies {
        librarian: String,
        card_name: String,
        count: usize,
        max_allowed: usize,
    },
    RangeNotAllowed {
        librarian: String,
        card_name: String,
        range: CardRange,
    },
    ExclusiveCardMismatch {
        librarian: String,
        card_name: String,
    },
    PassiveCostExceeded {
        librarian: String,
        used: i32,
        cap: i32,
    },
    DuplicateAttributedPassive {
        librarian: String,
        passive_id: LorId,
    },
    TooManyDonorBooks {
        librarian: String,
        count: usize,
    },
    DuplicateInnerType {
        librarian: String,
        inner_type: i32,
    },
    InventoryShortage {
        card_name: String,
        needed: usize,
        owned: usize,
    },
    DuplicateKeyPageInstance {
        instance_id: i32,
    },
    BrokenSingleton {
        librarian: String,
        singleton_card: String,
        duplicate_card: String,
    },
}

fn validate_deck_cards(
    librarian: &str,
    deck: &[LorId],
    db: &GameDatabase,
    key_page: Option<&KeyPage>,
    issues: &mut Vec<LegalityIssue>,
) {
    if deck.len() != 9 {
        issues.push(LegalityIssue::WrongDeckSize {
            librarian: librarian.to_string(),
            count: deck.len(),
        });
    }

    let mut counts: HashMap<&LorId, usize> = HashMap::new();
    for cid in deck {
        *counts.entry(cid).or_insert(0) += 1;
    }

    let first_singleton: Option<&str> = deck
        .iter()
        .filter_map(|cid| db.combat_pages.get(cid))
        .find(|c| c.is_singleton_card())
        .map(|c| c.name.as_str());
    let mut first_duplicate: Option<&str> = None;

    for (cid, count) in counts {
        let Some(card) = db.combat_pages.get(cid) else {
            issues.push(LegalityIssue::UnknownCard {
                librarian: librarian.to_string(),
                card_id: cid.clone(),
            });
            continue;
        };

        if count > 1 && first_duplicate.is_none() {
            first_duplicate = Some(card.name.as_str());
        }

        let max_allowed = card.rarity.max_deck_copies();
        if count > max_allowed {
            issues.push(LegalityIssue::TooManyCopies {
                librarian: librarian.to_string(),
                card_name: card.name.clone(),
                count,
                max_allowed,
            });
        }

        if let Some(kp) = key_page {
            if card.range == CardRange::Far && !kp.allows_ranged() {
                issues.push(LegalityIssue::RangeNotAllowed {
                    librarian: librarian.to_string(),
                    card_name: card.name.clone(),
                    range: card.range,
                });
            }
            if card.range == CardRange::Near && !kp.allows_melee() {
                issues.push(LegalityIssue::RangeNotAllowed {
                    librarian: librarian.to_string(),
                    card_name: card.name.clone(),
                    range: card.range,
                });
            }
            if card.is_only_page() && !kp.only_cards.contains(&card.id.id) {
                issues.push(LegalityIssue::ExclusiveCardMismatch {
                    librarian: librarian.to_string(),
                    card_name: card.name.clone(),
                });
            }
        }
    }

    if let (Some(sc), Some(dc)) = (first_singleton, first_duplicate) {
        issues.push(LegalityIssue::BrokenSingleton {
            librarian: librarian.to_string(),
            singleton_card: sc.to_string(),
            duplicate_card: dc.to_string(),
        });
    }
}

pub fn validate_librarian_build(
    build: &LibrarianBuild,
    db: &GameDatabase,
    key_page: Option<&KeyPage>,
) -> Vec<LegalityIssue> {
    let mut issues = Vec::new();
    validate_deck_cards(&build.name, &build.deck, db, key_page, &mut issues);
    for (idx, extra) in build.extra_decks.iter().enumerate() {
        let label = format!("{} (Stance {})", build.name, idx + 2);
        validate_deck_cards(&label, extra, db, key_page, &mut issues);
    }

    if build.attributed_donor_instances.len() > 4 {
        issues.push(LegalityIssue::TooManyDonorBooks {
            librarian: build.name.clone(),
            count: build.attributed_donor_instances.len(),
        });
    }

    if let Some(kp) = key_page {
        let mut used_cost = 0;
        let mut seen_inner: HashMap<i32, usize> = HashMap::new();
        let mut seen_passives: HashSet<LorId> = HashSet::new();
        for p in &kp.passives {
            seen_passives.insert(p.id.clone());
            if let Some(def) = db.passives.get(&p.id)
                && def.inner_type > 0
            {
                *seen_inner.entry(def.inner_type).or_insert(0) += 1;
            }
        }
        for pid in &build.attributed_passive_ids {
            if !seen_passives.insert(pid.clone()) {
                issues.push(LegalityIssue::DuplicateAttributedPassive {
                    librarian: build.name.clone(),
                    passive_id: pid.clone(),
                });
            }
            if let Some(def) = db.passives.get(pid) {
                used_cost += def.cost;
                if def.inner_type > 0 {
                    let e = seen_inner.entry(def.inner_type).or_insert(0);
                    *e += 1;
                    if *e > 1 {
                        issues.push(LegalityIssue::DuplicateInnerType {
                            librarian: build.name.clone(),
                            inner_type: def.inner_type,
                        });
                    }
                }
            }
        }
        let cap = 12;
        if used_cost > cap {
            issues.push(LegalityIssue::PassiveCostExceeded {
                librarian: build.name.clone(),
                used: used_cost,
                cap,
            });
        }
    }

    issues
}

pub fn validate_squad_inventory(
    builds: &[LibrarianBuild],
    db: &GameDatabase,
    total_owned_cards: &HashMap<LorId, usize>,
) -> Vec<LegalityIssue> {
    validate_squad_inventory_for_chapter(builds, db, total_owned_cards, 7)
}

pub fn validate_squad_inventory_for_chapter(
    builds: &[LibrarianBuild],
    db: &GameDatabase,
    total_owned_cards: &HashMap<LorId, usize>,
    chapter: i32,
) -> Vec<LegalityIssue> {
    let mut issues = Vec::new();
    let mut used_instances: HashMap<i32, usize> = HashMap::new();
    let mut used_cards: HashMap<LorId, usize> = HashMap::new();

    let ch_cap = max_passive_attribution_cost(chapter);
    for b in builds {
        let kp = db.key_pages.get(&b.key_page_id);
        issues.extend(validate_librarian_build(b, db, kp));
        if !b.attributed_passive_ids.is_empty() {
            let used: i32 = b
                .attributed_passive_ids
                .iter()
                .filter_map(|p| db.passives.get(p).map(|d| d.cost))
                .sum();
            if used > ch_cap {
                issues.push(LegalityIssue::PassiveCostExceeded {
                    librarian: b.name.clone(),
                    used,
                    cap: ch_cap,
                });
            }
        }
        if b.key_page_instance_id > 0 {
            let e = used_instances.entry(b.key_page_instance_id).or_insert(0);
            *e += 1;
            if *e == 2 {
                issues.push(LegalityIssue::DuplicateKeyPageInstance {
                    instance_id: b.key_page_instance_id,
                });
            }
        }
        for &d in &b.attributed_donor_instances {
            if d > 0 {
                let e = used_instances.entry(d).or_insert(0);
                *e += 1;
                if *e == 2 {
                    issues.push(LegalityIssue::DuplicateKeyPageInstance { instance_id: d });
                }
            }
        }
        for c in b.deck.iter().chain(b.extra_decks.iter().flatten()) {
            *used_cards.entry(c.clone()).or_insert(0) += 1;
        }
    }

    for (cid, needed) in used_cards {
        let owned = total_owned_cards.get(&cid).copied().unwrap_or(0);
        if needed > owned {
            issues.push(LegalityIssue::InventoryShortage {
                card_name: db.card_name(&cid).to_string(),
                needed,
                owned,
            });
        }
    }
    issues
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::types::{CilMechanics, CombatPage, Rarity, ResistSet};

    fn dummy_card(id: i32, rarity: Rarity, range: CardRange) -> CombatPage {
        CombatPage {
            id: LorId::vanilla(id),
            name: format!("Card {id}"),
            artwork: String::new(),
            rarity,
            range,
            cost: 1,
            chapter: 1,
            priority: 0,
            script: String::new(),
            script_desc: String::new(),
            options: vec![],
            dice: vec![],
            mechanics: CilMechanics::default(),
            is_collectible: true,
            is_ego_or_special: false,
        }
    }

    #[test]
    fn validates_rarity_range_and_inventory() {
        let mut db = GameDatabase::default();
        db.combat_pages.insert(
            LorId::vanilla(1),
            dummy_card(1, Rarity::Unique, CardRange::Near),
        );
        db.combat_pages.insert(
            LorId::vanilla(2),
            dummy_card(2, Rarity::Common, CardRange::Far),
        );
        let kp = KeyPage {
            id: LorId::vanilla(10),
            text_id: 10,
            name: "Melee Page".into(),
            book_icon: String::new(),
            character_skin: String::new(),
            rarity: Rarity::Common,
            chapter: 1,
            episode: 1,
            range_type: "Near".into(),
            hp: 50,
            bp: 30,
            speed_min: 1,
            speed_max: 4,
            speed_dice: 1,
            passive_cost: 6,
            resists: ResistSet::default(),
            passives: vec![],
            only_cards: vec![],
            categories: vec![],
            is_enemy_only: false,
            can_equip: true,
            equip_limit: 0,
        };
        db.key_pages.insert(kp.id.clone(), kp);

        let build = LibrarianBuild {
            unit_index: 0,
            name: "Roland".into(),
            pinned: false,
            is_reserve: false,
            is_locked: false,
            key_page_id: LorId::vanilla(10),
            key_page_instance_id: 1,
            attributed_donor_instances: vec![],
            attributed_passive_ids: vec![],
            attributed_passive_sources: vec![],
            deck: vec![
                LorId::vanilla(1),
                LorId::vanilla(1),
                LorId::vanilla(2),
                LorId::vanilla(2),
                LorId::vanilla(2),
                LorId::vanilla(2),
                LorId::vanilla(2),
                LorId::vanilla(2),
                LorId::vanilla(2),
            ],
            extra_decks: Vec::new(),
        };
        let mut owned = HashMap::new();
        owned.insert(LorId::vanilla(1), 1);
        owned.insert(LorId::vanilla(2), 10);

        let issues = validate_squad_inventory(&[build], &db, &owned);
        assert!(issues
            .iter()
            .any(|i| matches!(i, LegalityIssue::TooManyCopies { .. })));
        assert!(issues
            .iter()
            .any(|i| matches!(i, LegalityIssue::RangeNotAllowed { .. })));
        assert!(issues
            .iter()
            .any(|i| matches!(i, LegalityIssue::InventoryShortage { .. })));
    }

    #[test]
    fn key_page_range_types_and_passive_caps_match_lor() {
        assert_eq!(max_passive_attribution_cost(1), 0);
        assert_eq!(max_passive_attribution_cost(2), 0);
        assert_eq!(max_passive_attribution_cost(3), 0);
        assert_eq!(max_passive_attribution_cost(4), 6);
        assert_eq!(max_passive_attribution_cost(5), 8);
        assert_eq!(max_passive_attribution_cost(6), 10);
        assert_eq!(max_passive_attribution_cost(7), 12);

        let mut kp = KeyPage {
            id: LorId::vanilla(230006),
            text_id: 230006,
            name: "Tamaki".into(),
            book_icon: String::new(),
            character_skin: String::new(),
            rarity: Rarity::Uncommon,
            chapter: 4,
            episode: 30002,
            range_type: "Range".into(),
            hp: 64,
            bp: 34,
            speed_min: 1,
            speed_max: 5,
            speed_dice: 1,
            passive_cost: 10,
            resists: ResistSet::default(),
            passives: vec![],
            only_cards: vec![],
            categories: vec![],
            is_enemy_only: false,
            can_equip: true,
            equip_limit: 0,
        };
        assert!(kp.allows_ranged() && !kp.allows_melee());

        kp.range_type = "Far".into();
        assert!(kp.allows_ranged() && !kp.allows_melee());

        kp.range_type = "Hybrid".into();
        assert!(kp.allows_ranged() && kp.allows_melee());

        kp.range_type = "Melee".into();
        assert!(!kp.allows_ranged() && kp.allows_melee());

        kp.range_type = "Near".into();
        assert!(!kp.allows_ranged() && kp.allows_melee());

        kp.range_type = String::new();
        assert!(!kp.allows_ranged() && kp.allows_melee());
    }

    #[test]
    fn detects_broken_singleton_when_duplicate_present() {
        let mut db = GameDatabase::default();
        let mut singleton_card = dummy_card(101, Rarity::Unique, CardRange::Near);
        singleton_card.name = "Will of the Prescript".into();
        singleton_card.mechanics.singleton_check = true;
        db.combat_pages.insert(singleton_card.id.clone(), singleton_card);
        for id in 102..=109 {
            db.combat_pages
                .insert(LorId::vanilla(id), dummy_card(id, Rarity::Common, CardRange::Near));
        }
        let build = LibrarianBuild {
            unit_index: 0,
            name: "Roland".into(),
            pinned: false,
            is_reserve: false,
            is_locked: false,
            key_page_id: LorId::vanilla(10),
            key_page_instance_id: 1,
            attributed_donor_instances: vec![],
            attributed_passive_ids: vec![],
            attributed_passive_sources: vec![],
            deck: vec![
                LorId::vanilla(101),
                LorId::vanilla(102),
                LorId::vanilla(102),
                LorId::vanilla(103),
                LorId::vanilla(104),
                LorId::vanilla(105),
                LorId::vanilla(106),
                LorId::vanilla(107),
                LorId::vanilla(108),
            ],
            extra_decks: Vec::new(),
        };
        let issues = validate_librarian_build(&build, &db, None);
        assert!(
            issues
                .iter()
                .any(|i| matches!(i, LegalityIssue::BrokenSingleton { .. })),
            "Expected BrokenSingleton issue, got {:?}",
            issues
        );
    }

    #[test]
    fn validates_purple_tear_extra_decks_and_shared_inventory() {
        let mut db = GameDatabase::default();
        for id in 201..=205 {
            db.combat_pages.insert(
                LorId::vanilla(id),
                dummy_card(id, Rarity::Common, CardRange::Near),
            );
        }
        let build = LibrarianBuild {
            unit_index: 0,
            name: "Iori".into(),
            pinned: false,
            is_reserve: false,
            is_locked: false,
            key_page_id: LorId::vanilla(250027),
            key_page_instance_id: 1,
            attributed_donor_instances: vec![],
            attributed_passive_ids: vec![],
            attributed_passive_sources: vec![],
            deck: vec![
                LorId::vanilla(201),
                LorId::vanilla(201),
                LorId::vanilla(201),
                LorId::vanilla(202),
                LorId::vanilla(202),
                LorId::vanilla(202),
                LorId::vanilla(203),
                LorId::vanilla(203),
                LorId::vanilla(203),
            ],
            extra_decks: vec![vec![
                LorId::vanilla(201),
                LorId::vanilla(204),
                LorId::vanilla(204),
                LorId::vanilla(204),
                LorId::vanilla(205),
                LorId::vanilla(205),
                LorId::vanilla(205),
            ]],
        };
        let mut owned = HashMap::new();
        for id in 201..=205 {
            owned.insert(LorId::vanilla(id), 3);
        }
        let issues = validate_squad_inventory(&[build], &db, &owned);
        assert!(issues
            .iter()
            .any(|i| matches!(i, LegalityIssue::WrongDeckSize { count: 7, .. })));
        assert!(issues
            .iter()
            .any(|i| matches!(i, LegalityIssue::InventoryShortage { needed: 4, owned: 3, .. })));
    }
}

