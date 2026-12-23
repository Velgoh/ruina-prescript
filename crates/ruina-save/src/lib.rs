pub mod nrbf;
pub mod save_model;
pub mod watcher;
pub mod writer;

pub use nrbf::*;
pub use save_model::*;
pub use watcher::*;
pub use writer::*;

#[cfg(test)]
mod tests {
    use super::*;
    use ruina_core::{FloorSquad, LibrarianBuild, LorId, Sephirah};

    #[test]
    fn real_save_round_trip_and_inventory_conservation() {
        let Some(save_path) = default_save_path() else {
            return;
        };
        let save = SaveFile::load(&save_path).expect("load real save_slot_1.dat");
        assert!(save.snapshot.owned_books.len() >= 10);
        assert!(!save.snapshot.total_owned_cards.is_empty());

        // Lossless NRBF round-trip
        let rebytes = serialize_nrbf(&save.root).expect("serialize nrbf");
        let reparsed = parse_nrbf(&rebytes).expect("reparse nrbf");
        let snap2 = extract_snapshot(&reparsed).expect("extract reparsed snapshot");
        assert_eq!(save.snapshot.owned_books.len(), snap2.owned_books.len());
        assert_eq!(
            save.snapshot.total_owned_cards,
            snap2.total_owned_cards
        );
        assert_eq!(save.snapshot.cleared_stages, snap2.cleared_stages);

        // Squad write-back in memory preserves total owned cards
        let mut root_copy = save.root.clone();
        let target_book = save
            .snapshot
            .owned_books
            .iter()
            .find(|b| !b.is_black_silence && b.instance_id > 0)
            .expect("an owned book");
        // Pick 9 cards from unequipped + target_book's existing deck (sorted for determinism)
        let mut available_cards = save.snapshot.unequipped_cards.clone();
        for cid in &target_book.deck {
            *available_cards.entry(cid.clone()).or_insert(0) += 1;
        }
        let mut sorted_avail: Vec<(LorId, usize)> = available_cards.into_iter().collect();
        sorted_avail.sort_by_key(|(id, _)| id.id);
        let mut test_deck = Vec::new();
        for (cid, cnt) in sorted_avail {
            for _ in 0..cnt.min(3) {
                if test_deck.len() < 9 {
                    test_deck.push(cid.clone());
                }
            }
        }
        assert_eq!(test_deck.len(), 9);
        // Pick real unused donor books (different book_id & not black silence) with distinct non-innate passives
        let target_innate: std::collections::HashSet<LorId> = target_book
            .passives
            .iter()
            .filter(|p| p.prev_id.id > 0 && p.prev_id.id != 9_999_999)
            .map(|p| p.prev_id.clone())
            .collect();
        let mut chosen_donors: Vec<(i32, LorId)> = Vec::new();
        let mut used_donor_pids: std::collections::HashSet<LorId> = target_innate.clone();
        for b in &save.snapshot.owned_books {
            if b.is_black_silence || b.instance_id <= 0 || b.instance_id == target_book.instance_id || b.book_id == target_book.book_id {
                continue;
            }
            if let Some(p) = b.passives.iter().find(|p| {
                p.prev_id.id > 0
                    && p.prev_id.id != 9_999_999
                    && !used_donor_pids.contains(&p.prev_id)
            }) {
                used_donor_pids.insert(p.prev_id.clone());
                chosen_donors.push((b.instance_id, p.prev_id.clone()));
                if chosen_donors.len() == 2 {
                    break;
                }
            }
        }
        assert_eq!(chosen_donors.len(), 2, "need two donors with distinct passives");
        let (d1_inst, d1_pid) = chosen_donors[0].clone();
        let (d2_inst, d2_pid) = chosen_donors[1].clone();

        let squad = FloorSquad {
            sephirah: Sephirah::Keter,
            librarians: vec![LibrarianBuild {
                unit_index: 0,
                name: "Roland".into(),
                pinned: false,
                is_reserve: false,
                is_locked: false,
                key_page_id: target_book.book_id.clone(),
                key_page_instance_id: target_book.instance_id,
                attributed_donor_instances: vec![d1_inst, d2_inst],
                attributed_passive_ids: vec![d1_pid.clone(), d2_pid.clone()],
                attributed_passive_sources: vec![
                    (d1_pid.clone(), d1_inst),
                    (d2_pid.clone(), d2_inst),
                ],
                deck: test_deck,
                extra_decks: Vec::new(),
            }],
        };
        apply_squad_to_nrbf_root(&mut root_copy, &squad).expect("apply squad");
        let modified_bytes = serialize_nrbf(&root_copy).unwrap();
        let modified_snap = extract_snapshot(&parse_nrbf(&modified_bytes).unwrap()).unwrap();
        assert_eq!(
            save.snapshot.total_owned_cards,
            modified_snap.total_owned_cards
        );
        assert_eq!(
            modified_snap.floors[&Sephirah::Keter].units[0].book_instance_id,
            target_book.instance_id
        );
        let updated_book = modified_snap
            .owned_books
            .iter()
            .find(|b| b.instance_id == target_book.instance_id)
            .unwrap();
        let orig_innate: Vec<_> = target_book
            .passives
            .iter()
            .filter(|p| p.prev_id.id > 0 && p.prev_id.id != 9_999_999)
            .map(|p| p.prev_id.clone())
            .collect();
        for innate_id in &orig_innate {
            assert!(
                updated_book
                    .passives
                    .iter()
                    .any(|p| &p.prev_id == innate_id && &p.current_id == innate_id),
                "innate passive {} must be preserved",
                innate_id
            );
        }
        let attr_slots: Vec<_> = updated_book
            .passives
            .iter()
            .filter(|p| p.current_id.id > 0 && p.current_id.id != 9_999_999 && p.prev_id.id == 9_999_999)
            .collect();
        assert_eq!(attr_slots.len(), 2);
        assert_eq!(attr_slots[0].receive_instance_id, d1_inst);
        assert_eq!(attr_slots[0].give_instance_id, target_book.instance_id);
        assert_eq!(attr_slots[1].receive_instance_id, d2_inst);
        assert_eq!(attr_slots[1].give_instance_id, target_book.instance_id);
        let mod_d1 = modified_snap
            .owned_books
            .iter()
            .find(|b| b.instance_id == d1_inst)
            .unwrap();
        assert_eq!(mod_d1.equipped_to_book_instance_id, target_book.instance_id);
        assert!(mod_d1
            .passives
            .iter()
            .any(|p| p.prev_id == d1_pid && p.give_instance_id == target_book.instance_id));

        // Verify invalid over-budget card fails
        let bad_squad = FloorSquad {
            sephirah: Sephirah::Keter,
            librarians: vec![LibrarianBuild {
                unit_index: 0,
                name: "Roland".into(),
                pinned: false,
                is_reserve: false,
                is_locked: false,
                key_page_id: target_book.book_id.clone(),
                key_page_instance_id: target_book.instance_id,
                attributed_donor_instances: vec![],
                attributed_passive_ids: vec![],
                attributed_passive_sources: vec![],
                deck: vec![LorId::vanilla(999_888); 9],
                extra_decks: Vec::new(),
            }],
        };
        let mut root_bad = save.root.clone();
        assert!(apply_squad_to_nrbf_root(&mut root_bad, &bad_squad).is_err());

        // Verify duplicate passive IDs are deduplicated and clearing empties attributed passives & donors
        let dup_squad = FloorSquad {
            sephirah: Sephirah::Keter,
            librarians: vec![LibrarianBuild {
                unit_index: 0,
                name: "Roland".into(),
                pinned: false,
                is_reserve: false,
                is_locked: false,
                key_page_id: target_book.book_id.clone(),
                key_page_instance_id: target_book.instance_id,
                attributed_donor_instances: vec![d1_inst],
                attributed_passive_ids: vec![d1_pid.clone(), d1_pid.clone()],
                attributed_passive_sources: vec![
                    (d1_pid.clone(), d1_inst),
                    (d1_pid.clone(), d1_inst),
                ],
                deck: squad.librarians[0].deck.clone(),
                extra_decks: Vec::new(),
            }],
        };
        let mut root_passives = save.root.clone();
        apply_squad_to_nrbf_root(&mut root_passives, &dup_squad).expect("apply dup squad");
        let dup_snap = extract_snapshot(&parse_nrbf(&serialize_nrbf(&root_passives).unwrap()).unwrap()).unwrap();
        let dup_book = dup_snap
            .owned_books
            .iter()
            .find(|b| b.instance_id == target_book.instance_id)
            .unwrap();
        let active_attr: Vec<_> = dup_book
            .passives
            .iter()
            .filter(|p| p.current_id.id > 0 && p.current_id.id != 9_999_999 && p.prev_id.id == 9_999_999)
            .collect();
        assert_eq!(active_attr.len(), 1, "duplicate passive ID must be deduplicated");

        let cleared_squad = FloorSquad {
            sephirah: Sephirah::Keter,
            librarians: vec![LibrarianBuild {
                unit_index: 0,
                name: "Roland".into(),
                pinned: false,
                is_reserve: false,
                is_locked: false,
                key_page_id: target_book.book_id.clone(),
                key_page_instance_id: target_book.instance_id,
                attributed_donor_instances: vec![],
                attributed_passive_ids: vec![],
                attributed_passive_sources: vec![],
                deck: squad.librarians[0].deck.clone(),
                extra_decks: Vec::new(),
            }],
        };
        apply_squad_to_nrbf_root(&mut root_passives, &cleared_squad).expect("clear passives");
        let cleared_snap = extract_snapshot(&parse_nrbf(&serialize_nrbf(&root_passives).unwrap()).unwrap()).unwrap();
        let cleared_book = cleared_snap
            .owned_books
            .iter()
            .find(|b| b.instance_id == target_book.instance_id)
            .unwrap();
        assert!(cleared_book.donor_book_instance_ids.is_empty());
        assert!(
            cleared_book
                .passives
                .iter()
                .filter(|p| p.prev_id.id == 9_999_999)
                .all(|p| p.current_id.id == 9_999_999),
            "all attributed passive slots must be cleared when empty"
        );

        // Verify Key Page swap reusing old Key Page's cards preserves total_owned_cards
        if let Some((swap_floor, swap_unit, cur_book)) = save
            .snapshot
            .floors
            .iter()
            .flat_map(|(&seph, fl)| fl.units.iter().map(move |u| (seph, u)))
            .find_map(|(seph, u)| {
                save.snapshot
                    .owned_books
                    .iter()
                    .find(|b| b.instance_id == u.book_instance_id && b.deck.len() == 9)
                    .map(|b| (seph, u, b))
            })
            && let Some(alt_book) = save
                .snapshot
                .owned_books
                .iter()
                .find(|b| !b.is_black_silence && b.instance_id > 0 && b.instance_id != cur_book.instance_id)
        {
            let swap_squad = FloorSquad {
                sephirah: swap_floor,
                librarians: vec![LibrarianBuild {
                    unit_index: swap_unit.unit_index,
                    name: swap_unit.name.clone(),
                    pinned: false,
                    is_reserve: false,
                is_locked: false,
                    key_page_id: alt_book.book_id.clone(),
                    key_page_instance_id: alt_book.instance_id,
                    attributed_donor_instances: vec![],
                    attributed_passive_ids: vec![],
                    attributed_passive_sources: vec![],
                    deck: cur_book.deck.clone(),
                extra_decks: Vec::new(),
                }],
            };
            let mut root_swap = save.root.clone();
            apply_squad_to_nrbf_root(&mut root_swap, &swap_squad).expect("swap key page");
            let swap_snap = extract_snapshot(&parse_nrbf(&serialize_nrbf(&root_swap).unwrap()).unwrap()).unwrap();
            assert_eq!(save.snapshot.total_owned_cards, swap_snap.total_owned_cards);
        }
    }

    #[test]
    fn strict_nrbf_rejects_inline_nested_objects() {
        let mut bad = Vec::new();
        // SerializationHeaderRecord (root=1, header=-1, maj=1, min=0)
        bad.push(0);
        bad.extend_from_slice(&1i32.to_le_bytes());
        bad.extend_from_slice(&(-1i32).to_le_bytes());
        bad.extend_from_slice(&1i32.to_le_bytes());
        bad.extend_from_slice(&0i32.to_le_bytes());
        // BinaryLibrary (id=2, "Test")
        bad.push(12);
        bad.extend_from_slice(&2i32.to_le_bytes());
        bad.push(4);
        bad.extend_from_slice(b"Test");
        // ClassWithMembersAndTypes (id=1, "Sd.Di", 1 member "li", BinaryType.Class=4, "Sd.Kv[]", lib=2, lib=2)
        bad.push(5);
        bad.extend_from_slice(&1i32.to_le_bytes());
        bad.push(5);
        bad.extend_from_slice(b"Sd.Di");
        bad.extend_from_slice(&1i32.to_le_bytes());
        bad.push(2);
        bad.extend_from_slice(b"li");
        bad.push(4);
        bad.push(7);
        bad.extend_from_slice(b"Sd.Kv[]");
        bad.extend_from_slice(&2i32.to_le_bytes());
        bad.extend_from_slice(&2i32.to_le_bytes());
        // Invalid inline BinaryArray (7) instead of MemberReference (9)
        bad.push(7);
        bad.extend_from_slice(&3i32.to_le_bytes());
        bad.push(0);
        bad.extend_from_slice(&1i32.to_le_bytes());
        bad.extend_from_slice(&0i32.to_le_bytes());
        bad.push(4);
        bad.push(5);
        bad.extend_from_slice(b"Sd.Kv");
        bad.extend_from_slice(&2i32.to_le_bytes());
        bad.push(11);

        let err = parse_nrbf(&bad).expect_err("inline nested BinaryArray must be rejected");
        assert!(
            err.to_string().contains("MemberReference"),
            "unexpected error: {err}"
        );
    }

    fn find_lor_managed_dir() -> Option<std::path::PathBuf> {
        let mut candidates = Vec::new();
        if let Some(gd) = std::env::var_os("RUINA_GAME_DIR") {
            candidates.push(std::path::PathBuf::from(gd));
        }
        for base in [
            r"C:\Program Files (x86)\Steam\steamapps\common\Library Of Ruina",
            r"C:\Program Files\Steam\steamapps\common\Library Of Ruina",
            r"D:\SteamLibrary\steamapps\common\Library Of Ruina",
            r"E:\SteamLibrary\steamapps\common\Library Of Ruina",
        ] {
            candidates.push(std::path::PathBuf::from(base));
        }
        for dir in candidates {
            let m = dir.join("LibraryOfRuina_Data").join("Managed");
            if m.join("Assembly-CSharp.dll").exists() {
                return Some(m);
            }
        }
        None
    }

    fn run_dotnet_verifier(bytes: &[u8], managed_dir: &std::path::Path, tag: &str) -> String {
        let tmp_path = std::env::temp_dir().join(format!(
            "ruina_dotnet_verify_{}_{}.dat",
            tag,
            std::process::id()
        ));
        std::fs::write(&tmp_path, bytes).expect("write temp verified save");

        let script = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("..")
            .join("..")
            .join("scripts")
            .join("verify_lor_save.ps1");

        let mut cmd = std::process::Command::new("powershell.exe");
        cmd.args([
            "-NoProfile",
            "-ExecutionPolicy",
            "Bypass",
            "-File",
            &script.to_string_lossy(),
            "-SavePath",
            &tmp_path.to_string_lossy(),
            "-ManagedDir",
            &managed_dir.to_string_lossy(),
        ]);
        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt;
            cmd.creation_flags(0x0800_0000);
        }
        let out = cmd.output().expect("run verify_lor_save.ps1");
        let _ = std::fs::remove_file(&tmp_path);

        let stdout = String::from_utf8_lossy(&out.stdout).into_owned();
        let stderr = String::from_utf8_lossy(&out.stderr);
        assert!(
            out.status.success(),
            "verify_lor_save.ps1 failed:\nstdout: {stdout}\nstderr: {stderr}"
        );
        assert!(
            stdout.contains("DOTNET_LOR_VERIFY_OK"),
            "unexpected verifier output: {stdout}"
        );
        stdout
    }

    #[test]
    fn real_dotnet_lor_savedata_round_trip() {
        let (Some(save_path), Some(managed_dir)) = (default_save_path(), find_lor_managed_dir()) else {
            return;
        };
        let save = SaveFile::load(&save_path).expect("load save");
        let target_book = save
            .snapshot
            .owned_books
            .iter()
            .find(|b| !b.is_black_silence && b.instance_id > 0)
            .expect("an owned book");

        let mut available_cards = save.snapshot.unequipped_cards.clone();
        for cid in &target_book.deck {
            *available_cards.entry(cid.clone()).or_insert(0) += 1;
        }
        let mut sorted_avail: Vec<(LorId, usize)> = available_cards.into_iter().collect();
        sorted_avail.sort_by_key(|(id, _)| id.id);
        let mut test_deck = Vec::new();
        for (cid, cnt) in sorted_avail {
            for _ in 0..cnt.min(3) {
                if test_deck.len() < 9 {
                    test_deck.push(cid.clone());
                }
            }
        }
        assert_eq!(test_deck.len(), 9);

        let squad = FloorSquad {
            sephirah: Sephirah::Keter,
            librarians: vec![LibrarianBuild {
                unit_index: 0,
                name: "Roland".into(),
                pinned: false,
                is_reserve: false,
                is_locked: false,
                key_page_id: target_book.book_id.clone(),
                key_page_instance_id: target_book.instance_id,
                attributed_donor_instances: vec![],
                attributed_passive_ids: vec![],
                attributed_passive_sources: vec![],
                deck: test_deck,
                extra_decks: Vec::new(),
            }],
        };

        let mut root_copy = save.root.clone();
        apply_squad_to_nrbf_root(&mut root_copy, &squad).expect("apply squad");
        let bytes = serialize_nrbf(&root_copy).expect("serialize nrbf");
        run_dotnet_verifier(&bytes, &managed_dir, "single");
    }

    #[test]
    fn real_dotnet_lor_attributed_passives_round_trip() {
        let (Some(save_path), Some(managed_dir)) = (default_save_path(), find_lor_managed_dir()) else {
            return;
        };
        let save = SaveFile::load(&save_path).expect("load save");
        if save.snapshot.chapter < 4 || !save.snapshot.floors.contains_key(&Sephirah::Tiphereth) {
            return;
        }
        let receivers: Vec<_> = save
            .snapshot
            .owned_books
            .iter()
            .filter(|b| !b.is_black_silence && b.instance_id > 0)
            .take(3)
            .collect();
        if receivers.len() < 3 {
            return;
        }
        let recv_ids: std::collections::HashSet<i32> = receivers.iter().map(|b| b.instance_id).collect();
        let donors: Vec<_> = save
            .snapshot
            .owned_books
            .iter()
            .filter(|b| {
                !b.is_black_silence
                    && b.instance_id > 0
                    && !recv_ids.contains(&b.instance_id)
                    && b.passives
                        .iter()
                        .any(|p| p.prev_id.id > 0 && p.prev_id.id != 9_999_999)
            })
            .take(3)
            .collect();
        if donors.len() < 3 {
            return;
        }
        let mut pool = save.snapshot.unequipped_cards.clone();
        for b in &receivers {
            for cid in &b.deck {
                *pool.entry(cid.clone()).or_insert(0) += 1;
            }
        }
        let mut avail: Vec<_> = pool.into_iter().collect();
        avail.sort_by_key(|(id, _)| id.id);
        let mut libs = Vec::new();
        for idx in 0..3 {
            let mut deck = Vec::new();
            for (cid, cnt) in avail.iter_mut() {
                let take = (*cnt).min(3).min(9 - deck.len());
                for _ in 0..take {
                    deck.push(cid.clone());
                }
                *cnt -= take;
                if deck.len() == 9 {
                    break;
                }
            }
            if deck.len() < 9 {
                return;
            }
            let donor = donors[idx];
            let pid = donor
                .passives
                .iter()
                .find(|p| p.prev_id.id > 0 && p.prev_id.id != 9_999_999)
                .unwrap()
                .prev_id
                .clone();
            libs.push(LibrarianBuild {
                unit_index: idx,
                name: format!("Tiph{idx}"),
                pinned: false,
                is_reserve: false,
                is_locked: false,
                key_page_id: receivers[idx].book_id.clone(),
                key_page_instance_id: receivers[idx].instance_id,
                attributed_donor_instances: vec![donor.instance_id],
                attributed_passive_ids: vec![pid.clone()],
                attributed_passive_sources: vec![(pid, donor.instance_id)],
                deck,
                extra_decks: Vec::new(),
            });
        }
        let squad = FloorSquad {
            sephirah: Sephirah::Tiphereth,
            librarians: libs,
        };
        let mut root_copy = save.root.clone();
        apply_squad_to_nrbf_root(&mut root_copy, &squad).expect("apply tiphereth passive squad");
        let bytes = serialize_nrbf(&root_copy).expect("serialize nrbf");
        let out = run_dotnet_verifier(&bytes, &managed_dir, "tiph_attr");
        let attr_count: usize = out
            .split("attrPassives=")
            .nth(1)
            .and_then(|s| s.trim().split(|c: char| !c.is_ascii_digit()).next())
            .and_then(|n| n.parse().ok())
            .unwrap_or(0);
        assert!(attr_count >= 3, "expected >=3 attributed passives, got stdout: {out}");
    }

    #[test]
    fn real_dotnet_lor_multifloor_round_trip() {
        let (Some(save_path), Some(managed_dir)) = (default_save_path(), find_lor_managed_dir()) else {
            return;
        };
        let save = SaveFile::load(&save_path).expect("load save");
        if !save.snapshot.floors.contains_key(&Sephirah::Malkuth) {
            return;
        }
        let usable_books: Vec<_> = save
            .snapshot
            .owned_books
            .iter()
            .filter(|b| !b.is_black_silence && b.instance_id > 0)
            .collect();
        if usable_books.len() < 2 {
            return;
        }
        let b1 = usable_books[0];
        let b2 = usable_books[1];

        let mut pool = save.snapshot.unequipped_cards.clone();
        for b in [b1, b2] {
            for cid in &b.deck {
                *pool.entry(cid.clone()).or_insert(0) += 1;
            }
        }
        let mut keys: Vec<_> = pool.into_iter().collect();
        keys.sort_by_key(|(id, _)| id.id);

        let take_9 = |avail: &mut Vec<(LorId, usize)>| -> Option<Vec<LorId>> {
            let mut deck = Vec::new();
            for (cid, cnt) in avail.iter_mut() {
                let take = (*cnt).min(3).min(9 - deck.len());
                for _ in 0..take {
                    deck.push(cid.clone());
                }
                *cnt -= take;
                if deck.len() == 9 {
                    return Some(deck);
                }
            }
            None
        };
        let (Some(d1), Some(d2)) = (take_9(&mut keys), take_9(&mut keys)) else {
            return;
        };

        let k_squad = FloorSquad {
            sephirah: Sephirah::Keter,
            librarians: vec![LibrarianBuild {
                unit_index: 0,
                name: "Roland".into(),
                pinned: false,
                is_reserve: false,
                is_locked: false,
                key_page_id: b1.book_id.clone(),
                key_page_instance_id: b1.instance_id,
                attributed_donor_instances: vec![],
                attributed_passive_ids: vec![],
                attributed_passive_sources: vec![],
                deck: d1,
                extra_decks: Vec::new(),
            }],
        };
        let m_squad = FloorSquad {
            sephirah: Sephirah::Malkuth,
            librarians: vec![LibrarianBuild {
                unit_index: 0,
                name: "Malkuth".into(),
                pinned: false,
                is_reserve: false,
                is_locked: false,
                key_page_id: b2.book_id.clone(),
                key_page_instance_id: b2.instance_id,
                attributed_donor_instances: vec![],
                attributed_passive_ids: vec![],
                attributed_passive_sources: vec![],
                deck: d2,
                extra_decks: Vec::new(),
            }],
        };

        let mut root_copy = save.root.clone();
        apply_squads_to_nrbf_root(&mut root_copy, &[k_squad, m_squad]).expect("apply multifloor");
        let bytes = serialize_nrbf(&root_copy).expect("serialize nrbf");
        run_dotnet_verifier(&bytes, &managed_dir, "multi");

        // Verify duplicate Key Page across floors is rejected cleanly
        let dup_m = FloorSquad {
            sephirah: Sephirah::Malkuth,
            librarians: vec![LibrarianBuild {
                unit_index: 0,
                name: "Malkuth".into(),
                pinned: false,
                is_reserve: false,
                is_locked: false,
                key_page_id: b1.book_id.clone(),
                key_page_instance_id: b1.instance_id,
                attributed_donor_instances: vec![],
                attributed_passive_ids: vec![],
                attributed_passive_sources: vec![],
                deck: vec![],
                extra_decks: Vec::new(),
            }],
        };
        let dup_k = FloorSquad {
            sephirah: Sephirah::Keter,
            librarians: vec![LibrarianBuild {
                unit_index: 0,
                name: "Roland".into(),
                pinned: false,
                is_reserve: false,
                is_locked: false,
                key_page_id: b1.book_id.clone(),
                key_page_instance_id: b1.instance_id,
                attributed_donor_instances: vec![],
                attributed_passive_ids: vec![],
                attributed_passive_sources: vec![],
                deck: vec![],
                extra_decks: Vec::new(),
            }],
        };
        let mut root_dup = save.root.clone();
        assert!(apply_squads_to_nrbf_root(&mut root_dup, &[dup_k, dup_m]).is_err());
    }

    #[test]
    fn real_dotnet_lor_cross_floor_borrow_round_trip() {
        let (Some(save_path), Some(managed_dir)) = (default_save_path(), find_lor_managed_dir()) else {
            return;
        };
        let save = SaveFile::load(&save_path).expect("load save");
        if !save.snapshot.floors.contains_key(&Sephirah::Malkuth) {
            return;
        }
        let k_inst = save.snapshot.floors[&Sephirah::Keter].units[0].book_instance_id;
        let Some(k_book) = save
            .snapshot
            .owned_books
            .iter()
            .find(|b| b.instance_id == k_inst && b.deck.len() == 9)
        else {
            return;
        };

        // Borrow Keter unit 0's equipped Key Page & exact 9-card deck onto Malkuth unit 0 (1-floor Abno scenario)
        let borrow_squad = FloorSquad {
            sephirah: Sephirah::Malkuth,
            librarians: vec![LibrarianBuild {
                unit_index: 0,
                name: "Malkuth".into(),
                pinned: false,
                is_reserve: false,
                is_locked: false,
                key_page_id: k_book.book_id.clone(),
                key_page_instance_id: k_book.instance_id,
                attributed_donor_instances: vec![],
                attributed_passive_ids: vec![],
                attributed_passive_sources: vec![],
                deck: k_book.deck.clone(),
                extra_decks: Vec::new(),
            }],
        };

        let mut root_copy = save.root.clone();
        apply_squad_to_nrbf_root(&mut root_copy, &borrow_squad).expect("cross-floor borrow");
        let bytes = serialize_nrbf(&root_copy).expect("serialize nrbf");
        let reparsed = parse_nrbf(&bytes).expect("reparse");
        let after_snap = extract_snapshot(&reparsed).expect("extract");

        assert_eq!(after_snap.floors[&Sephirah::Keter].units[0].book_instance_id, 0);
        assert_eq!(
            after_snap.floors[&Sephirah::Malkuth].units[0].book_instance_id,
            k_book.instance_id
        );
        assert_eq!(save.snapshot.total_owned_cards, after_snap.total_owned_cards);
        run_dotnet_verifier(&bytes, &managed_dir, "borrow");
    }

    #[test]
    fn real_save_reads_chapter_2_and_scrubs_dangling_ch2_donor_locks() {
        let Some(save_path) = default_save_path() else {
            return;
        };
        let Some(managed_dir) = find_lor_managed_dir() else {
            return;
        };
        let save = SaveFile::load(&save_path).expect("load real save");
        assert!(save.snapshot.chapter >= 2, "playHistory.currentchapterLevel should be >= 2");

        // Force Ch.2 on a cloned NRBF root so this test remains stable as the live save advances.
        let mut root_copy = save.root.clone();
        if let Some(ph) = root_copy.get_mut("playHistory") {
            ph.set_key("currentchapterLevel", NrbfValue::Int32(2));
        }

        // Apply empty-passive build on an active unit; writer should scrub all dangling Ch.2 donor locks
        let (target_floor, target_unit_idx, target_name, target_book) = save
            .snapshot
            .floors
            .iter()
            .flat_map(|(&seph, fl)| fl.units.iter().map(move |u| (seph, u)))
            .find_map(|(seph, u)| {
                save.snapshot
                    .owned_books
                    .iter()
                    .find(|b| b.instance_id == u.book_instance_id && b.deck.len() == 9)
                    .map(|b| (seph, u.unit_index, u.name.clone(), b))
            })
            .or_else(|| {
                save.snapshot
                    .owned_books
                    .iter()
                    .find(|b| b.instance_id > 0 && !b.is_black_silence && b.deck.len() == 9)
                    .map(|b| (Sephirah::Keter, 0usize, "Roland".to_string(), b))
            })
            .expect("owned book with 9 cards");
        let clean_squad = FloorSquad {
            sephirah: target_floor,
            librarians: vec![LibrarianBuild {
                unit_index: target_unit_idx,
                name: target_name,
                pinned: false,
                is_reserve: false,
                is_locked: false,
                key_page_id: target_book.book_id.clone(),
                key_page_instance_id: target_book.instance_id,
                attributed_donor_instances: vec![],
                attributed_passive_ids: vec![],
                attributed_passive_sources: vec![],
                deck: target_book.deck.clone(),
                extra_decks: Vec::new(),
            }],
        };

        apply_squad_to_nrbf_root(&mut root_copy, &clean_squad).expect("apply clean squad");
        let bytes = serialize_nrbf(&root_copy).expect("serialize");
        let clean_snap = extract_snapshot(&parse_nrbf(&bytes).expect("parse")).expect("extract");

        for b in &clean_snap.owned_books {
            assert!(
                b.donor_book_instance_ids.is_empty(),
                "Book inst={} still has dangling donor links in Ch.2: {:?}",
                b.instance_id,
                b.donor_book_instance_ids
            );
            assert_eq!(
                b.equipped_to_book_instance_id, -1,
                "Book inst={} still marked equippedTo={}",
                b.instance_id, b.equipped_to_book_instance_id
            );
        }
        run_dotnet_verifier(&bytes, &managed_dir, "ch2_scrub");
    }

    #[test]
    fn unlocked_librarians_matches_lor_for_all_floors() {
        use std::collections::HashMap;
        let mut snap = SaveSnapshot {
            version: String::new(),
            chapter: 5,
            opened_sephirah: Sephirah::ALL.to_vec(),
            cleared_stages: HashMap::new(),
            unlocked_stages: Vec::new(),
            unequipped_cards: HashMap::new(),
            total_owned_cards: HashMap::new(),
            owned_books: Vec::new(),
            unburned_drop_books: HashMap::new(),
            drop_boxes: HashMap::new(),
            floors: HashMap::new(),
            story_seen: Vec::new(),
            blue_primary_active: false,
            locked_ensemble_floors: Vec::new(),
        };
        let mk_units = || {
            (0..5)
                .map(|i| LibrarianSaveState {
                    unit_index: i,
                    name: format!("U{i}"),
                    name_id: -1,
                    book_instance_id: 0,
                    default_deck: vec![],
                })
                .collect()
        };
        for seph in Sephirah::ALL {
            snap.floors.insert(
                seph,
                FloorSaveState {
                    sephirah: seph,
                    level: 1,
                    progress: 0,
                    mission_counts: HashMap::new(),
                    units: mk_units(),
                },
            );
        }

        for lvl in 1..=5 {
            for seph in Sephirah::ALL {
                snap.floors.get_mut(&seph).unwrap().level = lvl;
            }
            let expected_mid = match lvl {
                1..=2 => 3,
                3..=4 => 4,
                _ => 5,
            };
            let expected_hokma = match lvl {
                1 => 3,
                2..=3 => 4,
                _ => 5,
            };
            let expected_binah = match lvl {
                1..=3 => 4,
                _ => 5,
            };
            assert_eq!(snap.unlocked_librarians(Sephirah::Tiphereth), expected_mid);
            assert_eq!(snap.unlocked_librarians(Sephirah::Gebura), expected_mid);
            assert_eq!(snap.unlocked_librarians(Sephirah::Chesed), expected_mid);
            assert_eq!(snap.unlocked_librarians(Sephirah::Hokma), expected_hokma);
            assert_eq!(snap.unlocked_librarians(Sephirah::Binah), expected_binah);
            assert_eq!(snap.unlocked_librarians(Sephirah::Keter), lvl as usize);
            assert_eq!(snap.unlocked_librarians(Sephirah::Yesod), lvl as usize);
        }

        if let Some(save_path) = default_save_path() {
            let live = SaveFile::load(&save_path).expect("load live save");
            if live.snapshot.opened_sephirah.contains(&Sephirah::Tiphereth) {
                let lvl = live.snapshot.floors.get(&Sephirah::Tiphereth).map(|f| f.level).unwrap_or(1);
                if lvl <= 2 {
                    assert_eq!(live.snapshot.unlocked_librarians(Sephirah::Tiphereth), 3);
                }
            }
        }
    }
}
