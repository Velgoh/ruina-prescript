use anyhow::{bail, Context, Result};
use ruina_core::FloorSquad;
use serde::{Deserialize, Serialize};
use std::fs;
use std::io::{BufRead, BufReader, Write};
use std::net::{SocketAddr, TcpStream};
use std::path::{Path, PathBuf};
use std::time::Duration;

pub const DEFAULT_BRIDGE_PORT: u16 = 47291;
pub const EXPECTED_BRIDGE_VERSION: &str = "1.2.0";

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct LiveUnitStatus {
    pub name: String,
    pub is_ally: bool,
    pub hp: i32,
    pub max_hp: i32,
    pub bp: i32,
    pub max_bp: i32,
    pub light: i32,
    pub max_light: i32,
    pub emotion: i32,
    pub speed_dice: i32,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct LiveGameStatus {
    pub ok: bool,
    #[serde(default)]
    pub bridge_version: String,
    #[serde(default)]
    pub game_ready: bool,
    #[serde(default)]
    pub in_battle: bool,
    #[serde(default)]
    pub stage_id: i32,
    #[serde(default)]
    pub stage_name: String,
    #[serde(default)]
    pub wave: i32,
    #[serde(default)]
    pub round: i32,
    #[serde(default)]
    pub floor: i32,
    #[serde(default)]
    pub units: Vec<LiveUnitStatus>,
    #[serde(default)]
    pub error: Option<String>,
}

impl LiveGameStatus {
    pub fn is_bridge_version_compatible(&self) -> bool {
        self.bridge_version == EXPECTED_BRIDGE_VERSION
    }
}

#[derive(Debug, Clone, Serialize)]
struct ExtraDeckPayload {
    card_ids: Vec<i32>,
    card_pkgs: Vec<String>,
}

#[derive(Debug, Clone, Serialize)]
struct ApplyLibrarianPayload {
    unit_index: usize,
    key_page_instance_id: i32,
    donor_instances: Vec<i32>,
    passive_ids: Vec<i32>,
    card_ids: Vec<i32>,
    card_pkgs: Vec<String>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    extra_decks: Vec<ExtraDeckPayload>,
}

#[derive(Debug, Clone, Serialize)]
struct ApplyFloorPayload {
    sephirah: i32,
    librarians: Vec<ApplyLibrarianPayload>,
}

#[derive(Debug, Clone, Serialize)]
struct ApplySquadsPayload {
    cmd: &'static str,
    allow_borrow: bool,
    save_slot: i32,
    squads: Vec<ApplyFloorPayload>,
}

#[derive(Debug, Deserialize)]
struct ApplySquadResp {
    ok: bool,
    #[serde(default)]
    applied: usize,
    #[serde(default)]
    error: Option<String>,
}

pub struct BridgeClient {
    addr: SocketAddr,
}

impl Default for BridgeClient {
    fn default() -> Self {
        Self::new(DEFAULT_BRIDGE_PORT)
    }
}

impl BridgeClient {
    pub fn new(port: u16) -> Self {
        Self {
            addr: SocketAddr::from(([127, 0, 0, 1], port)),
        }
    }

    fn send_line(&self, line: &str) -> Result<String> {
        let mut stream = TcpStream::connect_timeout(&self.addr, Duration::from_millis(350))
            .context("Bridge not reachable (is LoR launched with Mods?)")?;
        stream.set_read_timeout(Some(Duration::from_secs(2)))?;
        stream.set_write_timeout(Some(Duration::from_secs(2)))?;
        writeln!(stream, "{line}")?;
        let mut reader = BufReader::new(stream);
        let mut resp = String::new();
        reader.read_line(&mut resp)?;
        Ok(resp)
    }

    pub fn ping(&self) -> bool {
        self.send_line(r#"{"cmd":"ping"}"#)
            .map(|r| r.contains(r#""ok":true"#))
            .unwrap_or(false)
    }

    pub fn fetch_status(&self) -> Result<LiveGameStatus> {
        let raw = self.send_line(r#"{"cmd":"status"}"#)?;
        let status: LiveGameStatus = serde_json::from_str(raw.trim())?;
        if !status.ok {
            bail!(
                "{}",
                status
                    .error
                    .unwrap_or_else(|| "Bridge returned error".to_string())
            );
        }
        Ok(status)
    }

    pub fn apply_squad(&self, squad: &FloorSquad) -> Result<usize> {
        self.apply_squads(std::slice::from_ref(squad), false, 1)
    }

    pub fn apply_squads(
        &self,
        squads: &[FloorSquad],
        allow_borrow: bool,
        save_slot: i32,
    ) -> Result<usize> {
        let line = serialize_apply_squads_payload(squads, allow_borrow, save_slot)?;
        let raw = self.send_line(&line)?;
        let resp: ApplySquadResp = serde_json::from_str(raw.trim())?;
        if !resp.ok {
            bail!(
                "{}",
                resp.error
                    .unwrap_or_else(|| "Bridge failed apply_squads".to_string())
            );
        }
        Ok(resp.applied)
    }
}

pub fn serialize_apply_squads_payload(
    squads: &[FloorSquad],
    allow_borrow: bool,
    save_slot: i32,
) -> Result<String> {
    let payload = ApplySquadsPayload {
        cmd: "apply_squads",
        allow_borrow,
        save_slot: save_slot.clamp(1, 3),
        squads: squads
            .iter()
            .map(|sq| ApplyFloorPayload {
                sephirah: sq.sephirah.csharp_enum(),
                librarians: sq
                    .librarians
                    .iter()
                    .filter(|l| !l.is_locked)
                    .map(|l| ApplyLibrarianPayload {
                        unit_index: l.unit_index,
                        key_page_instance_id: l.key_page_instance_id,
                        donor_instances: l.attributed_donor_instances.clone(),
                        passive_ids: l.attributed_passive_ids.iter().map(|p| p.id).collect(),
                        card_ids: l.deck.iter().map(|c| c.id).collect(),
                        card_pkgs: l.deck.iter().map(|c| c.package_id.clone()).collect(),
                        extra_decks: l
                            .extra_decks
                            .iter()
                            .map(|d| ExtraDeckPayload {
                                card_ids: d.iter().map(|c| c.id).collect(),
                                card_pkgs: d.iter().map(|c| c.package_id.clone()).collect(),
                            })
                            .collect(),
                    })
                    .collect(),
            })
            .collect(),
    };
    Ok(serde_json::to_string(&payload)?)
}

pub fn bridge_mod_dir(game_dir: &Path) -> PathBuf {
    game_dir
        .join("LibraryOfRuina_Data")
        .join("Mods")
        .join("RuinaCompanionBridge")
}

pub fn doorstop_target_dir(game_dir: &Path) -> PathBuf {
    game_dir.join("RuinaCompanion")
}

pub fn is_bridge_installed(game_dir: &Path) -> bool {
    game_dir.join("winhttp.dll").exists()
        && game_dir.join("doorstop_config.ini").exists()
        && doorstop_target_dir(game_dir)
            .join("RuinaCompanionBridge.dll")
            .exists()
}

pub fn locate_compiled_bridge_dir() -> Option<PathBuf> {
    let exe = std::env::current_exe().ok();
    locate_compiled_bridge_dir_for_exe(exe.as_deref()).or_else(|| {
        let fallback = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../mod/RuinaCompanionBridge");
        resolve_bridge_files(&fallback).map(|_| fallback)
    })
}

pub fn locate_compiled_bridge_dir_for_exe(exe_path: Option<&Path>) -> Option<PathBuf> {
    let mut candidates = Vec::new();
    if let Some(exe) = exe_path
        && let Some(parent) = exe.parent()
    {
        candidates.push(parent.join("workspace").join("mod").join("RuinaCompanionBridge"));
        candidates.push(parent.join("mod").join("RuinaCompanionBridge"));
        candidates.push(parent.to_path_buf());
        candidates.push(parent.join("..").join("..").join("mod").join("RuinaCompanionBridge"));
        candidates.push(parent.join("..").join("..").join("..").join("mod").join("RuinaCompanionBridge"));
    }
    candidates
        .into_iter()
        .find(|c| resolve_bridge_files(c).is_some())
}

fn resolve_bridge_files(dir: &Path) -> Option<(PathBuf, PathBuf)> {
    let manifest = dir.join("StageModInfo.xml");
    if !manifest.exists() {
        return None;
    }
    let release_dll = dir.join("bin/Release/RuinaCompanionBridge.dll");
    if release_dll.exists() {
        return Some((manifest, release_dll));
    }
    let direct_dll = dir.join("RuinaCompanionBridge.dll");
    if direct_dll.exists() {
        return Some((manifest, direct_dll));
    }
    None
}

fn locate_doorstop_dir() -> Option<PathBuf> {
    let exe = std::env::current_exe().ok();
    locate_doorstop_dir_for_exe(exe.as_deref()).or_else(|| {
        let fallback = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../mod/doorstop");
        resolve_doorstop_files(&fallback).map(|_| fallback)
    })
}

fn locate_doorstop_dir_for_exe(exe_path: Option<&Path>) -> Option<PathBuf> {
    let mut candidates = Vec::new();
    if let Some(exe) = exe_path
        && let Some(parent) = exe.parent()
    {
        candidates.push(parent.join("workspace").join("mod").join("doorstop"));
        candidates.push(parent.join("mod").join("doorstop"));
        candidates.push(parent.join("..").join("..").join("mod").join("doorstop"));
        candidates.push(parent.join("..").join("..").join("..").join("mod").join("doorstop"));
    }
    candidates
        .into_iter()
        .find(|c| resolve_doorstop_files(c).is_some())
}

fn resolve_doorstop_files(dir: &Path) -> Option<(PathBuf, PathBuf)> {
    let dll = dir.join("winhttp.dll");
    let ini = dir.join("doorstop_config.ini");
    if dll.exists() && ini.exists() {
        Some((dll, ini))
    } else {
        None
    }
}

pub fn install_bridge(game_dir: &Path) -> Result<PathBuf> {
    let src = locate_compiled_bridge_dir()
        .context("Compiled RuinaCompanionBridge.dll not found. Build mod/RuinaCompanionBridge in Release mode first.")?;
    let (_, dll_src) = resolve_bridge_files(&src)
        .context("Missing RuinaCompanionBridge.dll in bridge directory")?;

    let doorstop_src = locate_doorstop_dir()
        .context("Unity Doorstop files (winhttp.dll, doorstop_config.ini) not found in mod/doorstop.")?;
    let (winhttp_src, ini_src) = resolve_doorstop_files(&doorstop_src)
        .context("Missing winhttp.dll or doorstop_config.ini")?;

    fs::copy(&winhttp_src, game_dir.join("winhttp.dll"))
        .context("Failed to copy winhttp.dll (close LibraryOfRuina.exe first if running)")?;
    fs::copy(&ini_src, game_dir.join("doorstop_config.ini"))
        .context("Failed to copy doorstop_config.ini")?;

    let dst = doorstop_target_dir(game_dir);
    fs::create_dir_all(&dst)?;
    fs::copy(&dll_src, dst.join("RuinaCompanionBridge.dll"))
        .context("Failed to copy RuinaCompanionBridge.dll")?;

    // Clean up legacy Mods/ folder install so LoR never double-loads the bridge
    let legacy = bridge_mod_dir(game_dir);
    if legacy.exists() {
        let _ = fs::remove_dir_all(&legacy);
    }
    Ok(dst)
}

pub fn uninstall_bridge(game_dir: &Path) -> Result<()> {
    for rel in ["winhttp.dll", "doorstop_config.ini"] {
        let p = game_dir.join(rel);
        if p.exists() {
            fs::remove_file(&p)
                .with_context(|| format!("Failed to remove {} (close LibraryOfRuina.exe first)", p.display()))?;
        }
    }
    let dst = doorstop_target_dir(game_dir);
    if dst.exists() {
        fs::remove_dir_all(&dst)?;
    }
    let legacy = bridge_mod_dir(game_dir);
    if legacy.exists() {
        fs::remove_dir_all(&legacy)?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use ruina_core::{LibrarianBuild, LorId, Sephirah};
    use std::net::TcpListener;
    use std::thread;

    #[test]
    fn tcp_protocol_round_trip_with_mock_server() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let handle = thread::spawn(move || {
            for _ in 0..3 {
                let (mut sock, _) = listener.accept().unwrap();
                let mut reader = BufReader::new(sock.try_clone().unwrap());
                let mut line = String::new();
                reader.read_line(&mut line).unwrap();
                if line.contains("\"ping\"") {
                    writeln!(sock, r#"{{"ok":true,"version":"1.1.0"}}"#).unwrap();
                } else if line.contains("\"status\"") {
                    writeln!(
                        sock,
                        r#"{{"ok":true,"game_ready":true,"in_battle":true,"stage_id":2,"stage_name":"Rats","wave":1,"round":2,"floor":10,"units":[{{"name":"Roland","is_ally":true,"hp":42,"max_hp":42,"bp":22,"max_bp":22,"light":3,"max_light":3,"emotion":1,"speed_dice":1}}]}}"#
                    )
                    .unwrap();
                } else if line.contains("\"apply_squads\"") || line.contains("\"apply_squad\"") {
                    writeln!(sock, r#"{{"ok":true,"applied":1}}"#).unwrap();
                }
            }
        });

        let client = BridgeClient::new(port);
        assert!(client.ping());
        let st = client.fetch_status().unwrap();
        assert!(st.game_ready);
        assert!(st.in_battle);
        assert_eq!(st.stage_id, 2);
        assert_eq!(st.units.len(), 1);

        let squad = FloorSquad {
            sephirah: Sephirah::Keter,
            librarians: vec![LibrarianBuild {
                unit_index: 0,
                name: "Roland".into(),
                pinned: false,
                is_reserve: false,
                is_locked: false,
                key_page_id: LorId::vanilla(200002),
                key_page_instance_id: 7,
                attributed_donor_instances: vec![],
                attributed_passive_ids: vec![],
                attributed_passive_sources: vec![],
                deck: vec![LorId::vanilla(100001); 9],
                extra_decks: Vec::new(),
            }],
        };
        assert_eq!(client.apply_squad(&squad).unwrap(), 1);
        handle.join().unwrap();
    }

    #[test]
    fn locates_bridge_relative_to_root_exe() {
        let tmp = std::env::temp_dir().join("ruina_bridge_loc_test");
        let _ = fs::remove_dir_all(&tmp);
        let bridge_dir = tmp.join("workspace/mod/RuinaCompanionBridge");
        fs::create_dir_all(bridge_dir.join("bin/Release")).unwrap();
        fs::write(bridge_dir.join("StageModInfo.xml"), "<NormalInvitation/>").unwrap();
        fs::write(bridge_dir.join("bin/Release/RuinaCompanionBridge.dll"), b"MZ").unwrap();

        let fake_exe = tmp.join("RuinaCompanion.exe");
        let found = locate_compiled_bridge_dir_for_exe(Some(&fake_exe)).expect("find bridge via workspace/");
        assert_eq!(found, bridge_dir);
        let _ = fs::remove_dir_all(&tmp);
    }

    #[test]
    fn bridge_version_handshake_checks_expected_version() {
        let ok_status = LiveGameStatus {
            ok: true,
            bridge_version: EXPECTED_BRIDGE_VERSION.to_string(),
            ..Default::default()
        };
        assert!(ok_status.is_bridge_version_compatible());

        let v1_1_status = LiveGameStatus {
            ok: true,
            bridge_version: "1.1.0".to_string(),
            ..Default::default()
        };
        assert!(!v1_1_status.is_bridge_version_compatible());

        let v1_status = LiveGameStatus {
            ok: true,
            bridge_version: "1.0.0".to_string(),
            ..Default::default()
        };
        assert!(!v1_status.is_bridge_version_compatible());

        let prev_status = LiveGameStatus {
            ok: true,
            bridge_version: "0.3.0".to_string(),
            ..Default::default()
        };
        assert!(!prev_status.is_bridge_version_compatible());

        let old_status = LiveGameStatus {
            ok: true,
            bridge_version: "0.2.0".to_string(),
            ..Default::default()
        };
        assert!(!old_status.is_bridge_version_compatible());

        let legacy_status = LiveGameStatus {
            ok: true,
            bridge_version: "0.1.0".to_string(),
            ..Default::default()
        };
        assert!(!legacy_status.is_bridge_version_compatible());

        let missing_status: LiveGameStatus =
            serde_json::from_str(r#"{"ok":true}"#).expect("deserialize legacy status");
        assert!(!missing_status.is_bridge_version_compatible());
    }

    #[test]
    fn apply_squads_payload_serializes_extra_decks() {
        let payload = ApplySquadsPayload {
            cmd: "apply_squads",
            allow_borrow: false,
            save_slot: 1,
            squads: vec![ApplyFloorPayload {
                sephirah: 1,
                librarians: vec![ApplyLibrarianPayload {
                    unit_index: 0,
                    key_page_instance_id: 99,
                    donor_instances: vec![],
                    passive_ids: vec![],
                    card_ids: vec![1; 9],
                    card_pkgs: vec![String::new(); 9],
                    extra_decks: vec![
                        ExtraDeckPayload { card_ids: vec![2; 9], card_pkgs: vec![String::new(); 9] },
                        ExtraDeckPayload { card_ids: vec![3; 9], card_pkgs: vec![String::new(); 9] },
                        ExtraDeckPayload { card_ids: vec![4; 9], card_pkgs: vec![String::new(); 9] },
                    ],
                }],
            }],
        };
        let json = serde_json::to_string(&payload).expect("serialize payload");
        let v: serde_json::Value = serde_json::from_str(&json).expect("parse json");
        let extra = v["squads"][0]["librarians"][0]["extra_decks"]
            .as_array()
            .expect("extra_decks array present");
        assert_eq!(extra.len(), 3);
        assert_eq!(extra[0]["card_ids"].as_array().unwrap().len(), 9);
        assert_eq!(extra[1]["card_ids"][0].as_i64(), Some(3));
        assert_eq!(extra[2]["card_ids"][0].as_i64(), Some(4));
    }
}
