use anyhow::{bail, Context, Result};
use ruina_core::CilMechanics;
use std::collections::HashMap;
use std::fs;
use std::path::Path;

#[derive(Debug, Default)]
pub struct CilDatabase {
    pub card_self_abilities: HashMap<String, CilMechanics>,
    pub dice_abilities: HashMap<String, CilMechanics>,
    pub passives: HashMap<String, CilMechanics>,
    pub emotion_abilities: HashMap<String, CilMechanics>,
}

struct Section {
    virtual_address: u32,
    virtual_size: u32,
    raw_size: u32,
    raw_offset: u32,
}

fn rva_to_off(sections: &[Section], rva: u32) -> Option<usize> {
    for s in sections {
        let span = s.virtual_size.max(s.raw_size);
        if rva >= s.virtual_address && rva < s.virtual_address + span {
            let off = s.raw_offset + (rva - s.virtual_address);
            return Some(off as usize);
        }
    }
    None
}

#[inline]
fn u16_le(b: &[u8], o: usize) -> u16 {
    u16::from_le_bytes([b[o], b[o + 1]])
}
#[inline]
fn u32_le(b: &[u8], o: usize) -> u32 {
    u32::from_le_bytes([b[o], b[o + 1], b[o + 2], b[o + 3]])
}
#[inline]
fn i32_le(b: &[u8], o: usize) -> i32 {
    i32::from_le_bytes([b[o], b[o + 1], b[o + 2], b[o + 3]])
}
#[inline]
fn u64_le(b: &[u8], o: usize) -> u64 {
    u64::from_le_bytes([
        b[o],
        b[o + 1],
        b[o + 2],
        b[o + 3],
        b[o + 4],
        b[o + 5],
        b[o + 6],
        b[o + 7],
    ])
}

fn read_cstr(buf: &[u8], off: usize) -> &str {
    if off >= buf.len() {
        return "";
    }
    let slice = &buf[off..];
    let end = slice.iter().position(|&c| c == 0).unwrap_or(slice.len());
    std::str::from_utf8(&slice[..end]).unwrap_or("")
}

fn read_us_string(us: &[u8], off: usize) -> String {
    if off >= us.len() {
        return String::new();
    }
    let mut p = off;
    let first = us[p];
    let byte_len = if (first & 0x80) == 0 {
        p += 1;
        first as usize
    } else if (first & 0xC0) == 0x80 && p + 1 < us.len() {
        let len = (((first & 0x3F) as usize) << 8) | (us[p + 1] as usize);
        p += 2;
        len
    } else if p + 3 < us.len() {
        let len = (((first & 0x1F) as usize) << 24)
            | ((us[p + 1] as usize) << 16)
            | ((us[p + 2] as usize) << 8)
            | (us[p + 3] as usize);
        p += 4;
        len
    } else {
        return String::new();
    };
    let char_bytes = byte_len.saturating_sub(1).min(us.len().saturating_sub(p));
    let mut u16s = Vec::with_capacity(char_bytes / 2);
    for &[b0, b1] in us[p..p + char_bytes].as_chunks::<2>().0 {
        u16s.push(u16::from_le_bytes([b0, b1]));
    }
    String::from_utf16_lossy(&u16s)
}

fn idx_size(rows: u32) -> usize {
    if rows >= 65536 { 4 } else { 2 }
}

fn coded_size(counts: &[u32; 64], tables: &[usize], tag_bits: u32) -> usize {
    let threshold = 1u32 << (16 - tag_bits);
    if tables.iter().any(|&t| counts[t] >= threshold) {
        4
    } else {
        2
    }
}

fn read_idx(b: &[u8], off: &mut usize, sz: usize) -> u32 {
    let v = if sz == 4 {
        u32_le(b, *off)
    } else {
        u16_le(b, *off) as u32
    };
    *off += sz;
    v
}

pub fn analyze_assembly_csharp(dll_path: &Path) -> Result<CilDatabase> {
    let data = fs::read(dll_path).with_context(|| format!("Reading {}", dll_path.display()))?;
    if data.len() < 0x100 || &data[0..2] != b"MZ" {
        bail!("Invalid PE file");
    }
    let pe_off = u32_le(&data, 0x3C) as usize;
    if pe_off + 24 >= data.len() || &data[pe_off..pe_off + 4] != b"PE\0\0" {
        bail!("Missing PE signature");
    }
    let num_sections = u16_le(&data, pe_off + 6) as usize;
    let opt_sz = u16_le(&data, pe_off + 20) as usize;
    let opt_off = pe_off + 24;
    let magic = u16_le(&data, opt_off);
    let dd_off = match magic {
        0x10B => opt_off + 96,
        0x20B => opt_off + 112,
        _ => bail!("Unknown PE optional header magic 0x{magic:x}"),
    };
    // CLI header is DataDirectory[14]
    let cli_rva = u32_le(&data, dd_off + 14 * 8);
    let sec_off = opt_off + opt_sz;
    let mut sections = Vec::with_capacity(num_sections);
    for i in 0..num_sections {
        let s = sec_off + i * 40;
        sections.push(Section {
            virtual_size: u32_le(&data, s + 8),
            virtual_address: u32_le(&data, s + 12),
            raw_size: u32_le(&data, s + 16),
            raw_offset: u32_le(&data, s + 20),
        });
    }

    let cli_off = rva_to_off(&sections, cli_rva).context("CLI header RVA unmapped")?;
    let meta_rva = u32_le(&data, cli_off + 8);
    let meta_off = rva_to_off(&sections, meta_rva).context("Metadata RVA unmapped")?;
    if u32_le(&data, meta_off) != 0x424A_5342 {
        bail!("Missing BSJB metadata signature");
    }
    let ver_len = u32_le(&data, meta_off + 12) as usize;
    let stream_hdr_base = meta_off + 16 + ver_len + 2;
    let num_streams = u16_le(&data, stream_hdr_base) as usize;

    let mut p = stream_hdr_base + 2;
    let mut tilde = None;
    let mut strings = None;
    let mut us = None;
    for _ in 0..num_streams {
        let s_off = u32_le(&data, p) as usize;
        let s_sz = u32_le(&data, p + 4) as usize;
        p += 8;
        let name = read_cstr(&data, p);
        let adv = (name.len() + 1 + 3) & !3;
        p += adv;
        let abs_off = meta_off + s_off;
        let slice = &data[abs_off..(abs_off + s_sz).min(data.len())];
        match name {
            "#~" => tilde = Some(slice),
            "#Strings" => strings = Some(slice),
            "#US" => us = Some(slice),
            _ => {}
        }
    }

    let tilde = tilde.context("Missing #~ metadata stream")?;
    let strings = strings.context("Missing #Strings metadata stream")?;
    let us = us.unwrap_or(&[]);

    let heap_sizes = tilde[6];
    let str_sz = if (heap_sizes & 0x01) != 0 { 4 } else { 2 };
    let guid_sz = if (heap_sizes & 0x02) != 0 { 4 } else { 2 };
    let blob_sz = if (heap_sizes & 0x04) != 0 { 4 } else { 2 };

    let valid = u64_le(tilde, 8);
    let mut counts = [0u32; 64];
    let mut tp = 24;
    for (tid, cnt) in counts.iter_mut().enumerate() {
        if (valid & (1u64 << tid)) != 0 {
            *cnt = u32_le(tilde, tp);
            tp += 4;
        }
    }

    // Coded index sizes (ECMA-335 II.24.2.6)
    let type_def_or_ref = coded_size(&counts, &[0x02, 0x01, 0x1B], 2);
    let has_constant = coded_size(&counts, &[0x04, 0x08, 0x17], 2);
    let has_custom_attr = coded_size(
        &counts,
        &[
            0x06, 0x04, 0x01, 0x02, 0x08, 0x09, 0x0A, 0x00, 0x0E, 0x17, 0x14, 0x11, 0x1A, 0x1B,
            0x20, 0x23, 0x26, 0x27, 0x28,
        ],
        5,
    );
    let has_field_marshal = coded_size(&counts, &[0x04, 0x08], 1);
    let has_decl_sec = coded_size(&counts, &[0x02, 0x06, 0x20], 2);
    let member_ref_parent = coded_size(&counts, &[0x02, 0x01, 0x1A, 0x06, 0x1B], 3);
    let has_semantics = coded_size(&counts, &[0x14, 0x17], 1);
    let method_def_or_ref = coded_size(&counts, &[0x06, 0x0A], 1);
    let member_forwarded = coded_size(&counts, &[0x04, 0x06], 1);
    let implementation = coded_size(&counts, &[0x26, 0x23, 0x27], 2);
    let custom_attr_type = coded_size(&counts, &[0x06, 0x0A], 3);
    let resolution_scope = coded_size(&counts, &[0x00, 0x1A, 0x23, 0x01], 2);
    let type_or_method_def = coded_size(&counts, &[0x02, 0x06], 1);

    let table_row_size = |tid: usize| -> usize {
        match tid {
            0x00 => 2 + str_sz + guid_sz * 3,
            0x01 => resolution_scope + str_sz * 2,
            0x02 => 4 + str_sz * 2 + type_def_or_ref + idx_size(counts[0x04]) + idx_size(counts[0x06]),
            0x04 => 2 + str_sz + blob_sz,
            0x06 => 4 + 2 + 2 + str_sz + blob_sz + idx_size(counts[0x08]),
            0x08 => 2 + 2 + str_sz,
            0x09 => idx_size(counts[0x02]) + type_def_or_ref,
            0x0A => member_ref_parent + str_sz + blob_sz,
            0x0B => 2 + has_constant + blob_sz,
            0x0C => has_custom_attr + custom_attr_type + blob_sz,
            0x0D => has_field_marshal + blob_sz,
            0x0E => 2 + has_decl_sec + blob_sz,
            0x0F => 2 + 4 + idx_size(counts[0x02]),
            0x10 => 4 + idx_size(counts[0x04]),
            0x11 => blob_sz,
            0x12 => idx_size(counts[0x02]) + idx_size(counts[0x14]),
            0x14 => 2 + str_sz + type_def_or_ref,
            0x15 => idx_size(counts[0x02]) + idx_size(counts[0x17]),
            0x17 => 2 + str_sz + blob_sz,
            0x18 => 2 + idx_size(counts[0x06]) + has_semantics,
            0x19 => idx_size(counts[0x02]) + method_def_or_ref + method_def_or_ref,
            0x1A => str_sz,
            0x1B => blob_sz,
            0x1C => 2 + member_forwarded + str_sz + idx_size(counts[0x1A]),
            0x1D => 4 + idx_size(counts[0x04]),
            0x20 => 4 + 8 + 4 + blob_sz + str_sz * 2,
            0x21 => 4,
            0x22 => 4 * 3,
            0x23 => 8 + 4 + blob_sz + str_sz * 2 + blob_sz,
            0x24 => 4 + idx_size(counts[0x23]),
            0x25 => 4 * 3 + idx_size(counts[0x23]),
            0x26 => 4 + str_sz + blob_sz,
            0x27 => 4 + 4 + str_sz * 2 + implementation,
            0x28 => 4 + 4 + str_sz + implementation,
            0x29 => idx_size(counts[0x02]) + idx_size(counts[0x02]),
            0x2A => 2 + 2 + type_or_method_def + str_sz,
            0x2B => method_def_or_ref + blob_sz,
            0x2C => idx_size(counts[0x2A]) + type_def_or_ref,
            _ => 0,
        }
    };

    let mut table_offsets = [0usize; 64];
    for tid in 0..64 {
        table_offsets[tid] = tp;
        tp += (counts[tid] as usize) * table_row_size(tid);
    }

    // Parse TypeDef (0x02)
    struct TypeDefRow {
        name: String,
        method_start: u32,
    }
    let td_count = counts[0x02] as usize;
    let td_rs = table_row_size(0x02);
    let fld_idx_sz = idx_size(counts[0x04]);
    let mth_idx_sz = idx_size(counts[0x06]);
    let mut typedefs = Vec::with_capacity(td_count);
    for i in 0..td_count {
        let mut r = table_offsets[0x02] + i * td_rs + 4;
        let name_off = read_idx(tilde, &mut r, str_sz) as usize;
        let _ns_off = read_idx(tilde, &mut r, str_sz);
        r += type_def_or_ref + fld_idx_sz;
        let method_start = read_idx(tilde, &mut r, mth_idx_sz);
        typedefs.push(TypeDefRow {
            name: read_cstr(strings, name_off).to_string(),
            method_start,
        });
    }

    // Parse MethodDef (0x06): rva + name
    let md_count = counts[0x06] as usize;
    let md_rs = table_row_size(0x06);
    let mut method_names = Vec::with_capacity(md_count + 1);
    let mut method_rvas = Vec::with_capacity(md_count + 1);
    method_names.push(String::new());
    method_rvas.push(0);
    for i in 0..md_count {
        let mut r = table_offsets[0x06] + i * md_rs;
        let rva = u32_le(tilde, r);
        r += 8;
        let name_off = read_idx(tilde, &mut r, str_sz) as usize;
        method_names.push(read_cstr(strings, name_off).to_string());
        method_rvas.push(rva);
    }

    // Parse MemberRef (0x0A): name
    let mr_count = counts[0x0A] as usize;
    let mr_rs = table_row_size(0x0A);
    let mut memberref_names = Vec::with_capacity(mr_count + 1);
    memberref_names.push(String::new());
    for i in 0..mr_count {
        let mut r = table_offsets[0x0A] + i * mr_rs + member_ref_parent;
        let name_off = read_idx(tilde, &mut r, str_sz) as usize;
        memberref_names.push(read_cstr(strings, name_off).to_string());
    }

    // Parse MethodSpec (0x2B): underlying MethodDefOrRef token
    let ms_count = counts[0x2B] as usize;
    let ms_rs = table_row_size(0x2B);
    let mut methodspec_names = Vec::with_capacity(ms_count + 1);
    methodspec_names.push(String::new());
    for i in 0..ms_count {
        let mut r = table_offsets[0x2B] + i * ms_rs;
        let coded = read_idx(tilde, &mut r, method_def_or_ref);
        let tag = coded & 1;
        let row = (coded >> 1) as usize;
        let name = if tag == 0 {
            method_names.get(row).cloned().unwrap_or_default()
        } else {
            memberref_names.get(row).cloned().unwrap_or_default()
        };
        methodspec_names.push(name);
    }

    let resolve_token_name = |tok: u32| -> Option<&str> {
        let table = tok >> 24;
        let row = (tok & 0x00FF_FFFF) as usize;
        match table {
            0x06 => method_names.get(row).map(String::as_str),
            0x0A => memberref_names.get(row).map(String::as_str),
            0x2B => methodspec_names.get(row).map(String::as_str),
            _ => None,
        }
    };

    let mut db = CilDatabase::default();

    for (ti, td) in typedefs.iter().enumerate() {
        let (target_map, key) = if let Some(rest) = td.name.strip_prefix("DiceCardSelfAbility_") {
            (&mut db.card_self_abilities, rest)
        } else if let Some(rest) = td.name.strip_prefix("DiceCardAbility_") {
            (&mut db.dice_abilities, rest)
        } else if let Some(rest) = td.name.strip_prefix("PassiveAbility_") {
            (&mut db.passives, rest)
        } else if let Some(rest) = td.name.strip_prefix("EmotionCardAbility_") {
            (&mut db.emotion_abilities, rest)
        } else {
            continue;
        };

        let m_start = td.method_start as usize;
        let m_end = typedefs
            .get(ti + 1)
            .map(|n| n.method_start as usize)
            .unwrap_or(md_count + 1);

        let mut mech = CilMechanics::default();
        for mid in m_start..m_end {
            let mname = method_names.get(mid).map(String::as_str).unwrap_or("");
            if mname == "OnDiscard" {
                mech.discard_trigger = true;
            }
            let rva = *method_rvas.get(mid).unwrap_or(&0);
            if rva == 0 {
                continue;
            }
            let Some(off) = rva_to_off(&sections, rva) else {
                continue;
            };
            let Some(il) = extract_cil_body(&data, off) else {
                continue;
            };
            scan_cil_method(il, us, &resolve_token_name, &mut mech);
        }
        target_map.insert(key.to_string(), mech);
    }

    Ok(db)
}

fn extract_cil_body(data: &[u8], off: usize) -> Option<&[u8]> {
    if off >= data.len() {
        return None;
    }
    let flags = data[off];
    match flags & 0x03 {
        0x02 => {
            let sz = (flags >> 2) as usize;
            let start = off + 1;
            data.get(start..start + sz)
        }
        0x03 => {
            if off + 12 > data.len() {
                return None;
            }
            let hdr_dwords = ((u16_le(data, off) >> 12) & 0x0F) as usize;
            let sz = u32_le(data, off + 4) as usize;
            let start = off + hdr_dwords * 4;
            data.get(start..start + sz)
        }
        _ => None,
    }
}

fn scan_cil_method<'a>(
    il: &[u8],
    us: &[u8],
    resolve: &impl Fn(u32) -> Option<&'a str>,
    mech: &mut CilMechanics,
) {
    let mut ints = [0i32; 4];
    let mut ipos = 0usize;
    let push_i = |ints: &mut [i32; 4], ipos: &mut usize, v: i32| {
        ints[*ipos & 3] = v;
        *ipos = ipos.wrapping_add(1);
    };
    let prev_i = |ints: &[i32; 4], ipos: usize, back: usize| -> i32 {
        ints[ipos.wrapping_sub(back) & 3]
    };

    let mut pc = 0usize;
    while pc < il.len() {
        let op = il[pc];
        pc += 1;
        match op {
            // ldc.i4.m1 .. ldc.i4.8
            0x15..=0x1E => {
                let v = (op as i32) - 0x16;
                push_i(&mut ints, &mut ipos, v);
            }
            // ldc.i4.s
            0x1F => {
                if pc < il.len() {
                    push_i(&mut ints, &mut ipos, il[pc] as i8 as i32);
                    pc += 1;
                }
            }
            // ldc.i4
            0x20 => {
                if pc + 4 <= il.len() {
                    push_i(&mut ints, &mut ipos, i32_le(il, pc));
                    pc += 4;
                }
            }
            // ldc.r4, br.s/false/true/etc 4-byte or 1-byte operands
            0x22 => pc += 4,
            0x21 | 0x23 => pc += 8, // ldc.i8 / ldc.r8
            // short 1-byte operand opcodes
            0x0E..=0x13 | 0x2B..=0x37 | 0xDE => pc += 1,
            // 4-byte branch/var opcodes
            0x38..=0x44 | 0xDD => pc += 4,
            // switch
            0x45 => {
                if pc + 4 <= il.len() {
                    let n = u32_le(il, pc) as usize;
                    pc += 4 + n.saturating_mul(4);
                }
            }
            // ldstr
            0x72 => {
                if pc + 4 <= il.len() {
                    let tok = u32_le(il, pc);
                    pc += 4;
                    if (tok >> 24) == 0x70 {
                        let s = read_us_string(us, (tok & 0x00FF_FFFF) as usize);
                        if s.ends_with("_Keyword") && !mech.raw_keywords.contains(&s) {
                            mech.raw_keywords.push(s);
                        }
                    }
                }
            }
            // call / callvirt / newobj
            0x28 | 0x6F | 0x73 => {
                if pc + 4 <= il.len() {
                    let tok = u32_le(il, pc);
                    pc += 4;
                    if let Some(mname) = resolve(tok) {
                        classify_call(mname, &ints, ipos, &prev_i, mech);
                    }
                }
            }
            // other 4-byte metadata token opcodes
            0x27 | 0x29 | 0x70 | 0x71 | 0x74 | 0x75 | 0x79 | 0x7B..=0x81 | 0x8C | 0x8D
            | 0xA3 | 0xA4 | 0xA5 | 0xC2 | 0xC6 | 0xD0 => pc += 4,
            // two-byte 0xFE prefix
            0xFE if pc < il.len() => {
                let op2 = il[pc];
                pc += 1;
                match op2 {
                    0x09..=0x0E => pc += 2,
                    0x06 | 0x07 | 0x15 | 0x16 | 0x19 => pc += 4,
                    0x12 => pc += 1,
                    _ => {}
                }
            }
            _ => {}
        }
    }
}

fn classify_call(
    name: &str,
    ints: &[i32; 4],
    ipos: usize,
    prev_i: &impl Fn(&[i32; 4], usize, usize) -> i32,
    mech: &mut CilMechanics,
) {
    match name {
        "RecoverPlayPoint" | "RecoverPlayPointByCard" => {
            let amt = prev_i(ints, ipos, 1).clamp(1, 5);
            mech.light_gain += amt as f32;
        }
        "DrawCards" => {
            let amt = prev_i(ints, ipos, 1).clamp(1, 5);
            mech.draw_cards += amt as f32;
        }
        "ApplyDiceStatBonus" => {
            mech.power_bonus += 1.0;
        }
        "RecoverHP" => {
            let amt = prev_i(ints, ipos, 1).clamp(1, 30);
            mech.hp_heal += amt as f32;
        }
        "RecoverBreakLife" => {
            let amt = prev_i(ints, ipos, 1).clamp(1, 30);
            mech.bp_heal += amt as f32;
        }
        "ActivateBonusAttackDice" | "AddDice" => {
            mech.reuse_dice = true;
        }
        "DestroyDice" | "DestroyCurrentDice" => {
            mech.destroy_dice = true;
        }
        "GetCostAdder" => {
            mech.cost_reduction += 1.0;
        }
        "AddDiceAdder" | "SpeedDiceNumAdder" => {
            mech.extra_speed_die = true;
        }
        "UseStack" => {
            mech.charge_spend += prev_i(ints, ipos, 1).clamp(1, 20) as f32;
        }
        "IsOnlyOneCard" => {
            mech.singleton_check = true;
        }
        "DiscardCard" | "DiscardCardsByRandom" | "DiscardCardInHand" => {
            mech.discard_trigger = true;
        }
        "ExhaustCard" | "Exhaust" => {
            mech.exhaust_on_use = true;
        }
        "AddKeywordBufThisRoundByCard"
        | "AddKeywordBufByCard"
        | "AddKeywordBufThisRoundByEtc"
        | "AddKeywordBufByEtc" => {
            // Usually AddKeywordBuf*(KeywordBuf buf, int stack, ...)
            let s1 = prev_i(ints, ipos, 1);
            let s2 = prev_i(ints, ipos, 2);
            let s3 = prev_i(ints, ipos, 3);
            let (buf, stack) = if (1..=93).contains(&s2) && (1..=20).contains(&s1) {
                (s2, s1)
            } else if (1..=93).contains(&s3) && (1..=20).contains(&s2) {
                (s3, s2)
            } else {
                (s2, 1)
            };
            apply_keyword_buf(buf, stack.clamp(1, 20) as f32, mech);
        }
        _ => {}
    }
}

fn apply_keyword_buf(buf: i32, stack: f32, mech: &mut CilMechanics) {
    match buf {
        2 => mech.burn_inflict += stack,
        3 => mech.paralysis_inflict += stack,
        4 => mech.bleed_inflict += stack,
        5 => mech.fragile_inflict += stack,
        7 => mech.feeble_inflict += stack,
        8 => mech.disarm_inflict += stack,
        9 => mech.bind_inflict += stack,
        11 => mech.protection_gain += stack,
        13 => mech.strength_gain += stack,
        14 => mech.endurance_gain += stack,
        15 => mech.haste_gain += stack,
        19 => mech.slash_power += stack,
        20 => mech.pierce_power += stack,
        21 => mech.blunt_power += stack,
        22 => mech.defense_power += stack,
        23 => mech.charge_gain += stack,
        24 => mech.smoke_gain += stack,
        25 => mech.nullify_power = true,
        44 => mech.power_bonus += stack,
        _ => {}
    }
}
