use ruina_core::{BehaviourDetail, BehaviourType, DiceBehaviour, ResistSet};

#[derive(Debug, Clone, Copy)]
pub struct ClashOutcome {
    pub p_win: f32,
    pub p_tie: f32,
    pub p_lose: f32,
    pub expected_hp_dealt: f32,
    pub expected_bp_dealt: f32,
    pub expected_hp_taken: f32,
    pub expected_bp_taken: f32,
}

/// Exact analytical probability distribution over two uniform discrete dice rolls `[a_min..=a_max]` vs `[b_min..=b_max]`.
pub fn clash_die_vs_die(
    a: &DiceBehaviour,
    a_power: i32,
    a_res: &ResistSet,
    b: &DiceBehaviour,
    b_power: i32,
    b_res: &ResistSet,
) -> ClashOutcome {
    let a_lo = (a.min + a_power).max(1);
    let a_hi = (a.max + a_power).max(a_lo);
    let b_lo = (b.min + b_power).max(1);
    let b_hi = (b.max + b_power).max(b_lo);

    let a_cnt = (a_hi - a_lo + 1) as f32;
    let b_cnt = (b_hi - b_lo + 1) as f32;
    let total = a_cnt * b_cnt;

    let mut wins = 0u32;
    let mut ties = 0u32;
    let mut losses = 0u32;
    let mut hp_dealt = 0.0f32;
    let mut bp_dealt = 0.0f32;
    let mut hp_taken = 0.0f32;
    let mut bp_taken = 0.0f32;

    for x in a_lo..=a_hi {
        for y in b_lo..=b_hi {
            if x > y {
                wins += 1;
                let diff = (x - y) as f32;
                match (a.btype, b.btype) {
                    (BehaviourType::Atk, BehaviourType::Atk) => {
                        hp_dealt += x as f32 * b_res.hp_mult(a.detail);
                        bp_dealt += x as f32 * b_res.bp_mult(a.detail);
                    }
                    (BehaviourType::Atk, BehaviourType::Def) => {
                        if b.detail == BehaviourDetail::Guard {
                            hp_dealt += diff * b_res.hp_mult(a.detail);
                            bp_dealt += diff * b_res.bp_mult(a.detail);
                        } else {
                            // Evade lost: full attack lands
                            hp_dealt += x as f32 * b_res.hp_mult(a.detail);
                            bp_dealt += x as f32 * b_res.bp_mult(a.detail);
                        }
                    }
                    (BehaviourType::Def, BehaviourType::Atk) => {
                        if a.detail == BehaviourDetail::Guard {
                            bp_dealt += diff;
                        } else {
                            bp_dealt += x as f32;
                        }
                    }
                    (BehaviourType::Def, BehaviourType::Def) => {}
                    _ => {
                        hp_dealt += x as f32 * b_res.hp_mult(a.detail);
                        bp_dealt += x as f32 * b_res.bp_mult(a.detail);
                    }
                }
            } else if x == y {
                ties += 1;
            } else {
                losses += 1;
                let diff = (y - x) as f32;
                match (a.btype, b.btype) {
                    (BehaviourType::Atk, BehaviourType::Atk) => {
                        hp_taken += y as f32 * a_res.hp_mult(b.detail);
                        bp_taken += y as f32 * a_res.bp_mult(b.detail);
                    }
                    (BehaviourType::Def, BehaviourType::Atk) => {
                        if a.detail == BehaviourDetail::Guard {
                            hp_taken += diff * a_res.hp_mult(b.detail);
                            bp_taken += diff * a_res.bp_mult(b.detail);
                        } else {
                            hp_taken += y as f32 * a_res.hp_mult(b.detail);
                            bp_taken += y as f32 * a_res.bp_mult(b.detail);
                        }
                    }
                    (BehaviourType::Atk, BehaviourType::Def) => {
                        if b.detail == BehaviourDetail::Guard {
                            bp_taken += diff;
                        } else {
                            bp_taken += y as f32;
                        }
                    }
                    _ => {}
                }
            }
        }
    }

    ClashOutcome {
        p_win: wins as f32 / total,
        p_tie: ties as f32 / total,
        p_lose: losses as f32 / total,
        expected_hp_dealt: hp_dealt / total,
        expected_bp_dealt: bp_dealt / total,
        expected_hp_taken: hp_taken / total,
        expected_bp_taken: bp_taken / total,
    }
}

/// Unopposed hit value of a single die against target resistances.
pub fn unopposed_die_damage(die: &DiceBehaviour, power: i32, target_res: &ResistSet) -> (f32, f32) {
    if die.btype != BehaviourType::Atk {
        return (0.0, 0.0);
    }
    let avg = (die.avg() + power as f32).max(1.0);
    (
        avg * target_res.hp_mult(die.detail),
        avg * target_res.bp_mult(die.detail),
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use ruina_core::{CilMechanics, ResistLevel};

    #[test]
    fn analytical_clash_probabilities_match_exact_grid() {
        let atk = DiceBehaviour {
            min: 4,
            max: 6,
            btype: BehaviourType::Atk,
            detail: BehaviourDetail::Slash,
            script: String::new(),
            desc: String::new(),
            mechanics: CilMechanics::default(),
        };
        let guard = DiceBehaviour {
            min: 4,
            max: 6,
            btype: BehaviourType::Def,
            detail: BehaviourDetail::Guard,
            script: String::new(),
            desc: String::new(),
            mechanics: CilMechanics::default(),
        };
        let res = ResistSet {
            slash_hp: ResistLevel::Fatal, // 2.0x
            ..Default::default()
        };
        let out = clash_die_vs_die(&atk, 0, &ResistSet::default(), &guard, 0, &res);
        // 3x3 grid: 3 wins (5v4,6v4,6v5), 3 ties, 3 losses
        assert!((out.p_win - 1.0 / 3.0).abs() < 1e-5);
        assert!((out.p_tie - 1.0 / 3.0).abs() < 1e-5);
        assert!((out.p_lose - 1.0 / 3.0).abs() < 1e-5);
        // On wins vs guard, diff sums = 1 + 2 + 1 = 4, * 2.0 = 8, / 9 = 8/9
        assert!((out.expected_hp_dealt - 8.0 / 9.0).abs() < 1e-5);
        // On losses vs guard, guard deals stagger damage (bp_dealt) or takes stagger (bp_taken = 4/9)
        assert!((out.expected_bp_taken - 4.0 / 9.0).abs() < 1e-5);
    }
}

