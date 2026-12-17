use crate::unity_assets::{decode_texture_to_rgba8, AssetObjectEntry, SerializedFileIndex};
use anyhow::{bail, Context, Result};
use image::{imageops::FilterType, ImageBuffer, Rgba};
use std::collections::HashMap;
use std::fs::{self, File};
use std::io::{Cursor, Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};

use std::sync::Mutex;

#[derive(Debug, Clone)]
struct StorageBlock {
    uncompressed_size: u32,
    compressed_size: u32,
    flags: u16,
    file_offset: u64,
    uncompressed_offset: u64,
}

#[derive(Debug, Clone)]
struct BundleNode {
    name: String,
    offset: u64,
    size: u64,
}

pub struct UnityFsBundle {
    path: PathBuf,
    blocks: Vec<StorageBlock>,
    nodes: Vec<BundleNode>,
    last_block: Mutex<Option<(usize, Vec<u8>)>>,
}

fn read_cstr_buf<R: Read>(r: &mut R) -> Result<String> {
    let mut b = Vec::with_capacity(32);
    loop {
        let mut c = [0u8; 1];
        r.read_exact(&mut c)?;
        if c[0] == 0 {
            break;
        }
        b.push(c[0]);
    }
    Ok(String::from_utf8_lossy(&b).into_owned())
}

fn read_u16_be<R: Read>(r: &mut R) -> Result<u16> {
    let mut b = [0u8; 2];
    r.read_exact(&mut b)?;
    Ok(u16::from_be_bytes(b))
}

fn read_u32_be<R: Read>(r: &mut R) -> Result<u32> {
    let mut b = [0u8; 4];
    r.read_exact(&mut b)?;
    Ok(u32::from_be_bytes(b))
}

fn read_u64_be<R: Read>(r: &mut R) -> Result<u64> {
    let mut b = [0u8; 8];
    r.read_exact(&mut b)?;
    Ok(u64::from_be_bytes(b))
}

fn decompress_block(comp: &[u8], uncomp_size: usize, comp_type: u16) -> Result<Vec<u8>> {
    match comp_type {
        0 => Ok(comp.to_vec()),
        2 | 3 => lz4_flex::block::decompress(comp, uncomp_size)
            .map_err(|e| anyhow::anyhow!("LZ4 decompress error: {e}")),
        other => bail!("Unsupported UnityFS compression type {other}"),
    }
}

impl UnityFsBundle {
    pub fn open(path: &Path) -> Result<Self> {
        let mut f = File::open(path).with_context(|| format!("Opening {}", path.display()))?;
        let sig = read_cstr_buf(&mut f)?;
        if sig != "UnityFS" {
            bail!("Unexpected bundle signature: {sig}");
        }
        let version = read_u32_be(&mut f)?;
        let _unity_ver = read_cstr_buf(&mut f)?;
        let _unity_rev = read_cstr_buf(&mut f)?;
        let total_size = read_u64_be(&mut f)?;
        let c_blocks_sz = read_u32_be(&mut f)? as usize;
        let u_blocks_sz = read_u32_be(&mut f)? as usize;
        let flags = read_u32_be(&mut f)?;

        if version >= 7 {
            let pos = f.stream_position()?;
            let rem = pos % 16;
            if rem != 0 {
                f.seek(SeekFrom::Current((16 - rem) as i64))?;
            }
        }

        let blocks_at_end = (flags & 0x80) != 0;
        let data_start = if blocks_at_end {
            let cur = f.stream_position()?;
            f.seek(SeekFrom::Start(total_size - c_blocks_sz as u64))?;
            cur
        } else {
            f.stream_position()? + c_blocks_sz as u64
        };

        let mut comp_info = vec![0u8; c_blocks_sz];
        f.read_exact(&mut comp_info)?;
        let blocks_info = decompress_block(&comp_info, u_blocks_sz, (flags & 0x3F) as u16)?;

        let mut cur = Cursor::new(&blocks_info);
        cur.seek(SeekFrom::Current(16))?; // uncompressedDataHash
        let block_count = read_u32_be(&mut cur)? as usize;
        let mut blocks = Vec::with_capacity(block_count);
        let mut file_off = data_start;
        let mut uncomp_off = 0u64;
        for _ in 0..block_count {
            let uncompressed_size = read_u32_be(&mut cur)?;
            let compressed_size = read_u32_be(&mut cur)?;
            let bflags = read_u16_be(&mut cur)?;
            blocks.push(StorageBlock {
                uncompressed_size,
                compressed_size,
                flags: bflags,
                file_offset: file_off,
                uncompressed_offset: uncomp_off,
            });
            file_off += compressed_size as u64;
            uncomp_off += uncompressed_size as u64;
        }

        let node_count = read_u32_be(&mut cur)? as usize;
        let mut nodes = Vec::with_capacity(node_count);
        for _ in 0..node_count {
            let offset = read_u64_be(&mut cur)?;
            let size = read_u64_be(&mut cur)?;
            let _nflags = read_u32_be(&mut cur)?;
            let name = read_cstr_buf(&mut cur)?;
            nodes.push(BundleNode { name, offset, size });
        }

        Ok(Self {
            path: path.to_path_buf(),
            blocks,
            nodes,
            last_block: Mutex::new(None),
        })
    }

    /// Reads an arbitrary byte range `[uncomp_start, uncomp_start + len)` from the bundle lazily.
    pub fn read_uncompressed_range(&self, uncomp_start: u64, len: usize) -> Result<Vec<u8>> {
        if len == 0 {
            return Ok(Vec::new());
        }
        let mut out = Vec::with_capacity(len);
        let end = uncomp_start + len as u64;

        let start_idx = self
            .blocks
            .partition_point(|b| b.uncompressed_offset + (b.uncompressed_size as u64) <= uncomp_start);

        let mut file_opt: Option<File> = None;
        for (rel_idx, b) in self.blocks[start_idx..].iter().enumerate() {
            let abs_idx = start_idx + rel_idx;
            if b.uncompressed_offset >= end {
                break;
            }
            let cached = self
                .last_block
                .lock()
                .ok()
                .and_then(|g| g.as_ref().filter(|(i, _)| *i == abs_idx).map(|(_, d)| d.clone()));
            let raw = if let Some(d) = cached {
                d
            } else {
                let f = match file_opt.as_mut() {
                    Some(f) => f,
                    None => file_opt.insert(File::open(&self.path)?),
                };
                f.seek(SeekFrom::Start(b.file_offset))?;
                let mut comp = vec![0u8; b.compressed_size as usize];
                f.read_exact(&mut comp)?;
                let dec = decompress_block(&comp, b.uncompressed_size as usize, b.flags & 0x3F)?;
                if let Ok(mut g) = self.last_block.lock() {
                    *g = Some((abs_idx, dec.clone()));
                }
                dec
            };

            let block_start = b.uncompressed_offset;
            let copy_from = uncomp_start.saturating_sub(block_start) as usize;
            let copy_to = ((end - block_start) as usize).min(raw.len());
            if copy_from < copy_to {
                out.extend_from_slice(&raw[copy_from..copy_to]);
            }
        }
        Ok(out)
    }

    pub fn node_by_predicate(&self, pred: impl Fn(&str) -> bool) -> Option<(u64, u64, String)> {
        self.nodes
            .iter()
            .find(|n| pred(&n.name))
            .map(|n| (n.offset, n.size, n.name.clone()))
    }

    pub fn node_by_suffix(&self, suffix: &str) -> Option<(u64, u64)> {
        self.nodes
            .iter()
            .find(|n| n.name.ends_with(suffix))
            .map(|n| (n.offset, n.size))
    }
}

#[derive(Debug, Clone)]
pub enum ArtSource {
    ResourcesAssets {
        entry: AssetObjectEntry,
    },
    CardArtBundle {
        cab_offset: u64,
        entry: AssetObjectEntry,
    },
}

pub struct ArtIndex {
    resources_path: PathBuf,
    res_s_path: PathBuf,
    cache_dir: PathBuf,
    entries: HashMap<String, ArtSource>,
    bundle: Option<UnityFsBundle>,
}

impl ArtIndex {
    pub fn build(data_dir: &Path, cache_dir: &Path) -> Result<Self> {
        let resources_path = data_dir.join("resources.assets");
        let res_s_path = data_dir.join("resources.assets.resS");
        let card_art_path = data_dir
            .join("StreamingAssets")
            .join("AssetBundles")
            .join("card_art.pres");
        let thumbs_dir = cache_dir.join("thumbs");
        fs::create_dir_all(&thumbs_dir)?;

        let mut entries = HashMap::new();

        // 1. Index Texture2Ds in resources.assets (book icons, portraits, some card art)
        if resources_path.exists() {
            let mut f = File::open(&resources_path)?;
            let idx = SerializedFileIndex::parse(&mut f)?;
            for obj in idx.objects {
                if obj.class_id != 28 {
                    continue;
                }
                if let Ok(name) = read_object_name(&mut f, obj.offset) {
                    entries
                        .entry(name.to_ascii_lowercase())
                        .or_insert(ArtSource::ResourcesAssets { entry: obj });
                }
            }
        }

        // 2. Index Texture2Ds inside card_art.pres (lazily reading just the CAB header)
        let mut bundle = None;
        if card_art_path.exists()
            && let Ok(b) = UnityFsBundle::open(&card_art_path)
        {
            if let Some((cab_off, _cab_sz, _)) =
                b.node_by_predicate(|n| !n.ends_with(".resS") && !n.ends_with(".resource"))
            {
                // Read first 4MB (or metadata size) of the CAB file to parse its object table.
                let head = b.read_uncompressed_range(cab_off, 16)?;
                if head.len() >= 16 {
                    let meta_sz = u32::from_be_bytes([head[0], head[1], head[2], head[3]]) as usize;
                    let data_off = u32::from_be_bytes([head[12], head[13], head[14], head[15]]) as usize;
                    let read_len = (meta_sz.max(data_off) + 4096).min(16 * 1024 * 1024);
                    let header_bytes = b.read_uncompressed_range(cab_off, read_len)?;
                    let mut cur = Cursor::new(&header_bytes);
                    if let Ok(idx) = SerializedFileIndex::parse(&mut cur) {
                        for obj in idx.objects {
                            if obj.class_id != 28 {
                                continue;
                            }
                            if let Ok(nb) = b.read_uncompressed_range(cab_off + obj.offset, 128)
                                && let Ok(name) = read_object_name(&mut Cursor::new(&nb), 0)
                            {
                                entries.insert(
                                    name.to_ascii_lowercase(),
                                    ArtSource::CardArtBundle {
                                        cab_offset: cab_off,
                                        entry: obj,
                                    },
                                );
                            }
                        }
                    }
                }
            }
            bundle = Some(b);
        }

        Ok(Self {
            resources_path,
            res_s_path,
            cache_dir: thumbs_dir,
            entries,
            bundle,
        })
    }

    pub fn count(&self) -> usize {
        self.entries.len()
    }

    pub fn has_art(&self, key: &str) -> bool {
        self.resolve_key(key).is_some()
    }

    fn resolve_key(&self, key: &str) -> Option<&ArtSource> {
        let lower = key.trim().to_ascii_lowercase();
        if lower.is_empty() {
            return None;
        }
        self.entries
            .get(&lower)
            .or_else(|| self.entries.get(&format!("{lower}_default")))
            .or_else(|| self.entries.get(&format!("{lower}_j")))
            .or_else(|| self.entries.get(&format!("{lower}_h")))
            .or_else(|| self.entries.get(&format!("thumb_{lower}")))
            .or_else(|| {
                let compact: String = lower.chars().filter(|c| c.is_ascii_alphanumeric()).collect();
                self.entries.get(&compact)
            })
    }

    /// Returns a cached PNG thumbnail path on disk (decoding lazily on first request).
    pub fn ensure_thumbnail(&self, key: &str, max_dim: u32) -> Result<PathBuf> {
        let safe_name: String = key
            .chars()
            .map(|c| if c.is_ascii_alphanumeric() || c == '_' || c == '-' { c } else { '_' })
            .collect();
        let png_path = self.cache_dir.join(format!("{safe_name}.png"));
        if png_path.exists() {
            return Ok(png_path);
        }

        let source = self
            .resolve_key(key)
            .with_context(|| format!("Artwork not found: {key}"))?;

        let (tex, raw_pixels) = match source {
            ArtSource::ResourcesAssets { entry } => {
                let mut f = File::open(&self.resources_path)?;
                let idx = SerializedFileIndex {
                    objects: vec![entry.clone()],
                };
                let tex = idx.read_texture2d(&mut f, entry)?;
                let pixels = if !tex.inline_data.is_empty() {
                    tex.inline_data.clone()
                } else if tex.stream_size > 0 && self.res_s_path.exists() {
                    let mut rf = File::open(&self.res_s_path)?;
                    rf.seek(SeekFrom::Start(tex.stream_offset))?;
                    let mut buf = vec![0u8; tex.stream_size as usize];
                    rf.read_exact(&mut buf)?;
                    buf
                } else {
                    bail!("No pixel data for Texture2D {}", tex.name);
                };
                (tex, pixels)
            }
            ArtSource::CardArtBundle { cab_offset, entry } => {
                let b = self
                    .bundle
                    .as_ref()
                    .context("card_art.pres bundle not loaded")?;
                let obj_bytes = b.read_uncompressed_range(cab_offset + entry.offset, entry.size as usize)?;
                let mut shifted = entry.clone();
                shifted.offset = 0;
                let idx = SerializedFileIndex {
                    objects: vec![shifted.clone()],
                };
                let tex = idx.read_texture2d(&mut Cursor::new(&obj_bytes), &shifted)?;
                let pixels = if !tex.inline_data.is_empty() {
                    tex.inline_data.clone()
                } else if tex.stream_size > 0 {
                    let suffix = Path::new(&tex.stream_path)
                        .file_name()
                        .and_then(|s| s.to_str())
                        .unwrap_or(".resS");
                    let (res_off, _) = b
                        .node_by_suffix(suffix)
                        .or_else(|| b.node_by_suffix(".resS"))
                        .context("Missing .resS node in card_art.pres")?;
                    b.read_uncompressed_range(res_off + tex.stream_offset, tex.stream_size as usize)?
                } else {
                    bail!("No pixel data for bundle Texture2D {}", tex.name);
                };
                (tex, pixels)
            }
        };

        let rgba = decode_texture_to_rgba8(tex.width, tex.height, tex.format, &raw_pixels)?;
        let img: ImageBuffer<Rgba<u8>, Vec<u8>> =
            ImageBuffer::from_raw(tex.width, tex.height, rgba).context("ImageBuffer size mismatch")?;
        let thumb = if tex.width > max_dim || tex.height > max_dim {
            image::imageops::resize(&img, max_dim, (max_dim * tex.height / tex.width).max(1), FilterType::Triangle)
        } else {
            img
        };
        thumb.save(&png_path)?;
        Ok(png_path)
    }
}

fn read_object_name<R: Read + Seek>(r: &mut R, offset: u64) -> Result<String> {
    r.seek(SeekFrom::Start(offset))?;
    let mut len_buf = [0u8; 4];
    r.read_exact(&mut len_buf)?;
    let nlen = u32::from_le_bytes(len_buf) as usize;
    if nlen == 0 || nlen > 256 {
        bail!("Invalid name len");
    }
    let mut nb = vec![0u8; nlen];
    r.read_exact(&mut nb)?;
    Ok(String::from_utf8_lossy(&nb).into_owned())
}
