use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::fmt;

/// Unique game entity identifier (vanilla uses empty package_id).
#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
pub struct LorId {
    pub id: i32,
    #[serde(default)]
    pub package_id: String,
}

impl LorId {
    pub fn vanilla(id: i32) -> Self {
        Self {
            id,
            package_id: String::new(),
        }
    }

    pub fn modded(id: i32, package_id: impl Into<String>) -> Self {
        Self {
            id,
            package_id: package_id.into(),
        }
    }

    pub fn is_vanilla(&self) -> bool {
        self.package_id.is_empty()
    }
}

impl fmt::Display for LorId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        if self.package_id.is_empty() {
            write!(f, "{}", self.id)
        } else {
            write!(f, "{}:{}", self.package_id, self.id)
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
pub enum Sephirah {
    Keter,
    Malkuth,
    Yesod,
    Hod,
    Netzach,
    Tiphereth,
    Gebura,
    Chesed,
    Binah,
    Hokma,
}

impl Sephirah {
    pub const ALL: [Sephirah; 10] = [
        Sephirah::Keter,
        Sephirah::Malkuth,
        Sephirah::Yesod,
        Sephirah::Hod,
        Sephirah::Netzach,
        Sephirah::Tiphereth,
        Sephirah::Gebura,
        Sephirah::Chesed,
        Sephirah::Binah,
        Sephirah::Hokma,
    ];

    pub fn from_str_any(s: &str) -> Option<Self> {
        match s.trim().to_ascii_lowercase().as_str() {
            "keter" | "kether" => Some(Self::Keter),
            "malkuth" => Some(Self::Malkuth),
            "yesod" => Some(Self::Yesod),
            "hod" => Some(Self::Hod),
            "netzach" => Some(Self::Netzach),
            "tiphereth" => Some(Self::Tiphereth),
            "gebura" | "geburah" => Some(Self::Gebura),
            "chesed" => Some(Self::Chesed),
            "binah" => Some(Self::Binah),
            "hokma" => Some(Self::Hokma),
            _ => None,
        }
    }

    pub fn save_key(self) -> &'static str {
        match self {
            Self::Keter => "kether",
            Self::Malkuth => "malkuth",
            Self::Yesod => "yesod",
            Self::Hod => "hod",
            Self::Netzach => "netzach",
            Self::Tiphereth => "tiphereth",
            Self::Gebura => "gebura",
            Self::Chesed => "chesed",
            Self::Binah => "binah",
            Self::Hokma => "hokma",
        }
    }

    pub fn xml_name(self) -> &'static str {
        match self {
            Self::Keter => "Keter",
            Self::Malkuth => "Malkuth",
            Self::Yesod => "Yesod",
            Self::Hod => "Hod",
            Self::Netzach => "Netzach",
            Self::Tiphereth => "Tiphereth",
            Self::Gebura => "Gebura",
            Self::Chesed => "Chesed",
            Self::Binah => "Binah",
            Self::Hokma => "Hokma",
        }
    }

    pub fn display_name(self) -> &'static str {
        match self {
            Self::Keter => "Floor of General Works (Keter)",
            Self::Malkuth => "Floor of History (Malkuth)",
            Self::Yesod => "Floor of Tech. Sciences (Yesod)",
            Self::Hod => "Floor of Literature (Hod)",
            Self::Netzach => "Floor of Art (Netzach)",
            Self::Tiphereth => "Floor of Natural Sciences (Tiphereth)",
            Self::Gebura => "Floor of Language (Gebura)",
            Self::Chesed => "Floor of Social Sciences (Chesed)",
            Self::Binah => "Floor of Philosophy (Binah)",
            Self::Hokma => "Floor of Religion (Hokma)",
        }
    }

    pub fn short_name(self) -> &'static str {
        match self {
            Self::Keter => "Keter",
            Self::Malkuth => "Malkuth",
            Self::Yesod => "Yesod",
            Self::Hod => "Hod",
            Self::Netzach => "Netzach",
            Self::Tiphereth => "Tiphereth",
            Self::Gebura => "Gebura",
            Self::Chesed => "Chesed",
            Self::Binah => "Binah",
            Self::Hokma => "Hokma",
        }
    }

    pub fn csharp_enum(self) -> i32 {
        match self {
            Self::Malkuth => 1,
            Self::Yesod => 2,
            Self::Hod => 3,
            Self::Netzach => 4,
            Self::Tiphereth => 5,
            Self::Gebura => 6,
            Self::Chesed => 7,
            Self::Binah => 8,
            Self::Hokma => 9,
            Self::Keter => 10,
        }
    }

    pub fn plain_english_guide(self) -> &'static str {
        match self {
            Self::Keter => "All-rounder & raw power — best default squad for tough story fights.",
            Self::Malkuth => "Burn damage & clash sustain — great for long fights or clearing floor missions on easy stages.",
            Self::Yesod => "Heavy Blunt & raw offense — crush Blunt-weak enemies fast.",
            Self::Hod => "Slash, Bleed & debuffs — tear down Slash-weak or high-HP targets.",
            Self::Netzach => "Pierce & team healing — keeps everyone alive in multi-wave fights.",
            Self::Tiphereth => "Balanced scaling & utility — ramps up strong as fights go longer.",
            Self::Gebura => "High-clash Slash carry — dominates tough bosses and solo-carry brawls.",
            Self::Chesed => "Team Light & card sharing — keeps every librarian's hand full in group battles.",
            Self::Binah => "Pierce, status control & clash disruption — shuts down dangerous boss dice.",
            Self::Hokma => "Block & defense specialist — outlasts heavy hitters with strong guard dice.",
        }
    }

    pub fn prep_circle_cue(self) -> &'static str {
        match self {
            Self::Keter => "Prep screen: click Keter (General Works) — bottom center",
            Self::Malkuth => "Prep screen: click Malkuth (History) — lower right",
            Self::Yesod => "Prep screen: click Yesod (Tech. Sciences) — lower left",
            Self::Hod => "Prep screen: click Hod (Literature) — mid right",
            Self::Netzach => "Prep screen: click Netzach (Art) — mid left",
            Self::Tiphereth => "Prep screen: click Tiphereth (Natural Sciences) — center",
            Self::Gebura => "Prep screen: click Gebura (Language) — upper left",
            Self::Chesed => "Prep screen: click Chesed (Social Sciences) — upper right",
            Self::Binah => "Prep screen: click Binah (Philosophy) — top left",
            Self::Hokma => "Prep screen: click Hokma (Religion) — top right",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub enum Rarity {
    Common,
    Uncommon,
    Rare,
    Unique,
    Special,
}

impl Rarity {
    pub fn from_xml(s: &str) -> Self {
        match s.trim().to_ascii_lowercase().as_str() {
            "uncommon" => Self::Uncommon,
            "rare" => Self::Rare,
            "unique" => Self::Unique,
            "special" => Self::Special,
            _ => Self::Common,
        }
    }

    /// Max copies allowed in a single 9-card deck.
    pub fn max_deck_copies(self) -> usize {
        match self {
            Self::Common | Self::Uncommon => 3,
            Self::Rare => 2,
            Self::Unique => 1,
            Self::Special => 3,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum CardRange {
    Near,
    Far,
    FarArea,
    FarAreaEach,
    Special,
    Instance,
}

impl CardRange {
    pub fn from_xml(s: &str) -> Self {
        match s.trim().to_ascii_lowercase().as_str() {
            "far" => Self::Far,
            "fararea" => Self::FarArea,
            "farareaeach" => Self::FarAreaEach,
            "special" => Self::Special,
            "instance" => Self::Instance,
            _ => Self::Near,
        }
    }

    pub fn is_ranged(self) -> bool {
        matches!(self, Self::Far)
    }

    pub fn is_mass_attack(self) -> bool {
        matches!(self, Self::FarArea | Self::FarAreaEach)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum BehaviourType {
    Atk,
    Def,
    Standby,
}

impl BehaviourType {
    pub fn from_xml(s: &str) -> Self {
        match s.trim().to_ascii_lowercase().as_str() {
            "def" => Self::Def,
            "standby" => Self::Standby,
            _ => Self::Atk,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum BehaviourDetail {
    Slash,
    Penetrate,
    Hit,
    Guard,
    Evasion,
    None,
}

impl BehaviourDetail {
    pub fn from_xml(s: &str) -> Self {
        match s.trim().to_ascii_lowercase().as_str() {
            "slash" => Self::Slash,
            "penetrate" => Self::Penetrate,
            "hit" => Self::Hit,
            "guard" => Self::Guard,
            "evasion" => Self::Evasion,
            _ => Self::None,
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Slash => "Slash",
            Self::Penetrate => "Pierce",
            Self::Hit => "Blunt",
            Self::Guard => "Block",
            Self::Evasion => "Evade",
            Self::None => "None",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
pub enum ResistLevel {
    Fatal,      // XML: Weak
    Weak,       // XML: Vulnerable
    #[default]
    Normal,     // XML: Normal
    Endure,     // XML: Endure
    Ineffective,// XML: Resist
    Immune,     // XML: Immune
}

impl ResistLevel {
    pub fn from_xml(s: &str) -> Self {
        match s.trim().to_ascii_lowercase().as_str() {
            "weak" => Self::Fatal,
            "vulnerable" => Self::Weak,
            "endure" => Self::Endure,
            "resist" => Self::Ineffective,
            "immune" => Self::Immune,
            _ => Self::Normal,
        }
    }

    pub fn multiplier(self) -> f32 {
        match self {
            Self::Fatal => 2.0,
            Self::Weak => 1.5,
            Self::Normal => 1.0,
            Self::Endure => 0.5,
            Self::Ineffective => 0.25,
            Self::Immune => 0.0,
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Fatal => "Fatal",
            Self::Weak => "Weak",
            Self::Normal => "Normal",
            Self::Endure => "Endured",
            Self::Ineffective => "Ineff.",
            Self::Immune => "Immune",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct ResistSet {
    pub slash_hp: ResistLevel,
    pub pierce_hp: ResistLevel,
    pub blunt_hp: ResistLevel,
    pub slash_bp: ResistLevel,
    pub pierce_bp: ResistLevel,
    pub blunt_bp: ResistLevel,
}

impl ResistSet {
    pub fn hp_mult(&self, detail: BehaviourDetail) -> f32 {
        match detail {
            BehaviourDetail::Slash => self.slash_hp.multiplier(),
            BehaviourDetail::Penetrate => self.pierce_hp.multiplier(),
            BehaviourDetail::Hit => self.blunt_hp.multiplier(),
            _ => 1.0,
        }
    }

    pub fn bp_mult(&self, detail: BehaviourDetail) -> f32 {
        match detail {
            BehaviourDetail::Slash => self.slash_bp.multiplier(),
            BehaviourDetail::Penetrate => self.pierce_bp.multiplier(),
            BehaviourDetail::Hit => self.blunt_bp.multiplier(),
            _ => 1.0,
        }
    }
}

/// Mechanical signals extracted from Assembly-CSharp.dll CIL for a card, die, passive, or abno.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct CilMechanics {
    pub light_gain: f32,
    pub draw_cards: f32,
    pub power_bonus: f32,
    pub slash_power: f32,
    pub pierce_power: f32,
    pub blunt_power: f32,
    pub defense_power: f32,
    pub strength_gain: f32,
    pub endurance_gain: f32,
    pub haste_gain: f32,
    pub protection_gain: f32,
    pub fragile_inflict: f32,
    pub feeble_inflict: f32,
    pub disarm_inflict: f32,
    pub bind_inflict: f32,
    pub paralysis_inflict: f32,
    pub burn_inflict: f32,
    pub bleed_inflict: f32,
    pub smoke_gain: f32,
    pub charge_gain: f32,
    pub charge_spend: f32,
    pub hp_heal: f32,
    pub bp_heal: f32,
    pub singleton_check: bool,
    pub discard_trigger: bool,
    pub exhaust_on_use: bool,
    pub reuse_dice: bool,
    pub destroy_dice: bool,
    pub nullify_power: bool,
    pub extra_speed_die: bool,
    pub cost_reduction: f32,
    pub auto_p_unfriendly: bool,
    pub raw_keywords: Vec<String>,
}

impl CilMechanics {
    pub fn merge_from(&mut self, other: &CilMechanics) {
        self.light_gain += other.light_gain;
        self.draw_cards += other.draw_cards;
        self.power_bonus += other.power_bonus;
        self.slash_power += other.slash_power;
        self.pierce_power += other.pierce_power;
        self.blunt_power += other.blunt_power;
        self.defense_power += other.defense_power;
        self.strength_gain += other.strength_gain;
        self.endurance_gain += other.endurance_gain;
        self.haste_gain += other.haste_gain;
        self.protection_gain += other.protection_gain;
        self.fragile_inflict += other.fragile_inflict;
        self.feeble_inflict += other.feeble_inflict;
        self.disarm_inflict += other.disarm_inflict;
        self.bind_inflict += other.bind_inflict;
        self.paralysis_inflict += other.paralysis_inflict;
        self.burn_inflict += other.burn_inflict;
        self.bleed_inflict += other.bleed_inflict;
        self.smoke_gain += other.smoke_gain;
        self.charge_gain += other.charge_gain;
        self.charge_spend += other.charge_spend;
        self.hp_heal += other.hp_heal;
        self.bp_heal += other.bp_heal;
        self.singleton_check |= other.singleton_check;
        self.discard_trigger |= other.discard_trigger;
        self.exhaust_on_use |= other.exhaust_on_use;
        self.reuse_dice |= other.reuse_dice;
        self.destroy_dice |= other.destroy_dice;
        self.nullify_power |= other.nullify_power;
        self.extra_speed_die |= other.extra_speed_die;
        self.cost_reduction += other.cost_reduction;
        self.auto_p_unfriendly |= other.auto_p_unfriendly;
        for kw in &other.raw_keywords {
            if !self.raw_keywords.contains(kw) {
                self.raw_keywords.push(kw.clone());
            }
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DiceBehaviour {
    pub min: i32,
    pub max: i32,
    pub btype: BehaviourType,
    pub detail: BehaviourDetail,
    pub script: String,
    pub desc: String,
    pub mechanics: CilMechanics,
}

impl DiceBehaviour {
    pub fn avg(&self) -> f32 {
        (self.min + self.max) as f32 * 0.5
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CombatPage {
    pub id: LorId,
    pub name: String,
    pub artwork: String,
    pub rarity: Rarity,
    pub range: CardRange,
    pub cost: i32,
    pub chapter: i32,
    pub priority: i32,
    pub script: String,
    pub script_desc: String,
    pub options: Vec<String>,
    pub dice: Vec<DiceBehaviour>,
    pub mechanics: CilMechanics,
    pub is_collectible: bool,
    pub is_ego_or_special: bool,
}

impl CombatPage {
    pub fn is_only_page(&self) -> bool {
        self.options
            .iter()
            .any(|o| o.eq_ignore_ascii_case("OnlyPage") || o.eq_ignore_ascii_case("Personal"))
    }

    pub fn is_singleton_card(&self) -> bool {
        self.effective_mechanics().singleton_check
    }

    pub fn effective_mechanics(&self) -> CilMechanics {
        let mut m = self.mechanics.clone();
        for d in &self.dice {
            m.merge_from(&d.mechanics);
        }
        m
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PassiveSlotSpec {
    pub id: LorId,
    pub unlock_level: i32,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct KeyPage {
    pub id: LorId,
    pub text_id: i32,
    pub name: String,
    pub book_icon: String,
    #[serde(default)]
    pub character_skin: String,
    pub rarity: Rarity,
    pub chapter: i32,
    pub episode: i32,
    pub range_type: String,
    pub hp: i32,
    pub bp: i32,
    pub speed_min: i32,
    pub speed_max: i32,
    pub speed_dice: i32,
    pub passive_cost: i32,
    pub resists: ResistSet,
    pub passives: Vec<PassiveSlotSpec>,
    pub only_cards: Vec<i32>,
    pub categories: Vec<String>,
    pub is_enemy_only: bool,
    pub can_equip: bool,
    pub equip_limit: i32,
}

impl KeyPage {
    pub fn allows_ranged(&self) -> bool {
        let rt = self.range_type.trim().to_ascii_lowercase();
        matches!(rt.as_str(), "range" | "far" | "hybrid")
    }

    pub fn allows_melee(&self) -> bool {
        let rt = self.range_type.trim().to_ascii_lowercase();
        rt.is_empty() || matches!(rt.as_str(), "melee" | "near" | "hybrid")
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PassiveDef {
    pub id: LorId,
    pub name: String,
    pub desc: String,
    pub rarity: Rarity,
    pub cost: i32,
    pub inner_type: i32,
    pub can_give: bool,
    pub is_enemy_only: bool,
    pub mechanics: CilMechanics,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct EnemyUnitDef {
    pub id: LorId,
    pub name: String,
    pub book_id: LorId,
    pub deck_id: LorId,
    pub drop_table: Vec<(f32, LorId)>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct StageWaveDef {
    pub units: Vec<LorId>,
    #[serde(default)]
    pub available_number: i32,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct StageDef {
    pub id: LorId,
    pub name: String,
    pub chapter: i32,
    pub floor_num: i32,
    pub is_creature: bool,
    pub is_normal_invitation: bool,
    pub map_info: String,
    pub invitation_books: Vec<LorId>,
    pub invitation_value: Option<(i32, i32)>,
    pub waves: Vec<StageWaveDef>,
    pub reward_books: Vec<LorId>,
    #[serde(default)]
    pub floor_only: Vec<Sephirah>,
    #[serde(default)]
    pub except_floor: Vec<Sephirah>,
    #[serde(default)]
    pub condition_stages: Vec<LorId>,
}

impl StageDef {
    /// Maximum deployable librarians per wave if restricted (`AvailableUnit > 0`).
    pub fn max_deployable_librarians(&self) -> Option<usize> {
        self.waves
            .iter()
            .map(|w| w.available_number)
            .filter(|&n| n > 0)
            .max()
            .map(|n| n as usize)
    }

    /// Floor-only restrictions from XML, plus known Ensemble floor-locked vanilla IDs.
    pub fn effective_floor_only(&self) -> Vec<Sephirah> {
        if !self.floor_only.is_empty() {
            return self.floor_only.clone();
        }
        if self.id.is_vanilla() {
            match self.id.id {
                70001 => return vec![Sephirah::Malkuth],
                70002 => return vec![Sephirah::Yesod],
                70003 => return vec![Sephirah::Hod],
                70004 => return vec![Sephirah::Netzach],
                70005 => return vec![Sephirah::Tiphereth],
                70006 => return vec![Sephirah::Gebura],
                70007 => return vec![Sephirah::Chesed],
                70008 => return vec![Sephirah::Binah],
                70009 => return vec![Sephirah::Hokma],
                70010 => return vec![Sephirah::Keter],
                _ => {}
            }
        }
        Vec::new()
    }

    pub fn allows_floor(&self, seph: Sephirah) -> bool {
        let only = self.effective_floor_only();
        if !only.is_empty() && !only.contains(&seph) {
            return false;
        }
        !self.except_floor.contains(&seph)
    }

    /// Mirrors vanilla `UnitDataModel.IsLockUnit()` + `LibraryModel.IsBinahLockedInStage()`
    /// for `Begin Stageplay` (`UIPhase.BattleSetting`).
    pub fn is_unit_locked_in_battle_setting(
        &self,
        seph: Sephirah,
        unit_index: usize,
        red_mist_cleared: bool,
    ) -> bool {
        let is_patron = unit_index == 0;
        if is_patron && seph == Sephirah::Binah {
            if self.id.is_vanilla() && self.id.id == 50009 {
                return false;
            }
            if self.is_creature {
                return self.id.is_vanilla() && matches!(self.id.id, 208001 | 208002);
            }
            return !red_mist_cleared;
        }
        if self.id.is_vanilla() {
            if self.id.id == 50009
                && is_patron
                && matches!(
                    seph,
                    Sephirah::Malkuth
                        | Sephirah::Yesod
                        | Sephirah::Netzach
                        | Sephirah::Hod
                        | Sephirah::Tiphereth
                        | Sephirah::Chesed
                        | Sephirah::Hokma
                )
            {
                return true;
            }
            if matches!(self.id.id, 60002 | 70010) {
                return !is_patron;
            }
        }
        false
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DropBookDef {
    pub id: LorId,
    pub name: String,
    pub chapter: i32,
    pub book_icon: String,
    pub equip_prob: f32,
    pub equip_drops: Vec<LorId>,
    pub card_drops: Vec<LorId>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AbnormalityCardDef {
    pub id: String,
    pub sephirah: Sephirah,
    pub abnormality: String,
    pub name: String,
    pub desc: String,
    pub state: String,
    pub emotion_level: i32,
    pub floor_level: i32,
    pub script: String,
    pub mechanics: CilMechanics,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct FloorLevelStage {
    pub sephirah: Sephirah,
    pub level: i32,
    pub stage_id: i32,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct GameDatabase {
    pub language: String,
    pub game_dir: String,
    pub fingerprint: String,
    pub combat_pages: HashMap<LorId, CombatPage>,
    pub key_pages: HashMap<LorId, KeyPage>,
    pub enemy_key_pages: HashMap<LorId, KeyPage>,
    pub passives: HashMap<LorId, PassiveDef>,
    pub enemy_units: HashMap<LorId, EnemyUnitDef>,
    pub enemy_decks: HashMap<LorId, Vec<LorId>>,
    pub stages: HashMap<LorId, StageDef>,
    pub drop_books: HashMap<LorId, DropBookDef>,
    pub abno_cards: Vec<AbnormalityCardDef>,
    pub ego_cards: Vec<(Sephirah, LorId)>,
    pub floor_levels: Vec<FloorLevelStage>,
    #[serde(default)]
    pub librarian_name_presets: HashMap<i32, String>,
    #[serde(default)]
    pub floor_quests: HashMap<(Sephirah, i32), Vec<(i32, i32)>>,
    pub loaded_mods: Vec<String>,
}

impl GameDatabase {
    pub fn card_name(&self, id: &LorId) -> &str {
        self.combat_pages
            .get(id)
            .map(|c| c.name.as_str())
            .unwrap_or("Unknown Page")
    }

    pub fn book_name(&self, id: &LorId) -> &str {
        self.key_pages
            .get(id)
            .or_else(|| self.enemy_key_pages.get(id))
            .map(|b| b.name.as_str())
            .unwrap_or("Unknown Key Page")
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum Playstyle {
    #[serde(alias = "AutoP")]
    SmartAuto,
    Manual,
}

impl Playstyle {
    pub fn label(self) -> &'static str {
        match self {
            Self::SmartAuto => "Smart Auto-Battle",
            Self::Manual => "Manual",
        }
    }
}

/// Passive Attribution cost cap by Library Chapter (from `BookModel.GetMaxPassiveCost`).
/// Locked (0) in Chapters 1-3; 6 in Ch.4, 8 in Ch.5, 10 in Ch.6, 12 in Ch.7+.
pub fn max_passive_attribution_cost(chapter: i32) -> i32 {
    match chapter {
        ..=3 => 0,
        4 => 6,
        5 => 8,
        6 => 10,
        _ => 12,
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct LibrarianBuild {
    pub unit_index: usize,
    pub name: String,
    pub pinned: bool,
    #[serde(default)]
    pub is_reserve: bool,
    #[serde(default)]
    pub is_locked: bool,
    pub key_page_id: LorId,
    pub key_page_instance_id: i32,
    pub attributed_donor_instances: Vec<i32>,
    pub attributed_passive_ids: Vec<LorId>,
    #[serde(default)]
    pub attributed_passive_sources: Vec<(LorId, i32)>,
    pub deck: Vec<LorId>,
    #[serde(default)]
    pub extra_decks: Vec<Vec<LorId>>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct FloorSquad {
    pub sephirah: Sephirah,
    pub librarians: Vec<LibrarianBuild>,
}

impl FloorSquad {
    /// Returns a copy containing only active starting librarians (excluding reserve and locked slots).
    pub fn active_only(&self) -> Self {
        let active: Vec<LibrarianBuild> = self
            .librarians
            .iter()
            .filter(|l| !l.is_reserve && !l.is_locked)
            .cloned()
            .collect();
        Self {
            sephirah: self.sephirah,
            librarians: if active.is_empty() {
                self.librarians.clone()
            } else {
                active
            },
        }
    }
}
