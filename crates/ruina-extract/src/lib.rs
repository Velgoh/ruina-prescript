pub mod cache;
pub mod cil_analyzer;
pub mod unity_assets;
pub mod unity_fs;
pub mod xml_loader;

pub use cache::*;
pub use cil_analyzer::*;
pub use unity_assets::*;
pub use unity_fs::*;
pub use xml_loader::*;

#[cfg(test)]
mod tests {
    use super::*;
    use ruina_core::LorId;

    #[test]
    fn extracts_real_game_data_and_thumbnail() {
        let Some(game_dir) = default_game_dir() else {
            return;
        };
        let cache_dir = std::env::temp_dir().join("ruina_extract_test_cache");
        let _ = std::fs::remove_dir_all(&cache_dir);
        let (db, art) = load_or_extract_database(&game_dir, &cache_dir, "en", true).unwrap();

        assert!(db.combat_pages.len() > 500, "cards={}", db.combat_pages.len());
        assert!(db.key_pages.len() > 100, "books={}", db.key_pages.len());
        assert!(db.passives.len() > 200, "passives={}", db.passives.len());
        assert!(db.stages.len() > 50, "stages={}", db.stages.len());
        assert!(db.drop_books.len() > 50, "drop_books={}", db.drop_books.len());
        assert!(!db.abno_cards.is_empty());

        // Verify CIL + localization merge on a known card (e.g., 101001 or Light Attack)
        let card = db.combat_pages.get(&LorId::vanilla(101001)).expect("card 101001");
        assert!(!card.name.is_empty());
        assert!(!card.dice.is_empty());

        // Verify preset librarian name & quest tables
        assert_eq!(
            db.librarian_name_presets.get(&37).map(String::as_str),
            Some("Ryn")
        );
        assert!(db.floor_quests.contains_key(&(ruina_core::Sephirah::Keter, 2)));

        // Verify artwork index and real DXT/UnityFS thumbnail decoding from card_art.pres!
        assert!(art.count() > 500, "art count={}", art.count());
        assert!(art.has_art(&card.artwork), "missing card art {}", card.artwork);
        let png = art.ensure_thumbnail(&card.artwork, 96).unwrap();
        assert!(png.exists());
        assert!(std::fs::metadata(&png).unwrap().len() > 200);

        // Verify warm cache hit
        let (db2, _) = load_or_extract_database(&game_dir, &cache_dir, "en", false).unwrap();
        assert_eq!(db.combat_pages.len(), db2.combat_pages.len());
        let _ = std::fs::remove_dir_all(&cache_dir);
    }
}

