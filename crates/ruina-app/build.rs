use std::env;
use std::fs::{self, File};
use std::io::Write;
use std::path::PathBuf;

fn render_icon_rgba(size: u32) -> Vec<u8> {
    let mut rgba = vec![0u8; (size * size * 4) as usize];
    let s = size as f32;
    for y in 0..size {
        for x in 0..size {
            let idx = ((y * size + x) * 4) as usize;
            let nx = (x as f32 + 0.5) / s;
            let ny = (y as f32 + 0.5) / s;

            // Rounded charcoal shield/book background
            let dx = (nx - 0.5).abs();
            let dy = (ny - 0.5).abs();
            let in_box = dx <= 0.45 && dy <= 0.45 && (dx + dy) <= 0.80;
            if !in_box {
                continue;
            }
            let is_border = dx >= 0.40 || dy >= 0.40 || (dx + dy) >= 0.75;
            // Inner gold book-page emblem + crimson diamond center
            let in_diamond = (nx - 0.5).abs() * 1.15 + (ny - 0.5).abs() <= 0.24;
            let in_inner_diamond = (nx - 0.5).abs() * 1.15 + (ny - 0.5).abs() <= 0.13;
            let in_spine = (nx - 0.5).abs() <= 0.025 && dy <= 0.32;

            let (r, g, b, a) = if is_border || (in_diamond && !in_inner_diamond) || in_spine {
                (201, 164, 92, 255) // Gold
            } else if in_inner_diamond {
                (184, 59, 59, 255) // Crimson
            } else {
                (24, 21, 27, 255) // Charcoal
            };
            rgba[idx] = r;
            rgba[idx + 1] = g;
            rgba[idx + 2] = b;
            rgba[idx + 3] = a;
        }
    }
    rgba
}

fn write_ico(path: &PathBuf, sizes: &[u32]) -> std::io::Result<()> {
    let mut images = Vec::with_capacity(sizes.len());
    for &sz in sizes {
        let rgba = render_icon_rgba(sz);
        // BMP DIB inside ICO is bottom-up BGRA + 1bpp AND mask
        let bmp_hdr_size = 40u32;
        let pixel_bytes = (sz * sz * 4) as usize;
        let mask_stride = sz.div_ceil(32) * 4;
        let mask_bytes = (mask_stride * sz) as usize;
        let mut dib = Vec::with_capacity(bmp_hdr_size as usize + pixel_bytes + mask_bytes);

        dib.extend_from_slice(&bmp_hdr_size.to_le_bytes());
        dib.extend_from_slice(&(sz as i32).to_le_bytes());
        dib.extend_from_slice(&((sz * 2) as i32).to_le_bytes());
        dib.extend_from_slice(&1u16.to_le_bytes()); // planes
        dib.extend_from_slice(&32u16.to_le_bytes()); // bpp
        dib.extend_from_slice(&0u32.to_le_bytes()); // BI_RGB
        dib.extend_from_slice(&(pixel_bytes as u32).to_le_bytes());
        dib.extend_from_slice(&[0u8; 16]);

        for y in (0..sz).rev() {
            for x in 0..sz {
                let i = ((y * sz + x) * 4) as usize;
                dib.push(rgba[i + 2]);
                dib.push(rgba[i + 1]);
                dib.push(rgba[i]);
                dib.push(rgba[i + 3]);
            }
        }
        dib.resize(dib.len() + mask_bytes, 0);
        images.push((sz, dib));
    }

    let mut f = File::create(path)?;
    // ICONDIR header
    f.write_all(&0u16.to_le_bytes())?;
    f.write_all(&1u16.to_le_bytes())?;
    f.write_all(&(images.len() as u16).to_le_bytes())?;

    let mut offset = 6u32 + (images.len() as u32) * 16;
    for (sz, dib) in &images {
        let dim = if *sz >= 256 { 0u8 } else { *sz as u8 };
        f.write_all(&[dim, dim, 0, 0])?;
        f.write_all(&1u16.to_le_bytes())?;
        f.write_all(&32u16.to_le_bytes())?;
        f.write_all(&(dib.len() as u32).to_le_bytes())?;
        f.write_all(&offset.to_le_bytes())?;
        offset += dib.len() as u32;
    }
    for (_, dib) in &images {
        f.write_all(dib)?;
    }
    Ok(())
}

fn main() {
    println!("cargo:rerun-if-changed=build.rs");
    let out_dir = PathBuf::from(env::var("OUT_DIR").expect("OUT_DIR"));
    let rgba64 = render_icon_rgba(64);
    fs::write(out_dir.join("icon_64.rgba"), &rgba64).expect("write icon_64.rgba");

    let ico_path = out_dir.join("ruina_companion.ico");
    write_ico(&ico_path, &[32, 64]).expect("write ruina_companion.ico");

    #[cfg(target_os = "windows")]
    {
        let mut res = winres::WindowsResource::new();
        res.set_icon(ico_path.to_str().expect("ico utf8"));
        res.set("ProductName", "Ruina Companion");
        res.set("FileDescription", "Library of Ruina Companion & Deck Optimizer");
        res.set("FileVersion", env!("CARGO_PKG_VERSION"));
        res.set("ProductVersion", env!("CARGO_PKG_VERSION"));
        if let Err(e) = res.compile() {
            println!("cargo:warning=winres compile skipped: {e}");
        }
    }
}
