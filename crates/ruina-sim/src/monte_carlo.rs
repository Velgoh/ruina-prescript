use crate::clash::{clash_die_vs_die, unopposed_die_damage};
use ruina_core::{
    BehaviourType, CombatPage, FloorSquad, GameDatabase, KeyPage, LorId, ResistSet, StageDef,
};
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SimReport {
    pub iterations: usize,
    pub win_rate: f32,
    pub avg_turns_to_win: f32,
    pub avg_hp_remaining_pct: f32,
    pub avg_clash_win_rate: f32,
    pub avg_light_end: f32,
    pub brick_turn_rate: f32,
    pub avg_dmg_per_turn: f32,
}

struct Rng(u64);
impl Rng {
    fn next_u32(&mut self) -> u32 {
        self.0 = self.0.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
        (self.0 >> 32) as u32
    }
    fn usize(&mut self, bound: usize) -> usize {
        if bound <= 1 {
            0
        } else {
            (self.next_u32() as usize) % bound
        }
    }
}

struct FighterSim<'a> {
    hp: f32,
    max_hp: f32,
    bp: f32,
    max_bp: f32,
    light: i32,
    max_light: i32,
    speed_dice: usize,
    resists: ResistSet,
    power_bonus: i32,
    deck: Vec<&'a CombatPage>,
    hand: Vec<&'a CombatPage>,
    draw_pile: Vec<&'a CombatPage>,
}

impl<'a> FighterSim<'a> {
    fn new(kp: Option<&KeyPage>, deck: Vec<&'a CombatPage>, power_bonus: i32, rng: &mut Rng) -> Self {
        let max_hp = kp.map(|k| k.hp as f32).unwrap_or(45.0).max(20.0);
        let max_bp = kp.map(|k| k.bp as f32).unwrap_or(22.0).max(10.0);
        let speed_dice = kp.map(|k| k.speed_dice.max(1) as usize).unwrap_or(1);
        let resists = kp.map(|k| k.resists).unwrap_or_default();
        let mut draw_pile = deck.clone();
        shuffle(&mut draw_pile, rng);
        let mut f = Self {
            hp: max_hp,
            max_hp,
            bp: max_bp,
            max_bp,
            light: 3,
            max_light: 3,
            speed_dice,
            resists,
            power_bonus,
            deck,
            hand: Vec::new(),
            draw_pile,
        };
        f.draw(4, rng);
        f
    }

    fn draw(&mut self, n: usize, rng: &mut Rng) {
        for _ in 0..n {
            if self.hand.len() >= 8 {
                break;
            }
            if self.draw_pile.is_empty() {
                if self.deck.is_empty() {
                    break;
                }
                self.draw_pile = self.deck.clone();
                shuffle(&mut self.draw_pile, rng);
            }
            if let Some(c) = self.draw_pile.pop() {
                self.hand.push(c);
            }
        }
    }
}

fn shuffle<T>(v: &mut [T], rng: &mut Rng) {
    for i in (1..v.len()).rev() {
        let j = rng.usize(i + 1);
        v.swap(i, j);
    }
}

/// Runs a fast 20-turn Monte Carlo reception simulation comparing `squad` vs `stage`.
pub fn simulate_squad_vs_stage(
    db: &GameDatabase,
    squad: &FloorSquad,
    stage: Option<&StageDef>,
    iterations: usize,
    smart_auto: bool,
) -> SimReport {
    let iters = iterations.max(1);
    let mut rng = Rng(0x517C_C1B7_2722_0A95);

    // Gather enemy templates from wave 0 (or default dummy enemy if no stage selected)
    let enemy_specs: Vec<(Option<&KeyPage>, Vec<&CombatPage>)> = if let Some(stg) = stage
        && let Some(wave) = stg.waves.first()
    {
        wave.units
            .iter()
            .filter_map(|uid| {
                let eu = db.enemy_units.get(uid)?;
                let kp = db
                    .enemy_key_pages
                    .get(&eu.book_id)
                    .or_else(|| db.key_pages.get(&eu.book_id));
                let mut cards: Vec<&CombatPage> = db
                    .enemy_decks
                    .get(&eu.deck_id)
                    .map(|ids| ids.iter().filter_map(|id| db.combat_pages.get(id)).collect())
                    .unwrap_or_default();
                if cards.is_empty() {
                    cards = fallback_enemy_deck(db);
                }
                Some((kp, cards))
            })
            .collect()
    } else {
        vec![(None, fallback_enemy_deck(db))]
    };

    let mut wins = 0usize;
    let mut total_win_turns = 0usize;
    let mut total_hp_pct = 0.0f32;
    let mut clash_wins = 0.0f32;
    let mut clash_total = 0.0f32;
    let mut total_light_end = 0.0f32;
    let mut total_turns = 0usize;
    let mut brick_turns = 0usize;
    let mut total_dmg = 0.0f32;

    for _ in 0..iters {
        let mut allies: Vec<FighterSim<'_>> = squad
            .librarians
            .iter()
            .map(|l| {
                let kp = db.key_pages.get(&l.key_page_id);
                let mut p_bonus = 0;
                for pid in &l.attributed_passive_ids {
                    if let Some(pd) = db.passives.get(pid) {
                        p_bonus += (pd.mechanics.power_bonus + pd.mechanics.strength_gain).round() as i32;
                    }
                }
                let cards: Vec<&CombatPage> = l
                    .deck
                    .iter()
                    .filter_map(|cid| db.combat_pages.get(cid))
                    .collect();
                FighterSim::new(kp, cards, p_bonus, &mut rng)
            })
            .collect();

        let mut enemies: Vec<FighterSim<'_>> = enemy_specs
            .iter()
            .map(|(kp, cards)| FighterSim::new(*kp, cards.clone(), 0, &mut rng))
            .collect();

        if allies.is_empty() || enemies.is_empty() {
            continue;
        }

        const MAX_TURNS: usize = 20;
        let initial_enemy_hp: f32 = enemies.iter().map(|e| e.max_hp).sum();
        let mut won_turn = None;

        for turn in 1..=MAX_TURNS {
            if enemies.iter().all(|e| e.hp <= 0.0) {
                won_turn = Some(turn - 1);
                break;
            }
            if allies.iter().all(|a| a.hp <= 0.0) {
                break;
            }
            total_turns += allies.iter().filter(|a| a.hp > 0.0).count();

            // Scene start: +1 Light, draw 1 page
            for f in allies.iter_mut().chain(enemies.iter_mut()) {
                if f.hp <= 0.0 {
                    continue;
                }
                if turn > 1 {
                    f.light = (f.light + 1).min(f.max_light + (turn / 3).min(2) as i32);
                    f.draw(1, &mut rng);
                }
                if f.bp <= 0.0 {
                    // Recover from stagger after 1 turn
                    f.bp = f.max_bp;
                }
            }

            // Pick cards per alive ally
            let mut ally_plays: Vec<(usize, Vec<&CombatPage>)> = Vec::new();
            for (ai, a) in allies.iter_mut().enumerate() {
                if a.hp <= 0.0 {
                    continue;
                }
                let mut chosen = Vec::new();
                let mut any_played = false;
                for _ in 0..a.speed_dice {
                    let pick_idx = a
                        .hand
                        .iter()
                        .enumerate()
                        .filter(|(_, c)| c.cost <= a.light)
                        .max_by(|(_, c1), (_, c2)| {
                            let s1 = card_play_utility(c1, a.light, a.hand.len(), smart_auto);
                            let s2 = card_play_utility(c2, a.light, a.hand.len(), smart_auto);
                            s1.total_cmp(&s2)
                        })
                        .map(|(i, _)| i);
                    if let Some(idx) = pick_idx {
                        let card = a.hand.remove(idx);
                        a.light -= card.cost;
                        let mech = card.effective_mechanics();
                        a.light = (a.light + mech.light_gain.round() as i32).min(a.max_light + 2);
                        a.draw(mech.draw_cards.round() as usize, &mut rng);
                        chosen.push(card);
                        any_played = true;
                    }
                }
                if !any_played {
                    brick_turns += 1;
                }
                total_light_end += a.light as f32;
                ally_plays.push((ai, chosen));
            }

            // Pick cards per alive enemy
            let mut enemy_plays: Vec<(usize, Vec<&CombatPage>)> = Vec::new();
            for (ei, e) in enemies.iter_mut().enumerate() {
                if e.hp <= 0.0 {
                    continue;
                }
                let mut chosen = Vec::new();
                for _ in 0..e.speed_dice {
                    if let Some(idx) = e
                        .hand
                        .iter()
                        .enumerate()
                        .filter(|(_, c)| c.cost <= e.light)
                        .max_by_key(|(_, c)| c.cost)
                        .map(|(i, _)| i)
                    {
                        let card = e.hand.remove(idx);
                        e.light -= card.cost;
                        let mech = card.effective_mechanics();
                        e.light = (e.light + mech.light_gain.round() as i32).min(e.max_light + 2);
                        e.draw(mech.draw_cards.round() as usize, &mut rng);
                        chosen.push(card);
                    }
                }
                enemy_plays.push((ei, chosen));
            }

            // Resolve clashes pairwise
            for (ai, cards) in &ally_plays {
                for card in cards {
                    let Some((ei, _)) = enemies
                        .iter()
                        .enumerate()
                        .find(|(_, e)| e.hp > 0.0)
                    else {
                        break;
                    };
                    let e_card = enemy_plays
                        .iter()
                        .find(|(idx, _)| *idx == ei)
                        .and_then(|(_, cs)| cs.first().copied());
                    let a_res = allies[*ai].resists;
                    let e_res = enemies[ei].resists;
                    let a_pwr = allies[*ai].power_bonus;
                    let e_pwr = enemies[ei].power_bonus;

                    let d_len = card.dice.len();
                    for di in 0..d_len {
                        let ad = &card.dice[di];
                        if let Some(ec) = e_card
                            && let Some(bd) = ec.dice.get(di)
                        {
                            let out = clash_die_vs_die(ad, a_pwr, &a_res, bd, e_pwr, &e_res);
                            clash_wins += out.p_win;
                            clash_total += 1.0;
                            let stagger_mult = if enemies[ei].bp <= 0.0 { 2.0 } else { 1.0 };
                            enemies[ei].hp -= out.expected_hp_dealt * stagger_mult;
                            enemies[ei].bp -= out.expected_bp_dealt;
                            allies[*ai].hp -= out.expected_hp_taken;
                            allies[*ai].bp -= out.expected_bp_taken;
                        } else if ad.btype == BehaviourType::Atk {
                            let (hp, bp) = unopposed_die_damage(ad, a_pwr, &e_res);
                            let stagger_mult = if enemies[ei].bp <= 0.0 { 2.0 } else { 1.0 };
                            enemies[ei].hp -= hp * stagger_mult;
                            enemies[ei].bp -= bp;
                        }
                    }
                }
            }

            // Check win at end of turn
            if enemies.iter().all(|e| e.hp <= 0.0) {
                won_turn = Some(turn);
                break;
            }
        }

        let rem_enemy_hp: f32 = enemies.iter().map(|e| e.hp.max(0.0)).sum();
        total_dmg += (initial_enemy_hp - rem_enemy_hp).max(0.0);

        if let Some(wt) = won_turn {
            wins += 1;
            total_win_turns += wt;
        }
        let ally_hp: f32 = allies.iter().map(|a| a.hp.max(0.0)).sum();
        let ally_max: f32 = allies.iter().map(|a| a.max_hp).sum();
        if ally_max > 0.0 {
            total_hp_pct += (ally_hp / ally_max) * 100.0;
        }
    }

    const MAX_TURNS: f32 = 20.0;
    SimReport {
        iterations: iters,
        win_rate: wins as f32 / iters as f32,
        avg_turns_to_win: if wins > 0 {
            total_win_turns as f32 / wins as f32
        } else {
            MAX_TURNS
        },
        avg_hp_remaining_pct: total_hp_pct / iters as f32,
        avg_clash_win_rate: if clash_total > 0.0 {
            clash_wins / clash_total
        } else {
            0.5
        },
        avg_light_end: if total_turns > 0 {
            total_light_end / total_turns as f32
        } else {
            0.0
        },
        brick_turn_rate: if total_turns > 0 {
            brick_turns as f32 / total_turns as f32
        } else {
            0.0
        },
        avg_dmg_per_turn: if total_turns > 0 {
            total_dmg / (total_turns as f32)
        } else {
            0.0
        },
    }
}

fn card_play_utility(c: &CombatPage, light: i32, hand_len: usize, smart_auto: bool) -> f32 {
    let m = c.effective_mechanics();
    let mut u = c.dice.iter().map(|d| d.avg()).sum::<f32>();
    if light <= 1 {
        u += m.light_gain * if smart_auto { 6.0 } else { 7.0 };
    } else {
        u += m.light_gain * 3.0;
    }
    if hand_len <= 3 {
        u += m.draw_cards * if smart_auto { 5.0 } else { 6.0 };
    } else {
        u += m.draw_cards * 2.5;
    }
    if !smart_auto && m.discard_trigger {
        u += 2.0;
    }
    u + m.power_bonus * 3.5 + m.strength_gain * 3.0
}

fn fallback_enemy_deck(db: &GameDatabase) -> Vec<&CombatPage> {
    [100001, 100002, 100003, 100004, 100005]
        .iter()
        .filter_map(|id| db.combat_pages.get(&LorId::vanilla(*id)))
        .collect()
}
