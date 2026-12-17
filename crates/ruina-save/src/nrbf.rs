use anyhow::{bail, Context, Result};
use std::collections::{HashMap, VecDeque};

#[derive(Debug, Clone, PartialEq)]
pub enum NrbfValue {
    Null,
    Bool(bool),
    Byte(u8),
    SByte(i8),
    Int16(i16),
    UInt16(u16),
    Int32(i32),
    UInt32(u32),
    Int64(i64),
    UInt64(u64),
    Single(f32),
    Double(f64),
    Str(String),
    /// Represents `Sd.Di` (`Sd.Kv[] li`) preserving exact key insertion order.
    Dict(Vec<(String, NrbfValue)>),
    /// Represents `Object[]` (`ArraySingleObject`).
    Array(Vec<NrbfValue>),
    /// Fallback for any other custom .NET class if encountered.
    OtherClass {
        class_name: String,
        lib_name: Option<String>,
        members: Vec<(String, u8, TypeInfo, NrbfValue)>,
    },
}

impl NrbfValue {
    pub fn as_dict(&self) -> Option<&[(String, NrbfValue)]> {
        match self {
            Self::Dict(v) => Some(v),
            _ => None,
        }
    }

    pub fn as_dict_mut(&mut self) -> Option<&mut Vec<(String, NrbfValue)>> {
        match self {
            Self::Dict(v) => Some(v),
            _ => None,
        }
    }

    pub fn get(&self, key: &str) -> Option<&NrbfValue> {
        self.as_dict()?
            .iter()
            .find(|(k, _)| k == key)
            .map(|(_, v)| v)
    }

    pub fn get_mut(&mut self, key: &str) -> Option<&mut NrbfValue> {
        self.as_dict_mut()?
            .iter_mut()
            .find(|(k, _)| k == key)
            .map(|(_, v)| v)
    }

    pub fn set_key(&mut self, key: impl Into<String>, val: NrbfValue) {
        let key = key.into();
        if let Some(entries) = self.as_dict_mut() {
            if let Some((_, existing)) = entries.iter_mut().find(|(k, _)| k == &key) {
                *existing = val;
            } else {
                entries.push((key, val));
            }
        }
    }

    pub fn as_i32(&self) -> Option<i32> {
        match self {
            Self::Int32(v) => Some(*v),
            Self::Int64(v) => i32::try_from(*v).ok(),
            Self::UInt32(v) => i32::try_from(*v).ok(),
            Self::Byte(v) => Some(*v as i32),
            _ => None,
        }
    }

    pub fn as_str(&self) -> Option<&str> {
        match self {
            Self::Str(s) => Some(s.as_str()),
            _ => None,
        }
    }

    pub fn as_array(&self) -> Option<&[NrbfValue]> {
        match self {
            Self::Array(a) => Some(a),
            _ => None,
        }
    }

    pub fn as_array_mut(&mut self) -> Option<&mut Vec<NrbfValue>> {
        match self {
            Self::Array(a) => Some(a),
            _ => None,
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub enum TypeInfo {
    None,
    Primitive(u8),
    SystemClass(String),
    Class(String, i32),
}

#[derive(Debug, Clone)]
enum RawVal {
    Null,
    Prim(PrimVal),
    Ref(i32),
    Obj(i32),
}

#[derive(Debug, Clone)]
enum PrimVal {
    Bool(bool),
    Byte(u8),
    SByte(i8),
    Int16(i16),
    UInt16(u16),
    Int32(i32),
    UInt32(u32),
    Int64(i64),
    UInt64(u64),
    Single(f32),
    Double(f64),
    Str(String),
}

#[derive(Debug, Clone)]
enum RawObj {
    Str(String),
    Class {
        name: String,
        lib_name: Option<String>,
        members: Vec<(String, u8, TypeInfo, RawVal)>,
    },
    Array(Vec<RawVal>),
}

#[derive(Debug, Clone)]
struct ClassDef {
    name: String,
    lib_name: Option<String>,
    members: Vec<(String, u8, TypeInfo)>,
}

struct Reader<'a> {
    data: &'a [u8],
    pos: usize,
    libs: HashMap<i32, String>,
    classes: HashMap<i32, ClassDef>,
    objs: HashMap<i32, RawObj>,
}

impl<'a> Reader<'a> {
    fn new(data: &'a [u8]) -> Self {
        Self {
            data,
            pos: 0,
            libs: HashMap::new(),
            classes: HashMap::new(),
            objs: HashMap::new(),
        }
    }

    fn u8(&mut self) -> Result<u8> {
        let b = *self.data.get(self.pos).context("NRBF unexpected EOF")?;
        self.pos += 1;
        Ok(b)
    }

    fn bytes(&mut self, n: usize) -> Result<&'a [u8]> {
        let end = self.pos + n;
        let s = self.data.get(self.pos..end).context("NRBF EOF in slice")?;
        self.pos = end;
        Ok(s)
    }

    fn i32(&mut self) -> Result<i32> {
        let b = self.bytes(4)?;
        Ok(i32::from_le_bytes([b[0], b[1], b[2], b[3]]))
    }

    fn u32(&mut self) -> Result<u32> {
        let b = self.bytes(4)?;
        Ok(u32::from_le_bytes([b[0], b[1], b[2], b[3]]))
    }

    fn i64(&mut self) -> Result<i64> {
        let b = self.bytes(8)?;
        Ok(i64::from_le_bytes(b.try_into()?))
    }

    fn u64(&mut self) -> Result<u64> {
        let b = self.bytes(8)?;
        Ok(u64::from_le_bytes(b.try_into()?))
    }

    fn str(&mut self) -> Result<String> {
        let mut len = 0usize;
        let mut shift = 0u32;
        loop {
            let b = self.u8()?;
            len |= ((b & 0x7F) as usize) << shift;
            if (b & 0x80) == 0 {
                break;
            }
            shift += 7;
            if shift > 28 {
                bail!("Invalid 7-bit string length");
            }
        }
        let s = self.bytes(len)?;
        Ok(String::from_utf8_lossy(s).into_owned())
    }

    fn prim(&mut self, pt: u8) -> Result<PrimVal> {
        Ok(match pt {
            1 => PrimVal::Bool(self.u8()? != 0),
            2 => PrimVal::Byte(self.u8()?),
            6 => {
                let b = self.bytes(8)?;
                PrimVal::Double(f64::from_le_bytes(b.try_into()?))
            }
            7 => {
                let b = self.bytes(2)?;
                PrimVal::Int16(i16::from_le_bytes([b[0], b[1]]))
            }
            8 => PrimVal::Int32(self.i32()?),
            9 => PrimVal::Int64(self.i64()?),
            10 => PrimVal::SByte(self.u8()? as i8),
            11 => {
                let b = self.bytes(4)?;
                PrimVal::Single(f32::from_le_bytes([b[0], b[1], b[2], b[3]]))
            }
            13 => PrimVal::Int64(self.i64()?),
            14 => {
                let b = self.bytes(2)?;
                PrimVal::UInt16(u16::from_le_bytes([b[0], b[1]]))
            }
            15 => PrimVal::UInt32(self.u32()?),
            16 => PrimVal::UInt64(self.u64()?),
            18 => PrimVal::Str(self.str()?),
            other => bail!("Unsupported NRBF primitive type {other}"),
        })
    }

    fn type_info(&mut self, bt: u8) -> Result<TypeInfo> {
        Ok(match bt {
            0 | 7 => TypeInfo::Primitive(self.u8()?),
            1 | 2 | 5 | 6 => TypeInfo::None,
            3 => TypeInfo::SystemClass(self.str()?),
            4 => {
                let s = self.str()?;
                let lid = self.i32()?;
                TypeInfo::Class(s, lid)
            }
            other => bail!("Unsupported NRBF binary type {other}"),
        })
    }

    fn read_member_val(&mut self, bt: u8, ti: &TypeInfo) -> Result<RawVal> {
        if bt == 0 {
            let pt = match ti {
                TypeInfo::Primitive(p) => *p,
                _ => bail!("Missing primitive type info"),
            };
            Ok(RawVal::Prim(self.prim(pt)?))
        } else {
            self.read_record_val(false)
        }
    }

    fn read_record_val(&mut self, allow_object_record: bool) -> Result<RawVal> {
        loop {
            let rt = self.u8()?;
            if !allow_object_record && matches!(rt, 0 | 1 | 4 | 5 | 7 | 12 | 15 | 16 | 17) {
                bail!(
                    "Inline nested NRBF object record {rt} is invalid in MS-NRBF; expected MemberReference (9)"
                );
            }
            match rt {
                0 => {
                    let _root_id = self.i32()?;
                    let _hdr_id = self.i32()?;
                    let _maj = self.i32()?;
                    let _min = self.i32()?;
                }
                12 => {
                    let lid = self.i32()?;
                    let lname = self.str()?;
                    self.libs.insert(lid, lname);
                }
                4 | 5 => {
                    let oid = self.i32()?;
                    let cname = self.str()?;
                    let mcount = self.i32()? as usize;
                    let mut mnames = Vec::with_capacity(mcount);
                    for _ in 0..mcount {
                        mnames.push(self.str()?);
                    }
                    let mut btypes = Vec::with_capacity(mcount);
                    for _ in 0..mcount {
                        btypes.push(self.u8()?);
                    }
                    let mut tinfos = Vec::with_capacity(mcount);
                    for &bt in &btypes {
                        tinfos.push(self.type_info(bt)?);
                    }
                    let lib_name = if rt == 5 {
                        let lid = self.i32()?;
                        self.libs.get(&lid).cloned()
                    } else {
                        None
                    };
                    let def_members: Vec<_> = mnames
                        .into_iter()
                        .zip(btypes)
                        .zip(tinfos)
                        .map(|((n, b), t)| (n, b, t))
                        .collect();
                    self.classes.insert(
                        oid,
                        ClassDef {
                            name: cname.clone(),
                            lib_name: lib_name.clone(),
                            members: def_members.clone(),
                        },
                    );
                    let mut vals = Vec::with_capacity(mcount);
                    for (n, bt, ti) in def_members {
                        let v = self.read_member_val(bt, &ti)?;
                        vals.push((n, bt, ti, v));
                    }
                    self.objs.insert(
                        oid,
                        RawObj::Class {
                            name: cname,
                            lib_name,
                            members: vals,
                        },
                    );
                    return Ok(RawVal::Obj(oid));
                }
                1 => {
                    let oid = self.i32()?;
                    let mid = self.i32()?;
                    let cdef = self.classes.get(&mid).context("Missing ClassWithId")?.clone();
                    let mut vals = Vec::with_capacity(cdef.members.len());
                    for (n, bt, ti) in cdef.members {
                        let v = self.read_member_val(bt, &ti)?;
                        vals.push((n, bt, ti, v));
                    }
                    self.objs.insert(
                        oid,
                        RawObj::Class {
                            name: cdef.name,
                            lib_name: cdef.lib_name,
                            members: vals,
                        },
                    );
                    return Ok(RawVal::Obj(oid));
                }
                6 => {
                    let oid = self.i32()?;
                    let s = self.str()?;
                    self.objs.insert(oid, RawObj::Str(s));
                    return Ok(RawVal::Obj(oid));
                }
                8 => {
                    let pt = self.u8()?;
                    let p = self.prim(pt)?;
                    return Ok(RawVal::Prim(p));
                }
                9 => {
                    let rid = self.i32()?;
                    return Ok(RawVal::Ref(rid));
                }
                10 => return Ok(RawVal::Null),
                15 => {
                    let oid = self.i32()?;
                    let len = self.i32()? as usize;
                    let pt = self.u8()?;
                    let mut arr = Vec::with_capacity(len);
                    for _ in 0..len {
                        arr.push(RawVal::Prim(self.prim(pt)?));
                    }
                    self.objs.insert(oid, RawObj::Array(arr));
                    return Ok(RawVal::Obj(oid));
                }
                16 | 17 => {
                    let oid = self.i32()?;
                    let len = self.i32()? as usize;
                    let arr = self.read_array_items(len, None)?;
                    self.objs.insert(oid, RawObj::Array(arr));
                    return Ok(RawVal::Obj(oid));
                }
                7 => {
                    let oid = self.i32()?;
                    let bat = self.u8()?;
                    let rank = self.i32()? as usize;
                    let mut total = 1usize;
                    for _ in 0..rank {
                        total *= self.i32()? as usize;
                    }
                    if matches!(bat, 3..=5) {
                        for _ in 0..rank {
                            let _ = self.i32()?;
                        }
                    }
                    let bt = self.u8()?;
                    let ti = self.type_info(bt)?;
                    let prim_t = if bt == 0 {
                        match ti {
                            TypeInfo::Primitive(p) => Some(p),
                            _ => None,
                        }
                    } else {
                        None
                    };
                    let arr = self.read_array_items(total, prim_t)?;
                    self.objs.insert(oid, RawObj::Array(arr));
                    return Ok(RawVal::Obj(oid));
                }
                11 => bail!("Unexpected MessageEnd"),
                other => bail!("Unsupported NRBF record type {other} at {}", self.pos - 1),
            }
        }
    }

    fn read_array_items(&mut self, len: usize, prim_t: Option<u8>) -> Result<Vec<RawVal>> {
        let mut arr = Vec::with_capacity(len);
        if let Some(pt) = prim_t {
            for _ in 0..len {
                arr.push(RawVal::Prim(self.prim(pt)?));
            }
            return Ok(arr);
        }
        while arr.len() < len {
            let peek = *self.data.get(self.pos).context("NRBF array EOF")?;
            if peek == 13 {
                self.pos += 1;
                let count = self.u8()? as usize;
                for _ in 0..count {
                    arr.push(RawVal::Null);
                }
            } else if peek == 14 {
                self.pos += 1;
                let count = self.i32()? as usize;
                for _ in 0..count {
                    arr.push(RawVal::Null);
                }
            } else {
                arr.push(self.read_record_val(false)?);
            }
        }
        Ok(arr)
    }

    fn resolve(&self, val: &RawVal) -> Result<NrbfValue> {
        match val {
            RawVal::Null => Ok(NrbfValue::Null),
            RawVal::Prim(p) => Ok(match p {
                PrimVal::Bool(v) => NrbfValue::Bool(*v),
                PrimVal::Byte(v) => NrbfValue::Byte(*v),
                PrimVal::SByte(v) => NrbfValue::SByte(*v),
                PrimVal::Int16(v) => NrbfValue::Int16(*v),
                PrimVal::UInt16(v) => NrbfValue::UInt16(*v),
                PrimVal::Int32(v) => NrbfValue::Int32(*v),
                PrimVal::UInt32(v) => NrbfValue::UInt32(*v),
                PrimVal::Int64(v) => NrbfValue::Int64(*v),
                PrimVal::UInt64(v) => NrbfValue::UInt64(*v),
                PrimVal::Single(v) => NrbfValue::Single(*v),
                PrimVal::Double(v) => NrbfValue::Double(*v),
                PrimVal::Str(s) => NrbfValue::Str(s.clone()),
            }),
            RawVal::Ref(id) | RawVal::Obj(id) => {
                let obj = self
                    .objs
                    .get(id)
                    .with_context(|| format!("Dangling NRBF ref {id}"))?;
                self.resolve_obj(obj)
            }
        }
    }

    fn resolve_obj(&self, obj: &RawObj) -> Result<NrbfValue> {
        match obj {
            RawObj::Str(s) => Ok(NrbfValue::Str(s.clone())),
            RawObj::Array(items) => {
                let mut out = Vec::with_capacity(items.len());
                for it in items {
                    out.push(self.resolve(it)?);
                }
                Ok(NrbfValue::Array(out))
            }
            RawObj::Class {
                name,
                lib_name,
                members,
            } => {
                if name == "Sd.Di"
                    && let Some((_, _, _, li_val)) = members.first()
                {
                    let oid = match li_val {
                        RawVal::Ref(id) | RawVal::Obj(id) => Some(*id),
                        RawVal::Null => return Ok(NrbfValue::Dict(Vec::new())),
                        _ => None,
                    };
                    if let Some(id) = oid
                        && let Some(RawObj::Array(kvs)) = self.objs.get(&id)
                    {
                        let mut dict = Vec::with_capacity(kvs.len());
                        for kv_ref in kvs {
                            let kv_id = match kv_ref {
                                RawVal::Ref(kid) | RawVal::Obj(kid) => *kid,
                                _ => continue,
                            };
                            if let Some(RawObj::Class {
                                members: kv_m, ..
                            }) = self.objs.get(&kv_id)
                            {
                                if kv_m.len() < 2 {
                                    bail!("Malformed Sd.Kv record with {} members", kv_m.len());
                                }
                                let k = match self.resolve(&kv_m[0].3)? {
                                    NrbfValue::Str(s) => s,
                                    _ => String::new(),
                                };
                                let b = self.resolve(&kv_m[1].3)?;
                                dict.push((k, b));
                            }
                        }
                        return Ok(NrbfValue::Dict(dict));
                    }
                }
                let mut resolved_members = Vec::with_capacity(members.len());
                for (mn, bt, ti, mv) in members {
                    resolved_members.push((mn.clone(), *bt, ti.clone(), self.resolve(mv)?));
                }
                Ok(NrbfValue::OtherClass {
                    class_name: name.clone(),
                    lib_name: lib_name.clone(),
                    members: resolved_members,
                })
            }
        }
    }
}

pub fn parse_nrbf(data: &[u8]) -> Result<NrbfValue> {
    let mut reader = Reader::new(data);
    let root = reader.read_record_val(true)?;
    // Consume trailing deferred records until MessageEnd (11)
    let mut saw_end = false;
    while reader.pos < data.len() {
        let peek = data[reader.pos];
        if peek == 11 {
            reader.pos += 1;
            saw_end = true;
            break;
        }
        let _ = reader.read_record_val(true)?;
    }
    if !saw_end {
        bail!("Missing NRBF MessageEnd (11) record");
    }
    reader.resolve(&root)
}

pub fn serialize_nrbf(root: &NrbfValue) -> Result<Vec<u8>> {
    let mut w = Writer::new();
    w.write_all(root)?;
    Ok(w.buf)
}

const ASSM_NAME: &str = "Assembly-CSharp, Version=0.0.0.0, Culture=neutral, PublicKeyToken=null";

enum PendingObj<'a> {
    Dict(&'a [(String, NrbfValue)]),
    KvArray(&'a [(String, NrbfValue)]),
    Kv(&'a str, &'a NrbfValue),
    Array(&'a [NrbfValue]),
}

struct Writer<'a> {
    buf: Vec<u8>,
    next_id: i32,
    sd_di_class_id: Option<i32>,
    sd_kv_class_id: Option<i32>,
    str_ids: HashMap<String, i32>,
    queue: VecDeque<(i32, PendingObj<'a>)>,
}

impl<'a> Writer<'a> {
    fn new() -> Self {
        Self {
            buf: Vec::with_capacity(600_000),
            next_id: 1,
            sd_di_class_id: None,
            sd_kv_class_id: None,
            str_ids: HashMap::new(),
            queue: VecDeque::new(),
        }
    }

    fn alloc_id(&mut self) -> i32 {
        let id = self.next_id;
        self.next_id += 1;
        id
    }

    fn push_u8(&mut self, v: u8) {
        self.buf.push(v);
    }

    fn push_i32(&mut self, v: i32) {
        self.buf.extend_from_slice(&v.to_le_bytes());
    }

    fn push_str(&mut self, s: &str) {
        let mut n = s.len();
        loop {
            let mut b = (n & 0x7F) as u8;
            n >>= 7;
            if n > 0 {
                b |= 0x80;
            }
            self.push_u8(b);
            if n == 0 {
                break;
            }
        }
        self.buf.extend_from_slice(s.as_bytes());
    }

    fn write_all(&mut self, root: &'a NrbfValue) -> Result<()> {
        // SerializationHeaderRecord (rootId = 1)
        self.push_u8(0);
        self.push_i32(1);
        self.push_i32(-1);
        self.push_i32(1);
        self.push_i32(0);

        // BinaryLibrary (id = 2)
        let lib_id = 2;
        self.push_u8(12);
        self.push_i32(lib_id);
        self.push_str(ASSM_NAME);

        // Root gets id=1, lib=2, deferred objects start at id=3 (matching BinaryFormatter)
        self.next_id = 3;
        match root {
            NrbfValue::Dict(entries) => self.queue.push_back((1, PendingObj::Dict(entries))),
            NrbfValue::Array(items) => self.queue.push_back((1, PendingObj::Array(items))),
            _ => bail!("NRBF root must be Dict or Array"),
        }

        while let Some((oid, obj)) = self.queue.pop_front() {
            match obj {
                PendingObj::Dict(entries) => {
                    if let Some(cid) = self.sd_di_class_id {
                        self.push_u8(1); // ClassWithId
                        self.push_i32(oid);
                        self.push_i32(cid);
                    } else {
                        self.sd_di_class_id = Some(oid);
                        self.push_u8(5); // ClassWithMembersAndTypes
                        self.push_i32(oid);
                        self.push_str("Sd.Di");
                        self.push_i32(1);
                        self.push_str("li");
                        self.push_u8(4); // BinaryType.Class
                        self.push_str("Sd.Kv[]");
                        self.push_i32(lib_id);
                        self.push_i32(lib_id);
                    }
                    let arr_id = self.alloc_id();
                    self.push_u8(9); // MemberReference
                    self.push_i32(arr_id);
                    self.queue.push_back((arr_id, PendingObj::KvArray(entries)));
                }
                PendingObj::KvArray(entries) => {
                    self.push_u8(7); // BinaryArray
                    self.push_i32(oid);
                    self.push_u8(0); // BinaryArrayType.Single
                    self.push_i32(1); // rank
                    self.push_i32(entries.len() as i32);
                    self.push_u8(4); // BinaryType.Class
                    self.push_str("Sd.Kv");
                    self.push_i32(lib_id);

                    for (k, val) in entries {
                        let kv_id = self.alloc_id();
                        self.push_u8(9); // MemberReference
                        self.push_i32(kv_id);
                        self.queue.push_back((kv_id, PendingObj::Kv(k, val)));
                    }
                }
                PendingObj::Kv(k, val) => {
                    if let Some(kvcid) = self.sd_kv_class_id {
                        self.push_u8(1); // ClassWithId
                        self.push_i32(oid);
                        self.push_i32(kvcid);
                    } else {
                        self.sd_kv_class_id = Some(oid);
                        self.push_u8(5); // ClassWithMembersAndTypes
                        self.push_i32(oid);
                        self.push_str("Sd.Kv");
                        self.push_i32(2);
                        self.push_str("k");
                        self.push_str("b");
                        self.push_u8(1); // String
                        self.push_u8(2); // Object
                        self.push_i32(lib_id);
                    }
                    self.write_string_record(k);
                    self.write_inline_or_queue(val)?;
                }
                PendingObj::Array(items) => {
                    self.push_u8(16); // ArraySingleObject
                    self.push_i32(oid);
                    self.push_i32(items.len() as i32);
                    for it in items {
                        self.write_inline_or_queue(it)?;
                    }
                }
            }
        }

        // MessageEnd
        self.push_u8(11);
        Ok(())
    }

    fn write_string_record(&mut self, s: &str) {
        if let Some(&id) = self.str_ids.get(s) {
            self.push_u8(9); // MemberReference
            self.push_i32(id);
            return;
        }
        let id = self.alloc_id();
        self.str_ids.insert(s.to_string(), id);
        self.push_u8(6); // BinaryObjectString
        self.push_i32(id);
        self.push_str(s);
    }

    fn write_inline_or_queue(&mut self, v: &'a NrbfValue) -> Result<()> {
        match v {
            NrbfValue::Null => {
                self.push_u8(10);
            }
            NrbfValue::Bool(b) => {
                self.push_u8(8);
                self.push_u8(1);
                self.push_u8(u8::from(*b));
            }
            NrbfValue::Byte(b) => {
                self.push_u8(8);
                self.push_u8(2);
                self.push_u8(*b);
            }
            NrbfValue::SByte(b) => {
                self.push_u8(8);
                self.push_u8(10);
                self.push_u8(*b as u8);
            }
            NrbfValue::Int16(n) => {
                self.push_u8(8);
                self.push_u8(7);
                self.buf.extend_from_slice(&n.to_le_bytes());
            }
            NrbfValue::UInt16(n) => {
                self.push_u8(8);
                self.push_u8(14);
                self.buf.extend_from_slice(&n.to_le_bytes());
            }
            NrbfValue::Int32(n) => {
                self.push_u8(8);
                self.push_u8(8);
                self.push_i32(*n);
            }
            NrbfValue::UInt32(n) => {
                self.push_u8(8);
                self.push_u8(15);
                self.buf.extend_from_slice(&n.to_le_bytes());
            }
            NrbfValue::Int64(n) => {
                self.push_u8(8);
                self.push_u8(9);
                self.buf.extend_from_slice(&n.to_le_bytes());
            }
            NrbfValue::UInt64(n) => {
                self.push_u8(8);
                self.push_u8(16);
                self.buf.extend_from_slice(&n.to_le_bytes());
            }
            NrbfValue::Single(n) => {
                self.push_u8(8);
                self.push_u8(11);
                self.buf.extend_from_slice(&n.to_le_bytes());
            }
            NrbfValue::Double(n) => {
                self.push_u8(8);
                self.push_u8(6);
                self.buf.extend_from_slice(&n.to_le_bytes());
            }
            NrbfValue::Str(s) => {
                self.write_string_record(s);
            }
            NrbfValue::Array(items) => {
                let id = self.alloc_id();
                self.push_u8(9); // MemberReference
                self.push_i32(id);
                self.queue.push_back((id, PendingObj::Array(items)));
            }
            NrbfValue::Dict(entries) => {
                let id = self.alloc_id();
                self.push_u8(9); // MemberReference
                self.push_i32(id);
                self.queue.push_back((id, PendingObj::Dict(entries)));
            }
            NrbfValue::OtherClass { .. } => {
                bail!("Cannot re-serialize unknown custom .NET class")
            }
        }
        Ok(())
    }
}
