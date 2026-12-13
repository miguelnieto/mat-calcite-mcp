//! The HPROF binary format: top-level records and heap dump sub-records.

use crate::fail::{bad, Res};

pub const T_OBJECT: u8 = 2;

/// Bytes of a value of an HPROF basic type, references at the dump's identifier size.
pub fn type_size(t: u8, id_size: usize) -> Res<usize> {
    Ok(match t {
        T_OBJECT => id_size,
        4 | 8 => 1,  // boolean, byte
        5 | 9 => 2,  // char, short
        6 | 10 => 4, // float, int
        7 | 11 => 8, // double, long
        _ => return Err(bad(format!("unknown HPROF basic type {t}"))),
    })
}

/// MAT's `IPrimitiveArray.ELEMENT_SIZE`: the size of a field of a basic type, or of a primitive array element.
pub fn element_size(t: u8) -> Res<u32> {
    Ok(match t {
        4 | 8 => 1,
        5 | 9 => 2,
        6 | 10 => 4,
        7 | 11 => 8,
        _ => return Err(bad(format!("unknown HPROF basic type {t}"))),
    })
}

/// A big-endian reader over a slice.
pub struct Cur<'a> {
    pub data: &'a [u8],
    pub pos: usize,
    pub id_size: usize,
}

impl<'a> Cur<'a> {
    pub fn new(data: &'a [u8], id_size: usize) -> Self {
        Cur { data, pos: 0, id_size }
    }
    #[inline]
    pub fn done(&self) -> bool {
        self.pos >= self.data.len()
    }
    #[inline]
    pub fn take(&mut self, n: usize) -> Res<&'a [u8]> {
        let end = self.pos.checked_add(n).filter(|&e| e <= self.data.len());
        match end {
            Some(end) => {
                let s = &self.data[self.pos..end];
                self.pos = end;
                Ok(s)
            }
            None => Err(bad("a record runs past the end of the data that holds it (truncated dump?)")),
        }
    }
    #[inline]
    pub fn u1(&mut self) -> Res<u8> {
        Ok(self.take(1)?[0])
    }
    #[inline]
    pub fn u2(&mut self) -> Res<u16> {
        Ok(u16::from_be_bytes(self.take(2)?.try_into().unwrap()))
    }
    #[inline]
    pub fn u4(&mut self) -> Res<u32> {
        Ok(u32::from_be_bytes(self.take(4)?.try_into().unwrap()))
    }
    #[inline]
    pub fn u8(&mut self) -> Res<u64> {
        Ok(u64::from_be_bytes(self.take(8)?.try_into().unwrap()))
    }
    #[inline]
    pub fn id(&mut self) -> Res<u64> {
        Ok(read_id(self.take(self.id_size)?))
    }
}

#[inline]
pub fn read_id(b: &[u8]) -> u64 {
    if b.len() == 8 {
        u64::from_be_bytes(b.try_into().unwrap())
    } else {
        u32::from_be_bytes(b.try_into().unwrap()) as u64
    }
}

/// A static field of a class: its name (a string id), basic type and value bits (the id for a reference).
#[derive(Clone)]
pub struct StaticField {
    pub name: u64,
    pub ty: u8,
    pub value: u64,
}

#[derive(Clone)]
pub struct ClassDump {
    pub addr: u64,
    pub super_addr: u64,
    pub loader: u64,
    pub statics: Vec<StaticField>,
    /// Instance fields this class declares: name (a string id) and basic type.
    pub fields: Vec<(u64, u8)>,
}

/// The heap dump sub-records the indexer uses. `at` is the file offset of the record's tag.
pub enum Sub<'a> {
    /// A GC root, with its HPROF tag. `thread` and `line` are set for the tags that carry them.
    Root { tag: u8, addr: u64, thread: u32, line: i32 },
    Class { at: u64, class: ClassDump },
    Instance { at: u64, addr: u64, class: u64, data: &'a [u8] },
    ObjArray { at: u64, addr: u64, class: u64, len: u32, elements: &'a [u8] },
    PrimArray { at: u64, addr: u64, len: u32, elem_type: u8 },
}

pub const ROOT_UNKNOWN: u8 = 0xFF;
pub const ROOT_JNI_GLOBAL: u8 = 0x01;
pub const ROOT_JNI_LOCAL: u8 = 0x02;
pub const ROOT_JAVA_FRAME: u8 = 0x03;
pub const ROOT_NATIVE_STACK: u8 = 0x04;
pub const ROOT_STICKY_CLASS: u8 = 0x05;
pub const ROOT_THREAD_BLOCK: u8 = 0x06;
pub const ROOT_MONITOR_USED: u8 = 0x07;
pub const ROOT_THREAD_OBJECT: u8 = 0x08;

/// Walks the sub-records in `data`, which starts at file offset `base` and at a record. With `classes` false, class
/// records are skipped without being decoded.
pub fn walk<'a>(data: &'a [u8], base: u64, id_size: usize, classes: bool, mut f: impl FnMut(Sub<'a>) -> Res<()>) -> Res<()> {
    let mut c = Cur::new(data, id_size);
    while !c.done() {
        let at = base + c.pos as u64;
        let tag = c.u1()?;
        match tag {
            ROOT_UNKNOWN | ROOT_STICKY_CLASS | ROOT_MONITOR_USED => f(Sub::Root { tag, addr: c.id()?, thread: 0, line: -1 })?,
            ROOT_JNI_GLOBAL => {
                let addr = c.id()?;
                c.id()?;
                f(Sub::Root { tag, addr, thread: 0, line: -1 })?
            }
            ROOT_JNI_LOCAL | ROOT_JAVA_FRAME => {
                let addr = c.id()?;
                let thread = c.u4()?;
                let line = c.u4()? as i32;
                f(Sub::Root { tag, addr, thread, line })?
            }
            ROOT_NATIVE_STACK | ROOT_THREAD_BLOCK => {
                let addr = c.id()?;
                let thread = c.u4()?;
                f(Sub::Root { tag, addr, thread, line: -1 })?
            }
            ROOT_THREAD_OBJECT => {
                let addr = c.id()?;
                let thread = c.u4()?;
                c.u4()?;
                f(Sub::Root { tag, addr, thread, line: -1 })?
            }
            0x20 => {
                if classes {
                    let class = read_class(&mut c)?;
                    f(Sub::Class { at, class })?
                } else {
                    skip_class(&mut c)?
                }
            }
            0x21 => {
                let addr = c.id()?;
                c.u4()?;
                let class = c.id()?;
                let n = c.u4()? as usize;
                let data = c.take(n)?;
                f(Sub::Instance { at, addr, class, data })?
            }
            0x22 => {
                let addr = c.id()?;
                c.u4()?;
                let len = c.u4()?;
                let class = c.id()?;
                let elements = c.take(len as usize * id_size)?;
                f(Sub::ObjArray { at, addr, class, len, elements })?
            }
            0x23 => {
                let addr = c.id()?;
                c.u4()?;
                let len = c.u4()?;
                let elem_type = c.u1()?;
                if !(4..=11).contains(&elem_type) {
                    return Err(bad(format!("illegal primitive array type {elem_type} at offset {at}")));
                }
                c.take(len as usize * element_size(elem_type)? as usize)?;
                f(Sub::PrimArray { at, addr, len, elem_type })?
            }
            other => return Err(bad(format!("unknown heap dump record type 0x{other:02x} at offset {at}"))),
        }
    }
    Ok(())
}

fn read_value(c: &mut Cur, t: u8) -> Res<u64> {
    Ok(match type_size(t, c.id_size)? {
        1 => c.u1()? as u64,
        2 => c.u2()? as u64,
        4 => c.u4()? as u64,
        _ => c.u8()?,
    })
}

fn read_class(c: &mut Cur) -> Res<ClassDump> {
    let addr = c.id()?;
    c.u4()?;
    let super_addr = c.id()?;
    let loader = c.id()?;
    // signers, protection domain and two reserved ids: MAT keeps none of them (without hprofAddClassRefs)
    for _ in 0..4 {
        c.id()?;
    }
    c.u4()?; // the instance size as the VM sees it: MAT computes its own
    for _ in 0..c.u2()? {
        c.u2()?;
        let t = c.u1()?;
        read_value(c, t)?;
    }
    let n = c.u2()?;
    let mut statics = Vec::with_capacity(n as usize);
    for _ in 0..n {
        let name = c.id()?;
        let ty = c.u1()?;
        let value = read_value(c, ty)?;
        statics.push(StaticField { name, ty, value });
    }
    let n = c.u2()?;
    let mut fields = Vec::with_capacity(n as usize);
    for _ in 0..n {
        let name = c.id()?;
        let t = c.u1()?;
        type_size(t, c.id_size)?;
        fields.push((name, t));
    }
    Ok(ClassDump { addr, super_addr, loader, statics, fields })
}

fn skip_class(c: &mut Cur) -> Res<()> {
    c.take(7 * c.id_size + 8)?;
    for _ in 0..c.u2()? {
        c.u2()?;
        let t = c.u1()?;
        c.take(type_size(t, c.id_size)?)?;
    }
    for _ in 0..c.u2()? {
        c.id()?;
        let t = c.u1()?;
        c.take(type_size(t, c.id_size)?)?;
    }
    let n = c.u2()? as usize;
    c.take(n * (c.id_size + 1))?;
    Ok(())
}
