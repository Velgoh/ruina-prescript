use crate::nrbf::{parse_nrbf, NrbfValue};
use anyhow::{Context, Result};
use ruina_core::{LorId, Sephirah};
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::fs;
use std::path::{Path, PathBuf};

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PassiveSlotData {
    pub current_id: LorId,
    pub prev_id: LorId,
    pub receive_instance_id: i32,
    pub give_instance_id: i32,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct OwnedBookInstance {
    pub book_id: LorId,
    pub instance_id: i32,
    pub locked: bool,
    pub equipped_to_book_instance_id: i32,
    pub donor_book_instance_ids: Vec<i32>,
    pub deck: Vec<LorId>,
    pub passives: Vec<PassiveSlotData>,
    pub is_black_silence: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct LibrarianSaveState {
    pub unit_index: usize,
    pub name: String,
    #[serde(default)]
    pub name_id: i32,
    pub book_instance_id: i32,
    pub default_deck: Vec<LorId>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct FloorSaveState {
    pub sephirah: Sephirah,
    pub level: i32,
    pub progress: i32,
    #[serde(default)]
    pub mission_counts: HashMap<i32, i32>,
    pub units: Vec<LibrarianSaveState>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DropBoxEntry {
    pub drop_book_id: LorId,
    pub remaining_equips: HashMap<LorId, i32>,
    pub remaining_cards: HashMap<LorId, i32>,
}

#[derive(Debug, Clone)]
pub struct SaveFile {
    pub path: PathBuf,
    pub root: NrbfValue,
    pub snapshot: SaveSnapshot,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SaveSnapshot {
    pub version: String,
    pub chapter: i32,
    pub opened_sephirah: Vec<Sephirah>,
    pub cleared_stages: HashMap<LorId, i32>,
    pub unlocked_stages: Vec<LorId>,
    pub unequipped_cards: HashMap<LorId, usize>,
    pub total_owned_cards: HashMap<LorId, usize>,
    pub owned_books: Vec<OwnedBookInstance>,
    pub unburned_drop_books: HashMap<LorId, usize>,
    pub drop_boxes: HashMap<LorId, DropBoxEntry>,
    pub floors: HashMap<Sephirah, FloorSaveState>,
    pub story_seen: Vec<String>,
    #[serde(default)]
    pub blue_primary_active: bool,
    #[serde(default)]
    pub locked_ensemble_floors: Vec<Sephirah>,
}

pub fn default_save_dir() -> Option<PathBuf> {
    let profile = std::env::var_os("USERPROFILE")
        .or_else(|| std::env::var_os("LOCALAPPDATA").map(|p| PathBuf::from(p).parent().unwrap_or(Path::new(".")).into()))?;
    let dir = PathBuf::from(profile)
        .join("AppData")
        .join("LocalLow")
        .join("Project Moon")
        .join("LibraryOfRuina");
    if dir.is_dir() { Some(dir) } else { None }
}

pub fn discover_save_slots_in(dir: &Path) -> Vec<PathBuf> {
    let mut out = Vec::new();
    for slot in 1..=5 {
        let p = dir.join(format!("save_slot_{slot}.dat"));
        if p.exists() {
            out.push(p);
        }
    }
    if out.is_empty()
        && let Ok(rd) = fs::read_dir(dir)
    {
        for e in rd.flatten() {
            let p = e.path();
            if p.extension().and_then(|s| s.to_str()) == Some("dat")
                && let Some(name) = p.file_name().and_then(|s| s.to_str())
                && name.starts_with("save_slot_")
                && !name.contains("_tmp_")
            {
                out.push(p);
            }
        }
        out.sort();
    }
    out
}

pub fn discover_save_slots() -> Vec<PathBuf> {
    let Some(dir) = default_save_dir() else {
        return Vec::new();
    };
    discover_save_slots_in(&dir)
}

pub fn most_recent_save(paths: &[PathBuf]) -> Option<PathBuf> {
    paths
        .iter()
        .max_by_key(|p| {
            fs::metadata(p)
                .and_then(|m| m.modified())
                .unwrap_or(std::time::SystemTime::UNIX_EPOCH)
        })
        .cloned()
        .or_else(|| paths.first().cloned())
}

pub fn default_save_path() -> Option<PathBuf> {
    if let Some(env_save) = std::env::var_os("RUINA_SAVE_PATH") {
        let p = PathBuf::from(env_save);
        if p.exists() {
            return Some(p);
        }
    }
    most_recent_save(&discover_save_slots())
}

impl SaveFile {
    pub fn load(path: &Path) -> Result<Self> {
        let bytes = fs::read(path).with_context(|| format!("Reading save {}", path.display()))?;
        Self::from_bytes(path.to_path_buf(), &bytes)
    }

    pub fn from_bytes(path: PathBuf, bytes: &[u8]) -> Result<Self> {
        let root = parse_nrbf(bytes)?;
        let snapshot = extract_snapshot(&root)?;
        Ok(Self {
            path,
            root,
            snapshot,
        })
    }
}

pub(crate) fn decode_lor_id(v: &NrbfValue, pkg_table: &HashMap<i32, String>) -> Option<LorId> {
    if let Some(id) = v.as_i32() {
        return Some(LorId::vanilla(id));
    }
    let id = v.get("_id")?.as_i32()?;
    let pid = v.get("pid").and_then(|x| x.as_i32()).unwrap_or(2);
    let pkg = pkg_table.get(&pid).cloned().unwrap_or_default();
    Some(LorId {
        id,
        package_id: pkg,
    })
}

fn decode_deck(v: Option<&NrbfValue>, pkg_table: &HashMap<i32, String>) -> Vec<LorId> {
    let Some(arr) = v.and_then(|x| x.as_array()) else {
        return Vec::new();
    };
    arr.iter()
        .filter_map(|item| decode_lor_id(item, pkg_table))
        .collect()
}

pub fn extract_snapshot(root: &NrbfValue) -> Result<SaveSnapshot> {
    let mut pkg_table: HashMap<i32, String> = HashMap::new();
    if let Some(entries) = root.get("packageIdTable").and_then(|v| v.as_dict()) {
        for (pkg, num) in entries {
            if let Some(n) = num.as_i32() {
                pkg_table.insert(n, pkg.clone());
            }
        }
    }

    let version = root
        .get("_ver")
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .to_string();

    let mut opened_sephirah = Vec::new();
    if let Some(arr) = root.get("openedSephirah").and_then(|v| v.as_array()) {
        for item in arr {
            if let Some(s) = item.as_str().and_then(Sephirah::from_str_any) {
                opened_sephirah.push(s);
            }
        }
    }

    let mut cleared_stages = HashMap::new();
    let mut unlocked_stages = Vec::new();
    if let Some(ci) = root.get("clearInfo") {
        if let Some(arr) = ci.get("stageInfoList").and_then(|v| v.as_array()) {
            for item in arr {
                if let Some(sid) = item.get("stageId").and_then(|v| decode_lor_id(v, &pkg_table)) {
                    let cnt = item.get("clearCount").and_then(|v| v.as_i32()).unwrap_or(0);
                    cleared_stages.insert(sid, cnt);
                }
            }
        }
        if let Some(arr) = ci.get("stageUnlockedList").and_then(|v| v.as_array()) {
            for item in arr {
                if let Some(sid) = decode_lor_id(item, &pkg_table) {
                    unlocked_stages.push(sid);
                }
            }
        }
    }

    let mut unequipped_cards: HashMap<LorId, usize> = HashMap::new();
    if let Some(arr) = root
        .get("inventory")
        .and_then(|v| v.get("cardList"))
        .and_then(|v| v.as_array())
    {
        for item in arr {
            if let Some(cid) = item.get("id").and_then(|v| decode_lor_id(v, &pkg_table)) {
                let num = item.get("num").and_then(|v| v.as_i32()).unwrap_or(0).max(0) as usize;
                *unequipped_cards.entry(cid).or_insert(0) += num;
            }
        }
    }

    let mut owned_books = Vec::new();
    if let Some(bi) = root.get("bookInventory") {
        if let Some(arr) = bi.get("bookList").and_then(|v| v.as_array()) {
            for item in arr {
                if let Some(b) = parse_book_instance(item, &pkg_table, false) {
                    owned_books.push(b);
                }
            }
        }
        if let Some(bs) = bi.get("blackSilence")
            && !matches!(bs, NrbfValue::Null)
            && let Some(b) = parse_book_instance(bs, &pkg_table, true)
        {
            owned_books.push(b);
        }
    }

    // Total owned cards = unequipped inventory + cards currently in any owned book's deck + default decks
    let mut total_owned_cards = unequipped_cards.clone();
    for b in &owned_books {
        for cid in &b.deck {
            *total_owned_cards.entry(cid.clone()).or_insert(0) += 1;
        }
    }

    let mut unburned_drop_books = HashMap::new();
    if let Some(arr) = root
        .get("usingBookInventory")
        .and_then(|v| v.get("bookList"))
        .and_then(|v| v.as_array())
    {
        for item in arr {
            if let Some(bid) = item.get("id").and_then(|v| decode_lor_id(v, &pkg_table)) {
                let n = item.get("numm").and_then(|v| v.as_i32()).unwrap_or(0).max(0) as usize;
                if n > 0 {
                    *unburned_drop_books.entry(bid).or_insert(0) += n;
                }
            }
        }
    }

    let mut drop_boxes = HashMap::new();
    if let Some(arr) = root
        .get("dropBox")
        .and_then(|v| v.get("dropBoxList"))
        .and_then(|v| v.as_array())
    {
        for item in arr {
            if let Some(bid) = item
                .get("dropBookId")
                .and_then(|v| decode_lor_id(v, &pkg_table))
            {
                let mut eq = HashMap::new();
                if let Some(ea) = item.get("equipList").and_then(|v| v.as_array()) {
                    for e in ea {
                        if let Some(id) = e.get("id").and_then(|v| decode_lor_id(v, &pkg_table)) {
                            let c = e.get("count").and_then(|v| v.as_i32()).unwrap_or(0);
                            eq.insert(id, c);
                        }
                    }
                }
                let mut cards = HashMap::new();
                if let Some(ca) = item.get("cardList").and_then(|v| v.as_array()) {
                    for c in ca {
                        if let Some(id) = c.get("id").and_then(|v| decode_lor_id(v, &pkg_table)) {
                            let cnt = c.get("count").and_then(|v| v.as_i32()).unwrap_or(0);
                            cards.insert(id, cnt);
                        }
                    }
                }
                drop_boxes.insert(
                    bid.clone(),
                    DropBoxEntry {
                        drop_book_id: bid,
                        remaining_equips: eq,
                        remaining_cards: cards,
                    },
                );
            }
        }
    }

    let mut floors = HashMap::new();
    if let Some(fl) = root.get("floorList").and_then(|v| v.as_dict()) {
        for (key, val) in fl {
            let Some(seph) = Sephirah::from_str_any(key) else {
                continue;
            };
            let level = val.get("level").and_then(|v| v.as_i32()).unwrap_or(1);
            let progress = val.get("progress").and_then(|v| v.as_i32()).unwrap_or(0);
            let mut mission_counts = HashMap::new();
            if let Some(ml) = val
                .get("quest")
                .and_then(|q| q.get("missionList"))
                .and_then(|m| m.as_array())
            {
                for m in ml {
                    if let Some(mid) = m.get("id").and_then(|v| v.as_i32()) {
                        let cnt = m.get("count").and_then(|v| v.as_i32()).unwrap_or(0);
                        mission_counts.insert(mid, cnt);
                    }
                }
            }
            let mut units = Vec::new();
            if let Some(uarr) = val.get("unitList").and_then(|v| v.as_array()) {
                for (idx, u) in uarr.iter().enumerate() {
                    let name = u
                        .get("name")
                        .and_then(|v| v.as_str())
                        .unwrap_or("Librarian")
                        .to_string();
                    let name_id = u.get("nameID").and_then(|v| v.as_i32()).unwrap_or(-1);
                    let book_instance_id = u
                        .get("bookInstanceId")
                        .and_then(|v| v.as_i32())
                        .unwrap_or(-1);
                    let default_deck = decode_deck(
                        u.get("defaultBook").and_then(|db| db.get("deck")),
                        &pkg_table,
                    );
                    units.push(LibrarianSaveState {
                        unit_index: idx,
                        name,
                        name_id,
                        book_instance_id,
                        default_deck,
                    });
                }
            }
            floors.insert(
                seph,
                FloorSaveState {
                    sephirah: seph,
                    level,
                    progress,
                    mission_counts,
                    units,
                },
            );
        }
    }

    let mut story_seen = Vec::new();
    if let Some(arr) = root.get("storySee").and_then(|v| v.as_array()) {
        for item in arr {
            if let Some(s) = item.as_str() {
                story_seen.push(s.to_string());
            }
        }
    }

    // Read authoritative chapter from playHistory.currentchapterLevel when present; fall back only if missing/0
    let chapter = root
        .get("playHistory")
        .and_then(|ph| ph.get("currentchapterLevel"))
        .and_then(|v| v.as_i32())
        .filter(|&c| c > 0)
        .unwrap_or_else(|| infer_chapter(&cleared_stages, &opened_sephirah));

    let blue_primary_active = root
        .get("playHistory")
        .and_then(|ph| ph.get("Start_TheBlueReverberationPrimaryBattle"))
        .and_then(|v| v.as_i32())
        .unwrap_or(0)
        == 1;
    let locked_ensemble_floors = if blue_primary_active {
        [
            (70001, Sephirah::Malkuth),
            (70002, Sephirah::Yesod),
            (70003, Sephirah::Hod),
            (70004, Sephirah::Netzach),
            (70005, Sephirah::Tiphereth),
            (70006, Sephirah::Gebura),
            (70007, Sephirah::Chesed),
            (70008, Sephirah::Binah),
            (70009, Sephirah::Hokma),
            (70010, Sephirah::Keter),
        ]
        .into_iter()
        .filter(|(id, _)| cleared_stages.get(&LorId::vanilla(*id)).copied().unwrap_or(0) > 0)
        .map(|(_, seph)| seph)
        .collect()
    } else {
        Vec::new()
    };

    Ok(SaveSnapshot {
        version,
        chapter,
        opened_sephirah,
        cleared_stages,
        unlocked_stages,
        unequipped_cards,
        total_owned_cards,
        owned_books,
        unburned_drop_books,
        drop_boxes,
        floors,
        story_seen,
        blue_primary_active,
        locked_ensemble_floors,
    })
}

fn parse_book_instance(
    item: &NrbfValue,
    pkg_table: &HashMap<i32, String>,
    is_black_silence: bool,
) -> Option<OwnedBookInstance> {
    let book_id = item.get("id").and_then(|v| decode_lor_id(v, pkg_table))?;
    let instance_id = item.get("instanceId").and_then(|v| v.as_i32())?;
    let locked = item.get("invenlock").and_then(|v| v.as_i32()).unwrap_or(0) != 0;
    let equipped_to_book_instance_id = item
        .get("equipedpassivebookinstanceid")
        .and_then(|v| v.as_i32())
        .unwrap_or(-1);

    let mut donor_book_instance_ids = Vec::new();
    if let Some(arr) = item.get("equipedbooklist").and_then(|v| v.as_array()) {
        for d in arr {
            if let Some(did) = d.as_i32() {
                donor_book_instance_ids.push(did);
            }
        }
    }

    let mut deck = decode_deck(item.get("deck"), pkg_table);
    for extra_key in ["deck2", "deck3", "deck4"] {
        deck.extend(decode_deck(item.get(extra_key), pkg_table));
    }

    let mut passives = Vec::new();
    if let Some(arr) = item.get("allpassiveList").and_then(|v| v.as_array()) {
        for p in arr {
            let cid = p
                .get("passivecurrentid")
                .and_then(|v| decode_lor_id(v, pkg_table))
                .unwrap_or_else(|| LorId::vanilla(9999999));
            let pid = p
                .get("passiveprevid")
                .and_then(|v| decode_lor_id(v, pkg_table))
                .unwrap_or_else(|| LorId::vanilla(9999999));
            let rec = p
                .get("receivebookinstanceid")
                .and_then(|v| v.as_i32())
                .unwrap_or(instance_id);
            let giv = p
                .get("givebookinstanceid")
                .and_then(|v| v.as_i32())
                .unwrap_or(instance_id);
            passives.push(PassiveSlotData {
                current_id: cid,
                prev_id: pid,
                receive_instance_id: rec,
                give_instance_id: giv,
            });
        }
    }

    Some(OwnedBookInstance {
        book_id,
        instance_id,
        locked,
        equipped_to_book_instance_id,
        donor_book_instance_ids,
        deck,
        passives,
        is_black_silence,
    })
}

fn infer_chapter(cleared: &HashMap<LorId, i32>, opened: &[Sephirah]) -> i32 {
    let max_stage = cleared
        .iter()
        .filter(|(k, c)| **c > 0 && k.is_vanilla() && k.id < 100)
        .map(|(k, _)| k.id)
        .max()
        .unwrap_or(0);
    let mut ch = 1;
    if opened.len() >= 2 || max_stage >= 7 {
        ch = 2;
    }
    if opened.len() >= 5 || max_stage >= 15 {
        ch = 3;
    }
    if opened.len() >= 6 || max_stage >= 24 {
        ch = 4;
    }
    if opened.len() >= 8 || max_stage >= 35 {
        ch = 5;
    }
    if opened.len() >= 10 || max_stage >= 48 {
        ch = 6;
    }
    if max_stage >= 62 {
        ch = 7;
    }
    ch
}

impl SaveSnapshot {
    /// Returns unlocked librarian slot count for a given floor matching `LibraryFloorModel.UpdateOpenedCount`.
    pub fn unlocked_librarians(&self, seph: Sephirah) -> usize {
        let Some(fl) = self.floors.get(&seph) else {
            return 0;
        };
        if !self.opened_sephirah.contains(&seph) {
            return 0;
        }
        let lvl = fl.level;
        let by_floor = match seph {
            Sephirah::Tiphereth | Sephirah::Gebura | Sephirah::Chesed => match lvl {
                ..=2 => 3,
                3..=4 => 4,
                _ => 5,
            },
            Sephirah::Hokma => match lvl {
                ..=1 => 3,
                2..=3 => 4,
                _ => 5,
            },
            Sephirah::Binah => match lvl {
                ..=3 => 4,
                _ => 5,
            },
            _ => lvl.clamp(1, 5) as usize,
        };
        if fl.units.is_empty() {
            by_floor
        } else {
            by_floor.min(fl.units.len()).max(1)
        }
    }

    pub fn is_stage_cleared(&self, id: &LorId) -> bool {
        self.cleared_stages.get(id).copied().unwrap_or(0) > 0
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::{Duration, SystemTime};

    #[test]
    fn most_recent_save_picks_newest_slot() {
        let dir = std::env::temp_dir().join("ruina_multislot_test");
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).expect("create temp dir");
        let s1 = dir.join("save_slot_1.dat");
        let s3 = dir.join("save_slot_3.dat");
        let f1 = fs::File::create(&s1).expect("create slot 1");
        let f3 = fs::File::create(&s3).expect("create slot 3");
        let base = SystemTime::UNIX_EPOCH + Duration::from_secs(1_700_000_000);
        f1.set_modified(base).expect("set mtime 1");
        f3.set_modified(base + Duration::from_secs(60)).expect("set mtime 3");
        drop(f1);
        drop(f3);

        let slots = discover_save_slots_in(&dir);
        assert_eq!(slots.len(), 2);
        let picked = most_recent_save(&slots).expect("picked slot");
        assert_eq!(picked, s3);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn decode_lor_id_preserves_unknown_modded_package() {
        let obj = NrbfValue::Dict(vec![
            ("_id".to_string(), NrbfValue::Int32(999999)),
            ("pid".to_string(), NrbfValue::Int32(42)),
        ]);
        let pkg_table = HashMap::from([(42, "WorkshopMod".to_string())]);
        let decoded = decode_lor_id(&obj, &pkg_table).expect("decoded LorId");
        assert_eq!(decoded.id, 999999);
        assert_eq!(decoded.package_id, "WorkshopMod");
    }
}
