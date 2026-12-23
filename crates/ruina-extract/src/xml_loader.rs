use crate::cil_analyzer::CilDatabase;
use anyhow::Result;
use quick_xml::events::Event;
use quick_xml::Reader;
use ruina_core::{
    AbnormalityCardDef, BehaviourDetail, BehaviourType, CardRange, CilMechanics, CombatPage,
    DiceBehaviour, DropBookDef, EnemyUnitDef, FloorLevelStage, GameDatabase, KeyPage, LorId,
    PassiveDef, PassiveSlotSpec, Rarity, ResistLevel, ResistSet, Sephirah, StageDef,
    StageWaveDef,
};
use std::collections::HashMap;
use std::fs;
use std::path::Path;

fn sanitize_display_text(s: &str) -> String {
    if !s.chars().any(|c| matches!(c, '\u{2160}'..='\u{2169}' | '\u{2170}'..='\u{2179}')) {
        return s.to_string();
    }
    let mut out = String::with_capacity(s.len());
    for ch in s.chars() {
        match ch {
            '\u{2160}' => out.push('I'),
            '\u{2161}' => out.push_str("II"),
            '\u{2162}' => out.push_str("III"),
            '\u{2163}' => out.push_str("IV"),
            '\u{2164}' => out.push('V'),
            '\u{2165}' => out.push_str("VI"),
            '\u{2166}' => out.push_str("VII"),
            '\u{2167}' => out.push_str("VIII"),
            '\u{2168}' => out.push_str("IX"),
            '\u{2169}' => out.push('X'),
            '\u{2170}' => out.push('i'),
            '\u{2171}' => out.push_str("ii"),
            '\u{2172}' => out.push_str("iii"),
            '\u{2173}' => out.push_str("iv"),
            '\u{2174}' => out.push('v'),
            '\u{2175}' => out.push_str("vi"),
            '\u{2176}' => out.push_str("vii"),
            '\u{2177}' => out.push_str("viii"),
            '\u{2178}' => out.push_str("ix"),
            '\u{2179}' => out.push('x'),
            _ => out.push(ch),
        }
    }
    out
}

#[derive(Default)]
struct LocBundle {
    card_names: HashMap<i32, String>,
    card_descs: HashMap<i32, String>,
    ability_descs: HashMap<String, String>,
    book_names: HashMap<i32, String>,
    passive_names: HashMap<i32, String>,
    passive_descs: HashMap<i32, String>,
    stage_names: HashMap<i32, String>,
    dropbook_names: HashMap<String, String>,
    char_names: HashMap<i32, String>,
    creature_names: HashMap<i32, String>,
    abno_cards: HashMap<String, (String, String, String)>, // id -> (abno, name, desc)
}

pub fn load_game_database(
    data_dir: &Path,
    text_assets: &[(String, String)],
    cil: &CilDatabase,
    lang: &str,
    fingerprint: String,
) -> Result<GameDatabase> {
    let lang_prefix = format!("{}_", lang.to_ascii_uppercase());
    let mut loc = LocBundle::default();
    let mut librarian_name_presets: HashMap<i32, String> = HashMap::new();

    // 1. Parse localization XMLs (merging duplicates cleanly)
    for (name, xml) in text_assets {
        if !name.starts_with(&lang_prefix) {
            continue;
        }
        let rest = &name[lang_prefix.len()..];
        if rest.starts_with("BattleCards") {
            parse_loc_cards(xml, &mut loc);
        } else if rest.starts_with("BattleCardAbilities") {
            parse_loc_abilities(xml, &mut loc);
        } else if rest == "Books" {
            parse_loc_books(xml, &mut loc);
        } else if rest.starts_with("PassiveDesc") {
            parse_loc_passives(xml, &mut loc);
        } else if rest == "StageName" {
            parse_loc_simple_id(xml, &mut loc.stage_names);
        } else if rest == "Dropbook" {
            parse_loc_dropbook(xml, &mut loc.dropbook_names);
        } else if rest == "CharactersName" {
            parse_loc_simple_id(xml, &mut loc.char_names);
        } else if rest == "CreatureName" {
            parse_loc_simple_id(xml, &mut loc.creature_names);
        } else if rest == "AbnormalityCards" {
            parse_loc_abno(xml, &mut loc.abno_cards);
        } else if rest == "NormalLibrariansNamePreset" {
            parse_loc_simple_id(xml, &mut librarian_name_presets);
        }
    }

    let mut db = GameDatabase {
        language: lang.to_string(),
        game_dir: data_dir
            .parent()
            .unwrap_or(data_dir)
            .to_string_lossy()
            .into_owned(),
        fingerprint,
        librarian_name_presets,
        ..Default::default()
    };

    // 2. Parse static XMLs (vanilla)
    let mut card_drop_tables: HashMap<i32, Vec<i32>> = HashMap::new();
    for (name, xml) in text_assets {
        if is_locale_asset(name) {
            continue;
        }
        if name.starts_with("CardInfo") {
            parse_card_info(xml, "", name, &loc, cil, &mut db.combat_pages);
        } else if name.starts_with("EquipPage_enemy") || name.starts_with("EquipPage_creature") {
            parse_equip_pages(xml, "", true, &loc, &mut db.enemy_key_pages);
        } else if name.starts_with("EquipPage_") {
            parse_equip_pages(xml, "", false, &loc, &mut db.key_pages);
        } else if name.starts_with("PassiveList") {
            let enemy_only = name.contains("Creature") || name.contains("ch7_");
            parse_passives(xml, "", enemy_only, &loc, cil, &mut db.passives);
        } else if name.starts_with("StageInfo") {
            parse_stages(xml, "", &loc, &mut db.stages);
        } else if name.starts_with("EnemyUnitInfo") {
            parse_enemies(xml, "", &loc, &mut db.enemy_units);
        } else if name.starts_with("Deck_enemy_") || name.starts_with("Deck_creature") {
            parse_decks(xml, "", &mut db.enemy_decks);
        } else if name.starts_with("DropBook_") {
            parse_drop_books(xml, "", &loc, &mut db.drop_books);
        } else if name.starts_with("CardDropTable_") {
            parse_card_drop_table(xml, &mut card_drop_tables);
        } else if name.starts_with("EmotionCard_") && name != "EmotionCard_enemy" {
            parse_emotion_cards(xml, &loc, cil, &mut db.abno_cards);
        } else if name == "EmotionEgo" {
            parse_emotion_ego(xml, &mut db.ego_cards);
        } else if name == "FloorLevelInfo" {
            parse_floor_levels(xml, &mut db.floor_levels);
        } else if name == "QuestInfo" {
            parse_quests(xml, &mut db.floor_quests);
        }
    }

    // Link CardDropTable -> DropBookDef
    for (book_id, cards) in card_drop_tables {
        if let Some(book) = db.drop_books.get_mut(&LorId::vanilla(book_id)) {
            book.card_drops = cards.into_iter().map(LorId::vanilla).collect();
        }
    }

    // Also ensure all player key_pages can be looked up as fallback enemy_key_pages
    for (id, kp) in &db.key_pages {
        db.enemy_key_pages.entry(id.clone()).or_insert_with(|| kp.clone());
    }

    // 3. Fallback scan of Mods/ (ignoring ModSample & RuinaCompanionBridge)
    let mods_dir = data_dir.join("Mods");
    if mods_dir.is_dir()
        && let Ok(rd) = fs::read_dir(&mods_dir)
    {
        for entry in rd.flatten() {
            let path = entry.path();
            if !path.is_dir() {
                continue;
            }
            let dir_name = entry.file_name().to_string_lossy().into_owned();
            if dir_name.eq_ignore_ascii_case("ModSample")
                || dir_name.eq_ignore_ascii_case("RuinaCompanionBridge")
            {
                continue;
            }
            if let Some(pkg) = load_mod_folder(&path, &loc, cil, &mut db) {
                db.loaded_mods.push(pkg);
            }
        }
    }

    Ok(db)
}

fn is_locale_asset(name: &str) -> bool {
    ["EN_", "KR_", "JP_", "CN_", "TRCN_"]
        .iter()
        .any(|p| name.starts_with(p))
}

fn load_mod_folder(
    mod_dir: &Path,
    loc: &LocBundle,
    cil: &CilDatabase,
    db: &mut GameDatabase,
) -> Option<String> {
    let manifest = mod_dir.join("StageModInfo.xml");
    let xml = fs::read_to_string(&manifest).ok()?;
    let pkg = extract_xml_tag_text(&xml, "ID").unwrap_or_else(|| {
        mod_dir
            .file_name()
            .unwrap_or_default()
            .to_string_lossy()
            .into_owned()
    });
    let data_dir = mod_dir.join("Data");
    if !data_dir.is_dir() {
        return Some(pkg);
    }
    let read_opt = |rel: &str| fs::read_to_string(data_dir.join(rel)).ok();
    if let Some(s) = read_opt("CardInfo.xml") {
        parse_card_info(&s, &pkg, "ModCardInfo", loc, cil, &mut db.combat_pages);
    }
    if let Some(s) = read_opt("EquipPage_Librarian.xml") {
        parse_equip_pages(&s, &pkg, false, loc, &mut db.key_pages);
    }
    if let Some(s) = read_opt("EquipPage_Enemy.xml") {
        parse_equip_pages(&s, &pkg, true, loc, &mut db.enemy_key_pages);
    }
    if let Some(s) = read_opt("PassiveList.xml") {
        parse_passives(&s, &pkg, false, loc, cil, &mut db.passives);
    }
    if let Some(s) = read_opt("StageInfo.xml") {
        parse_stages(&s, &pkg, loc, &mut db.stages);
    }
    if let Some(s) = read_opt("EnemyUnitInfo.xml") {
        parse_enemies(&s, &pkg, loc, &mut db.enemy_units);
    }
    if let Some(s) = read_opt("Deck_Enemy.xml") {
        parse_decks(&s, &pkg, &mut db.enemy_decks);
    }
    if let Some(s) = read_opt("Dropbook.xml") {
        parse_drop_books(&s, &pkg, loc, &mut db.drop_books);
    }
    Some(pkg)
}

fn extract_xml_tag_text(xml: &str, tag_name: &str) -> Option<String> {
    let mut r = Reader::from_str(xml);
    let mut in_tag = false;
    loop {
        match r.read_event() {
            Ok(Event::Start(e)) if e.local_name().as_ref() == tag_name.as_bytes() => {
                in_tag = true;
            }
            Ok(Event::Text(t)) if in_tag => {
                return t.unescape().ok().map(|s| s.trim().to_string());
            }
            Ok(Event::End(e)) if e.local_name().as_ref() == tag_name.as_bytes() => {
                in_tag = false;
            }
            Ok(Event::Eof) | Err(_) => return None,
            _ => {}
        }
    }
}

fn attr_str(e: &quick_xml::events::BytesStart<'_>, key: &[u8]) -> Option<String> {
    for a in e.attributes().flatten() {
        if a.key.as_ref().eq_ignore_ascii_case(key) {
            return a.unescape_value().ok().map(|s| s.into_owned());
        }
    }
    None
}

fn attr_i32(e: &quick_xml::events::BytesStart<'_>, key: &[u8]) -> Option<i32> {
    attr_str(e, key)?.trim().parse::<i32>().ok()
}

fn make_id(id: i32, pkg: &str) -> LorId {
    if pkg.is_empty() {
        LorId::vanilla(id)
    } else {
        LorId::modded(id, pkg)
    }
}

fn parse_loc_cards(xml: &str, loc: &mut LocBundle) {
    let mut r = Reader::from_str(xml);
    let mut cur_id: Option<i32> = None;
    let mut tag = String::new();
    loop {
        match r.read_event() {
            Ok(Event::Start(e)) => {
                let n = String::from_utf8_lossy(e.local_name().as_ref()).into_owned();
                if n == "BattleCardDesc" {
                    cur_id = attr_i32(&e, b"ID");
                }
                tag = n;
            }
            Ok(Event::Text(t)) => {
                if let Some(id) = cur_id
                    && let Ok(txt) = t.unescape()
                {
                    match tag.as_str() {
                        "LocalizedName" => {
                            loc.card_names.insert(id, txt.trim().to_string());
                        }
                        "Ability" => {
                            loc.card_descs.insert(id, txt.trim().to_string());
                        }
                        _ => {}
                    }
                }
            }
            Ok(Event::End(e)) => {
                if e.local_name().as_ref() == b"BattleCardDesc" {
                    cur_id = None;
                }
                tag.clear();
            }
            Ok(Event::Eof) | Err(_) => break,
            _ => {}
        }
    }
}

fn parse_loc_abilities(xml: &str, loc: &mut LocBundle) {
    let mut r = Reader::from_str(xml);
    let mut cur_id: Option<String> = None;
    let mut in_desc = false;
    loop {
        match r.read_event() {
            Ok(Event::Start(e)) => match e.local_name().as_ref() {
                b"BattleCardAbility" => cur_id = attr_str(&e, b"ID"),
                b"Desc" => in_desc = true,
                _ => {}
            },
            Ok(Event::Text(t)) if in_desc => {
                if let Some(id) = &cur_id
                    && let Ok(txt) = t.unescape()
                {
                    let entry = loc.ability_descs.entry(id.clone()).or_default();
                    if !entry.is_empty() {
                        entry.push('\n');
                    }
                    entry.push_str(txt.trim());
                }
            }
            Ok(Event::End(e)) => match e.local_name().as_ref() {
                b"BattleCardAbility" => cur_id = None,
                b"Desc" => in_desc = false,
                _ => {}
            },
            Ok(Event::Eof) | Err(_) => break,
            _ => {}
        }
    }
}

fn parse_loc_books(xml: &str, loc: &mut LocBundle) {
    let mut r = Reader::from_str(xml);
    let mut cur_id: Option<i32> = None;
    let mut in_name = false;
    loop {
        match r.read_event() {
            Ok(Event::Start(e)) => match e.local_name().as_ref() {
                b"BookDesc" => cur_id = attr_i32(&e, b"BookID"),
                b"BookName" => in_name = true,
                _ => {}
            },
            Ok(Event::Text(t)) if in_name => {
                if let Some(id) = cur_id
                    && let Ok(txt) = t.unescape()
                {
                    loc.book_names.insert(id, txt.trim().to_string());
                }
            }
            Ok(Event::End(e)) => match e.local_name().as_ref() {
                b"BookDesc" => cur_id = None,
                b"BookName" => in_name = false,
                _ => {}
            },
            Ok(Event::Eof) | Err(_) => break,
            _ => {}
        }
    }
}

fn parse_loc_passives(xml: &str, loc: &mut LocBundle) {
    let mut r = Reader::from_str(xml);
    let mut cur_id: Option<i32> = None;
    let mut tag = String::new();
    loop {
        match r.read_event() {
            Ok(Event::Start(e)) => {
                let n = String::from_utf8_lossy(e.local_name().as_ref()).into_owned();
                if n == "PassiveDesc" {
                    cur_id = attr_i32(&e, b"ID");
                }
                tag = n;
            }
            Ok(Event::Text(t)) => {
                if let Some(id) = cur_id
                    && let Ok(txt) = t.unescape()
                {
                    match tag.as_str() {
                        "Name" => {
                            loc.passive_names.insert(id, txt.trim().to_string());
                        }
                        "Desc" => {
                            loc.passive_descs.insert(id, txt.trim().to_string());
                        }
                        _ => {}
                    }
                }
            }
            Ok(Event::End(e)) => {
                if e.local_name().as_ref() == b"PassiveDesc" {
                    cur_id = None;
                }
                tag.clear();
            }
            Ok(Event::Eof) | Err(_) => break,
            _ => {}
        }
    }
}

fn parse_loc_simple_id(xml: &str, map: &mut HashMap<i32, String>) {
    let mut r = Reader::from_str(xml);
    let mut cur_id: Option<i32> = None;
    loop {
        match r.read_event() {
            Ok(Event::Start(e)) => {
                if matches!(e.local_name().as_ref(), b"Name" | b"CreatureName") {
                    cur_id = attr_i32(&e, b"ID");
                }
            }
            Ok(Event::Text(t)) => {
                if let Some(id) = cur_id
                    && let Ok(txt) = t.unescape()
                {
                    map.insert(id, txt.trim().to_string());
                }
            }
            Ok(Event::End(_)) => cur_id = None,
            Ok(Event::Eof) | Err(_) => break,
            _ => {}
        }
    }
}

fn parse_loc_dropbook(xml: &str, map: &mut HashMap<String, String>) {
    let mut r = Reader::from_str(xml);
    let mut cur_id: Option<String> = None;
    loop {
        match r.read_event() {
            Ok(Event::Start(e)) if e.local_name().as_ref() == b"text" => {
                cur_id = attr_str(&e, b"id");
            }
            Ok(Event::Text(t)) => {
                if let Some(id) = &cur_id
                    && let Ok(txt) = t.unescape()
                {
                    map.insert(id.clone(), txt.trim().to_string());
                }
            }
            Ok(Event::End(e)) if e.local_name().as_ref() == b"text" => cur_id = None,
            Ok(Event::Eof) | Err(_) => break,
            _ => {}
        }
    }
}

fn parse_loc_abno(xml: &str, map: &mut HashMap<String, (String, String, String)>) {
    let mut r = Reader::from_str(xml);
    let mut cur_id: Option<String> = None;
    let mut abno = String::new();
    let mut cname = String::new();
    let mut desc = String::new();
    let mut tag = String::new();
    loop {
        match r.read_event() {
            Ok(Event::Start(e)) => {
                let n = String::from_utf8_lossy(e.local_name().as_ref()).into_owned();
                if n == "AbnormalityCard" {
                    cur_id = attr_str(&e, b"ID");
                    abno.clear();
                    cname.clear();
                    desc.clear();
                }
                tag = n;
            }
            Ok(Event::Text(t)) if cur_id.is_some() => {
                if let Ok(txt) = t.unescape() {
                    match tag.as_str() {
                        "Abnormality" => abno = txt.trim().to_string(),
                        "CardName" => cname = txt.trim().to_string(),
                        "AbilityDesc" => desc = txt.trim().to_string(),
                        _ => {}
                    }
                }
            }
            Ok(Event::End(e)) => {
                if e.local_name().as_ref() == b"AbnormalityCard"
                    && let Some(id) = cur_id.take()
                {
                    map.insert(id, (abno.clone(), cname.clone(), desc.clone()));
                }
                tag.clear();
            }
            Ok(Event::Eof) | Err(_) => break,
            _ => {}
        }
    }
}

fn parse_card_info(
    xml: &str,
    pkg: &str,
    asset_name: &str,
    loc: &LocBundle,
    cil: &CilDatabase,
    out: &mut HashMap<LorId, CombatPage>,
) {
    let is_ego_or_special = asset_name.contains("ego")
        || asset_name.contains("creature")
        || asset_name.contains("special")
        || asset_name.contains("Basic");
    let is_enemy_only_file = asset_name.contains("Phase")
        || asset_name.contains("creature")
        || asset_name.contains("Argalia")
        || asset_name.contains("Bremen")
        || asset_name.contains("Greta")
        || asset_name.contains("Philip")
        || asset_name.contains("Eileen")
        || asset_name.contains("Elena")
        || asset_name.contains("Jaeheon")
        || asset_name.contains("Oswald")
        || asset_name.contains("Pluto")
        || asset_name.contains("FinalBand")
        || asset_name.contains("final");

    let mut r = Reader::from_str(xml);
    let mut cur: Option<CombatPage> = None;
    let mut tag = String::new();

    let finish_card = |mut card: CombatPage, out: &mut HashMap<LorId, CombatPage>| {
        let raw_id = card.id.id;
        if let Some(n) = loc.card_names.get(&raw_id)
            && !n.is_empty()
        {
            card.name = n.clone();
        }
        card.name = sanitize_display_text(&card.name);
        if let Some(d) = loc.card_descs.get(&raw_id)
            && !d.is_empty()
        {
            card.script_desc = d.clone();
        } else if !card.script.is_empty()
            && let Some(d) = loc.ability_descs.get(&card.script)
        {
            card.script_desc = d.clone();
        }

        if let Some(cm) = cil.card_self_abilities.get(&card.script) {
            card.mechanics.merge_from(cm);
        }
        supplement_mechanics_from_text(&card.script_desc, &mut card.mechanics);

        for die in &mut card.dice {
            if let Some(dm) = cil.dice_abilities.get(&die.script) {
                die.mechanics.merge_from(dm);
            }
            if let Some(dd) = loc.ability_descs.get(&die.script) {
                die.desc = dd.clone();
            }
            supplement_mechanics_from_text(&die.desc, &mut die.mechanics);
        }

        if card.options.iter().any(|o| o.eq_ignore_ascii_case("ExhaustOnUse")) {
            card.mechanics.exhaust_on_use = true;
        }
        if card.script.eq_ignore_ascii_case("power_2") {
            card.mechanics.power_bonus = card.mechanics.power_bonus.min(-2.0);
            card.mechanics.auto_p_unfriendly = true;
        }
        // Brawl (gyeongmiRemake) removes all of its own dice on use and copies another hand page
        if card.script.eq_ignore_ascii_case("gyeongmiRemake") {
            for die in &mut card.dice {
                die.mechanics = CilMechanics::default();
            }
            card.mechanics.light_gain = 0.0;
            card.mechanics.draw_cards = 0.0;
            card.mechanics.auto_p_unfriendly = true;
        }
        // Discard-only draw (Stay Calm / drawDiscard) only triggers when discarded, not when played
        let low_desc = card.script_desc.to_ascii_lowercase();
        if card.script.eq_ignore_ascii_case("drawDiscard")
            || low_desc.contains("when discarded")
            || low_desc.contains("if discarded")
            || low_desc.contains("on discard")
        {
            card.mechanics.discard_trigger = true;
            card.mechanics.draw_cards = 0.0;
            for die in &mut card.dice {
                die.mechanics.draw_cards = 0.0;
            }
        }
        out.insert(card.id.clone(), card);
    };

    loop {
        match r.read_event() {
            Ok(Event::Start(e)) => {
                let n = String::from_utf8_lossy(e.local_name().as_ref()).into_owned();
                if n == "Card"
                    && let Some(id) = attr_i32(&e, b"ID")
                {
                    cur = Some(CombatPage {
                        id: make_id(id, pkg),
                        name: format!("Page {id}"),
                        artwork: String::new(),
                        rarity: Rarity::Common,
                        range: CardRange::Near,
                        cost: 0,
                        chapter: 1,
                        priority: 0,
                        script: String::new(),
                        script_desc: String::new(),
                        options: Vec::new(),
                        dice: Vec::new(),
                        mechanics: CilMechanics::default(),
                        is_collectible: !is_enemy_only_file && !is_ego_or_special && (100000..900000).contains(&id),
                        is_ego_or_special,
                    });
                } else if let Some(c) = cur.as_mut() {
                    if n == "Spec" {
                        if let Some(rng) = attr_str(&e, b"Range") {
                            c.range = CardRange::from_xml(&rng);
                        }
                        if let Some(cost) = attr_i32(&e, b"Cost") {
                            c.cost = cost;
                        }
                    } else if n == "Behaviour" {
                        c.dice.push(parse_behaviour_attrs(&e));
                    }
                }
                tag = n;
            }
            Ok(Event::Empty(e)) => {
                if let Some(c) = cur.as_mut() {
                    let n = e.local_name();
                    if n.as_ref() == b"Spec" {
                        if let Some(rng) = attr_str(&e, b"Range") {
                            c.range = CardRange::from_xml(&rng);
                        }
                        if let Some(cost) = attr_i32(&e, b"Cost") {
                            c.cost = cost;
                        }
                    } else if n.as_ref() == b"Behaviour" {
                        c.dice.push(parse_behaviour_attrs(&e));
                    }
                }
            }
            Ok(Event::Text(t)) => {
                if let Some(c) = cur.as_mut()
                    && let Ok(txt) = t.unescape()
                {
                    let s = txt.trim();
                    match tag.as_str() {
                        "Name" if !s.is_empty() => c.name = s.to_string(),
                        "Artwork" => c.artwork = s.to_string(),
                        "Rarity" => c.rarity = Rarity::from_xml(s),
                        "Script" => c.script = s.to_string(),
                        "ScriptDesc" => c.script_desc = s.to_string(),
                        "Chapter" => c.chapter = s.parse().unwrap_or(1),
                        "Priority" => c.priority = s.parse().unwrap_or(0),
                        "Option" if !s.is_empty() => c.options.push(s.to_string()),
                        _ => {}
                    }
                }
            }
            Ok(Event::End(e)) => {
                if e.local_name().as_ref() == b"Card"
                    && let Some(c) = cur.take()
                {
                    finish_card(c, out);
                }
                tag.clear();
            }
            Ok(Event::Eof) | Err(_) => break,
            _ => {}
        }
    }
}

fn parse_behaviour_attrs(e: &quick_xml::events::BytesStart<'_>) -> DiceBehaviour {
    DiceBehaviour {
        min: attr_i32(e, b"Min").unwrap_or(1),
        max: attr_i32(e, b"Dice").unwrap_or(1),
        btype: BehaviourType::from_xml(&attr_str(e, b"Type").unwrap_or_default()),
        detail: BehaviourDetail::from_xml(&attr_str(e, b"Detail").unwrap_or_default()),
        script: attr_str(e, b"Script").unwrap_or_default(),
        desc: attr_str(e, b"Desc").unwrap_or_default(),
        mechanics: CilMechanics::default(),
    }
}

fn parse_equip_pages(
    xml: &str,
    pkg: &str,
    enemy_only: bool,
    loc: &LocBundle,
    out: &mut HashMap<LorId, KeyPage>,
) {
    let mut r = Reader::from_str(xml);
    let mut cur: Option<KeyPage> = None;
    let mut passive_lvl = 1i32;
    let mut tag = String::new();

    loop {
        match r.read_event() {
            Ok(Event::Start(e)) => {
                let n = String::from_utf8_lossy(e.local_name().as_ref()).into_owned();
                if n == "Book"
                    && let Some(id) = attr_i32(&e, b"ID")
                {
                    cur = Some(KeyPage {
                        id: make_id(id, pkg),
                        text_id: id,
                        name: format!("Key Page {id}"),
                        book_icon: String::new(),
                        character_skin: String::new(),
                        rarity: Rarity::Common,
                        chapter: 1,
                        episode: 0,
                        range_type: "Near".to_string(),
                        hp: 30,
                        bp: 15,
                        speed_min: 1,
                        speed_max: 4,
                        speed_dice: 1,
                        passive_cost: 12,
                        resists: ResistSet::default(),
                        passives: Vec::new(),
                        only_cards: Vec::new(),
                        categories: Vec::new(),
                        is_enemy_only: enemy_only,
                        can_equip: !enemy_only,
                        equip_limit: 0,
                    });
                } else if n == "Passive" {
                    passive_lvl = attr_i32(&e, b"Level").unwrap_or(1);
                }
                tag = n;
            }
            Ok(Event::Text(t)) => {
                if let Some(b) = cur.as_mut()
                    && let Ok(txt) = t.unescape()
                {
                    let s = txt.trim();
                    match tag.as_str() {
                        "Name" if !s.is_empty() => b.name = s.to_string(),
                        "TextId" => {
                            if let Ok(tid) = s.parse::<i32>() {
                                b.text_id = tid;
                            }
                        }
                        "HP" => b.hp = s.parse().unwrap_or(b.hp),
                        "Break" => b.bp = s.parse().unwrap_or(b.bp),
                        "SpeedMin" => b.speed_min = s.parse().unwrap_or(b.speed_min),
                        "Speed" => b.speed_max = s.parse().unwrap_or(b.speed_max),
                        "SpeedNum" => b.speed_dice = s.parse().unwrap_or(b.speed_dice),
                        "PassiveCost" => b.passive_cost = s.parse().unwrap_or(b.passive_cost),
                        "SResist" => b.resists.slash_hp = ResistLevel::from_xml(s),
                        "PResist" => b.resists.pierce_hp = ResistLevel::from_xml(s),
                        "HResist" => b.resists.blunt_hp = ResistLevel::from_xml(s),
                        "SBResist" => b.resists.slash_bp = ResistLevel::from_xml(s),
                        "PBResist" => b.resists.pierce_bp = ResistLevel::from_xml(s),
                        "HBResist" => b.resists.blunt_bp = ResistLevel::from_xml(s),
                        "RangeType" => b.range_type = s.to_string(),
                        "BookIcon" => b.book_icon = s.to_string(),
                        "CharacterSkin" => b.character_skin = s.to_string(),
                        "Rarity" => b.rarity = Rarity::from_xml(s),
                        "Chapter" => b.chapter = s.parse().unwrap_or(1),
                        "Episode" => b.episode = s.parse().unwrap_or(0),
                        "OnlyCard" => {
                            if let Ok(cid) = s.parse::<i32>() {
                                b.only_cards.push(cid);
                            }
                        }
                        "Category" if !s.is_empty() => b.categories.push(s.to_string()),
                        "Passive" => {
                            if let Ok(pid) = s.parse::<i32>() {
                                if pid == 10004 {
                                    b.speed_dice = b.speed_dice.max(3);
                                } else if pid == 10001 || pid == 10008 {
                                    b.speed_dice = b.speed_dice.max(2);
                                }
                                b.passives.push(PassiveSlotSpec {
                                    id: make_id(pid, pkg),
                                    unlock_level: passive_lvl,
                                });
                            }
                        }
                        "EquipLimit" => b.equip_limit = s.parse().unwrap_or(0),
                        "CanEquip" => b.can_equip = s.eq_ignore_ascii_case("true"),
                        _ => {}
                    }
                }
            }
            Ok(Event::End(e)) => {
                if e.local_name().as_ref() == b"Book"
                    && let Some(mut b) = cur.take()
                {
                    if let Some(n) = loc
                        .book_names
                        .get(&b.text_id)
                        .or_else(|| loc.book_names.get(&b.id.id))
                        && !n.is_empty()
                    {
                        b.name = n.clone();
                    }
                    b.name = sanitize_display_text(&b.name);
                    out.insert(b.id.clone(), b);
                }
                tag.clear();
            }
            Ok(Event::Eof) | Err(_) => break,
            _ => {}
        }
    }
}

fn parse_passives(
    xml: &str,
    pkg: &str,
    enemy_only: bool,
    loc: &LocBundle,
    cil: &CilDatabase,
    out: &mut HashMap<LorId, PassiveDef>,
) {
    let mut r = Reader::from_str(xml);
    let mut cur: Option<(PassiveDef, String)> = None;
    let mut tag = String::new();

    loop {
        match r.read_event() {
            Ok(Event::Start(e)) => {
                let n = String::from_utf8_lossy(e.local_name().as_ref()).into_owned();
                if n == "Passive"
                    && let Some(id) = attr_i32(&e, b"ID")
                {
                    let name = sanitize_display_text(
                        loc.passive_names
                            .get(&id)
                            .map(|s| s.as_str())
                            .unwrap_or(&format!("Passive {id}")),
                    );
                    let desc = loc.passive_descs.get(&id).cloned().unwrap_or_default();
                    cur = Some((
                        PassiveDef {
                            id: make_id(id, pkg),
                            name,
                            desc,
                            rarity: Rarity::Common,
                            cost: 2,
                            inner_type: -1,
                            can_give: !enemy_only,
                            is_enemy_only: enemy_only,
                            mechanics: CilMechanics::default(),
                        },
                        id.to_string(),
                    ));
                }
                tag = n;
            }
            Ok(Event::Text(t)) => {
                if let Some((p, script)) = cur.as_mut()
                    && let Ok(txt) = t.unescape()
                {
                    let s = txt.trim();
                    match tag.as_str() {
                        "Rarity" => p.rarity = Rarity::from_xml(s),
                        "Cost" => p.cost = s.parse().unwrap_or(2),
                        "InnerType" => p.inner_type = s.parse().unwrap_or(-1),
                        "CanGivePassive" => p.can_give = !s.eq_ignore_ascii_case("false"),
                        "Script" if !s.is_empty() => *script = s.to_string(),
                        _ => {}
                    }
                }
            }
            Ok(Event::End(e)) => {
                if e.local_name().as_ref() == b"Passive"
                    && let Some((mut p, script)) = cur.take()
                {
                    if let Some(m) = cil.passives.get(&script) {
                        p.mechanics.merge_from(m);
                    } else if let Some(m) = cil.passives.get(&p.id.id.to_string()) {
                        p.mechanics.merge_from(m);
                    }
                    supplement_mechanics_from_text(&p.desc, &mut p.mechanics);
                    out.insert(p.id.clone(), p);
                }
                tag.clear();
            }
            Ok(Event::Eof) | Err(_) => break,
            _ => {}
        }
    }
}

fn parse_stages(xml: &str, pkg: &str, loc: &LocBundle, out: &mut HashMap<LorId, StageDef>) {
    let mut r = Reader::from_str(xml);
    let mut cur: Option<StageDef> = None;
    let mut cur_wave: Option<StageWaveDef> = None;
    let mut inv_val: Option<i32> = None;
    let mut inv_num: Option<i32> = None;
    let mut in_condition = false;
    let mut tag = String::new();

    loop {
        match r.read_event() {
            Ok(Event::Start(e)) => {
                let n = String::from_utf8_lossy(e.local_name().as_ref()).into_owned();
                if n == "Stage"
                    && !in_condition
                    && let Some(id) = attr_i32(&e, b"id")
                {
                    inv_val = None;
                    inv_num = None;
                    cur = Some(StageDef {
                        id: make_id(id, pkg),
                        name: loc
                            .stage_names
                            .get(&id)
                            .cloned()
                            .unwrap_or_else(|| format!("Stage {id}")),
                        chapter: 1,
                        floor_num: 1,
                        is_creature: false,
                        is_normal_invitation: false,
                        map_info: String::new(),
                        invitation_books: Vec::new(),
                        invitation_value: None,
                        waves: Vec::new(),
                        reward_books: Vec::new(),
                        floor_only: Vec::new(),
                        except_floor: Vec::new(),
                        condition_stages: Vec::new(),
                    });
                } else if n == "Wave" {
                    cur_wave = Some(StageWaveDef {
                        units: Vec::new(),
                        available_number: 0,
                    });
                } else if n == "Condition" {
                    in_condition = true;
                } else if n == "Invitation"
                    && let Some(s) = cur.as_mut()
                    && attr_str(&e, b"Combine").as_deref() == Some("BookValue")
                {
                    s.is_normal_invitation = true;
                }
                tag = n;
            }
            Ok(Event::Text(t)) => {
                if let Some(s) = cur.as_mut()
                    && let Ok(txt) = t.unescape()
                {
                    let v = txt.trim();
                    match tag.as_str() {
                        "Name" if s.name.starts_with("Stage ") && !v.is_empty() => {
                            s.name = v.to_string();
                        }
                        "Chapter" => s.chapter = v.parse().unwrap_or(s.chapter),
                        "FloorNum" => s.floor_num = v.parse().unwrap_or(1),
                        "MapInfo" => s.map_info = v.to_string(),
                        "StageType" => s.is_creature = v.eq_ignore_ascii_case("Creature"),
                        "AvailableUnit" => {
                            if let (Some(w), Ok(avail)) = (cur_wave.as_mut(), v.parse::<i32>()) {
                                w.available_number = avail;
                            }
                        }
                        "FloorOnly" => {
                            if let Some(seph) = Sephirah::from_str_any(v)
                                && !s.floor_only.contains(&seph)
                            {
                                s.floor_only.push(seph);
                            }
                        }
                        "ExceptFloor" => {
                            if let Some(seph) = Sephirah::from_str_any(v)
                                && !s.except_floor.contains(&seph)
                            {
                                s.except_floor.push(seph);
                            }
                        }
                        "Stage" if in_condition => {
                            if let Ok(sid) = v.parse::<i32>() {
                                s.condition_stages.push(make_id(sid, pkg));
                            }
                        }
                        "RewardItems" => {
                            if let Ok(bid) = v.parse::<i32>() {
                                s.reward_books.push(make_id(bid, pkg));
                            }
                        }
                        "Unit" => {
                            if let (Some(w), Ok(uid)) = (cur_wave.as_mut(), v.parse::<i32>()) {
                                w.units.push(make_id(uid, pkg));
                            }
                        }
                        "Book" => {
                            if let Ok(bid) = v.parse::<i32>() {
                                s.invitation_books.push(make_id(bid, pkg));
                            }
                        }
                        "Value" => inv_val = v.parse().ok(),
                        "Num" => inv_num = v.parse().ok(),
                        _ => {}
                    }
                }
            }
            Ok(Event::End(e)) => {
                match e.local_name().as_ref() {
                    b"Condition" => in_condition = false,
                    b"Wave" => {
                        if let (Some(s), Some(w)) = (cur.as_mut(), cur_wave.take()) {
                            s.waves.push(w);
                        }
                    }
                    b"Stage" if !in_condition => {
                        if let Some(mut s) = cur.take() {
                            if let (Some(v), Some(n)) = (inv_val, inv_num) {
                                s.invitation_value = Some((v, n));
                            }
                            if s.is_creature {
                                // Map creature names if stage name wasn't in StageName
                                if s.name.starts_with("Stage ") && !s.map_info.is_empty() {
                                    s.name = s.map_info.clone();
                                }
                            }
                            s.name = sanitize_display_text(&s.name);
                            out.insert(s.id.clone(), s);
                        }
                    }
                    _ => {}
                }
                tag.clear();
            }
            Ok(Event::Eof) | Err(_) => break,
            _ => {}
        }
    }
}

fn parse_enemies(xml: &str, pkg: &str, loc: &LocBundle, out: &mut HashMap<LorId, EnemyUnitDef>) {
    let mut r = Reader::from_str(xml);
    let mut cur: Option<EnemyUnitDef> = None;
    let mut name_id: Option<i32> = None;
    let mut drop_prob = 1.0f32;
    let mut tag = String::new();

    loop {
        match r.read_event() {
            Ok(Event::Start(e)) => {
                let n = String::from_utf8_lossy(e.local_name().as_ref()).into_owned();
                if n == "Enemy"
                    && let Some(id) = attr_i32(&e, b"ID")
                {
                    name_id = None;
                    cur = Some(EnemyUnitDef {
                        id: make_id(id, pkg),
                        name: format!("Enemy {id}"),
                        book_id: LorId::vanilla(0),
                        deck_id: LorId::vanilla(0),
                        drop_table: Vec::new(),
                    });
                } else if n == "DropItem" {
                    drop_prob = attr_str(&e, b"Prob")
                        .and_then(|p| p.parse::<f32>().ok())
                        .unwrap_or(1.0);
                }
                tag = n;
            }
            Ok(Event::Text(t)) => {
                if let Some(eu) = cur.as_mut()
                    && let Ok(txt) = t.unescape()
                {
                    let v = txt.trim();
                    match tag.as_str() {
                        "NameID" => name_id = v.parse().ok(),
                        "BookId" => {
                            if let Ok(bid) = v.parse::<i32>() {
                                eu.book_id = make_id(bid, pkg);
                            }
                        }
                        "DeckId" => {
                            if let Ok(did) = v.parse::<i32>() {
                                eu.deck_id = make_id(did, pkg);
                            }
                        }
                        "DropItem" => {
                            if let Ok(bid) = v.parse::<i32>() {
                                eu.drop_table.push((drop_prob, make_id(bid, pkg)));
                            }
                        }
                        _ => {}
                    }
                }
            }
            Ok(Event::End(e)) => {
                if e.local_name().as_ref() == b"Enemy"
                    && let Some(mut eu) = cur.take()
                {
                    if let Some(nid) = name_id
                        && let Some(n) = loc
                            .char_names
                            .get(&nid)
                            .or_else(|| loc.creature_names.get(&nid))
                    {
                        eu.name = n.clone();
                    }
                    eu.name = sanitize_display_text(&eu.name);
                    out.insert(eu.id.clone(), eu);
                }
                tag.clear();
            }
            Ok(Event::Eof) | Err(_) => break,
            _ => {}
        }
    }
}

fn parse_decks(xml: &str, pkg: &str, out: &mut HashMap<LorId, Vec<LorId>>) {
    let mut r = Reader::from_str(xml);
    let mut cur_id: Option<LorId> = None;
    let mut cards = Vec::new();
    let mut in_card = false;
    loop {
        match r.read_event() {
            Ok(Event::Start(e)) => match e.local_name().as_ref() {
                b"Deck" => {
                    cur_id = attr_i32(&e, b"ID").map(|id| make_id(id, pkg));
                    cards.clear();
                }
                b"Card" => in_card = true,
                _ => {}
            },
            Ok(Event::Text(t)) if in_card => {
                if let Ok(cid) = t.unescape().unwrap_or_default().trim().parse::<i32>() {
                    cards.push(make_id(cid, pkg));
                }
            }
            Ok(Event::End(e)) => match e.local_name().as_ref() {
                b"Card" => in_card = false,
                b"Deck" => {
                    if let Some(id) = cur_id.take() {
                        out.insert(id, std::mem::take(&mut cards));
                    }
                }
                _ => {}
            },
            Ok(Event::Eof) | Err(_) => break,
            _ => {}
        }
    }
}

fn parse_drop_books(xml: &str, pkg: &str, loc: &LocBundle, out: &mut HashMap<LorId, DropBookDef>) {
    let mut r = Reader::from_str(xml);
    let mut cur: Option<DropBookDef> = None;
    let mut text_id = String::new();
    let mut drop_type = String::new();
    let mut tag = String::new();

    loop {
        match r.read_event() {
            Ok(Event::Start(e)) => {
                let n = String::from_utf8_lossy(e.local_name().as_ref()).into_owned();
                if n == "BookUse"
                    && let Some(id) = attr_i32(&e, b"ID")
                {
                    text_id.clear();
                    cur = Some(DropBookDef {
                        id: make_id(id, pkg),
                        name: format!("Book {id}"),
                        chapter: 1,
                        book_icon: String::new(),
                        equip_prob: 0.2,
                        equip_drops: Vec::new(),
                        card_drops: Vec::new(),
                    });
                } else if n == "DropItem" {
                    drop_type = attr_str(&e, b"Type").unwrap_or_else(|| "Equip".into());
                }
                tag = n;
            }
            Ok(Event::Text(t)) => {
                if let Some(b) = cur.as_mut()
                    && let Ok(txt) = t.unescape()
                {
                    let v = txt.trim();
                    match tag.as_str() {
                        "TextId" => text_id = v.to_string(),
                        "Name" if b.name.starts_with("Book ") && !v.is_empty() => {
                            b.name = v.to_string();
                        }
                        "BookIcon" => b.book_icon = v.to_string(),
                        "Chapter" => b.chapter = v.parse().unwrap_or(1),
                        "EquipProb" => b.equip_prob = v.parse().unwrap_or(0.2),
                        "DropItem" => {
                            if let Ok(id) = v.parse::<i32>()
                                && drop_type.eq_ignore_ascii_case("Equip")
                            {
                                b.equip_drops.push(make_id(id, pkg));
                            }
                        }
                        _ => {}
                    }
                }
            }
            Ok(Event::End(e)) => {
                if e.local_name().as_ref() == b"BookUse"
                    && let Some(mut b) = cur.take()
                {
                    if let Some(n) = loc.dropbook_names.get(&text_id)
                        && !n.is_empty()
                    {
                        b.name = n.clone();
                    }
                    b.name = sanitize_display_text(&b.name);
                    out.insert(b.id.clone(), b);
                }
                tag.clear();
            }
            Ok(Event::Eof) | Err(_) => break,
            _ => {}
        }
    }
}

fn parse_card_drop_table(xml: &str, out: &mut HashMap<i32, Vec<i32>>) {
    let mut r = Reader::from_str(xml);
    let mut cur_id: Option<i32> = None;
    let mut cards = Vec::new();
    let mut in_card = false;
    loop {
        match r.read_event() {
            Ok(Event::Start(e)) => match e.local_name().as_ref() {
                b"DropTable" => {
                    cur_id = attr_i32(&e, b"ID");
                    cards.clear();
                }
                b"Card" => in_card = true,
                _ => {}
            },
            Ok(Event::Text(t)) if in_card => {
                if let Ok(cid) = t.unescape().unwrap_or_default().trim().parse::<i32>() {
                    cards.push(cid);
                }
            }
            Ok(Event::End(e)) => match e.local_name().as_ref() {
                b"Card" => in_card = false,
                b"DropTable" => {
                    if let Some(id) = cur_id.take() {
                        out.insert(id, std::mem::take(&mut cards));
                    }
                }
                _ => {}
            },
            Ok(Event::Eof) | Err(_) => break,
            _ => {}
        }
    }
}

fn parse_emotion_cards(
    xml: &str,
    loc: &LocBundle,
    cil: &CilDatabase,
    out: &mut Vec<AbnormalityCardDef>,
) {
    let mut r = Reader::from_str(xml);
    let mut cur: Option<AbnormalityCardDef> = None;
    let mut tag = String::new();
    loop {
        match r.read_event() {
            Ok(Event::Start(e)) => {
                let n = String::from_utf8_lossy(e.local_name().as_ref()).into_owned();
                if n == "EmotionCard" {
                    cur = Some(AbnormalityCardDef {
                        id: String::new(),
                        sephirah: Sephirah::Keter,
                        abnormality: String::new(),
                        name: String::new(),
                        desc: String::new(),
                        state: "Positive".to_string(),
                        emotion_level: 1,
                        floor_level: 1,
                        script: String::new(),
                        mechanics: CilMechanics::default(),
                    });
                }
                tag = n;
            }
            Ok(Event::Text(t)) => {
                if let Some(a) = cur.as_mut()
                    && let Ok(txt) = t.unescape()
                {
                    let v = txt.trim();
                    match tag.as_str() {
                        "Name" => a.id = v.to_string(),
                        "State" => a.state = v.to_string(),
                        "Sephirah" => {
                            if let Some(s) = Sephirah::from_str_any(v) {
                                a.sephirah = s;
                            }
                        }
                        "Level" => a.floor_level = v.parse().unwrap_or(1),
                        "EmotionLevel" => a.emotion_level = v.parse().unwrap_or(1),
                        "Script" => a.script = v.to_string(),
                        _ => {}
                    }
                }
            }
            Ok(Event::End(e)) => {
                if e.local_name().as_ref() == b"EmotionCard"
                    && let Some(mut a) = cur.take()
                {
                    if let Some((ab, nm, ds)) = loc.abno_cards.get(&a.id) {
                        a.abnormality = sanitize_display_text(ab);
                        a.name = sanitize_display_text(nm);
                        a.desc = ds.clone();
                    } else {
                        a.name = a.id.clone();
                    }
                    if let Some(m) = cil.emotion_abilities.get(&a.script) {
                        a.mechanics.merge_from(m);
                    }
                    supplement_mechanics_from_text(&a.desc, &mut a.mechanics);
                    out.push(a);
                }
                tag.clear();
            }
            Ok(Event::Eof) | Err(_) => break,
            _ => {}
        }
    }
}

fn parse_emotion_ego(xml: &str, out: &mut Vec<(Sephirah, LorId)>) {
    let mut r = Reader::from_str(xml);
    let mut seph: Option<Sephirah> = None;
    let mut card: Option<i32> = None;
    let mut tag = String::new();
    loop {
        match r.read_event() {
            Ok(Event::Start(e)) => {
                let n = String::from_utf8_lossy(e.local_name().as_ref()).into_owned();
                if n == "EmotionEgo" {
                    seph = None;
                    card = None;
                }
                tag = n;
            }
            Ok(Event::Text(t)) => {
                if let Ok(txt) = t.unescape() {
                    let v = txt.trim();
                    if tag == "Sephirah" {
                        seph = Sephirah::from_str_any(v);
                    } else if tag == "Card" {
                        card = v.parse().ok();
                    }
                }
            }
            Ok(Event::End(e)) => {
                if e.local_name().as_ref() == b"EmotionEgo"
                    && let (Some(s), Some(cid)) = (seph.take(), card.take())
                {
                    out.push((s, LorId::vanilla(cid)));
                }
                tag.clear();
            }
            Ok(Event::Eof) | Err(_) => break,
            _ => {}
        }
    }
}

fn parse_floor_levels(xml: &str, out: &mut Vec<FloorLevelStage>) {
    let mut r = Reader::from_str(xml);
    let mut seph: Option<Sephirah> = None;
    let mut lvl: Option<i32> = None;
    let mut stg: Option<i32> = None;
    let mut tag = String::new();
    loop {
        match r.read_event() {
            Ok(Event::Start(e)) => {
                let n = String::from_utf8_lossy(e.local_name().as_ref()).into_owned();
                if n == "FloorLevelXmlInfo" {
                    seph = None;
                    lvl = None;
                    stg = None;
                }
                tag = n;
            }
            Ok(Event::Text(t)) => {
                if let Ok(txt) = t.unescape() {
                    let v = txt.trim();
                    match tag.as_str() {
                        "Sephirah" => seph = Sephirah::from_str_any(v),
                        "Level" => lvl = v.parse().ok(),
                        "Stage" => stg = v.parse().ok(),
                        _ => {}
                    }
                }
            }
            Ok(Event::End(e)) => {
                if e.local_name().as_ref() == b"FloorLevelXmlInfo"
                    && let (Some(s), Some(l), Some(st)) = (seph.take(), lvl.take(), stg.take())
                {
                    out.push(FloorLevelStage {
                        sephirah: s,
                        level: l,
                        stage_id: st,
                    });
                }
                tag.clear();
            }
            Ok(Event::Eof) | Err(_) => break,
            _ => {}
        }
    }
}

fn parse_quests(xml: &str, out: &mut HashMap<(Sephirah, i32), Vec<(i32, i32)>>) {
    let mut r = Reader::from_str(xml);
    let mut seph: Option<Sephirah> = None;
    let mut lvl: Option<i32> = None;
    let mut missions: Vec<(i32, i32)> = Vec::new();
    let mut tag = String::new();
    loop {
        match r.read_event() {
            Ok(Event::Start(e)) => {
                let n = String::from_utf8_lossy(e.local_name().as_ref()).into_owned();
                if n == "Quest" {
                    seph = None;
                    lvl = None;
                    missions.clear();
                } else if n == "Mission"
                    && let (Some(id), Some(goal)) = (attr_i32(&e, b"ID"), attr_i32(&e, b"Goal"))
                {
                    missions.push((id, goal));
                }
                tag = n;
            }
            Ok(Event::Empty(e)) => {
                if e.local_name().as_ref() == b"Mission"
                    && let (Some(id), Some(goal)) = (attr_i32(&e, b"ID"), attr_i32(&e, b"Goal"))
                {
                    missions.push((id, goal));
                }
            }
            Ok(Event::Text(t)) => {
                if let Ok(txt) = t.unescape() {
                    let v = txt.trim();
                    match tag.as_str() {
                        "Sephirah" => seph = Sephirah::from_str_any(v),
                        "Level" => lvl = v.parse().ok(),
                        _ => {}
                    }
                }
            }
            Ok(Event::End(e)) => {
                if e.local_name().as_ref() == b"Quest"
                    && let (Some(s), Some(l)) = (seph.take(), lvl.take())
                {
                    out.insert((s, l), std::mem::take(&mut missions));
                }
                tag.clear();
            }
            Ok(Event::Eof) | Err(_) => break,
            _ => {}
        }
    }
}

/// Supplements CIL extraction with localized text patterns (catches base-class helpers & conditionals).
fn supplement_mechanics_from_text(desc: &str, m: &mut CilMechanics) {
    if desc.is_empty() {
        return;
    }
    let low = desc.to_ascii_lowercase();
    if m.light_gain == 0.0 && (low.contains("restore 1 light") || low.contains("recover 1 light")) {
        m.light_gain += 1.0;
    } else if m.light_gain == 0.0 && (low.contains("restore 2 light") || low.contains("recover 2 light")) {
        m.light_gain += 2.0;
    } else if m.light_gain == 0.0 && (low.contains("restore 3 light") || low.contains("recover 3 light")) {
        m.light_gain += 3.0;
    }
    if !low.contains("discard") {
        if m.draw_cards == 0.0 && (low.contains("draw 1 page") || low.contains("draw a page")) {
            m.draw_cards += 1.0;
        } else if m.draw_cards == 0.0 && low.contains("draw 2 page") {
            m.draw_cards += 2.0;
        }
    }
    if low.contains("singleton") || low.contains("no duplicate") {
        m.singleton_check = true;
    }
    if low.contains("discard") {
        m.discard_trigger = true;
    }
    if low.contains("exhaust") {
        m.exhaust_on_use = true;
    }
    if low.contains("smoke") && m.smoke_gain == 0.0 {
        m.smoke_gain += 2.0;
    }
    if low.contains("charge") && m.charge_gain == 0.0 && (low.contains("gain") || low.contains("recover")) {
        m.charge_gain += 3.0;
    }
    if low.contains("spend") && low.contains("charge") {
        m.charge_spend = m.charge_spend.max(3.0);
    }
    if m.strength_gain == 0.0 && low.contains("strength") && !low.contains("opponent") {
        m.strength_gain += 1.0;
    }
    if m.endurance_gain == 0.0 && low.contains("endurance") {
        m.endurance_gain += 1.0;
    }
    if m.haste_gain == 0.0 && low.contains("haste") {
        m.haste_gain += 1.0;
    }
    if !low.contains("if target") && !low.contains("against targets with") {
        let inflicts = low.contains("inflict") || low.contains("apply");
        if m.bleed_inflict == 0.0 && low.contains("bleed") && (inflicts || !low.contains("has bleed")) {
            m.bleed_inflict += 2.0;
        }
        if m.burn_inflict == 0.0 && low.contains("burn") && (inflicts || !low.contains("has burn")) {
            m.burn_inflict += 2.0;
        }
        if m.fragile_inflict == 0.0 && low.contains("fragile") && (inflicts || !low.contains("has fragile")) {
            m.fragile_inflict += 1.0;
        }
        if m.paralysis_inflict == 0.0
            && low.contains("paralysis")
            && (inflicts || !low.contains("has paralysis"))
        {
            m.paralysis_inflict += 1.0;
        }
    }
    if card_script_is_self_power_down(low.as_str()) {
        m.power_bonus -= 2.0;
        m.auto_p_unfriendly = true;
    } else if low.contains("power +")
        && !low.contains("if ")
        && !low.contains("lose ")
        && !low.contains("power -")
    {
        m.power_bonus = m.power_bonus.max(1.0);
    }
    // Smart Auto-Battle unfriendly conditions (positional/conditional/self-harm/exhaust/discard traps)
    if low.contains("if target")
        || low.contains("lowest hp")
        || low.contains("on discard")
        || low.contains("lose ")
        || low.contains("spend ")
        || low.contains("singleton")
        || low.contains("unopposed")
        || low.contains("exhaust")
    {
        m.auto_p_unfriendly = true;
    }
}

fn card_script_is_self_power_down(low: &str) -> bool {
    if low.contains("target") || low.contains("opponent") || low.contains("enemy") {
        return false;
    }
    low.contains("lose 1 power")
        || low.contains("lose 2 power")
        || low.contains("lose 3 power")
        || low.contains("dice on this page lose")
        || low.contains("own dice power -")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn desc_heuristics_reject_conditional_and_self_power_down() {
        let mut cond = CilMechanics::default();
        supplement_mechanics_from_text("If target has Paralysis, Dice Power +1", &mut cond);
        assert_eq!(cond.paralysis_inflict, 0.0);
        assert_eq!(cond.power_bonus, 0.0);
        assert!(cond.auto_p_unfriendly);

        let mut inflict = CilMechanics::default();
        supplement_mechanics_from_text("[On Hit] Inflict 2 Paralysis next Scene", &mut inflict);
        assert!(inflict.paralysis_inflict > 0.0);

        let mut scratch = CilMechanics::default();
        supplement_mechanics_from_text("All dice on this page lose 2 Power", &mut scratch);
        assert!(scratch.power_bonus < 0.0);
        assert!(scratch.auto_p_unfriendly);

        let mut debuff = CilMechanics::default();
        supplement_mechanics_from_text("[On Clash Win] Target's next die Power -2", &mut debuff);
        assert_eq!(debuff.power_bonus, 0.0);
        assert!(!debuff.auto_p_unfriendly);
    }
}
