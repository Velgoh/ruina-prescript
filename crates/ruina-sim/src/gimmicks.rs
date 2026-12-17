use ruina_core::{BehaviourDetail, BehaviourType, GameDatabase, ResistLevel, StageDef};
use std::collections::HashSet;

#[derive(Debug, Clone)]
pub struct GimmickCallout {
    pub severity: &'static str, // "TRAP" | "TIP"
    pub text: String,
}

/// Generates 1-2 crisp bullet callouts per reception from live enemy data + boss/Abno Smart Auto-Battle tips.
pub fn analyze_stage_gimmicks(db: &GameDatabase, stage: &StageDef) -> Vec<GimmickCallout> {
    let mut out = Vec::new();
    let sid = stage.id.id;
    let map = stage.map_info.to_ascii_lowercase();
    let name = stage.name.to_ascii_lowercase();

    // Signature Abnormality & Boss gimmick callouts (aligned with Smart Auto-Battle controls)
    if sid == 201001 || map.contains("scorchedgirl") || name.contains("scorched girl") {
        out.push(GimmickCallout {
            severity: "TRAP",
            text: "Scorched Girl inflicts heavy Burn on hit and explodes with Fourth Match Flame — burst her down with high-roll offensive pages; press F6 to pause on weak turns if needed.".into(),
        });
        out.push(GimmickCallout {
            severity: "TIP",
            text: "Smart Auto-Battle prioritizes winning clashes; use F7 + manual edits if you want to skip feeding hits into her counter.".into(),
        });
        return out;
    }
    if sid == 201002 || map.contains("teddy") || name.contains("happy teddy bear") {
        out.push(GimmickCallout {
            severity: "TRAP",
            text: "Nostalgic Embrace deals heavy counter-damage if the same Combat Page is played twice in a row — Smart Auto-Battle automatically rotates pages to avoid repeats.".into(),
        });
    } else if sid == 201003 || map.contains("fairyfestival") || name.contains("fairy festival") {
        out.push(GimmickCallout {
            severity: "TRAP",
            text: "Don't kill small Fairies early or the Queen heals and gains huge Power — Smart Auto-Battle automatically focuses the Fairy Queen first.".into(),
        });
    } else if sid == 202001 || map.contains("murderer") || name.contains("forsaken murderer") {
        out.push(GimmickCallout {
            severity: "TRAP",
            text: "Watch heavy Blunt slams & Metallic Ringing — win clashes against his high-roll single dice or block them to avoid instant Stagger.".into(),
        });
    } else if sid == 202002 || map.contains("anythingcanhelp") || name.contains("all-around helper") {
        out.push(GimmickCallout {
            severity: "TRAP",
            text: "Watch Clean-Up chains — losing a clash lets Helper repeat attacks and stack Haste; win clashes against its opener dice.".into(),
        });
    } else if sid == 202003 || map.contains("singingmachine") || name.contains("singing machine") {
        out.push(GimmickCallout {
            severity: "TRAP",
            text: "Don't let a librarian get staggered — Singing Machine pulls staggered targets inside for lethal damage while buffing allies.".into(),
        });
    } else if sid == 203001 || map.contains("shylook") || map.contains("lookoftheday") || name.contains("shy look") {
        out.push(GimmickCallout {
            severity: "TRAP",
            text: "Shy Look's face cycles continuously — pause Auto (F6) to wait for the smiling face (+Power) and avoid clashing the angry face.".into(),
        });
    } else if sid == 203002 || map.contains("redshoes") || name.contains("red shoes") {
        out.push(GimmickCallout {
            severity: "TRAP",
            text: "Win clashes for the charmed librarian quickly — Red Shoes stacks heavy Bleed and can force allies to attack each other.".into(),
        });
    } else if sid == 203003 || map.contains("spiderbud") || name.contains("spider bud") {
        out.push(GimmickCallout {
            severity: "TRAP",
            text: "Don't kill Spiderlings recklessly — damaging them triggers Spider Bud's lethal Cocoon counter; press F6 to manually focus Spider Bud if needed.".into(),
        });
    } else if sid == 204001 || map.contains("universefragment") || name.contains("fragment of the universe") {
        out.push(GimmickCallout {
            severity: "TRAP",
            text: "Watch for Echoes from the Beyond — win clashes against its Pierce/stagger dice so librarians don't get chain-staggered.".into(),
        });
    } else if sid == 204002 || map.contains("galaxychild") || name.contains("galaxy") {
        out.push(GimmickCallout {
            severity: "TRAP",
            text: "Keep Pebble-marked allies healthy and don't wipe all Friends at once (AoE burst on death) — press F6 to pace Friend kills if needed.".into(),
        });
    } else if sid == 204003 || map.contains("porccubus") || name.contains("porccubus") {
        out.push(GimmickCallout {
            severity: "TRAP",
            text: "Manage Pleasure stacks — hitting 3 stacks inflicts heavy Stagger damage; clash or block Porccubus's Thorns and Laughing Powder dice.".into(),
        });
    } else if sid == 210001 || map.contains("bloodbath") || name.contains("bloodbath") {
        out.push(GimmickCallout {
            severity: "TRAP",
            text: "Bloodbath resists Slash and punishes attacking into its 3x Block turn — press F6 to pause and skip or defend those turns manually.".into(),
        });
        out.push(GimmickCallout {
            severity: "TIP",
            text: "Bring Blunt/Pierce pages with strong Block/Evade dice; use F7 to slot clashes against Scars/Pale Hands.".into(),
        });
        return out;
    }
    if sid == 210002 || map.contains("heart") || name.contains("heart of aspiration") {
        out.push(GimmickCallout {
            severity: "TRAP",
            text: "Kill Lungs before bursting the Heart — Heart gains massive Strength/Protection while Lungs live.".into(),
        });
    } else if sid == 210003 || map.contains("pinocchio") {
        out.push(GimmickCallout {
            severity: "TRAP",
            text: "Lying Pinocchio copies your hand and penalizes playing the forbidden page cost — press F6 to pause on Lie turns if needed.".into(),
        });
    } else if sid == 205001 || map.contains("queenofhatred") || name.contains("queen of hatred") {
        out.push(GimmickCallout {
            severity: "TRAP",
            text: "Keep Queen of Hatred's Hysteria below 100 — hitting 100 transforms her into Serpent form with a full HP/Stagger heal! Villain hits raise Hysteria (+15) and Queen clash wins/Villain hits lower it (-15/-20).".into(),
        });
        out.push(GimmickCallout {
            severity: "TIP",
            text: "Smart Auto-Battle manages Villain/Hysteria automatically and defends Turn-4 Arcana Slave; stack damage/Bleed with non-Villain librarians.".into(),
        });
    } else if sid == 205002 || map.contains("knightofdespair") || name.contains("knight of despair") {
        out.push(GimmickCallout {
            severity: "TRAP",
            text: "Focus the Tear-Stained (Blessed) Sword down to 1 HP to trigger Fatal phase — other swords full-heal on phase change, and their % Max HP dice ignore resistances.".into(),
        });
        out.push(GimmickCallout {
            severity: "TIP",
            text: "In Fatal phase, win every die in clashes against the 3 Ranged swords to pierce and stagger the Knight — Smart Auto-Battle focuses the Blessed Sword and prioritizes Fatal clashes automatically.".into(),
        });
        return out;
    } else if sid == 206001 || map.contains("redhood") || name.contains("little red") || name.contains("red riding") {
        out.push(GimmickCallout {
            severity: "TRAP",
            text: "Do NOT attack or kill Little Red, and do NOT steal the killing blow on the Wolf — Little Red must land the final hit or she goes berserk.".into(),
        });
        out.push(GimmickCallout {
            severity: "TIP",
            text: "Smart Auto-Battle avoids hitting Little Red, focuses/staggers the Wolf, and holds off lethal hits near <=25 HP so Little Red finishes him.".into(),
        });
        return out;
    } else if map.contains("redmist") || name.contains("red mist") {
        out.push(GimmickCallout {
            severity: "TRAP",
            text: "Intercept Counter dice and redirect Onrush against Greater Split: Horizontal/Vertical — use F6/F7 on Mass Attack turns if needed.".into(),
        });
    } else if map.contains("xiao") || name.contains("xiao") {
        out.push(GimmickCallout {
            severity: "TRAP",
            text: "Reverse Scale alternates Power-Nullify turns — check Power Nullify before burning high-roll pages.".into(),
        });
    } else if map.contains("yan") || name.contains("yan") {
        out.push(GimmickCallout {
            severity: "TRAP",
            text: "Kill the Hands before Yan merges, or redirect Distorted Blade Mass Attack with high-single-die pages.".into(),
        });
    } else if name.contains("crying children") {
        out.push(GimmickCallout {
            severity: "TRAP",
            text: "Multi-phase Burn endurance fight — bring Burn mitigation / sustain and Burst during Unstable phase.".into(),
        });
    }

    // Data-driven analysis of actual enemies in this stage
    let mut slash_res = 0usize;
    let mut pierce_res = 0usize;
    let mut blunt_res = 0usize;
    let mut slash_weak = 0usize;
    let mut pierce_weak = 0usize;
    let mut blunt_weak = 0usize;
    let mut has_mass_attack = false;
    let mut has_counter = false;
    let mut unit_count = 0usize;
    let mut seen_units = HashSet::new();

    for wave in &stage.waves {
        for uid in &wave.units {
            if !seen_units.insert(uid.clone()) {
                continue;
            }
            let Some(eu) = db.enemy_units.get(uid) else {
                continue;
            };
            unit_count += 1;
            if let Some(kp) = db
                .enemy_key_pages
                .get(&eu.book_id)
                .or_else(|| db.key_pages.get(&eu.book_id))
            {
                let check = |lvl: ResistLevel, res: &mut usize, weak: &mut usize| match lvl {
                    ResistLevel::Endure | ResistLevel::Ineffective | ResistLevel::Immune => *res += 1,
                    ResistLevel::Fatal | ResistLevel::Weak => *weak += 1,
                    ResistLevel::Normal => {}
                };
                check(kp.resists.slash_hp, &mut slash_res, &mut slash_weak);
                check(kp.resists.pierce_hp, &mut pierce_res, &mut pierce_weak);
                check(kp.resists.blunt_hp, &mut blunt_res, &mut blunt_weak);
            }
            if let Some(deck) = db.enemy_decks.get(&eu.deck_id) {
                for cid in deck {
                    if let Some(card) = db.combat_pages.get(cid) {
                        if card.range.is_mass_attack() {
                            has_mass_attack = true;
                        }
                        if card.dice.iter().any(|d| d.btype == BehaviourType::Standby) {
                            has_counter = true;
                        }
                    }
                }
            }
        }
    }

    if unit_count > 0 && out.len() < 2 {
        let mut res_notes = Vec::new();
        if slash_res * 2 >= unit_count {
            res_notes.push("resists Slash");
        }
        if pierce_res * 2 >= unit_count {
            res_notes.push("resists Pierce");
        }
        if blunt_res * 2 >= unit_count {
            res_notes.push("resists Blunt");
        }
        let mut weak_notes = Vec::new();
        if slash_weak > 0 {
            weak_notes.push("Slash");
        }
        if pierce_weak > 0 {
            weak_notes.push("Pierce");
        }
        if blunt_weak > 0 {
            weak_notes.push("Blunt");
        }
        if !res_notes.is_empty() || !weak_notes.is_empty() {
            let mut msg = String::new();
            if !res_notes.is_empty() {
                msg.push_str(&format!("Enemy {}. ", res_notes.join(", ")));
            }
            if !weak_notes.is_empty() {
                msg.push_str(&format!("Exploit {} weakness.", weak_notes.join("/")));
            }
            out.push(GimmickCallout {
                severity: "TIP",
                text: msg.trim().to_string(),
            });
        }
    }

    if out.len() < 2 && (has_mass_attack || has_counter) {
        let mut warn = Vec::new();
        if has_mass_attack {
            warn.push("Mass Attacks (save high-roll pages)");
        }
        if has_counter {
            warn.push("Counter dice (don't blindly poke with weak pages)");
        }
        out.push(GimmickCallout {
            severity: "TRAP",
            text: format!("Watch out for {}.", warn.join(" and ")),
        });
    }

    if out.is_empty() {
        // Check dominant enemy damage type
        let mut counts = [0usize; 3];
        for wave in &stage.waves {
            for uid in &wave.units {
                if let Some(eu) = db.enemy_units.get(uid)
                    && let Some(deck) = db.enemy_decks.get(&eu.deck_id)
                {
                    for cid in deck {
                        if let Some(c) = db.combat_pages.get(cid) {
                            for d in &c.dice {
                                match d.detail {
                                    BehaviourDetail::Slash => counts[0] += 1,
                                    BehaviourDetail::Penetrate => counts[1] += 1,
                                    BehaviourDetail::Hit => counts[2] += 1,
                                    _ => {}
                                }
                            }
                        }
                    }
                }
            }
        }
        let dom = if counts[0] >= counts[1] && counts[0] >= counts[2] {
            "Slash"
        } else if counts[1] >= counts[2] {
            "Pierce"
        } else {
            "Blunt"
        };
        out.push(GimmickCallout {
            severity: "TIP",
            text: format!("Standard reception ({} wave{}). Primary enemy offense: {}.", stage.waves.len(), if stage.waves.len() == 1 { "" } else { "s" }, dom),
        });
    }

    out.truncate(2);
    out
}
