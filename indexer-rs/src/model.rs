//! The model file (`<prefix>rsmodel`): what the Java side needs to write MAT's master index with MAT's own
//! `SnapshotImpl.create` — the snapshot's properties, the reachable classes, the GC roots and the roots of each
//! thread, all with the object ids of the index files, and the histogram of the unreachable objects.
//!
//! Big-endian, as Java's `DataInputStream` reads it. A string is an int length and that many bytes of UTF-8.
//!
//! ```text
//! "MATRSMODEL" int version (1)
//! int identifierSize, long creationDate (ms), string hprofVersion (MAT's Version name), long streamLength,
//! boolean compressedOops, int objects, long javaLangClassAddress
//! int classes, then per class, in the order MAT's handler iterates them:
//!   long address, int id, string name, long superAddress, int superId (as MAT: the id of address 0, MAT's system
//!   class loader, when there is no superclass), long loaderAddress, int loaderId,
//!   long instanceSize, long classSize, int instances, long totalSize,
//!   long inboundOffset, int inboundPseudo (0: no cache entry), long minRetained (see analysis::class_retained),
//!   int statics, then per static: string name, byte type, long value bits
//!   int fields, then per field: string name, byte type
//! int allClasses, then per class, reachable or not, in the order MAT's handler iterates them: int oldId, int newId
//!   (-1: removed as unreachable); the class map's layout, and so its order, comes from these
//! int records (-1: no histogram), then per record: string className, long classAddress, int objects, long bytes
//! the GC roots, in the order MAT's handler gets them, so that the Java side can build its maps as MAT does:
//!   int addresses, then per address: long address, int oldId, int newId (-1: not an object), int roots,
//!   then per root: long contextAddress, int contextNewId (-1: none), int type
//! int threads, in the order their first local root appears, then per thread: long address, int oldId, int newId,
//!   then its local roots as for the GC roots
//! int words, then that many longs: the bits of MAT's arrayObjects (arrays of a size other than 0), bit i of word
//!   i / 64 for object i
//! ```

use crate::analysis::{Inbound, Reachable};
use crate::matcol::{expand_size, MatLongMap};
use crate::parse::{Dump, Lookup, Model, Root};
use rayon::prelude::*;
use std::collections::HashMap;
use std::fs::File;
use std::io::{self, BufWriter, Write};
use std::path::Path;

struct W(BufWriter<File>);

impl W {
    fn b(&mut self, v: &[u8]) -> io::Result<()> {
        self.0.write_all(v)
    }
    fn int(&mut self, v: i32) -> io::Result<()> {
        self.b(&v.to_be_bytes())
    }
    fn long(&mut self, v: i64) -> io::Result<()> {
        self.b(&v.to_be_bytes())
    }
    fn str(&mut self, s: &str) -> io::Result<()> {
        self.int(s.len() as i32)?;
        self.b(s.as_bytes())
    }
}

/// MAT's `Version` of an HPROF version line.
fn version_name(line: &str) -> &'static str {
    if line == "JAVA PROFILE 1.0.1" {
        "JDK12BETA4"
    } else {
        "JDK6"
    }
}

/// Roots grouped by address, in the order the addresses first appear (as MAT's handler puts them in its maps), each
/// address's roots in their order, addresses that are not objects included.
fn group(roots: &[Root]) -> Vec<(u64, Vec<Root>)> {
    let mut at: HashMap<u64, usize> = HashMap::new();
    let mut out: Vec<(u64, Vec<Root>)> = Vec::new();
    for root in roots {
        match at.get(&root.addr) {
            Some(&k) => out[k].1.push(*root),
            None => {
                at.insert(root.addr, out.len());
                out.push((root.addr, vec![*root]));
            }
        }
    }
    out
}

/// The old (MAT's first pass) and new (after removing the unreachable objects) id of an address, -1 for none.
/// The first-pass ids of the addresses the model file names (GC roots, their threads and contexts, superclasses and
/// class loaders), taken while every object's address is at hand, so that those can be freed early.
pub struct OldIds(HashMap<u64, u32>);

impl OldIds {
    pub fn new(m: &Model) -> Self {
        let lookup = Lookup::new(&m.addrs);
        let mut map = HashMap::new();
        let mut add = |a: u64| {
            if let Some(id) = lookup.get(a) {
                map.insert(a, id);
            }
        };
        for root in m.roots.iter().chain(m.thread_locals.values().flatten()) {
            add(root.addr);
            add(root.context);
        }
        for &t in &m.thread_order {
            add(t);
        }
        for c in &m.classes {
            add(c.dump.super_addr);
            add(c.loader);
        }
        OldIds(map)
    }

    fn get(&self, addr: u64) -> Option<u32> {
        self.0.get(&addr).copied()
    }
}

/// Where each class's instances start among the inbound references and how many there are (MAT's cache entry of
/// the class), by class id: kept from [`Inbound`] so that it can be freed early.
pub fn class_keys(m: &Model, r: &Reachable, inb: &Inbound) -> HashMap<u32, (u64, u32)> {
    m.classes
        .iter()
        .map(|c| r.new_id[c.id as usize])
        .filter(|&id| id != u32::MAX)
        .map(|id| (id, (inb.offsets[id as usize], inb.pseudo[id as usize])))
        .collect()
}

fn ids(addr: u64, lookup: &OldIds, r: &Reachable) -> (i32, i32) {
    match lookup.get(addr) {
        None => (-1, -1),
        Some(old) => (old as i32, if r.new_id[old as usize] == u32::MAX { -1 } else { r.new_id[old as usize] as i32 }),
    }
}

fn write_roots(w: &mut W, roots: &[Root], lookup: &OldIds, r: &Reachable) -> io::Result<()> {
    let grouped = group(roots);
    w.int(grouped.len() as i32)?;
    for (addr, roots) in &grouped {
        let (old, new) = ids(*addr, lookup, r);
        w.long(*addr as i64)?;
        w.int(old)?;
        w.int(new)?;
        w.int(roots.len() as i32)?;
        for root in roots {
            w.long(root.context as i64)?;
            w.int(if root.context == 0 { -1 } else { ids(root.context, lookup, r).1 })?;
            w.int(root.ty)?;
        }
    }
    Ok(())
}

#[allow(clippy::too_many_arguments)]
pub fn write(
    path: &Path,
    dump: &Dump,
    m: &Model,
    lookup: &OldIds,
    r: &Reachable,
    class_keys: &HashMap<u32, (u64, u32)>,
    class_retained: &HashMap<u32, i64>,
) -> io::Result<()> {
    let new_of = |addr: u64| -> i32 { lookup.get(addr).map_or(-1, |old| r.new_id[old as usize] as i32) };
    let mut w = W(BufWriter::with_capacity(1 << 20, File::create(path)?));
    w.b(b"MATRSMODEL")?;
    w.int(1)?;
    w.int(m.id_size as i32)?;
    w.long(dump.creation_ms)?;
    w.str(version_name(&dump.version))?;
    w.long(dump.file_len as i64)?;
    w.b(&[(m.ref_size == 4) as u8])?;
    w.int(r.n as i32)?;
    w.long(m.classes[m.java_lang_class].dump.addr as i64)?;

    // Instances and their total size, by class (new id), as MAT's ClassImpl.addInstance counts them
    let mut per_class: HashMap<u32, (u64, i64)> = (0..r.n)
        .into_par_iter()
        .fold(HashMap::new, |mut acc: HashMap<u32, (u64, i64)>, i| {
            let e = acc.entry(r.class_of[i]).or_default();
            e.0 += 1;
            e.1 += expand_size(r.size[i]);
            acc
        })
        .reduce(HashMap::new, |mut a, b| {
            for (k, (c, s)) in b {
                let e = a.entry(k).or_default();
                e.0 += c;
                e.1 += s;
            }
            a
        });
    for &(class_old, delta) in &r.huge {
        let c = r.new_id[class_old as usize];
        if c != u32::MAX {
            per_class.entry(c).or_default().1 += delta;
        }
    }

    // Classes in the order of MAT's classesByAddress, which is the order of the subclass lists
    let mut by_addr: MatLongMap<usize> = MatLongMap::new();
    for (k, c) in m.classes.iter().enumerate() {
        by_addr.put(c.dump.addr as i64, k);
    }
    let reachable: Vec<usize> = by_addr.iter().map(|(_, &k)| k).filter(|&k| r.new_id[m.classes[k].id as usize] != u32::MAX).collect();
    w.int(reachable.len() as i32)?;
    for k in reachable {
        let c = &m.classes[k];
        let id = r.new_id[c.id as usize];
        w.long(c.dump.addr as i64)?;
        w.int(id as i32)?;
        w.str(&c.name)?;
        w.long(c.dump.super_addr as i64)?;
        w.int(new_of(c.dump.super_addr))?;
        w.long(c.loader as i64)?;
        w.int(new_of(c.loader))?;
        w.long(c.instance_size as i64)?;
        w.long(c.class_size as i64)?;
        let (count, total) = per_class.get(&id).copied().unwrap_or((0, 0));
        if count > i32::MAX as u64 {
            return Err(io::Error::other(format!("class {} has more than 2^31 instances, more than MAT counts", c.name)));
        }
        w.int(count as i32)?;
        w.long(total)?;
        let (inbound_offset, pseudo) = class_keys[&id];
        w.long(inbound_offset as i64)?;
        w.int(pseudo as i32)?;
        w.long(class_retained[&id])?;
        w.int(c.dump.statics.len() as i32)?;
        for s in &c.dump.statics {
            w.str(&dump.string(s.name))?;
            w.b(&[s.ty])?;
            w.long(s.value as i64)?;
        }
        w.int(c.dump.fields.len() as i32)?;
        for &(name, ty) in &c.dump.fields {
            w.str(&dump.string(name))?;
            w.b(&[ty])?;
        }
    }

    w.int(by_addr.len() as i32)?;
    for (_, &k) in by_addr.iter() {
        let old = m.classes[k].id;
        w.int(old as i32)?;
        w.int(if r.new_id[old as usize] == u32::MAX { -1 } else { r.new_id[old as usize] as i32 })?;
    }

    match &r.unreachable {
        None => w.int(-1)?,
        Some(records) => {
            let class_of_id: HashMap<u32, usize> = m.classes.iter().enumerate().map(|(k, c)| (c.id, k)).collect();
            w.int(records.len() as i32)?;
            for &(class_old, count, bytes) in records {
                let c = &m.classes[class_of_id[&class_old]];
                w.str(&c.name)?;
                w.long(c.dump.addr as i64)?;
                w.int(count as i32)?;
                w.long(bytes)?;
            }
        }
    }

    write_roots(&mut w, &m.roots, lookup, r)?;
    w.int(m.thread_order.len() as i32)?;
    for &thread in &m.thread_order {
        let (old, new) = ids(thread, lookup, r);
        w.long(thread as i64)?;
        w.int(old)?;
        w.int(new)?;
        write_roots(&mut w, &m.thread_locals[&thread], lookup, r)?;
    }

    let words: Vec<u64> = r
        .is_array
        .par_iter()
        .enumerate()
        .map(|(k, &bits)| {
            let mut b = bits;
            let mut out = bits;
            while b != 0 {
                let t = b.trailing_zeros() as usize;
                if r.size[k * 64 + t] == 0 {
                    out &= !(1 << t);
                }
                b &= b - 1;
            }
            out
        })
        .collect();
    w.int(words.len() as i32)?;
    for v in words {
        w.long(v as i64)?;
    }
    w.0.flush()
}
