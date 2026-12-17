use anyhow::{bail, Context, Result};
use std::io::{Read, Seek, SeekFrom};

#[derive(Debug, Clone)]
pub struct AssetObjectEntry {
    pub path_id: i64,
    pub offset: u64,
    pub size: u32,
    pub class_id: i32,
}

#[derive(Debug, Clone)]
pub struct ParsedTexture2D {
    pub name: String,
    pub width: u32,
    pub height: u32,
    pub format: i32,
    pub inline_data: Vec<u8>,
    pub stream_offset: u64,
    pub stream_size: u32,
    pub stream_path: String,
}

pub struct SerializedFileIndex {
    pub objects: Vec<AssetObjectEntry>,
}

fn read_u8<R: Read>(r: &mut R) -> Result<u8> {
    let mut b = [0u8; 1];
    r.read_exact(&mut b)?;
    Ok(b[0])
}

fn read_i16_le<R: Read>(r: &mut R) -> Result<i16> {
    let mut b = [0u8; 2];
    r.read_exact(&mut b)?;
    Ok(i16::from_le_bytes(b))
}

fn read_i32_le<R: Read>(r: &mut R) -> Result<i32> {
    let mut b = [0u8; 4];
    r.read_exact(&mut b)?;
    Ok(i32::from_le_bytes(b))
}

fn read_u32_le<R: Read>(r: &mut R) -> Result<u32> {
    let mut b = [0u8; 4];
    r.read_exact(&mut b)?;
    Ok(u32::from_le_bytes(b))
}

fn read_i64_le<R: Read>(r: &mut R) -> Result<i64> {
    let mut b = [0u8; 8];
    r.read_exact(&mut b)?;
    Ok(i64::from_le_bytes(b))
}

fn read_u32_be<R: Read>(r: &mut R) -> Result<u32> {
    let mut b = [0u8; 4];
    r.read_exact(&mut b)?;
    Ok(u32::from_be_bytes(b))
}

fn read_cstr<R: Read>(r: &mut R) -> Result<String> {
    let mut buf = Vec::with_capacity(32);
    loop {
        let b = read_u8(r)?;
        if b == 0 {
            break;
        }
        buf.push(b);
    }
    Ok(String::from_utf8_lossy(&buf).into_owned())
}

fn align4<R: Seek>(r: &mut R) -> Result<()> {
    let pos = r.stream_position()?;
    let rem = pos % 4;
    if rem != 0 {
        r.seek(SeekFrom::Current((4 - rem) as i64))?;
    }
    Ok(())
}

impl SerializedFileIndex {
    pub fn parse<R: Read + Seek>(r: &mut R) -> Result<Self> {
        let _meta_size = read_u32_be(r)?;
        let _file_size = read_u32_be(r)?;
        let version = read_u32_be(r)?;
        let data_offset = read_u32_be(r)? as u64;
        if !(17..=25).contains(&version) {
            bail!("Unsupported Unity SerializedFile version {version}");
        }
        let endian = read_u8(r)?;
        if endian != 0 {
            bail!("Unsupported big-endian SerializedFile");
        }
        let mut reserved = [0u8; 3];
        r.read_exact(&mut reserved)?;

        let _unity_version = read_cstr(r)?;
        let _target_platform = read_i32_le(r)?;
        let enable_type_tree = read_u8(r)? != 0;
        let type_count = read_i32_le(r)?;
        if !(0..=100_000).contains(&type_count) {
            bail!("Invalid type_count: {type_count}");
        }

        let mut class_ids = Vec::with_capacity(type_count as usize);
        for _ in 0..type_count {
            let class_id = read_i32_le(r)?;
            let _is_stripped = read_u8(r)?;
            let _script_type_index = read_i16_le(r)?;
            if class_id == 114 {
                let mut script_id = [0u8; 16];
                r.read_exact(&mut script_id)?;
            }
            let mut old_type_hash = [0u8; 16];
            r.read_exact(&mut old_type_hash)?;
            if enable_type_tree {
                let node_count = read_i32_le(r)?;
                let string_buf_size = read_i32_le(r)?;
                if node_count > 0 {
                    // Unity 2019.1+ (v19+) uses 32-byte TypeTreeNodes (with m_RefTypeHash u64)
                    let node_bytes = if version >= 19 { 32 } else { 24 };
                    r.seek(SeekFrom::Current((node_count as i64) * node_bytes))?;
                }
                if string_buf_size > 0 {
                    r.seek(SeekFrom::Current(string_buf_size as i64))?;
                }
                if version >= 21 {
                    let dep_count = read_i32_le(r)?;
                    if dep_count > 0 && dep_count < 10000 {
                        r.seek(SeekFrom::Current((dep_count as i64) * 4))?;
                    }
                }
            }
            class_ids.push(class_id);
        }

        let obj_count = read_i32_le(r)?;
        if !(0..=2_000_000).contains(&obj_count) {
            bail!("Invalid obj_count: {obj_count}");
        }

        let mut objects = Vec::with_capacity(obj_count as usize);
        for _ in 0..obj_count {
            align4(r)?;
            let path_id = read_i64_le(r)?;
            let byte_start = read_u32_le(r)? as u64;
            let byte_size = read_u32_le(r)?;
            let type_idx = read_i32_le(r)? as usize;
            let class_id = *class_ids.get(type_idx).context("Invalid type index")?;
            objects.push(AssetObjectEntry {
                path_id,
                offset: data_offset + byte_start,
                size: byte_size,
                class_id,
            });
        }

        Ok(Self { objects })
    }

    pub fn read_text_assets<R: Read + Seek>(&self, r: &mut R) -> Result<Vec<(String, String)>> {
        let mut out = Vec::new();
        for obj in &self.objects {
            if obj.class_id != 49 {
                continue;
            }
            r.seek(SeekFrom::Start(obj.offset))?;
            let name_len = read_u32_le(r)? as usize;
            if name_len > 4096 {
                continue;
            }
            let mut name_bytes = vec![0u8; name_len];
            r.read_exact(&mut name_bytes)?;
            let name = String::from_utf8_lossy(&name_bytes).into_owned();
            align4(r)?;
            let text_len = read_u32_le(r)? as usize;
            if text_len > 64 * 1024 * 1024 {
                continue;
            }
            let mut text_bytes = vec![0u8; text_len];
            r.read_exact(&mut text_bytes)?;
            let text = String::from_utf8_lossy(&text_bytes)
                .trim_start_matches('\u{feff}')
                .to_string();
            out.push((name, text));
        }
        Ok(out)
    }

    /// Reads Texture2D metadata and optional inline pixels without decoding yet.
    pub fn read_texture2d<R: Read + Seek>(
        &self,
        r: &mut R,
        obj: &AssetObjectEntry,
    ) -> Result<ParsedTexture2D> {
        r.seek(SeekFrom::Start(obj.offset))?;
        let name_len = read_u32_le(r)? as usize;
        if name_len > 1024 {
            bail!("Invalid Texture2D name length {name_len}");
        }
        let mut name_bytes = vec![0u8; name_len];
        r.read_exact(&mut name_bytes)?;
        let name = String::from_utf8_lossy(&name_bytes).into_owned();
        align4(r)?;

        let _forced_fallback = read_i32_le(r)?;
        let _downscale_fallback = read_i32_le(r)?; // bool + 3 pad bytes
        let width = read_i32_le(r)? as u32;
        let height = read_i32_le(r)? as u32;
        let _complete_image_size = read_i32_le(r)?;
        let format = read_i32_le(r)?;
        let _mip_count = read_i32_le(r)?;
        let _is_readable_flags = read_i32_le(r)?; // bools + pad
        let _streaming_mipmaps_priority = read_i32_le(r)?;
        let _image_count = read_i32_le(r)?;
        let _texture_dimension = read_i32_le(r)?;
        // GLTextureSettings (6 ints: filter, aniso, mipBias(f32), wrapU, wrapV, wrapW)
        r.seek(SeekFrom::Current(24))?;
        let _lightmap_format = read_i32_le(r)?;
        let _color_space = read_i32_le(r)?;

        let image_data_len = read_u32_le(r)? as usize;
        let mut inline_data = Vec::new();
        if image_data_len > 0 && image_data_len <= 64 * 1024 * 1024 {
            inline_data.resize(image_data_len, 0);
            r.read_exact(&mut inline_data)?;
        }
        align4(r)?;

        let mut stream_offset = 0u64;
        let mut stream_size = 0u32;
        let mut stream_path = String::new();
        let consumed = r.stream_position()? - obj.offset;
        if consumed + 12 <= obj.size as u64 {
            stream_offset = read_u32_le(r)? as u64;
            stream_size = read_u32_le(r)?;
            let plen = read_u32_le(r)? as usize;
            if plen > 0 && plen < 1024 && consumed + 12 + plen as u64 <= obj.size as u64 {
                let mut pb = vec![0u8; plen];
                r.read_exact(&mut pb)?;
                stream_path = String::from_utf8_lossy(&pb).into_owned();
            }
        }

        Ok(ParsedTexture2D {
            name,
            width,
            height,
            format,
            inline_data,
            stream_offset,
            stream_size,
            stream_path,
        })
    }
}

/// Decodes Unity Texture2D pixel bytes into top-down RGBA8.
pub fn decode_texture_to_rgba8(width: u32, height: u32, format: i32, raw: &[u8]) -> Result<Vec<u8>> {
    let w = width as usize;
    let h = height as usize;
    if w == 0 || h == 0 || w > 4096 || h > 4096 {
        bail!("Invalid texture dimensions {w}x{h}");
    }
    let pixel_count = w * h;
    let mut rgba = vec![0u8; pixel_count * 4];

    match format {
        // RGB24
        3 => {
            if raw.len() < pixel_count * 3 {
                bail!("RGB24 buffer too short");
            }
            for i in 0..pixel_count {
                rgba[i * 4] = raw[i * 3];
                rgba[i * 4 + 1] = raw[i * 3 + 1];
                rgba[i * 4 + 2] = raw[i * 3 + 2];
                rgba[i * 4 + 3] = 255;
            }
        }
        // RGBA32
        4 => {
            if raw.len() < pixel_count * 4 {
                bail!("RGBA32 buffer too short");
            }
            rgba.copy_from_slice(&raw[..pixel_count * 4]);
        }
        // ARGB32
        5 => {
            if raw.len() < pixel_count * 4 {
                bail!("ARGB32 buffer too short");
            }
            for i in 0..pixel_count {
                rgba[i * 4] = raw[i * 4 + 1];
                rgba[i * 4 + 1] = raw[i * 4 + 2];
                rgba[i * 4 + 2] = raw[i * 4 + 3];
                rgba[i * 4 + 3] = raw[i * 4];
            }
        }
        // BGRA32
        14 => {
            if raw.len() < pixel_count * 4 {
                bail!("BGRA32 buffer too short");
            }
            for i in 0..pixel_count {
                rgba[i * 4] = raw[i * 4 + 2];
                rgba[i * 4 + 1] = raw[i * 4 + 1];
                rgba[i * 4 + 2] = raw[i * 4];
                rgba[i * 4 + 3] = raw[i * 4 + 3];
            }
        }
        // DXT1
        10 => {
            let mut bgra = vec![0u32; pixel_count];
            texture2ddecoder::decode_bc1(raw, w, h, &mut bgra)
                .map_err(|e| anyhow::anyhow!("BC1 decode error: {e}"))?;
            unpack_u32_bgra(&bgra, &mut rgba);
        }
        // DXT5
        12 => {
            let mut bgra = vec![0u32; pixel_count];
            texture2ddecoder::decode_bc3(raw, w, h, &mut bgra)
                .map_err(|e| anyhow::anyhow!("BC3 decode error: {e}"))?;
            unpack_u32_bgra(&bgra, &mut rgba);
        }
        // BC7
        25 => {
            let mut bgra = vec![0u32; pixel_count];
            texture2ddecoder::decode_bc7(raw, w, h, &mut bgra)
                .map_err(|e| anyhow::anyhow!("BC7 decode error: {e}"))?;
            unpack_u32_bgra(&bgra, &mut rgba);
        }
        other => bail!("Unsupported Unity TextureFormat {other}"),
    }

    // Unity stores textures bottom-up; flip vertically for standard UI display.
    let stride = w * 4;
    let mut row_tmp = vec![0u8; stride];
    for y in 0..(h / 2) {
        let top = y * stride;
        let bot = (h - 1 - y) * stride;
        row_tmp.copy_from_slice(&rgba[top..top + stride]);
        rgba.copy_within(bot..bot + stride, top);
        rgba[bot..bot + stride].copy_from_slice(&row_tmp);
    }

    Ok(rgba)
}

fn unpack_u32_bgra(src: &[u32], dst: &mut [u8]) {
    for (i, &px) in src.iter().enumerate() {
        let b = (px & 0xFF) as u8;
        let g = ((px >> 8) & 0xFF) as u8;
        let r = ((px >> 16) & 0xFF) as u8;
        let a = ((px >> 24) & 0xFF) as u8;
        dst[i * 4] = r;
        dst[i * 4 + 1] = g;
        dst[i * 4 + 2] = b;
        dst[i * 4 + 3] = a;
    }
}
