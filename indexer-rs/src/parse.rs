//! Reading the dump as MAT's HPROF parser does (`Pass1Parser`, `HprofParserHandlerImpl`, `Pass2Parser`): the
//! object ids, the class model, the GC roots and thread locals, and every object's class, shallow size, file
//! position and outbound references, in MAT's order.
//!
//! Where MAT would do something this does not reproduce (fake classes for missing ones, class objects with instance
//! records, several dumps in a file, ...), it fails with [`Fail::Unsupported`], so the caller can use MAT's parser.

use crate::fail::{bad, unsupported, Res};
use crate::hprof::*;
use crate::matcol::{compress_size, MatLongMap};
use rayon::prelude::*;
use std::collections::{HashMap, HashSet};
use std::sync::atomic::{AtomicU32, AtomicU64, Ordering::Relaxed};

/// Pieces of the heap dump segments the second pass works on in parallel, at most this long.
const PIECE: u64 = 8 << 20;

pub struct Frame {
    pub method: String,
    pub signature: String,
    pub source: String,
    pub class_serial: u32,
    pub line: i32,
}

pub struct Trace {
    pub thread_serial: u32,
    pub frames: Vec<u64>,
}

/// The top-level records.
pub struct Dump<'a> {
    pub id_size: usize,
    /// The HPROF version line, "JAVA PROFILE 1.0.1" or "JAVA PROFILE 1.0.2".
    pub version: String,
    /// Milliseconds since the epoch, as MAT computes the creation date (header time plus the first heap record's
    /// time offset).
    pub creation_ms: i64,
    pub file_len: u64,
    pub heap_start: u64,
    /// Heap dump segments: file offset of the body, and the body.
    pub segments: Vec<(u64, &'a [u8])>,
    pub strings: HashMap<u64, &'a [u8]>,
    pub class2name: HashMap<u64, String>,
    pub class_serial2id: HashMap<u32, u64>,
    pub frames: HashMap<u64, Frame>,
    pub traces: MatLongMap<Trace>,
}

impl<'a> Dump<'a> {
    /// `Pass1Parser.getStringConstant`
    pub fn string(&self, id: u64) -> String {
        if id == 0 {
            return String::new();
        }
        match self.strings.get(&id) {
            Some(b) => String::from_utf8_lossy(b).into_owned(),
            None => format!("Unresolved Name 0x{id:x}"),
        }
    }
}

pub fn open(data: &[u8]) -> Res<Dump<'_>> {
    let header_end = data.iter().take(20).position(|&b| b == 0).ok_or_else(|| bad("not an HPROF heap dump"))?;
    let version = String::from_utf8_lossy(&data[..header_end]).into_owned();
    // MAT reads these two (its Version JDK12BETA4 and JDK6)
    if !matches!(version.as_str(), "JAVA PROFILE 1.0.1" | "JAVA PROFILE 1.0.2") {
        return Err(unsupported(format!("HPROF version '{version}'")));
    }
    let mut c = Cur::new(data, 4);
    c.pos = header_end + 1;
    let id_size = c.u4()? as usize;
    if id_size != 4 && id_size != 8 {
        return Err(bad(format!("identifier size {id_size}")));
    }
    c.id_size = id_size;
    let date = c.u8()? as i64;
    let mut dump = Dump {
        id_size,
        version,
        creation_ms: 0,
        file_len: data.len() as u64,
        heap_start: 0,
        segments: Vec::new(),
        strings: HashMap::new(),
        class2name: HashMap::new(),
        class_serial2id: HashMap::new(),
        frames: HashMap::new(),
        traces: MatLongMap::new(),
    };
    let (mut prev_time, mut wrap) = (0u64, 0u64);
    let mut found = false;
    let mut dumps = 0;
    // reported after the loop, so that a file of several dumps says so
    let mut late_names = false;
    while !c.done() {
        let at = c.pos as u64;
        let tag = c.u1()?;
        let time = c.u4()? as u64;
        if time < prev_time {
            wrap += 1 << 32;
        }
        prev_time = time;
        let len = c.u4()? as usize;
        if tag == 0x0C && data.len() as u64 - at - 9 >= 0xFFFF_FFFF {
            return Err(unsupported("a HEAP_DUMP record that may be longer than 4 GB"));
        }
        let body = c.take(len).map_err(|_| bad(format!("the record at offset {at} runs past the end of the file (truncated dump?)")))?;
        let mut b = Cur::new(body, id_size);
        if found && matches!(tag, 0x01 | 0x02 | 0x03) {
            late_names = true;
        }
        match tag {
            0x01 => {
                let id = b.id()?;
                dump.strings.insert(id, &body[id_size..]);
            }
            0x02 => {
                let serial = b.u4()?;
                let class = b.id()?;
                b.u4()?;
                let name0 = dump.string(b.id()?);
                let name = match name0.find('(') {
                    None => name0.replace('/', "."),
                    Some(p) => format!("{}{}", name0[..p].replace('/', "."), &name0[p..]),
                };
                dump.class2name.insert(class, name);
                dump.class_serial2id.insert(serial, class);
            }
            0x03 => {
                let serial = b.u4()?;
                if let Some(class) = dump.class_serial2id.get(&serial) {
                    dump.class2name.remove(class);
                }
            }
            0x04 => {
                let id = b.id()?;
                let method = dump.string(b.id()?);
                let signature = dump.string(b.id()?);
                let source = dump.string(b.id()?);
                let class_serial = b.u4()?;
                let line = b.u4()? as i32;
                dump.frames.insert(id, Frame { method, signature, source, class_serial, line });
            }
            0x05 => {
                let serial = b.u4()?;
                let thread_serial = b.u4()?;
                let n = b.u4()?;
                let frames = (0..n).map(|_| b.id()).collect::<Res<Vec<_>>>()?;
                dump.traces.put(serial as i64, Trace { thread_serial, frames });
            }
            0x0C | 0x1C => {
                if !found {
                    found = true;
                    dump.creation_ms = date + ((wrap + time) / 1000) as i64;
                    dump.heap_start = at;
                }
                dump.segments.push((at + 9, body));
                if tag == 0x0C {
                    dumps += 1;
                }
            }
            0x2C => dumps += 1,
            0x06 | 0x07 | 0x0A | 0x0B | 0x0D | 0x0E => {}
            other => return Err(unsupported(format!("an HPROF record of type 0x{other:x} at offset {at}"))),
        }
    }
    if !found {
        return Err(bad("the file holds no heap dump"));
    }
    if dumps > 1 {
        return Err(unsupported(&format!("the file holds {dumps} heap dumps")));
    }
    if late_names {
        return Err(unsupported("names or classes defined after the heap dump started"));
    }
    Ok(dump)
}

// ------------------------------------------------------------------------------------------------- pass 1

struct RootEvent {
    tag: u8,
    addr: u64,
    thread: u32,
    line: i32,
}

#[derive(Default)]
struct Part {
    addrs: Vec<u64>,
    classes: Vec<ClassDump>,
    roots: Vec<RootEvent>,
    /// Object array records as `Pass1Parser` checks them for compressed references: the first array's address,
    /// the last one's start and uncompressed end, and whether an array starts inside the one before it.
    first_array: Option<i64>,
    last_array: Option<(i64, i64)>,
    compressed: bool,
    /// Record starts at least [`PIECE`] apart, to cut the segment for the second pass.
    splits: Vec<u64>,
}

fn pass1(seg: &[u8], base: u64, id_size: usize) -> Res<Part> {
    let mut p = Part::default();
    let mut last_split = base;
    walk(seg, base, id_size, true, |sub| {
        let at = match &sub {
            Sub::Class { at, .. } | Sub::Instance { at, .. } | Sub::ObjArray { at, .. } | Sub::PrimArray { at, .. } => *at,
            Sub::Root { .. } => 0,
        };
        if at >= last_split + PIECE {
            p.splits.push(at);
            last_split = at;
        }
        match sub {
            Sub::Root { tag, addr, thread, line } => p.roots.push(RootEvent { tag, addr, thread, line }),
            Sub::Class { class, .. } => p.classes.push(class),
            Sub::Instance { addr, .. } | Sub::PrimArray { addr, .. } => p.addrs.push(addr),
            Sub::ObjArray { addr, len, .. } => {
                p.addrs.push(addr);
                let a = addr as i64;
                match p.last_array {
                    None => p.first_array = Some(a),
                    Some((start, end)) => {
                        if id_size == 8 && a > start && a < end {
                            p.compressed = true;
                        }
                    }
                }
                p.last_array = Some((a, a.wrapping_add(16).wrapping_add(len as i64 * 8)));
            }
        }
        Ok(())
    })?;
    Ok(p)
}

// ------------------------------------------------------------------------------------------------- the model

/// MAT's `GCRootInfo.Type`
pub mod root_type {
    pub const UNKNOWN: i32 = 1;
    pub const SYSTEM_CLASS: i32 = 2;
    pub const NATIVE_LOCAL: i32 = 4;
    pub const NATIVE_STATIC: i32 = 8;
    pub const THREAD_BLOCK: i32 = 16;
    pub const BUSY_MONITOR: i32 = 32;
    pub const JAVA_LOCAL: i32 = 64;
    pub const NATIVE_STACK: i32 = 128;
    pub const THREAD_OBJ: i32 = 256;
}

fn mat_root_type(tag: u8) -> i32 {
    use root_type::*;
    match tag {
        ROOT_UNKNOWN => UNKNOWN,
        ROOT_THREAD_OBJECT => THREAD_OBJ,
        ROOT_JNI_GLOBAL => NATIVE_STATIC,
        ROOT_JNI_LOCAL => NATIVE_LOCAL,
        ROOT_JAVA_FRAME => JAVA_LOCAL,
        ROOT_NATIVE_STACK => NATIVE_STACK,
        ROOT_STICKY_CLASS => SYSTEM_CLASS,
        ROOT_THREAD_BLOCK => THREAD_BLOCK,
        _ => BUSY_MONITOR,
    }
}

pub struct Class {
    pub dump: ClassDump,
    pub id: u32,
    pub name: String,
    /// The loader's address, 0 (MAT's system class loader) for one that is not an object of the dump.
    pub loader: u64,
    /// `ClassImpl.getHeapSizePerInstance`
    pub instance_size: u64,
    /// `ClassImpl.getUsedHeapSize`: the class object's own shallow size.
    pub class_size: u64,
}

/// A GC root as MAT's handler records it: object address, context (thread) address, MAT root type.
#[derive(Clone, Copy)]
pub struct Root {
    pub addr: u64,
    pub context: u64,
    pub ty: i32,
}

pub struct Model {
    pub id_size: usize,
    pub ref_size: u64,
    pub object_align: u64,
    /// Object addresses by id, ascending. MAT's system class loader pseudo object is address 0.
    pub addrs: Vec<u64>,
    pub system_loader: u32,
    /// Classes in the order of their records.
    pub classes: Vec<Class>,
    pub class_by_addr: HashMap<u64, usize>,
    pub java_lang_class: usize,
    pub class_loader_class: usize,
    pub prim_array_class: [Option<usize>; 12],
    /// Global GC roots in the order MAT records them.
    pub roots: Vec<Root>,
    /// Thread address to the roots on its stack, in order.
    pub thread_locals: HashMap<u64, Vec<Root>>,
    /// The threads of `thread_locals` in the order their first local appears, as MAT's handler adds them.
    pub thread_order: Vec<u64>,
    /// Thread serial to its locals with their frame numbers, for the threads file.
    pub thread2locals: HashMap<u32, Vec<(u64, i32)>>,
    pub thread2id: HashMap<u32, u64>,
    /// Record starts that cut the segments into pieces for the second pass: (from, to) file offsets.
    pub pieces: Vec<(u64, u64)>,
}

/// Address to object id, through a directory of address ranges in front of the sorted addresses.
pub struct Lookup<'a> {
    addrs: &'a [u64],
    base: u64,
    shift: u32,
    dir: Vec<u32>,
}

impl<'a> Lookup<'a> {
    pub fn new(addrs: &'a [u64]) -> Self {
        let base = addrs.first().copied().unwrap_or(0);
        let span = addrs.last().copied().unwrap_or(0) - base;
        let mut shift = 3;
        while (span >> shift) > 2 * addrs.len() as u64 {
            shift += 1;
        }
        let buckets = (span >> shift) as usize + 2;
        let mut dir = vec![0u32; buckets];
        let mut i = 0;
        for (k, d) in dir.iter_mut().enumerate() {
            let limit = base + ((k as u64) << shift);
            while i < addrs.len() && addrs[i] < limit {
                i += 1;
            }
            *d = i as u32;
        }
        Lookup { addrs, base, shift, dir }
    }

    #[inline]
    pub fn get(&self, a: u64) -> Option<u32> {
        if a < self.base {
            return None;
        }
        let k = ((a - self.base) >> self.shift) as usize;
        if k + 1 >= self.dir.len() {
            return None;
        }
        let (lo, hi) = (self.dir[k] as usize, self.dir[k + 1] as usize);
        self.addrs[lo..hi].binary_search(&a).ok().map(|i| (lo + i) as u32)
    }
}

/// `Pass1Parser.readClassDump`: the class name, array names in Java's form.
fn class_name(dump: &Dump, addr: u64) -> String {
    let name = match dump.class2name.get(&addr) {
        Some(n) => n.clone(),
        None => format!("unknown-name@0x{addr:x}"),
    };
    if !name.starts_with('[') {
        return name;
    }
    let mut name = name;
    let dims = name.bytes().take_while(|&b| b == b'[').count();
    if name.len() > dims + 1 && name.as_bytes()[dims] == b'L' && name.ends_with(';') {
        name = format!("{}{}", &name[dims + 1..name.len() - 1], "[]".repeat(dims));
    }
    let dims = name.bytes().take_while(|&b| b == b'[').count();
    if dims > 0 && name.chars().count() == dims + 1 {
        let sig = name.chars().last().unwrap() as u32 as u8;
        let element = match sig {
            b'Z' => "boolean[]",
            b'C' => "char[]",
            b'F' => "float[]",
            b'D' => "double[]",
            b'B' => "byte[]",
            b'S' => "short[]",
            b'I' => "int[]",
            b'J' => "long[]",
            _ => "unknown[]",
        };
        name = format!("{element}{}", "[]".repeat(dims - 1));
    }
    name
}

const PRIM_ARRAY_NAMES: [&str; 12] = ["", "", "", "", "boolean[]", "char[]", "float[]", "double[]", "byte[]", "short[]", "int[]", "long[]"];

fn align_up(n: u64, x: u64) -> u64 {
    let r = n % x;
    if r == 0 {
        n
    } else {
        n + x - r
    }
}

pub fn model(dump: &Dump, phase: &mut dyn FnMut(&str)) -> Res<Model> {
    let id_size = dump.id_size;
    let parts: Vec<Part> = dump.segments.par_iter().map(|&(base, seg)| pass1(seg, base, id_size)).collect::<Res<_>>()?;

    // Compressed references, as Pass1Parser finds them going through the arrays in file order
    let mut compressed = false;
    let mut last: Option<(i64, i64)> = None;
    for p in &parts {
        compressed |= p.compressed;
        if let (Some(a), Some((start, end))) = (p.first_array, last) {
            if id_size == 8 && a > start && a < end {
                compressed = true;
            }
        }
        if p.last_array.is_some() {
            last = p.last_array;
        }
    }
    let ref_size = if compressed { 4 } else { id_size as u64 };

    let mut pieces = Vec::new();
    for (p, &(base, seg)) in parts.iter().zip(&dump.segments) {
        let mut from = base;
        for &s in &p.splits {
            pieces.push((from, s));
            from = s;
        }
        pieces.push((from, base + seg.len() as u64));
    }

    let mut addrs: Vec<u64> = Vec::with_capacity(parts.iter().map(|p| p.addrs.len() + p.classes.len()).sum::<usize>() + 1);
    let mut dumps: Vec<ClassDump> = Vec::new();
    let mut events: Vec<RootEvent> = Vec::new();
    for p in parts {
        addrs.extend_from_slice(&p.addrs);
        addrs.extend(p.classes.iter().map(|c| c.addr));
        dumps.extend(p.classes);
        events.extend(p.roots);
    }
    addrs.push(0);
    phase("pass 1: classes, GC roots, object addresses");

    addrs.par_sort_unstable();
    if addrs.last().is_some_and(|&a| a >> 63 != 0) {
        return Err(unsupported("object addresses above 2^63"));
    }
    if let Some(w) = addrs.par_windows(2).find_any(|w| w[0] == w[1]) {
        return Err(unsupported(format!("the object at 0x{:x} is in the dump twice", w[0])));
    }
    if addrs.len() > i32::MAX as usize - 1024 {
        return Err(bad(format!("the dump has {} objects, more than MAT can index", addrs.len())));
    }

    // HprofParserHandlerImpl.calculateAlignment
    let mut object_align = {
        let (mut prev, mut align) = (0i64, 0i64);
        for &a in &addrs {
            let next = a as i64;
            if next == 0 {
                continue;
            }
            let diff = next.wrapping_sub(prev);
            prev = next;
            if next == diff {
                continue;
            }
            if align == 0 {
                align = diff;
            } else {
                let (mut mx, mut mn) = (align.max(diff), align.min(diff));
                let mut d = mx % mn;
                while d != 0 {
                    mx = mn;
                    mn = d;
                    d = mx % mn;
                }
                align = mn;
                if align <= 8 {
                    break;
                }
            }
        }
        (align.min(256) as i32).max(8) as u64
    };
    if object_align == 0 {
        object_align = 8;
    }
    let lookup = Lookup::new(&addrs);
    let system_loader = lookup.get(0).unwrap();
    phase("sort object addresses");

    // Classes
    let mut classes: Vec<Class> = Vec::with_capacity(dumps.len());
    let mut class_by_addr = HashMap::with_capacity(dumps.len());
    let mut by_name: HashMap<String, Vec<usize>> = HashMap::new();
    for d in dumps {
        let name = class_name(dump, d.addr);
        if name.is_empty() {
            return Err(unsupported(format!("the class at 0x{:x} has an empty name", d.addr)));
        }
        if matches!(name.as_str(), "<native memory>" | "<native memory type>" | "<stack frame>") {
            return Err(unsupported(format!("a class named {name} (an exported dump)")));
        }
        class_by_addr.insert(d.addr, classes.len());
        by_name.entry(name.clone()).or_default().push(classes.len());
        let id = lookup.get(d.addr).unwrap();
        classes.push(Class { loader: d.loader, dump: d, id, name, instance_size: 0, class_size: 0 });
    }
    let first = |name: &str| by_name.get(name).map(|v| v[0]);
    let java_lang_class = first("java.lang.Class").ok_or_else(|| unsupported("the dump has no class java.lang.Class"))?;
    let class_loader_class = first("java.lang.ClassLoader").ok_or_else(|| unsupported("the dump has no class java.lang.ClassLoader"))?;
    if !classes.iter().any(|c| c.dump.loader == 0) {
        return Err(unsupported("no class has the system class loader (a dump exported from another format)"));
    }
    let mut prim_array_class = [None; 12];
    for t in 4..12 {
        if let Some(v) = by_name.get(PRIM_ARRAY_NAMES[t]) {
            prim_array_class[t] = if v.len() == 1 { Some(v[0]) } else { None };
        }
    }
    for c in &classes {
        if c.dump.super_addr != 0 {
            match class_by_addr.get(&c.dump.super_addr) {
                None => return Err(unsupported(format!("the superclass 0x{:x} of {} is not in the dump", c.dump.super_addr, c.name))),
                Some(&s) if classes[s].name == "<method>" => return Err(unsupported("methods as classes")),
                _ => {}
            }
        }
    }

    // calculateInstanceSize, calculateClassSize
    let field_size = |t: u8| -> Res<u64> { Ok(if t == T_OBJECT { ref_size } else { element_size(t)? as u64 }) };
    let mut recursive: Vec<Option<u64>> = vec![None; classes.len()];
    for i in 0..classes.len() {
        let mut chain = vec![i];
        while let Some(&s) = class_by_addr.get(&classes[*chain.last().unwrap()].dump.super_addr) {
            if recursive[s].is_some() {
                break;
            }
            chain.push(s);
            if chain.len() > classes.len() {
                return Err(bad("a cycle of superclasses"));
            }
        }
        for &k in chain.iter().rev() {
            if recursive[k].is_some() {
                continue;
            }
            let c = &classes[k];
            let size = if c.dump.super_addr == 0 {
                id_size as u64 + ref_size
            } else {
                let own: u64 = c.dump.fields.iter().map(|&(_, t)| field_size(t)).sum::<Res<u64>>()?;
                let parent = recursive[class_by_addr[&c.dump.super_addr]].unwrap();
                align_up(own + parent, ref_size)
            };
            recursive[k] = Some(size);
        }
    }
    for (k, c) in classes.iter_mut().enumerate() {
        c.instance_size = if c.name.ends_with("[]") { ref_size } else { align_up(recursive[k].unwrap(), object_align) };
        let statics: u64 = c.dump.statics.iter().map(|s| field_size(s.ty)).sum::<Res<u64>>()?;
        c.class_size = align_up(statics, object_align);
        if c.loader != 0 && lookup.get(c.loader).is_none() {
            c.loader = 0;
        }
    }

    // GC roots, in file order as Pass1Parser reads them
    let mut thread2id: HashMap<u32, u64> = HashMap::new();
    let mut roots: Vec<Root> = Vec::new();
    let mut thread_locals: HashMap<u64, Vec<Root>> = HashMap::new();
    let mut thread_order: Vec<u64> = Vec::new();
    let mut thread2locals: HashMap<u32, Vec<(u64, i32)>> = HashMap::new();
    for e in events {
        let ty = mat_root_type(e.tag);
        match e.tag {
            ROOT_THREAD_OBJECT => {
                thread2id.insert(e.thread, e.addr);
                roots.push(Root { addr: e.addr, context: 0, ty });
            }
            ROOT_JNI_LOCAL | ROOT_JAVA_FRAME | ROOT_NATIVE_STACK | ROOT_THREAD_BLOCK => {
                match thread2id.get(&e.thread) {
                    Some(&tid) if tid != 0 => {
                        thread_locals
                            .entry(tid)
                            .or_insert_with(|| {
                                thread_order.push(tid);
                                Vec::new()
                            })
                            .push(Root { addr: e.addr, context: tid, ty })
                    }
                    _ => roots.push(Root { addr: e.addr, context: 0, ty }),
                }
                if matches!(e.tag, ROOT_JNI_LOCAL | ROOT_JAVA_FRAME) {
                    thread2locals.entry(e.thread).or_default().push((e.addr, e.line));
                }
            }
            _ => roots.push(Root { addr: e.addr, context: 0, ty }),
        }
    }
    // HprofParserHandlerImpl.fillIn: without system class roots, classes of the system class loader are roots
    if !roots.iter().any(|r| r.ty == root_type::SYSTEM_CLASS) {
        let already: HashSet<u64> = roots.iter().map(|r| r.addr).collect();
        let mut by_addr: MatLongMap<usize> = MatLongMap::new();
        for (k, c) in classes.iter().enumerate() {
            by_addr.put(c.dump.addr as i64, k);
        }
        for (_, &k) in by_addr.iter() {
            let c = &classes[k];
            if c.dump.loader == 0 && !c.name.ends_with("[]") && !already.contains(&c.dump.addr) {
                roots.push(Root { addr: c.dump.addr, context: 0, ty: root_type::SYSTEM_CLASS });
            }
        }
    }
    drop(lookup);
    phase("class model and GC roots");

    Ok(Model {
        id_size,
        ref_size,
        object_align,
        addrs,
        system_loader,
        classes,
        class_by_addr,
        java_lang_class,
        class_loader_class,
        prim_array_class,
        roots,
        thread_locals,
        thread_order,
        thread2locals,
        thread2id,
        pieces,
    })
}

// ------------------------------------------------------------------------------------------------- pass 2

/// Every object's class, shallow size, file position and outbound references, by MAT's object ids.
pub struct Objects {
    pub class_of: Vec<u32>,
    /// Shallow size, compressed as MAT stores it.
    pub size: Vec<i32>,
    pub is_array: Vec<u64>,
    pub position: Vec<u64>,
    /// Outbound references of object i: `targets[offsets[i]..offsets[i + 1]]`, the class first.
    pub offsets: Vec<u64>,
    pub targets: Vec<u32>,
    /// Objects over 2 GB, whose compressed size is not exact: class id and the exact size less the compressed one.
    /// MAT counts them at their exact size in their class's total.
    pub huge: Vec<(u32, i64)>,
}

struct Layout {
    class_id: u32,
    ref_offsets: Vec<u32>,
    data_bytes: u32,
    size: u64,
}

struct SharedMut<T>(*mut T);
unsafe impl<T> Sync for SharedMut<T> {}
unsafe impl<T> Send for SharedMut<T> {}

pub fn objects(dump: &Dump, m: &Model, data: &[u8], phase: &mut dyn FnMut(&str)) -> Res<Objects> {
    let id_size = m.id_size;
    let n = m.addrs.len();
    let lookup = Lookup::new(&m.addrs);
    let classes = &m.classes;

    // Instance layouts: reference offsets in the record, own fields first, then the superclasses'
    let mut layouts: HashMap<u64, Layout> = HashMap::with_capacity(classes.len());
    for c in classes {
        let mut ref_offsets = Vec::new();
        let mut offset = 0u32;
        let mut k = Some(c);
        while let Some(cl) = k {
            for &(_, t) in &cl.dump.fields {
                if t == T_OBJECT {
                    ref_offsets.push(offset);
                }
                offset += type_size(t, id_size)? as u32;
            }
            k = if cl.dump.super_addr == 0 { None } else { Some(&classes[m.class_by_addr[&cl.dump.super_addr]]) };
        }
        layouts.insert(c.dump.addr, Layout { class_id: c.id, ref_offsets, data_bytes: offset, size: c.instance_size });
    }
    let prim: Vec<Option<(u32, u64)>> = (0..12).map(|t| m.prim_array_class[t].map(|k| (classes[k].id, k as u64))).collect();
    let is_class: HashSet<u32> = classes.iter().map(|c| c.id).collect();
    let locals: HashMap<u32, Vec<u32>> = m
        .thread_locals
        .iter()
        .filter_map(|(&t, roots)| Some((lookup.get(t)?, roots.iter().filter_map(|r| lookup.get(r.addr)).collect())))
        .collect();
    let header = id_size as u64 + m.ref_size + 4;
    let align = m.object_align;

    let class_of: Vec<AtomicU32> = (0..n).map(|_| AtomicU32::new(u32::MAX)).collect();
    let size: Vec<AtomicU32> = (0..n).map(|_| AtomicU32::new(0)).collect();
    let position: Vec<AtomicU64> = (0..n).map(|_| AtomicU64::new(0)).collect();
    let is_array: Vec<AtomicU64> = (0..n.div_ceil(64)).map(|_| AtomicU64::new(0)).collect();
    let degree: Vec<AtomicU32> = (0..n).map(|_| AtomicU32::new(0)).collect();

    // One run per piece: [id, count, targets...]
    let runs: Vec<(Vec<u32>, Vec<(u32, i64)>)> = m
        .pieces
        .par_iter()
        .map(|&(from, to)| -> Res<(Vec<u32>, Vec<(u32, i64)>)> {
            let mut out: Vec<u32> = Vec::new();
            let mut huge: Vec<(u32, i64)> = Vec::new();
            let mut refs: Vec<u32> = Vec::new();
            walk(&data[from as usize..to as usize], from, id_size, false, |sub| {
                refs.clear();
                let resolve = |refs: &mut Vec<u32>, a: u64| {
                    if a != 0 {
                        if let Some(t) = lookup.get(a) {
                            refs.push(t);
                        }
                    }
                };
                let (at, addr, class_id, shallow, array) = match sub {
                    Sub::Instance { at, addr, class, data } => {
                        let l = layouts.get(&class).ok_or_else(|| unsupported(format!("the class 0x{class:x} of the object at 0x{addr:x} is not in the dump")))?;
                        if (data.len() as u32) < l.data_bytes {
                            return Err(bad(format!("the object at 0x{addr:x} has {} bytes of fields, its class needs {}", data.len(), l.data_bytes)));
                        }
                        for &o in &l.ref_offsets {
                            resolve(&mut refs, read_id(&data[o as usize..o as usize + id_size]));
                        }
                        (at, addr, l.class_id, l.size, false)
                    }
                    Sub::ObjArray { at, addr, class, len, elements } => {
                        let l = layouts.get(&class).ok_or_else(|| unsupported(format!("the class 0x{class:x} of the array at 0x{addr:x} is not in the dump")))?;
                        for e in elements.chunks_exact(id_size) {
                            resolve(&mut refs, read_id(e));
                        }
                        let s = align_up((header as i64 + len as i32 as i64 * l.size as i64) as u64, align);
                        (at, addr, l.class_id, s, true)
                    }
                    Sub::PrimArray { at, addr, len, elem_type } => {
                        let (class_id, _) = prim[elem_type as usize].ok_or_else(|| unsupported(format!("no single class {}", PRIM_ARRAY_NAMES[elem_type as usize])))?;
                        let s = align_up(align_up(header, m.ref_size) + len as i32 as i64 as u64 * element_size(elem_type)? as u64, align);
                        (at, addr, class_id, s, true)
                    }
                    _ => return Ok(()),
                };
                let id = lookup.get(addr).unwrap();
                if is_class.contains(&id) {
                    return Err(unsupported(format!("the class object at 0x{addr:x} also has an instance or array record")));
                }
                if let Some(l) = locals.get(&id) {
                    refs.extend_from_slice(l);
                }
                refs.sort_unstable();
                refs.dedup();
                let start = out.len();
                out.push(id);
                out.push(0);
                out.push(class_id);
                out.extend(refs.iter().copied().filter(|&r| r != class_id));
                let count = (out.len() - start - 2) as u32;
                out[start + 1] = count;
                if degree[id as usize].swap(count, Relaxed) != 0 {
                    return Err(unsupported(format!("the object at 0x{addr:x} is in the dump twice")));
                }
                class_of[id as usize].store(class_id, Relaxed);
                size[id as usize].store(compress_size(shallow as i64) as u32, Relaxed);
                if shallow > i32::MAX as u64 {
                    huge.push((class_id, shallow as i64 - crate::matcol::expand_size(compress_size(shallow as i64))));
                }
                position[id as usize].store(at, Relaxed);
                if array {
                    is_array[id as usize / 64].fetch_or(1 << (id % 64), Relaxed);
                }
                Ok(())
            })?;
            Ok((out, huge))
        })
        .collect::<Res<_>>()?;
    phase("pass 2: objects and their references");

    // Classes (HprofParserHandlerImpl.beforePass2) and the system class loader: [class, others in id order]
    let jlc = &classes[m.java_lang_class];
    let mut prepared: Vec<u32> = Vec::new();
    let mut put = |id: u32, class_id: u32, shallow: u64, references: &[u64]| -> Res<()> {
        let pseudo = references[0];
        let mut ids: Vec<u32> = references[1..].iter().filter(|&&a| a != pseudo).filter_map(|&a| lookup.get(a)).collect();
        ids.sort_unstable();
        ids.dedup();
        prepared.push(id);
        prepared.push(ids.len() as u32 + 1);
        prepared.push(lookup.get(pseudo).unwrap());
        prepared.extend_from_slice(&ids);
        if degree[id as usize].swap(ids.len() as u32 + 1, Relaxed) != 0 {
            return Err(unsupported(format!("the class object at 0x{:x} also has an instance or array record", m.addrs[id as usize])));
        }
        class_of[id as usize].store(class_id, Relaxed);
        size[id as usize].store(compress_size(shallow as i64) as u32, Relaxed);
        Ok(())
    };
    for c in classes {
        let mut references = vec![jlc.dump.addr];
        if c.dump.super_addr != 0 {
            references.push(c.dump.super_addr);
        }
        references.push(c.loader);
        references.extend(c.dump.statics.iter().filter(|s| s.ty == T_OBJECT && s.value != 0).map(|s| s.value));
        put(c.id, jlc.id, c.class_size, &references)?;
    }
    let loader_class = &classes[m.class_loader_class];
    put(m.system_loader, loader_class.id, loader_class.instance_size, &[loader_class.dump.addr])?;
    let _ = dump;

    let (mut runs, huge): (Vec<Vec<u32>>, Vec<Vec<(u32, i64)>>) = runs.into_iter().unzip();
    runs.push(prepared);
    let huge: Vec<(u32, i64)> = huge.into_iter().flatten().collect();
    let degree: Vec<u32> = degree.into_iter().map(AtomicU32::into_inner).collect();
    if let Some(i) = degree.iter().position(|&d| d == 0) {
        return Err(bad(format!("the object at 0x{:x} has no record in the heap dump", m.addrs[i])));
    }
    let mut offsets = vec![0u64; n + 1];
    for i in 0..n {
        offsets[i + 1] = offsets[i] + degree[i] as u64;
    }
    drop(degree);
    let mut targets = vec![0u32; offsets[n] as usize];
    let shared = SharedMut(targets.as_mut_ptr());
    runs.into_par_iter().for_each(|run| {
        let shared = &shared;
        let mut i = 0;
        while i < run.len() {
            let (id, count) = (run[i] as usize, run[i + 1] as usize);
            // SAFETY: each object owns its range of `targets`, and every object is in exactly one run.
            unsafe {
                std::ptr::copy_nonoverlapping(run[i + 2..i + 2 + count].as_ptr(), shared.0.add(offsets[id] as usize), count);
            }
            i += 2 + count;
        }
    });
    phase("assemble the references");

    Ok(Objects {
        class_of: class_of.into_iter().map(AtomicU32::into_inner).collect(),
        size: size.into_iter().map(|a| a.into_inner() as i32).collect(),
        is_array: is_array.into_iter().map(AtomicU64::into_inner).collect(),
        position: position.into_iter().map(AtomicU64::into_inner).collect(),
        offsets,
        targets,
        huge,
    })
}

// ------------------------------------------------------------------------------------------------- threads file

/// The `threads` file `Pass1Parser.dumpThreads` writes, or None when it writes none.
/// A stack frame as MAT's threads file writes it, after "at ": class.method signature (source:line).
pub fn frame_text(dump: &Dump, id: u64) -> Option<String> {
    let f = dump.frames.get(&id)?;
    let class = match dump.class_serial2id.get(&f.class_serial) {
        None => "<UNKNOWN CLASS>".to_string(),
        Some(c) => dump.class2name.get(c).cloned().unwrap_or_else(|| "null".to_string()),
    };
    let location = match f.line {
        l if l > 0 => format!("{}:{l}", f.source),
        0 | -1 => f.source.clone(),
        -2 => format!("{}(Compiled Code)", f.source),
        -3 => format!("{}(Native Method)", f.source),
        _ => String::new(),
    };
    Some(format!("{class}.{}{} ({location})", f.method, f.signature))
}

/// The line separator of Java's println, with which MAT's Pass1Parser writes the threads file.
#[cfg(windows)]
const NL: &str = "\r\n";
#[cfg(not(windows))]
const NL: &str = "\n";

pub fn threads_file(dump: &Dump, m: &Model) -> Option<Vec<u8>> {
    if dump.traces.len() <= 1 {
        return None;
    }
    let mut s = String::new();
    for (_, trace) in dump.traces.iter() {
        let Some(&tid) = m.thread2id.get(&trace.thread_serial) else { continue };
        s.push_str(&format!("Thread 0x{tid:x}{NL}"));
        for id in &trace.frames {
            let Some(frame) = frame_text(dump, *id) else { continue };
            s.push_str(&format!("  at {frame}\r\n"));
        }
        // the end of println(stack), whose frames end in \r\n on every system
        s.push_str(NL);
        s.push_str(&format!("  locals:{NL}"));
        if let Some(locals) = m.thread2locals.get(&trace.thread_serial) {
            for &(addr, line) in locals {
                s.push_str(&format!("    objectId=0x{addr:x}, line={line}{NL}"));
            }
        }
        s.push_str(NL);
    }
    Some(s.into_bytes())
}
