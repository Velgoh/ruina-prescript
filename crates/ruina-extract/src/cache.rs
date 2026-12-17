use crate::cil_analyzer::analyze_assembly_csharp;
use crate::unity_assets::SerializedFileIndex;
use crate::unity_fs::ArtIndex;
use crate::xml_loader::load_game_database;
use anyhow::{Context, Result};
use ruina_core::GameDatabase;
use std::collections::HashSet;
use std::fs::{self, File};
use std::io::{Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};
use std::time::UNIX_EPOCH;
#[cfg(windows)]
use windows_sys::Win32::System::Registry::{
    HKEY_CURRENT_USER, KEY_READ, REG_SZ, RegCloseKey, RegOpenKeyExW, RegQueryValueExW,
};

#[cfg(windows)]
fn read_steam_registry_path() -> Option<PathBuf> {
    let subkey: Vec<u16> = "Software\\Valve\\Steam\0".encode_utf16().collect();
    let valname: Vec<u16> = "SteamPath\0".encode_utf16().collect();
    unsafe {
        let mut hkey = std::ptr::null_mut();
        if RegOpenKeyExW(HKEY_CURRENT_USER, subkey.as_ptr(), 0, KEY_READ, &mut hkey) != 0 {
            return None;
        }
        let mut ty = 0u32;
        let mut buf = vec![0u16; 512];
        let mut sz = (buf.len() * 2) as u32;
        let rc = RegQueryValueExW(
            hkey,
            valname.as_ptr(),
            std::ptr::null(),
            &mut ty,
            buf.as_mut_ptr() as *mut u8,
            &mut sz,
        );
        RegCloseKey(hkey);
        if rc != 0 || ty != REG_SZ {
            return None;
        }
        let u16_len = (sz as usize / 2).min(buf.len());
        let s = String::from_utf16_lossy(&buf[..u16_len]);
        let trimmed = s.trim_end_matches('\0').trim();
        if trimmed.is_empty() {
            None
        } else {
            Some(PathBuf::from(trimmed.replace('/', "\\")))
        }
    }
}

#[cfg(not(windows))]
fn read_steam_registry_path() -> Option<PathBuf> {
    None
}

fn steam_library_roots() -> Vec<PathBuf> {
    let mut roots = Vec::new();
    let mut seen = HashSet::new();
    let mut add = |p: PathBuf| {
        let key = p.to_string_lossy().to_ascii_lowercase();
        if seen.insert(key) {
            roots.push(p);
        }
    };

    let mut steam_bases = Vec::new();
    if let Some(reg) = read_steam_registry_path() {
        steam_bases.push(reg);
    }
    for c in [
        r"C:\Program Files (x86)\Steam",
        r"C:\Program Files\Steam",
        r"D:\Steam",
        r"D:\SteamLibrary",
        r"E:\Steam",
        r"E:\SteamLibrary",
        r"F:\SteamLibrary",
    ] {
        steam_bases.push(PathBuf::from(c));
    }

    for base in steam_bases {
        if !base.exists() {
            continue;
        }
        add(base.clone());
        let vdf = base.join("steamapps").join("libraryfolders.vdf");
        if let Ok(txt) = fs::read_to_string(&vdf) {
            for line in txt.lines() {
                let trimmed = line.trim();
                if let Some(rest) = trimmed.strip_prefix("\"path\"") {
                    let rest = rest.trim();
                    if let Some(inner) = rest.strip_prefix('"').and_then(|s| s.strip_suffix('"')) {
                        add(PathBuf::from(inner.replace("\\\\", "\\")));
                    }
                }
            }
        }
    }
    roots
}

pub fn is_valid_game_dir(p: &Path) -> bool {
    p.join("LibraryOfRuina_Data").join("resources.assets").exists()
}

pub fn default_game_dir() -> Option<PathBuf> {
    if let Some(env_dir) = std::env::var_os("RUINA_GAME_DIR") {
        let p = PathBuf::from(env_dir);
        if is_valid_game_dir(&p) {
            return Some(p);
        }
    }
    for root in steam_library_roots() {
        for folder in ["Library Of Ruina", "LibraryOfRuina"] {
            let cand = root.join("steamapps").join("common").join(folder);
            if is_valid_game_dir(&cand) {
                return Some(cand);
            }
        }
    }
    None
}

pub fn default_cache_dir() -> PathBuf {
    let base = std::env::var_os("LOCALAPPDATA")
        .map(PathBuf::from)
        .unwrap_or_else(std::env::temp_dir);
    base.join("ruina-companion").join("cache")
}

pub fn compute_game_fingerprint(data_dir: &Path, lang: &str) -> Result<String> {
    let mut hasher = crc32fast::Hasher::new();
    hasher.update(lang.as_bytes());
    let files = [
        data_dir.join("resources.assets"),
        data_dir.join("Managed").join("Assembly-CSharp.dll"),
    ];
    for path in files {
        let meta = fs::metadata(&path).with_context(|| format!("Stat {}", path.display()))?;
        hasher.update(&meta.len().to_le_bytes());
        if let Ok(mt) = meta.modified()
            && let Ok(d) = mt.duration_since(UNIX_EPOCH)
        {
            hasher.update(&d.as_secs().to_le_bytes());
        }
        let mut f = File::open(&path)?;
        let mut buf = [0u8; 4096];
        let n = f.read(&mut buf)?;
        hasher.update(&buf[..n]);
        if meta.len() > 4096 {
            f.seek(SeekFrom::End(-4096))?;
            let n2 = f.read(&mut buf)?;
            hasher.update(&buf[..n2]);
        }
    }
    // Include mod directories in fingerprint
    let mods = data_dir.join("Mods");
    if mods.is_dir()
        && let Ok(rd) = fs::read_dir(&mods)
    {
        let mut names: Vec<String> = rd
            .flatten()
            .filter_map(|e| {
                let s = e.file_name().to_string_lossy().into_owned();
                if s.eq_ignore_ascii_case("ModSample")
                    || s.eq_ignore_ascii_case("RuinaCompanionBridge")
                {
                    None
                } else {
                    Some(s)
                }
            })
            .collect();
        names.sort();
        for n in names {
            hasher.update(n.as_bytes());
        }
    }
    Ok(format!("v6_{}_{:08x}", lang, hasher.finalize()))
}

pub fn load_or_extract_database(
    game_dir: &Path,
    cache_dir: &Path,
    lang: &str,
    force_rebuild: bool,
) -> Result<(GameDatabase, ArtIndex)> {
    let data_dir = game_dir.join("LibraryOfRuina_Data");
    let fp = compute_game_fingerprint(&data_dir, lang)?;
    fs::create_dir_all(cache_dir)?;
    let cache_file = cache_dir.join(format!("db_{lang}.bin"));

    let db = if !force_rebuild && cache_file.exists() {
        let bytes = fs::read(&cache_file)?;
        if let Ok(cached) = bincode::deserialize::<GameDatabase>(&bytes)
            && cached.fingerprint == fp
        {
            cached
        } else {
            extract_and_cache(&data_dir, &cache_file, lang, fp)?
        }
    } else {
        extract_and_cache(&data_dir, &cache_file, lang, fp)?
    };

    let art = ArtIndex::build(&data_dir, cache_dir)?;
    Ok((db, art))
}

fn extract_and_cache(
    data_dir: &Path,
    cache_file: &Path,
    lang: &str,
    fp: String,
) -> Result<GameDatabase> {
    let res_path = data_dir.join("resources.assets");
    let mut f = File::open(&res_path).with_context(|| format!("Opening {}", res_path.display()))?;
    let idx = SerializedFileIndex::parse(&mut f)?;
    let text_assets = idx.read_text_assets(&mut f)?;
    let dll_path = data_dir.join("Managed").join("Assembly-CSharp.dll");
    let cil = analyze_assembly_csharp(&dll_path)?;
    let db = load_game_database(data_dir, &text_assets, &cil, lang, fp)?;
    if let Ok(encoded) = bincode::serialize(&db) {
        let tmp = cache_file.with_extension("bin.tmp");
        if fs::write(&tmp, encoded).is_ok() {
            let _ = fs::rename(&tmp, cache_file);
        }
    }
    Ok(db)
}
