use crate::nrbf::{parse_nrbf, serialize_nrbf, NrbfValue};
use crate::save_model::{decode_lor_id, extract_snapshot, SaveFile};
use crate::watcher::is_lor_running;
use anyhow::{bail, Context, Result};
use ruina_core::{FloorSquad, LorId, Sephirah};
use std::collections::{HashMap, HashSet};
use std::fs;
use std::path::PathBuf;
use std::time::{SystemTime, UNIX_EPOCH};

pub struct WriteBackOutcome {
    pub backup_path: PathBuf,
    pub bytes_written: usize,
}

const REQUIRED_ROOT_KEYS: [&str; 4] = ["_ver", "floorList", "bookInventory", "inventory"];

fn validate_root_keys(root: &NrbfValue, stage: &str) -> Result<()> {
    for key in REQUIRED_ROOT_KEYS {
        if root.get(key).is_none() {
            bail!("Save {stage} is missing required root key '{key}'");
        }
    }
    Ok(())
}

/// Applies a FloorSquad into a clone of the NrbfValue AST, verifies inventory conservation & round-trip,
/// creates a timestamped backup, and atomically writes to `save.path`.
pub fn write_squad_to_save(
    save: &SaveFile,
    squad: &FloorSquad,
    allow_if_game_running: bool,
) -> Result<WriteBackOutcome> {
    write_squads_to_save(save, std::slice::from_ref(squad), allow_if_game_running)
}

/// Atomically applies one or more FloorSquads (e.g. primary floor + leftover backup floor)
/// into a single backuped & verified save write.
pub fn write_squads_to_save(
    save: &SaveFile,
    squads: &[FloorSquad],
    allow_if_game_running: bool,
) -> Result<WriteBackOutcome> {
    if !allow_if_game_running && is_lor_running() {
        bail!("LibraryOfRuina.exe is running — raw save write-back blocked to prevent overwrite. Use Live Bridge Apply or close the game.");
    }
    validate_root_keys(&save.root, "source")?;
    if save.snapshot.owned_books.is_empty() {
        bail!("Refusing to write save: source save has 0 owned books (possibly corrupted)");
    }

    let mut new_root = save.root.clone();
    apply_squads_to_nrbf_root(&mut new_root, squads)?;

    let bytes = serialize_nrbf(&new_root).context("Serializing modified NRBF save")?;
    // Strict round-trip verification before touching disk
    let reparsed = parse_nrbf(&bytes).context("Round-trip NRBF re-parse failed")?;
    validate_root_keys(&reparsed, "reparsed")?;
    let _verified_snap = extract_snapshot(&reparsed).context("Round-trip SaveSnapshot check failed")?;

    // Timestamped backup
    let backup_dir = save
        .path
        .parent()
        .context("Invalid save parent dir")?
        .join("ruina_companion_backups");
    fs::create_dir_all(&backup_dir)?;
    let ts = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis())
        .unwrap_or(0);
    let stem = save
        .path
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or("save_slot_1");
    let backup_path = backup_dir.join(format!("{stem}_{ts}.dat.bak"));
    fs::copy(&save.path, &backup_path).context("Creating save backup")?;

    // Atomic write via temp + rename/replace
    let tmp_path = save.path.with_extension("dat.ruina_tmp");
    fs::write(&tmp_path, &bytes).context("Writing temporary save file")?;
    if let Err(e) = fs::rename(&tmp_path, &save.path) {
        let _ = fs::remove_file(&tmp_path);
        return Err(e).context("Atomically replacing save file");
    }

    Ok(WriteBackOutcome {
        backup_path,
        bytes_written: bytes.len(),
    })
}

pub fn apply_squad_to_nrbf_root(root: &mut NrbfValue, squad: &FloorSquad) -> Result<()> {
    apply_squads_to_nrbf_root(root, std::slice::from_ref(squad))
}

const RED_MIST_BOOK_ID: i32 = 250022;

fn is_fixed_deck_book_id(id: i32) -> bool {
    matches!(id, 8 | 102 | 180003 | 180004 | 180005 | 9100501)
}

/// Applies one or more FloorSquads into a mutable NrbfValue root, enforcing inventory conservation
/// and protecting locked Patron Key Pages & Purple Tear stances 1..3 (`deck2..deck4`).
pub fn apply_squads_to_nrbf_root(root: &mut NrbfValue, squads: &[FloorSquad]) -> Result<()> {
    if squads.is_empty() {
        bail!("Cannot write empty squads list");
    }

    let mut seen_floors = HashSet::new();
    let mut seen_insts = HashSet::new();
    for squad in squads {
        if !seen_floors.insert(squad.sephirah) {
            bail!("Duplicate floor {} in squads list", squad.sephirah.short_name());
        }
        for lib in &squad.librarians {
            if lib.key_page_instance_id > 0 && !seen_insts.insert(lib.key_page_instance_id) {
                bail!("Duplicate Key Page instanceId {} across squads", lib.key_page_instance_id);
            }
            for &donor in &lib.attributed_donor_instances {
                if donor > 0 && !seen_insts.insert(donor) {
                    bail!("Duplicate or equipped donor instanceId {donor} across squads");
                }
            }
        }
    }

    // 1. Snapshot old card counts across all owned books + inventory to enforce strict conservation.
    let before_snap = extract_snapshot(root)?;
    let inst_to_book_id: HashMap<i32, i32> = before_snap
        .owned_books
        .iter()
        .map(|b| (b.instance_id, b.book_id.id))
        .collect();
    let black_silence_inst: Option<i32> = before_snap
        .owned_books
        .iter()
        .find(|b| b.is_black_silence)
        .map(|b| b.instance_id);
    let is_fixed_inst = |inst: i32| -> bool {
        black_silence_inst == Some(inst)
            || inst_to_book_id
                .get(&inst)
                .copied()
                .is_some_and(is_fixed_deck_book_id)
    };
    let mut prev_floor_insts: HashSet<i32> = HashSet::new();
    for squad in squads {
        if let Some(fl) = before_snap.floors.get(&squad.sephirah) {
            for u in &fl.units {
                if u.book_instance_id > 0 {
                    prev_floor_insts.insert(u.book_instance_id);
                }
            }
        }
    }

    // Build package tables (pkg <-> pid)
    let mut pkg_to_pid: HashMap<String, i32> = HashMap::new();
    let mut pid_to_pkg: HashMap<i32, String> = HashMap::new();
    if let Some(entries) = root.get("packageIdTable").and_then(|v| v.as_dict()) {
        for (pkg, num) in entries {
            if let Some(n) = num.as_i32() {
                pkg_to_pid.insert(pkg.clone(), n);
                pid_to_pkg.insert(n, pkg.clone());
            }
        }
    }

    let encode_lor_id = |id: &LorId| -> NrbfValue {
        if id.is_vanilla() {
            NrbfValue::Int32(id.id)
        } else {
            let pid = pkg_to_pid.get(&id.package_id).copied().unwrap_or(2);
            NrbfValue::Dict(vec![
                ("_id".to_string(), NrbfValue::Int32(id.id)),
                ("pid".to_string(), NrbfValue::Int32(pid)),
            ])
        }
    };

    let mut skipped_locked: HashSet<(Sephirah, usize)> = HashSet::new();
    if let Some(fl_val) = root.get("floorList") {
        for squad in squads {
            let seph_key = squad.sephirah.save_key();
            if let Some(uarr) = fl_val
                .get(seph_key)
                .and_then(|f| f.get("unitList"))
                .and_then(|u| u.as_array())
            {
                for lib in &squad.librarians {
                    let cur_inst = uarr
                        .get(lib.unit_index)
                        .and_then(|u| u.get("bookInstanceId"))
                        .and_then(|v| v.as_i32())
                        .unwrap_or(-1);
                    if (squad.sephirah == Sephirah::Binah && lib.unit_index == 0)
                        || (cur_inst > 0
                            && is_fixed_inst(cur_inst)
                            && cur_inst != lib.key_page_instance_id)
                    {
                        skipped_locked.insert((squad.sephirah, lib.unit_index));
                    }
                }
            }
        }
    }

    // 2. Update unitList bookInstanceId on target floors, and revert displaced idle-floor units to defaultBook (0)
    let target_floors: HashSet<Sephirah> = squads.iter().map(|s| s.sephirah).collect();
    let mut claimed_insts: HashSet<i32> = HashSet::new();
    for s in squads {
        for l in &s.librarians {
            if skipped_locked.contains(&(s.sephirah, l.unit_index)) {
                continue;
            }
            if l.key_page_instance_id > 0 {
                claimed_insts.insert(l.key_page_instance_id);
            }
            for &d in &l.attributed_donor_instances {
                if d > 0 {
                    claimed_insts.insert(d);
                }
            }
        }
    }

    if let Some(fl_dict) = root.get_mut("floorList").and_then(|v| v.as_dict_mut()) {
        for (fkey, fval) in fl_dict.iter_mut() {
            let floor_seph = Sephirah::from_str_any(fkey);
            let is_target = floor_seph.is_some_and(|s| target_floors.contains(&s));
            if is_target {
                continue;
            }
            if let Some(uarr) = fval.get_mut("unitList").and_then(|v| v.as_array_mut()) {
                for (uidx, u) in uarr.iter_mut().enumerate() {
                    if floor_seph == Some(Sephirah::Binah) && uidx == 0 {
                        continue;
                    }
                    if let Some(inst) = u.get("bookInstanceId").and_then(|v| v.as_i32())
                        && inst > 0
                        && !is_fixed_inst(inst)
                        && claimed_insts.contains(&inst)
                    {
                        u.set_key("bookInstanceId", NrbfValue::Int32(0));
                    }
                }
            }
        }
    }

    for squad in squads {
        let seph_key = squad.sephirah.save_key();
        let floor = root
            .get_mut("floorList")
            .and_then(|fl| fl.get_mut(seph_key))
            .with_context(|| format!("Missing floor '{seph_key}' in save"))?;
        let unit_list = floor
            .get_mut("unitList")
            .and_then(|u| u.as_array_mut())
            .context("Missing unitList")?;
        for lib in &squad.librarians {
            if skipped_locked.contains(&(squad.sephirah, lib.unit_index)) {
                continue;
            }
            if let Some(u) = unit_list.get_mut(lib.unit_index)
                && lib.key_page_instance_id > 0
            {
                if inst_to_book_id.get(&lib.key_page_instance_id) == Some(&RED_MIST_BOOK_ID)
                    && !(squad.sephirah == Sephirah::Gebura && lib.unit_index == 0)
                {
                    bail!(
                        "Cannot equip The Red Mist (250022) on {} unit {}",
                        squad.sephirah.short_name(),
                        lib.unit_index
                    );
                }
                u.set_key("bookInstanceId", NrbfValue::Int32(lib.key_page_instance_id));
            }
        }
    }

    let mut all_equipped_insts: HashSet<i32> = HashSet::new();
    if let Some(fl_dict) = root.get("floorList").and_then(|v| v.as_dict()) {
        for (_, fval) in fl_dict {
            if let Some(uarr) = fval.get("unitList").and_then(|v| v.as_array()) {
                for u in uarr {
                    if let Some(inst) = u.get("bookInstanceId").and_then(|v| v.as_i32())
                        && inst > 0
                    {
                        all_equipped_insts.insert(inst);
                    }
                }
            }
        }
    }

    // 3. Clear any previous donor links for the target books and apply new decks & donors
    let target_inst_ids: Vec<i32> = squads
        .iter()
        .flat_map(|s| s.librarians.iter().map(move |l| (s.sephirah, l)))
        .filter(|(seph, l)| !skipped_locked.contains(&(*seph, l.unit_index)) && l.key_page_instance_id > 0)
        .map(|(_, l)| l.key_page_instance_id)
        .collect();
    let target_inst_set: HashSet<i32> = target_inst_ids.iter().copied().collect();
    let vanilla_pid = pkg_to_pid.get("").copied().unwrap_or(2);
    let chapter_cap = ruina_core::max_passive_attribution_cost(before_snap.chapter);

    if let Some(books) = root
        .get_mut("bookInventory")
        .and_then(|bi| bi.get_mut("bookList"))
        .and_then(|bl| bl.as_array_mut())
    {
        // Release old donor links pointing to target Key Pages, unequipped pages, or illegal Ch.1-2 locks,
        // clean borrowed/orphaned donor refs, and clear decks on Key Pages unequipped from floors
        for b in books.iter_mut() {
            let b_inst = b.get("instanceId").and_then(|v| v.as_i32()).unwrap_or(-1);
            let eq_to = b
                .get("equipedpassivebookinstanceid")
                .and_then(|v| v.as_i32())
                .unwrap_or(-1);
            let eq_to_target_or_unequipped = eq_to > 0
                && (target_inst_set.contains(&eq_to)
                    || !all_equipped_insts.contains(&eq_to)
                    || chapter_cap <= 0);
            if eq_to_target_or_unequipped || target_inst_set.contains(&b_inst) || (eq_to == 0 && chapter_cap <= 0) {
                b.set_key("equipedpassivebookinstanceid", NrbfValue::Int32(-1));
            }
            if b_inst > 0
                && !is_fixed_inst(b_inst)
                && !all_equipped_insts.contains(&b_inst)
                && (prev_floor_insts.contains(&b_inst) || claimed_insts.contains(&b_inst))
            {
                b.set_key("deck", NrbfValue::Array(Vec::new()));
            }
            if !target_inst_set.contains(&b_inst) {
                let clear_all_donors = !all_equipped_insts.contains(&b_inst) || chapter_cap <= 0;
                if clear_all_donors {
                    b.set_key("equipedbooklist", NrbfValue::Null);
                } else if let Some(donors) = b.get("equipedbooklist").and_then(|v| v.as_array()) {
                    let filtered: Vec<NrbfValue> = donors
                        .iter()
                        .filter(|d| d.as_i32().is_none_or(|id| !claimed_insts.contains(&id)))
                        .cloned()
                        .collect();
                    let next_val = if filtered.is_empty() {
                        NrbfValue::Null
                    } else {
                        NrbfValue::Array(filtered)
                    };
                    b.set_key("equipedbooklist", next_val);
                }
                if let Some(plist) = b.get_mut("allpassiveList").and_then(|v| v.as_array_mut()) {
                    for slot in plist.iter_mut() {
                        let prev_id = slot
                            .get("passiveprevid")
                            .and_then(|v| decode_lor_id(v, &pid_to_pkg))
                            .map(|l| l.id)
                            .unwrap_or(9_999_999);
                        let is_innate = prev_id > 0 && prev_id != 9_999_999;
                        let rec = slot
                            .get("receivebookinstanceid")
                            .and_then(|v| v.as_i32())
                            .unwrap_or(b_inst);
                        let giv = slot
                            .get("givebookinstanceid")
                            .and_then(|v| v.as_i32())
                            .unwrap_or(b_inst);
                        if is_innate {
                            let release_give = eq_to_target_or_unequipped
                                || target_inst_set.contains(&giv)
                                || claimed_insts.contains(&giv)
                                || (giv != b_inst && !all_equipped_insts.contains(&giv));
                            if release_give && giv != b_inst {
                                slot.set_key("givebookinstanceid", NrbfValue::Int32(b_inst));
                            }
                        } else if (clear_all_donors && (rec != b_inst || giv != b_inst))
                            || (rec != b_inst && claimed_insts.contains(&rec))
                            || (giv != b_inst && claimed_insts.contains(&giv))
                        {
                            slot.set_key(
                                "passivecurrentid",
                                NrbfValue::Dict(vec![
                                    ("_id".to_string(), NrbfValue::Int32(9_999_999)),
                                    ("pid".to_string(), NrbfValue::Int32(vanilla_pid)),
                                ]),
                            );
                            slot.set_key(
                                "passiveprevid",
                                NrbfValue::Dict(vec![
                                    ("_id".to_string(), NrbfValue::Int32(9_999_999)),
                                    ("pid".to_string(), NrbfValue::Int32(vanilla_pid)),
                                ]),
                            );
                            slot.set_key("receivebookinstanceid", NrbfValue::Int32(b_inst));
                            slot.set_key("givebookinstanceid", NrbfValue::Int32(b_inst));
                        }
                    }
                }
            }
        }

        // Track (donor_inst, receiver_inst, attributed_passive_ids) to update donor slots after receiver loop
        let mut donor_slot_links: Vec<(i32, i32, Vec<LorId>)> = Vec::new();

        // Apply each librarian's deck & donor list across all target squads
        for (seph, lib) in squads
            .iter()
            .flat_map(|s| s.librarians.iter().map(move |l| (s.sephirah, l)))
        {
            if skipped_locked.contains(&(seph, lib.unit_index)) || lib.key_page_instance_id <= 0 {
                continue;
            }
            let vanilla_pid = pkg_to_pid.get("").copied().unwrap_or(2);
            let default_donor = lib
                .attributed_donor_instances
                .first()
                .copied()
                .unwrap_or(lib.key_page_instance_id);
            let raw_sources: Vec<(LorId, i32)> = if !lib.attributed_passive_sources.is_empty() {
                lib.attributed_passive_sources.clone()
            } else {
                lib.attributed_passive_ids
                    .iter()
                    .cloned()
                    .map(|id| (id, default_donor))
                    .collect()
            };

            let mut applied_by_donor: HashMap<i32, Vec<LorId>> = HashMap::new();
            if let Some(book) = books.iter_mut().find(|b| {
                b.get("instanceId").and_then(|v| v.as_i32()) == Some(lib.key_page_instance_id)
            }) {
                if !is_fixed_inst(lib.key_page_instance_id) {
                    let encoded_deck: Vec<NrbfValue> = lib.deck.iter().map(encode_lor_id).collect();
                    book.set_key("deck", NrbfValue::Array(encoded_deck));
                }

                let donors_val = if lib.attributed_donor_instances.is_empty() {
                    NrbfValue::Null
                } else {
                    NrbfValue::Array(
                        lib.attributed_donor_instances
                            .iter()
                            .copied()
                            .map(NrbfValue::Int32)
                            .collect(),
                    )
                };
                book.set_key("equipedbooklist", donors_val);

                // Preserve existing innate passives on this Key Page first (passiveprevid != 9999999)
                let mut seen_passives: HashSet<LorId> = HashSet::new();
                let mut innate_passives: Vec<LorId> = Vec::new();
                if let Some(existing) = book.get("allpassiveList").and_then(|v| v.as_array()) {
                    for slot in existing {
                        if let Some(prev) = slot
                            .get("passiveprevid")
                            .and_then(|v| decode_lor_id(v, &pid_to_pkg))
                            && prev.id > 0
                            && prev.id != 9_999_999
                            && seen_passives.insert(prev.clone())
                        {
                            innate_passives.push(prev);
                        }
                    }
                }

                let donor_set: HashSet<i32> = lib.attributed_donor_instances.iter().copied().collect();
                let mut sources: Vec<(LorId, i32)> = Vec::new();
                for (pid, src_inst) in raw_sources {
                    if pid.id > 0
                        && pid.id != 9_999_999
                        && src_inst > 0
                        && src_inst != lib.key_page_instance_id
                        && donor_set.contains(&src_inst)
                        && seen_passives.insert(pid.clone())
                    {
                        sources.push((pid, src_inst));
                    }
                }

                let slot_count = 9usize;
                let mut slots = Vec::with_capacity(slot_count);
                for prev in innate_passives.into_iter().take(slot_count) {
                    let encoded = NrbfValue::Dict(vec![
                        ("_id".to_string(), NrbfValue::Int32(prev.id)),
                        (
                            "pid".to_string(),
                            NrbfValue::Int32(
                                pkg_to_pid.get(&prev.package_id).copied().unwrap_or(vanilla_pid),
                            ),
                        ),
                    ]);
                    slots.push(NrbfValue::Dict(vec![
                        ("passivecurrentid".to_string(), encoded.clone()),
                        ("passiveprevid".to_string(), encoded),
                        (
                            "receivebookinstanceid".to_string(),
                            NrbfValue::Int32(lib.key_page_instance_id),
                        ),
                        (
                            "givebookinstanceid".to_string(),
                            NrbfValue::Int32(lib.key_page_instance_id),
                        ),
                    ]));
                }

                for (p, src_inst) in sources {
                    if slots.len() >= slot_count {
                        break;
                    }
                    applied_by_donor
                        .entry(src_inst)
                        .or_default()
                        .push(p.clone());
                    let cid_val = NrbfValue::Dict(vec![
                        ("_id".to_string(), NrbfValue::Int32(p.id)),
                        (
                            "pid".to_string(),
                            NrbfValue::Int32(
                                pkg_to_pid.get(&p.package_id).copied().unwrap_or(vanilla_pid),
                            ),
                        ),
                    ]);
                    // Match PassiveModel.SuccessionPassiveForReserved:
                    // receiver stores donor in receivebookinstanceid and self in givebookinstanceid.
                    slots.push(NrbfValue::Dict(vec![
                        ("passivecurrentid".to_string(), cid_val),
                        (
                            "passiveprevid".to_string(),
                            NrbfValue::Dict(vec![
                                ("_id".to_string(), NrbfValue::Int32(9_999_999)),
                                ("pid".to_string(), NrbfValue::Int32(vanilla_pid)),
                            ]),
                        ),
                        ("receivebookinstanceid".to_string(), NrbfValue::Int32(src_inst)),
                        (
                            "givebookinstanceid".to_string(),
                            NrbfValue::Int32(lib.key_page_instance_id),
                        ),
                    ]));
                }

                while slots.len() < slot_count {
                    let empty_id = NrbfValue::Dict(vec![
                        ("_id".to_string(), NrbfValue::Int32(9_999_999)),
                        ("pid".to_string(), NrbfValue::Int32(vanilla_pid)),
                    ]);
                    slots.push(NrbfValue::Dict(vec![
                        ("passivecurrentid".to_string(), empty_id.clone()),
                        ("passiveprevid".to_string(), empty_id),
                        (
                            "receivebookinstanceid".to_string(),
                            NrbfValue::Int32(lib.key_page_instance_id),
                        ),
                        (
                            "givebookinstanceid".to_string(),
                            NrbfValue::Int32(lib.key_page_instance_id),
                        ),
                    ]));
                }
                book.set_key("allpassiveList", NrbfValue::Array(slots));
            }

            // Mark donor books as attributed to this target Key Page (both equipedpassivebookinstanceid and donor slot givebookinstanceid)
            for &donor_inst in &lib.attributed_donor_instances {
                let given_pids = applied_by_donor.remove(&donor_inst).unwrap_or_default();
                donor_slot_links.push((donor_inst, lib.key_page_instance_id, given_pids));
            }
        }

        for (donor_inst, receiver_inst, given_pids) in donor_slot_links {
            if let Some(donor) = books.iter_mut().find(|b| {
                b.get("instanceId").and_then(|v| v.as_i32()) == Some(donor_inst)
            }) {
                donor.set_key(
                    "equipedpassivebookinstanceid",
                    NrbfValue::Int32(receiver_inst),
                );
                if !given_pids.is_empty()
                    && let Some(plist) = donor.get_mut("allpassiveList").and_then(|v| v.as_array_mut())
                {
                    for slot in plist.iter_mut() {
                        let slot_pid = slot
                            .get("passiveprevid")
                            .and_then(|v| decode_lor_id(v, &pid_to_pkg))
                            .filter(|l| l.id > 0 && l.id != 9_999_999)
                            .or_else(|| {
                                slot.get("passivecurrentid")
                                    .and_then(|v| decode_lor_id(v, &pid_to_pkg))
                                    .filter(|l| l.id > 0 && l.id != 9_999_999)
                            });
                        if let Some(spid) = slot_pid
                            && given_pids.iter().any(|gp| gp == &spid)
                        {
                            slot.set_key("receivebookinstanceid", NrbfValue::Int32(donor_inst));
                            slot.set_key("givebookinstanceid", NrbfValue::Int32(receiver_inst));
                        }
                    }
                }
            }
        }
    }

    // 4. Recompute equipped cards across all books after edit and adjust inventory.cardList conservatively.
    let mut after_equipped: HashMap<LorId, usize> = HashMap::new();
    if let Some(books) = root
        .get("bookInventory")
        .and_then(|bi| bi.get("bookList"))
        .and_then(|bl| bl.as_array())
    {
        for b in books {
            for dk in ["deck", "deck2", "deck3", "deck4"] {
                if let Some(deck) = b.get(dk).and_then(|d| d.as_array()) {
                    for c in deck {
                        if let Some(lid) = decode_lor_id(c, &pid_to_pkg) {
                            *after_equipped.entry(lid).or_insert(0) += 1;
                        }
                    }
                }
            }
        }
    }

    // Reclaim excess copies first from unequipped books, then from idle (non-target) floors' books
    if let Some(books) = root
        .get_mut("bookInventory")
        .and_then(|bi| bi.get_mut("bookList"))
        .and_then(|bl| bl.as_array_mut())
    {
        for allow_idle_floor in [false, true] {
            let needs_reclaim = after_equipped.iter().any(|(cid, &used)| {
                used > before_snap.total_owned_cards.get(cid).copied().unwrap_or(0)
            });
            if !needs_reclaim {
                break;
            }
            for b in books.iter_mut() {
                let inst = b.get("instanceId").and_then(|v| v.as_i32()).unwrap_or(-1);
                if inst > 0 && (target_inst_set.contains(&inst) || is_fixed_inst(inst)) {
                    continue;
                }
                if !allow_idle_floor && inst > 0 && all_equipped_insts.contains(&inst) {
                    continue;
                }
                // Only reclaim from stance 0 ("deck") so Purple Tear stances 1..3 ("deck2".."deck4") stay untouched
                if let Some(deck) = b.get_mut("deck").and_then(|d| d.as_array_mut()) {
                    deck.retain(|c| {
                        let Some(lid) = decode_lor_id(c, &pid_to_pkg) else {
                            return true;
                        };
                        let total = before_snap.total_owned_cards.get(&lid).copied().unwrap_or(0);
                        let used = after_equipped.get(&lid).copied().unwrap_or(0);
                        if used > total {
                            if let Some(u) = after_equipped.get_mut(&lid) {
                                *u -= 1;
                            }
                            false
                        } else {
                            true
                        }
                    });
                }
            }
        }
    }

    for (cid, &used) in &after_equipped {
        let total = before_snap.total_owned_cards.get(cid).copied().unwrap_or(0);
        if used > total {
            bail!(
                "Cannot write squad: card {} requires {} copies but save only owns {}",
                cid,
                used,
                total
            );
        }
    }

    let mut new_unequipped: HashMap<LorId, usize> = HashMap::new();
    for (cid, &total) in &before_snap.total_owned_cards {
        let used = after_equipped.get(cid).copied().unwrap_or(0);
        new_unequipped.insert(cid.clone(), total - used);
    }

    if let Some(card_list) = root
        .get_mut("inventory")
        .and_then(|inv| inv.get_mut("cardList"))
        .and_then(|cl| cl.as_array_mut())
    {
        let mut updated_in_place: HashSet<LorId> = HashSet::new();
        for item in card_list.iter_mut() {
            if let Some(lid) = item.get("id").and_then(|v| decode_lor_id(v, &pid_to_pkg))
                && let Some(&cnt) = new_unequipped.get(&lid)
            {
                item.set_key("num", NrbfValue::Int32(cnt as i32));
                updated_in_place.insert(lid);
            }
        }
        let mut missing_entries: Vec<(LorId, usize)> = new_unequipped
            .into_iter()
            .filter(|(cid, cnt)| *cnt > 0 && !updated_in_place.contains(cid))
            .collect();
        missing_entries.sort_by_key(|(cid, _)| cid.id);
        for (cid, cnt) in missing_entries {
            card_list.push(NrbfValue::Dict(vec![
                ("id".to_string(), encode_lor_id(&cid)),
                ("num".to_string(), NrbfValue::Int32(cnt as i32)),
            ]));
        }
    }

    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn mk_unit(inst: i32) -> NrbfValue {
        NrbfValue::Dict(vec![
            ("name".into(), NrbfValue::Str("Unit".into())),
            ("nameID".into(), NrbfValue::Int32(0)),
            ("bookInstanceId".into(), NrbfValue::Int32(inst)),
        ])
    }

    fn mk_book(book_id: i32, inst: i32, deck: &[i32], deck2: &[i32]) -> NrbfValue {
        let enc = |xs: &[i32]| NrbfValue::Array(xs.iter().copied().map(NrbfValue::Int32).collect());
        NrbfValue::Dict(vec![
            ("id".into(), NrbfValue::Int32(book_id)),
            ("instanceId".into(), NrbfValue::Int32(inst)),
            ("invenlock".into(), NrbfValue::Int32(0)),
            ("equipedpassivebookinstanceid".into(), NrbfValue::Int32(-1)),
            ("equipedbooklist".into(), NrbfValue::Null),
            ("allpassiveList".into(), NrbfValue::Array(Vec::new())),
            ("deck".into(), enc(deck)),
            ("deck2".into(), enc(deck2)),
            ("deck3".into(), enc(&[])),
            ("deck4".into(), enc(&[])),
        ])
    }

    #[test]
    fn writer_preserves_purple_tear_extra_stances_and_locked_patrons() {
        let binah_deck = [8001, 8002, 8003];
        let pt_stance0 = [609001, 609001, 609001];
        let pt_stance2 = [609002, 609002, 609002];
        let mut root = NrbfValue::Dict(vec![
            ("_ver".into(), NrbfValue::Str("1".into())),
            ("openedSephirah".into(), NrbfValue::Array(vec![NrbfValue::Str("Binah".into()), NrbfValue::Str("Gebura".into())])),
            (
                "floorList".into(),
                NrbfValue::Dict(vec![
                    ("binah".into(), NrbfValue::Dict(vec![("level".into(), NrbfValue::Int32(1)), ("unitList".into(), NrbfValue::Array(vec![mk_unit(1), mk_unit(3)]))])),
                    ("gebura".into(), NrbfValue::Dict(vec![("level".into(), NrbfValue::Int32(1)), ("unitList".into(), NrbfValue::Array(vec![mk_unit(2), mk_unit(4)]))])),
                ]),
            ),
            (
                "bookInventory".into(),
                NrbfValue::Dict(vec![(
                    "bookList".into(),
                    NrbfValue::Array(vec![
                        mk_book(8, 1, &binah_deck, &[]),
                        mk_book(250022, 2, &[607003], &[]),
                        mk_book(250035, 3, &pt_stance0, &pt_stance2),
                        mk_book(250010, 4, &[1001], &[]),
                        mk_book(250011, 5, &[1001], &[]),
                    ]),
                )]),
            ),
            (
                "inventory".into(),
                NrbfValue::Dict(vec![(
                    "cardList".into(),
                    NrbfValue::Array(vec![NrbfValue::Dict(vec![
                        ("id".into(), NrbfValue::Int32(609001)),
                        ("num".into(), NrbfValue::Int32(3)),
                    ])]),
                )]),
            ),
        ]);

        // Writing onto Gebura's 2nd librarian trying to consume 609002 from PT's deck2 must fail rather than stripping deck2
        let illegal_rm = FloorSquad {
            sephirah: Sephirah::Binah,
            librarians: vec![ruina_core::LibrarianBuild {
                unit_index: 1,
                name: "Asst".into(),
                pinned: false,
                is_reserve: false,
                is_locked: false,
                key_page_id: LorId::vanilla(250022),
                key_page_instance_id: 2,
                attributed_donor_instances: vec![],
                attributed_passive_ids: vec![],
                attributed_passive_sources: vec![],
                deck: vec![],
                extra_decks: Vec::new(),
            }],
        };
        assert!(apply_squads_to_nrbf_root(&mut root.clone(), &[illegal_rm]).is_err());

        // Valid write on Binah Patron tries to overwrite deck -> writer preserves Binah's fixed Key Page & deck;
        // Gebura reclaims stance 0 excess from PT's deck while preserving deck2 untouched.
        let squad = FloorSquad {
            sephirah: Sephirah::Binah,
            librarians: vec![
                ruina_core::LibrarianBuild {
                    unit_index: 0,
                    name: "Binah".into(),
                    pinned: false,
                    is_reserve: false,
                is_locked: false,
                    key_page_id: LorId::vanilla(250011),
                    key_page_instance_id: 5,
                    attributed_donor_instances: vec![],
                    attributed_passive_ids: vec![],
                    attributed_passive_sources: vec![],
                    deck: vec![LorId::vanilla(1001)],
                extra_decks: Vec::new(),
                },
                ruina_core::LibrarianBuild {
                    unit_index: 1,
                    name: "Asst".into(),
                    pinned: false,
                    is_reserve: false,
                is_locked: false,
                    key_page_id: LorId::vanilla(250010),
                    key_page_instance_id: 4,
                    attributed_donor_instances: vec![],
                    attributed_passive_ids: vec![],
                    attributed_passive_sources: vec![],
                    deck: vec![LorId::vanilla(609001); 4], // needs 4, forcing reclaim from PT stance 0 only
                extra_decks: Vec::new(),
                },
            ],
        };
        apply_squads_to_nrbf_root(&mut root, &[squad]).expect("apply valid squad");

        let binah_u0_book = root.get("floorList").unwrap().get("binah").unwrap().get("unitList").unwrap().as_array().unwrap()[0]
            .get("bookInstanceId").unwrap().as_i32().unwrap();
        assert_eq!(binah_u0_book, 1, "Locked Binah Patron bookInstanceId must stay 1");

        let books = root.get("bookInventory").unwrap().get("bookList").unwrap().as_array().unwrap();
        let pt_book = books.iter().find(|b| b.get("instanceId").unwrap().as_i32() == Some(3)).unwrap();
        let pt_d2: Vec<i32> = pt_book.get("deck2").unwrap().as_array().unwrap().iter().filter_map(|v| v.as_i32()).collect();
        assert_eq!(pt_d2, pt_stance2, "Purple Tear deck2 must remain 100% intact");

        let rejected_book = books.iter().find(|b| b.get("instanceId").unwrap().as_i32() == Some(5)).unwrap();
        let rejected_deck: Vec<i32> = rejected_book.get("deck").unwrap().as_array().unwrap().iter().filter_map(|v| v.as_i32()).collect();
        assert_eq!(rejected_deck, vec![1001], "Rejected overwrite book for locked Binah must not be mutated or orphaned");
    }
}
