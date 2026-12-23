use crate::types::{FloorSquad, LorId, Sephirah};
use anyhow::{bail, Context, Result};
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct ExportedLibrarian {
    pub name: String,
    pub key_page: LorId,
    pub passives: Vec<LorId>,
    pub deck: Vec<LorId>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct ExportedSquad {
    pub version: u8,
    pub sephirah: Sephirah,
    pub librarians: Vec<ExportedLibrarian>,
}

const PREFIX: &str = "RUINA1:";

impl ExportedSquad {
    pub fn from_squad(squad: &FloorSquad) -> Self {
        Self {
            version: 1,
            sephirah: squad.sephirah,
            librarians: squad
                .librarians
                .iter()
                .map(|l| ExportedLibrarian {
                    name: l.name.clone(),
                    key_page: l.key_page_id.clone(),
                    passives: l.attributed_passive_ids.clone(),
                    deck: l.deck.clone(),
                })
                .collect(),
        }
    }

    pub fn encode(&self) -> Result<String> {
        let json = serde_json::to_string(self)?;
        let crc = crc32fast::hash(json.as_bytes());
        Ok(format!("{}{:08x}:{}", PREFIX, crc, json))
    }

    pub fn decode(code: &str) -> Result<Self> {
        let trimmed = code.trim();
        let rest = trimmed
            .strip_prefix(PREFIX)
            .context("Build code must start with RUINA1:")?;
        let (crc_hex, json) = rest
            .split_once(':')
            .context("Malformed RUINA1 build code header")?;
        let expected_crc = u32::from_str_radix(crc_hex, 16).context("Invalid CRC hex")?;
        let actual_crc = crc32fast::hash(json.as_bytes());
        if expected_crc != actual_crc {
            bail!("Build code checksum mismatch");
        }
        let parsed: Self = serde_json::from_str(json).context("Invalid build code JSON")?;
        Ok(parsed)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::types::LibrarianBuild;

    #[test]
    fn build_code_round_trip() {
        let squad = FloorSquad {
            sephirah: Sephirah::Yesod,
            librarians: vec![LibrarianBuild {
                unit_index: 0,
                name: "Yesod".to_string(),
                pinned: false,
                is_reserve: false,
            is_locked: false,
                key_page_id: LorId::vanilla(240001),
                key_page_instance_id: 7,
                attributed_donor_instances: vec![],
                attributed_passive_ids: vec![LorId::vanilla(10004)],
                attributed_passive_sources: vec![],
                deck: vec![LorId::vanilla(100001); 9],
                extra_decks: Vec::new(),
            }],
        };
        let exported = ExportedSquad::from_squad(&squad);
        let code = exported.encode().unwrap();
        assert!(code.starts_with("RUINA1:"));
        let decoded = ExportedSquad::decode(&code).unwrap();
        assert_eq!(exported, decoded);
        assert!(ExportedSquad::decode(&(code + "x")).is_err());
    }
}
