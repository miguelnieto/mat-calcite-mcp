//! The heap report (`<prefix>report.md`): what MAT's System Overview and Leak Suspects reports tell, as one Markdown
//! file for a reader that is a language model as much as a person: tables of raw numbers rather than charts, every
//! object with its class and address (which the MCP server's tools take), and the rules each section follows.
//!
//! It is computed at the end of indexing, from what is in memory then: the dominator tree, the retained sizes, the
//! classes and the GC roots. The numbers follow MAT's rules (`FindLeaksQuery`, `TopConsumers2Query`, the histogram
//! with MAT's approximate retained sizes), so they are the ones MAT's reports give.

use crate::analysis::Reachable;
use crate::heap::{decode, Heap, Value};
use crate::paths::{Paths, Step};
use crate::matcol::{expand_size, MatLongMap};
use crate::parse::{frame_text, Dump, Model};
use rayon::prelude::*;
use std::collections::{HashMap, HashSet};
use std::fmt::Write as _;

/// `LeakHunterQuery.threshold_percent`: a suspect retains more than this share of the heap.
const SUSPECT_PERCENT: i64 = 10;
/// `FindLeaksQuery.big_drop_ratio`: the accumulation point is where the biggest child retains less than this share.
const BIG_DROP: f64 = 0.7;
/// `FindLeaksQuery.MAX_DEPTH`
const MAX_DEPTH: usize = 1000;
/// `TopConsumers2Query.thresholdPercent`
const CONSUMER_PERCENT: i64 = 1;
const COMPOSITION_ROWS: usize = 10;
const HISTOGRAM_ROWS: usize = 50;
const BIGGEST_INSTANCES: usize = 5;
const DOMINATED_ROWS: usize = 5;
const CHAIN_ENDS: usize = 15;
const THREAD_ROWS: usize = 100;
const THREAD_DETAILS: usize = 10;
const MAX_FRAMES: usize = 50;
const LOCALS_PER_FRAME: usize = 5;
/// `system_properties` in MAT's overview shows at most this many.
const MAX_PROPERTIES: usize = 1000;
const NAME_CHARS: usize = 80;
/// A path longer than this keeps its first and last halves: a linked list leak has a path as long as the list.
const MAX_PATH_STEPS: usize = 30;
/// `FindLeaksQuery.group_suspects_accumulation_ratio`: the common path of a class suspect goes on while more than
/// this share of the instances is reached through it.
const GROUP_RATIO: f64 = 0.8;
const PROPERTY_CHARS: usize = 500;
/// MAT's Component Report lists a string value held at least this many times.
const DUPLICATE_MIN: usize = 10;
const DUPLICATE_ROWS: usize = 30;
const DUPLICATE_CLASS_ROWS: usize = 30;
const DUPLICATE_LOADERS: usize = 3;
const IDENTICAL_CLASS_ROWS: usize = 30;
const IDENTICAL_VALUE_ROWS: usize = 20;
const IDENTICAL_FIELDS: usize = 6;
const FIELD_CHARS: usize = 40;

pub struct Input<'a, 'd> {
    pub dump_name: &'a str,
    pub dump: &'a Dump<'d>,
    pub model: &'a Model,
    pub r: &'a Reachable,
    /// By object id.
    pub addrs: &'a [u64],
    pub retained: &'a [i64],
    /// Immediate dominator of each preorder number (`r.vertex`).
    pub idom: &'a [u32],
    pub out_body: &'a [i32],
    pub out_header: &'a [u32],
    /// MAT's approximate retained size of each class's instances, by class id.
    pub class_retained: &'a HashMap<u32, i64>,
    pub gc_roots: usize,
    /// Field values, when `o2hprof.index` could be read back.
    pub heap: Option<&'a Heap<'a>>,
    /// Paths from GC roots, when `inbound.index` could be read back too.
    pub paths: Option<&'a Paths<'a, 'a>>,
    /// Whether to find identical objects (`--identical-objects`).
    pub identical: bool,
}

/// What every section needs.
struct Ctx<'a, 'd> {
    i: &'a Input<'a, 'd>,
    /// Class id to index in `model.classes`, reachable classes only.
    class_idx: HashMap<u32, usize>,
    /// Ids of the class loaders: those of the classes.
    loaders: HashSet<u32>,
    /// Instances and their shallow size, by class id.
    per_class: HashMap<u32, (u64, i64)>,
    total: i64,
}

impl Ctx<'_, '_> {
    fn children(&self, x: Option<u32>) -> &[i32] {
        let j = x.map_or(0, |x| x as usize + 1);
        let h = self.i.out_header[j] as usize;
        &self.i.out_body[h + 1..h + 1 + self.i.out_body[h] as usize]
    }

    fn id_of(&self, addr: u64) -> Option<u32> {
        self.i.addrs.binary_search(&addr).ok().map(|k| k as u32)
    }

    fn class_name(&self, class_id: u32) -> &str {
        self.class_idx.get(&class_id).map_or("?", |&k| self.i.model.classes[k].name.as_str())
    }

    fn is_class(&self, id: u32) -> bool {
        self.class_idx.contains_key(&id)
    }

    /// An object as the report names it: its class and address, or the class it is; then the name of a thread or
    /// class loader, or the text of a string, in quotes.
    fn obj(&self, id: u32) -> String {
        let addr = self.i.addrs[id as usize];
        if self.is_class(id) {
            format!("class `{}` @ 0x{addr:x}", self.class_name(id))
        } else if addr == 0 {
            "`<system class loader>` @ 0x0".to_string()
        } else {
            let base = format!("`{}` @ 0x{addr:x}", self.class_name(self.i.r.class_of[id as usize]));
            match self.name(id) {
                Some(name) => format!("{base} \"{}\"", escape_controls(&name).replace('`', "'")),
                None => base,
            }
        }
    }

    /// The name of a thread or a class loader, or the text of a string.
    fn name(&self, id: u32) -> Option<String> {
        let h = self.i.heap?;
        if h.class_name(id) == "java.lang.String" {
            return h.string(id, NAME_CHARS);
        }
        if self.loaders.contains(&id) || h.is_instance_of(id, "java.lang.Thread") || h.is_instance_of(id, "java.lang.ClassLoader") {
            return h.field_obj(id, "name").and_then(|n| h.string(n, NAME_CHARS)).filter(|n| !n.is_empty());
        }
        None
    }

    /// A thread's state and whether it is a daemon, from its fields (in `holder` from JDK 19).
    fn thread_state(&self, id: u32) -> (Option<&'static str>, Option<bool>) {
        let Some(h) = self.i.heap else { return (None, None) };
        let holder = h.field_obj(id, "holder");
        let get = |name: &str| h.field(id, name).or_else(|| holder.and_then(|x| h.field(x, name)));
        let state = get("threadStatus").and_then(|v| v.int()).map(|s| {
            // sun.misc.VM.toThreadState
            if s & 0x4 != 0 {
                "RUNNABLE"
            } else if s & 0x400 != 0 {
                "BLOCKED"
            } else if s & 0x10 != 0 {
                "WAITING"
            } else if s & 0x20 != 0 {
                "TIMED_WAITING"
            } else if s & 0x2 != 0 {
                "TERMINATED"
            } else if s & 0x1 == 0 {
                "NEW"
            } else {
                "RUNNABLE"
            }
        });
        (state, get("daemon").and_then(|v| v.bool()))
    }

    /// The system properties: `java.lang.System.props`, sorted by key.
    fn system_properties(&self) -> Option<Vec<(String, String)>> {
        let h = self.i.heap?;
        let props = h.static_field("java.lang.System", "props")?.obj()?;
        let mut out: Vec<(String, String)> = h
            .map_entries(props, MAX_PROPERTIES)
            .into_iter()
            .filter_map(|(k, v)| {
                let key = h.string(k?, PROPERTY_CHARS)?;
                // as MAT shows a value that is null or not in the dump
                let value = v.and_then(|v| h.string(v, PROPERTY_CHARS)).unwrap_or_else(|| "<null>".to_string());
                Some((key, value))
            })
            .collect();
        out.sort();
        Some(out)
    }

    fn shallow(&self, id: u32) -> i64 {
        expand_size(self.i.r.size[id as usize])
    }

    fn retained(&self, id: u32) -> i64 {
        self.i.retained[id as usize]
    }

    fn loader_of_class(&self, class_id: u32) -> u32 {
        self.class_idx.get(&class_id).and_then(|&k| self.id_of(self.i.model.classes[k].loader)).unwrap_or(0)
    }

    /// `TopConsumers2Query`: a class counts under its loader, a class loader under itself, any other object under its
    /// class's loader.
    fn loader_of_object(&self, id: u32) -> u32 {
        if self.is_class(id) {
            self.loader_of_class(id)
        } else if self.loaders.contains(&id) {
            id
        } else {
            self.loader_of_class(self.i.r.class_of[id as usize])
        }
    }

    fn pct(&self, b: i64) -> String {
        if self.total == 0 {
            return "0%".to_string();
        }
        format!("{}%", one_decimal(b as f64 * 100.0 / self.total as f64))
    }
}

/// Control characters as MAT writes unprintable ones, `\u000a`, so that a name stays on one line of a table.
fn escape_controls(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for c in s.chars() {
        if c.is_control() {
            for unit in c.encode_utf16(&mut [0; 2]) {
                let _ = write!(out, "\\u{:04x}", unit);
            }
        } else {
            out.push(c);
        }
    }
    out
}

/// A number with one decimal, a half rounded up (Rust's `{:.1}` rounds 9.25 to 9.2, to even).
fn one_decimal(v: f64) -> String {
    format!("{:.1}", (v * 10.0).round() / 10.0)
}

/// Bytes with thousands separators and in binary units: "1,234,567 (1.2 MiB)".
fn bytes(b: i64) -> String {
    let units = ["KiB", "MiB", "GiB", "TiB"];
    let mut v = b as f64;
    let mut unit = "";
    for u in units {
        if v.abs() < 1024.0 {
            break;
        }
        v /= 1024.0;
        unit = u;
    }
    if unit.is_empty() {
        format!("{} B", thousands(b))
    } else {
        format!("{} B ({} {unit})", thousands(b), one_decimal(v))
    }
}

fn thousands(n: impl Into<i128>) -> String {
    let n: i128 = n.into();
    let digits = n.unsigned_abs().to_string();
    let mut out = String::new();
    for (k, c) in digits.chars().enumerate() {
        if k > 0 && (digits.len() - k) % 3 == 0 {
            out.push(',');
        }
        out.push(c);
    }
    if n < 0 {
        format!("-{out}")
    } else {
        out
    }
}

/// The package of a class name: the element's for an array, none for a primitive array or a class without one.
fn package(name: &str) -> &str {
    let element = name.trim_end_matches("[]");
    element.rfind('.').map_or("", |k| &element[..k])
}

/// A cell of a Markdown table: no pipes or line breaks.
fn cell(s: &str) -> String {
    s.replace('|', "\\|").replace('\n', " ")
}

pub fn write(path: &std::path::Path, i: &Input) -> std::io::Result<()> {
    let r = i.r;
    let class_idx: HashMap<u32, usize> = i
        .model
        .classes
        .iter()
        .enumerate()
        .filter_map(|(k, c)| {
            let id = r.new_id[c.id as usize];
            (id != u32::MAX).then_some((id, k))
        })
        .collect();
    let mut per_class: HashMap<u32, (u64, i64)> = (0..r.n)
        .into_par_iter()
        .fold(HashMap::new, |mut acc: HashMap<u32, (u64, i64)>, k| {
            let e = acc.entry(r.class_of[k]).or_default();
            e.0 += 1;
            e.1 += expand_size(r.size[k]);
            acc
        })
        .reduce(HashMap::new, merge_counts);
    for &(class_old, delta) in &r.huge {
        let c = r.new_id[class_old as usize];
        if c != u32::MAX {
            per_class.entry(c).or_default().1 += delta;
        }
    }
    let total: i64 = per_class.values().map(|v| v.1).sum();
    let mut ctx = Ctx { i, class_idx, loaders: HashSet::new(), per_class, total };
    ctx.loaders = ctx.class_idx.keys().map(|&c| ctx.loader_of_class(c)).collect();

    let mut out = String::new();
    header(&ctx, &mut out);
    overview(&ctx, &mut out);
    suspects(&ctx, &mut out);
    top_consumers(&ctx, &mut out);
    histogram(&ctx, &mut out);
    duplicate_strings(&ctx, &mut out);
    duplicate_classes(&ctx, &mut out);
    identical_objects(&ctx, &mut out);
    threads(&ctx, &mut out);
    std::fs::write(path, out)
}

fn merge_counts(mut a: HashMap<u32, (u64, i64)>, b: HashMap<u32, (u64, i64)>) -> HashMap<u32, (u64, i64)> {
    for (k, (c, s)) in b {
        let e = a.entry(k).or_default();
        e.0 += c;
        e.1 += s;
    }
    a
}

fn header(c: &Ctx, out: &mut String) {
    let _ = writeln!(out, "# Heap dump report: {}\n", c.i.dump_name);
    let _ = writeln!(
        out,
        "What Eclipse MAT's System Overview and Leak Suspects reports tell, with its duplicate strings and duplicate \
         classes (and identical objects, with --identical-objects), computed by hprof-indexer with MAT's rules.\n\n\
         How to read it:\n\n\
         - *Shallow* size: the object's own memory. *Retained* size: what would be freed if the object were collected, \
         i.e. the objects it alone keeps alive (those it dominates), itself included. Percentages are of the used heap.\n\
         - Only objects reachable from GC roots count, as in MAT; unreachable ones were removed (see Overview).\n\
         - Objects are named by class and address: `java.util.HashMap` @ 0x7f3a2c18. The MCP server's tools take these \
         addresses (path_to_gc_roots, object details, immediate_dominators...).\n\
         - The *dominator tree*: an object's parent is the one through which every path from the GC roots to it goes. \
         An object at its top level is held by GC roots, or by several objects none of which dominates it.\n"
    );
}

fn overview(c: &Ctx, out: &mut String) {
    let i = c.i;
    let m = i.model;
    let (removed, removed_bytes) = i.r.unreachable.as_ref().map_or((0u64, 0i64), |recs| {
        recs.iter().fold((0, 0), |(n, b), &(_, count, size)| (n + count as u64, b + size))
    });
    let created = i.dump.creation_ms;
    let _ = writeln!(out, "## Overview\n");
    let _ = writeln!(out, "| | |\n|---|---|");
    let _ = writeln!(out, "| Dump file | {} |", cell(i.dump_name));
    let _ = writeln!(out, "| File size | {} |", bytes(i.dump.file_len as i64));
    let _ = writeln!(out, "| Format | HPROF, {} |", i.dump.version);
    let _ = writeln!(out, "| Dump written | {} (UTC) |", utc(created));
    let _ = writeln!(out, "| Identifier size | {} bytes |", m.id_size);
    let _ = writeln!(out, "| Compressed references | {} |", if m.ref_size == 4 && m.id_size == 8 { "yes" } else { "no" });
    let _ = writeln!(out, "| Used heap (reachable objects) | {} |", bytes(c.total));
    let _ = writeln!(out, "| Objects (reachable) | {} |", thousands(i.r.n as u64));
    let _ = writeln!(out, "| Unreachable objects removed | {} using {} |", thousands(removed), bytes(removed_bytes));
    let _ = writeln!(out, "| Classes | {} |", thousands(c.class_idx.len() as u64));
    let _ = writeln!(out, "| Class loaders | {} |", thousands(c.loaders.len() as u64));
    let _ = writeln!(out, "| GC roots (objects) | {} |", thousands(i.gc_roots as u64));
    let _ = writeln!(out, "| Threads with a stack | {} |", thousands(i.dump.traces.len().saturating_sub(1) as u64));
    let props = c.system_properties();
    if let Some(props) = &props {
        let get = |k: &str| props.iter().find(|(key, _)| key == k).map(|(_, v)| v.as_str()).filter(|v| *v != "<null>");
        let join = |keys: &[&str]| keys.iter().filter_map(|k| get(k)).collect::<Vec<_>>().join(" ");
        for (label, keys) in [
            ("Java", &["java.vm.name", "java.runtime.version"][..]),
            ("Java vendor", &["java.vendor"][..]),
            ("Java home", &["java.home"][..]),
            ("Operating system", &["os.name", "os.version", "os.arch"][..]),
            ("Command", &["sun.java.command"][..]),
            ("Working directory", &["user.dir"][..]),
        ] {
            let v = join(keys);
            if !v.is_empty() {
                let _ = writeln!(out, "| {label} | {} |", cell(&v));
            }
        }
    }
    out.push('\n');
    if let Some(props) = props.filter(|p| !p.is_empty()) {
        let _ = writeln!(out, "### System properties\n");
        let _ = writeln!(out, "`java.lang.System.props`, {} entries, by key.\n", props.len());
        let _ = writeln!(out, "| Key | Value |\n|---|---|");
        for (k, v) in props {
            let _ = writeln!(out, "| `{}` | {} |", cell(&k), cell(&v.replace('\r', "\\r").replace('\n', "\\n")));
        }
        out.push('\n');
    }
}

/// Milliseconds since the epoch as "YYYY-MM-DD HH:MM:SS".
fn utc(ms: i64) -> String {
    let secs = ms.div_euclid(1000);
    let days = secs.div_euclid(86400);
    let rem = secs.rem_euclid(86400);
    // civil from days (Howard Hinnant's algorithm)
    let z = days + 719468;
    let era = z.div_euclid(146097);
    let doe = z - era * 146097;
    let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146096) / 365;
    let y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let mo = if mp < 10 { mp + 3 } else { mp - 9 };
    let y = if mo <= 2 { y + 1 } else { y };
    format!("{y:04}-{mo:02}-{d:02} {:02}:{:02}:{:02}", rem / 3600, rem % 3600 / 60, rem % 60)
}

/// A leak suspect: one big object, or the instances of a class among the top of the dominator tree.
enum Suspect {
    Single { id: u32, accumulation: Option<u32>, chain: Vec<u32> },
    Group { class: u32, instances: Vec<u32>, retained: i64, common: Option<CommonPath> },
}

/// MAT's common path of a class suspect's instances (`FindLeaksQuery.buildSuspectRecordGroupOfObjects`).
struct CommonPath {
    /// From the GC root down: each object, how many of the instances' paths go through it.
    steps: Vec<(u32, usize)>,
    /// The instances whose paths were searched, and those for which one was found.
    searched: usize,
    found: usize,
    accumulation: Option<u32>,
}

/// From the paths of a group's instances (root first), MAT's walk down the tree of paths: while the node most paths
/// go through has more than `GROUP_RATIO` of the instances, step down to its child with most paths, unless that child
/// reaches less than `BIG_DROP` of the node's retained size (the end objects' retained sizes), which makes the node
/// the accumulation point.
fn common_path(c: &Ctx, paths: &[Vec<u32>], searched: usize) -> CommonPath {
    let threshold = (GROUP_RATIO * searched as f64) as usize;
    let retained_end = |p: &Vec<u32>| c.retained(*p.last().unwrap());
    // the paths through the current node, and the depth of the node in them
    let mut through: Vec<&Vec<u32>> = paths.iter().collect();
    let mut steps = Vec::new();
    let mut depth = 0;
    // MultiplePathsFromGCRootsRecord.nextLevel: the objects at that depth of the paths, in the order MAT's
    // HashMapIntObject lists them, then Arrays.sort (stable) by the number of paths, the most first; so when several
    // have as many paths, the first is MAT's
    let group = |list: &[&Vec<u32>], depth: usize| -> Vec<(u32, usize, i64)> {
        let mut index: HashMap<u32, usize> = HashMap::new();
        let mut order = MatLongMap::new();
        let mut v: Vec<(u32, usize, i64)> = Vec::new();
        for p in list.iter().filter(|p| p.len() > depth) {
            let k = *index.entry(p[depth]).or_insert_with(|| {
                order.put(p[depth] as i64, v.len());
                v.push((p[depth], 0, 0));
                v.len() - 1
            });
            v[k].1 += 1;
            v[k].2 += retained_end(p);
        }
        let mut v: Vec<(u32, usize, i64)> = order.iter().map(|(_, &k)| v[k]).collect();
        v.sort_by(|a, b| b.1.cmp(&a.1));
        v
    };
    let mut level = group(&through, depth);
    let mut accumulation = None;
    while let Some(&(node, count, node_retained)) = level.first() {
        if count <= threshold {
            break;
        }
        steps.push((node, count));
        through.retain(|p| p.len() > depth && p[depth] == node);
        let children = group(&through, depth + 1);
        match children.first() {
            None => {
                accumulation = Some(node);
                break;
            }
            Some(&(_, _, child_retained)) if (child_retained as f64) / (node_retained as f64) < BIG_DROP => {
                accumulation = Some(node);
                break;
            }
            _ => {}
        }
        depth += 1;
        level = children;
    }
    CommonPath { steps, searched, found: paths.len(), accumulation }
}

/// `FindLeaksQuery.findAccumulationPoint`: down the biggest child while it retains at least `BIG_DROP` of its parent.
/// Returns the point and the chain from the object down to it.
fn accumulation_point(c: &Ctx, id: u32) -> (Option<u32>, Vec<u32>) {
    let mut chain = vec![id];
    let mut dominator = id;
    let mut dominator_retained = c.retained(id) as f64;
    let mut depth = 0;
    loop {
        let dominated = c.children(Some(dominator));
        if dominated.is_empty() {
            return (Some(dominator), chain);
        }
        if depth >= MAX_DEPTH {
            return (None, chain);
        }
        let first = dominated[0] as u32;
        let first_retained = c.retained(first) as f64;
        if first_retained / dominator_retained < BIG_DROP {
            return (Some(dominator), chain);
        }
        dominator = first;
        dominator_retained = first_retained;
        chain.push(first);
        depth += 1;
    }
}

fn suspects(c: &Ctx, out: &mut String) {
    let threshold = SUSPECT_PERCENT * c.total / 100;
    let top = c.children(None);
    let _ = writeln!(out, "## Leak suspects\n");
    let _ = writeln!(
        out,
        "MAT's rules (`find_leaks` as the Leak Suspects report runs it): a suspect is an object at the top of the \
         dominator tree that retains more than {SUSPECT_PERCENT}% of the used heap ({}), or, among the other objects \
         at the top, the instances of a class that together retain more than that. The *accumulation point* is where \
         the memory gathers: going down from the suspect through the biggest dominated object, the last one before \
         that object retains less than {:.0}% of its parent.\n",
        bytes(threshold),
        BIG_DROP * 100.0
    );
    let mut list: Vec<Suspect> = Vec::new();
    let mut k = 0;
    while k < top.len() && c.retained(top[k] as u32) > threshold {
        let id = top[k] as u32;
        let (accumulation, chain) = accumulation_point(c, id);
        list.push(Suspect::Single { id, accumulation, chain });
        k += 1;
    }
    let mut groups: HashMap<u32, (Vec<u32>, i64)> = HashMap::new();
    for &x in &top[k..] {
        let x = x as u32;
        let g = groups.entry(c.i.r.class_of[x as usize]).or_default();
        g.0.push(x);
        g.1 += c.retained(x);
    }
    let mut groups: Vec<(u32, Vec<u32>, i64)> =
        groups.into_iter().filter(|(_, (_, ret))| *ret > threshold).map(|(cl, (ids, ret))| (cl, ids, ret)).collect();
    groups.sort_by(|a, b| b.2.cmp(&a.2).then(a.0.cmp(&b.0)));
    for (class, instances, retained) in groups {
        let common = c.i.paths.map(|p| {
            // in id order, as SnapshotImpl.getHistogram lists a class's objects: the order of the paths decides which
            // of several objects with as many paths MAT takes
            let mut ids = instances.clone();
            ids.sort_unstable();
            let found: Vec<Vec<u32>> = p.from_roots(c.i.r.n, &ids).into_iter().flatten().collect();
            common_path(c, &found, instances.len())
        });
        list.push(Suspect::Group { class, instances, retained, common });
    }
    if list.is_empty() {
        let _ = writeln!(
            out,
            "No suspect: no object or class at the top of the dominator tree retains more than {SUSPECT_PERCENT}% of \
             the used heap. The biggest are under Top consumers.\n"
        );
        return;
    }
    let compositions = compositions(c, &list);
    for (n, s) in list.iter().enumerate() {
        match s {
            Suspect::Single { id, accumulation, chain } => {
                let id = *id;
                let _ = writeln!(
                    out,
                    "### Suspect {}: one instance retains {} ({})\n",
                    n + 1,
                    bytes(c.retained(id)),
                    c.pct(c.retained(id))
                );
                let _ = writeln!(out, "- Object: {}", c.obj(id));
                let _ = writeln!(out, "- Shallow size: {}", bytes(c.shallow(id)));
                match accumulation {
                    Some(a) if *a == id => {
                        let _ = writeln!(out, "- Accumulation point: the object itself");
                    }
                    Some(a) => {
                        let _ = writeln!(
                            out,
                            "- Accumulation point: {}, retaining {} ({}), {} levels down the dominator tree",
                            c.obj(*a),
                            bytes(c.retained(*a)),
                            c.pct(c.retained(*a)),
                            chain.len() - 1
                        );
                    }
                    None => {
                        let _ = writeln!(out, "- Accumulation point: none found within {MAX_DEPTH} levels");
                    }
                }
                if chain.len() > 2 {
                    let _ = writeln!(out, "\nFrom the suspect down to the accumulation point, each dominating the next:\n");
                    chain_list(c, chain, out);
                }
                let at = accumulation.unwrap_or(id);
                if let Some(p) = c.i.paths {
                    shortest_path(c, p, at, if at == id { "the suspect" } else { "the accumulation point" }, out);
                }
                dominated(c, at, out);
                composition(c, &compositions[n], c.retained(id), "the suspect", out);
            }
            Suspect::Group { class, instances, retained, common } => {
                let _ = writeln!(
                    out,
                    "### Suspect {}: {} instances of `{}` retain {} ({})\n",
                    n + 1,
                    thousands(instances.len() as u64),
                    c.class_name(*class),
                    bytes(*retained),
                    c.pct(*retained)
                );
                let _ = writeln!(
                    out,
                    "Each is at the top of the dominator tree: held by GC roots or by several objects. The biggest:\n"
                );
                let _ = writeln!(out, "| Object | Retained | Share |\n|---|---|---|");
                for &x in instances.iter().take(BIGGEST_INSTANCES) {
                    let _ = writeln!(out, "| {} | {} | {} |", cell(&c.obj(x)), bytes(c.retained(x)), c.pct(c.retained(x)));
                }
                out.push('\n');
                if let Some(common) = common {
                    common_path_text(c, common, out);
                }
                composition(c, &compositions[n], *retained, "these instances", out);
            }
        }
    }
}

fn shortest_path(c: &Ctx, p: &Paths, target: u32, what: &str, out: &mut String) {
    blank_line(out);
    let Some(steps) = p.shortest(target) else {
        let _ = writeln!(out, "No path from a GC root to {what} was found, without weak and soft references.\n");
        return;
    };
    if steps.len() == 1 {
        let types = p.root_types(target).unwrap_or_default();
        let _ = writeln!(out, "Path from a GC root: {what} is itself a GC root ({types}).\n");
        return;
    }
    let _ = writeln!(
        out,
        "Shortest path from a GC root to {what} ({} step{}), not through weak, soft or phantom references; each line is \
         referenced by the one above through the named field:\n",
        steps.len() - 1,
        if steps.len() == 2 { "" } else { "s" }
    );
    let line = |k: usize, s: &Step, steps: &[Step], out: &mut String| {
        let root = p.root_types(s.id).map(|t| format!(" — GC root: {t}")).unwrap_or_default();
        let via = if k == 0 { String::new() } else { format!("`{}` → ", steps[k - 1].via.join("`, `")) };
        let _ = writeln!(out, "{}. {via}{} (retains {}){root}", k + 1, c.obj(s.id), bytes(c.retained(s.id)));
    };
    if steps.len() <= MAX_PATH_STEPS {
        for (k, s) in steps.iter().enumerate() {
            line(k, s, &steps, out);
        }
    } else {
        let half = MAX_PATH_STEPS / 2;
        for (k, s) in steps.iter().enumerate().take(half) {
            line(k, s, &steps, out);
        }
        let _ = writeln!(out, "1. ... {} more steps ...", steps.len() - 2 * half);
        for (k, s) in steps.iter().enumerate().skip(steps.len() - half) {
            line(k, s, &steps, out);
        }
    }
    out.push('\n');
}

fn common_path_text(c: &Ctx, common: &CommonPath, out: &mut String) {
    let _ = writeln!(
        out,
        "Common path: the shortest paths from GC roots of the {} instances ({} found, not through weak, soft or \
         phantom references, as MAT finds them), followed from the root while more than {:.0}% of them go the same way \
         (MAT's rule):\n",
        thousands(common.searched as u64),
        thousands(common.found as u64),
        GROUP_RATIO * 100.0
    );
    if common.steps.is_empty() {
        let _ = writeln!(
            out,
            "Accumulation point: none. There is no common path: no GC root holds more than {:.0}% of them.\n",
            GROUP_RATIO * 100.0
        );
        return;
    }
    for (k, &(x, count)) in common.steps.iter().enumerate() {
        let root = if k == 0 { c.i.paths.and_then(|p| p.root_types(x)).map(|t| format!(" — GC root: {t}")).unwrap_or_default() } else { String::new() };
        let _ = writeln!(out, "{}. {} — on the path of {} instances{root}", k + 1, c.obj(x), thousands(count as u64));
    }
    match common.accumulation {
        Some(a) => {
            let _ = writeln!(out, "\nAccumulation point: {}, retaining {} ({}).", c.obj(a), bytes(c.retained(a)), c.pct(c.retained(a)));
        }
        None => {
            let _ = writeln!(out, "\nAccumulation point: none; below the last line the paths part.");
        }
    }
    out.push('\n');
}

fn chain_list(c: &Ctx, chain: &[u32], out: &mut String) {
    let row = |x: u32, out: &mut String| {
        let _ = writeln!(out, "1. {} retains {} ({})", c.obj(x), bytes(c.retained(x)), c.pct(c.retained(x)));
    };
    if chain.len() <= 2 * CHAIN_ENDS {
        for &x in chain {
            row(x, out);
        }
    } else {
        for &x in &chain[..CHAIN_ENDS] {
            row(x, out);
        }
        let _ = writeln!(out, "1. ... {} more levels ...", chain.len() - 2 * CHAIN_ENDS);
        for &x in &chain[chain.len() - CHAIN_ENDS..] {
            row(x, out);
        }
    }
    out.push('\n');
}

/// Ends the text so far with one empty line.
fn blank_line(out: &mut String) {
    while out.ends_with("\n\n") {
        out.pop();
    }
    out.push_str(if out.ends_with('\n') { "\n" } else { "\n\n" });
}

/// The biggest objects that an object dominates directly.
fn dominated(c: &Ctx, at: u32, out: &mut String) {
    let kids = c.children(Some(at));
    if kids.is_empty() {
        blank_line(out);
        return;
    }
    blank_line(out);
    let _ = writeln!(
        out,
        "What the accumulation point holds: it directly dominates {} objects; the biggest:\n",
        thousands(kids.len() as u64)
    );
    let _ = writeln!(out, "| Object | Retained | Share |\n|---|---|---|");
    for &x in kids.iter().take(DOMINATED_ROWS) {
        let x = x as u32;
        let _ = writeln!(out, "| {} | {} | {} |", cell(&c.obj(x)), bytes(c.retained(x)), c.pct(c.retained(x)));
    }
    out.push('\n');
}

/// The classes of what each suspect retains (its subtrees of the dominator tree), by shallow size: in one pass over
/// the objects in preorder, each object belongs to its nearest marked ancestor, a suspect, an accumulation point or
/// an instance of a group suspect, whose counts the suspect's adds up.
fn compositions(c: &Ctx, list: &[Suspect]) -> Vec<HashMap<u32, (u64, i64)>> {
    let r = c.i.r;
    // owners: per suspect, its own and (for a single object) its accumulation point's
    let mut marks: HashMap<u32, u16> = HashMap::new();
    let mut owner_of_suspect: Vec<Vec<u16>> = Vec::new();
    let mut next = 0u16;
    for s in list {
        let mut owners = Vec::new();
        match s {
            Suspect::Single { id, accumulation, .. } => {
                marks.insert(*id, next);
                owners.push(next);
                next += 1;
                if let Some(a) = accumulation.filter(|a| a != id) {
                    marks.insert(a, next);
                    owners.push(next);
                    next += 1;
                }
            }
            Suspect::Group { instances, .. } => {
                for &x in instances {
                    marks.insert(x, next);
                }
                owners.push(next);
                next += 1;
            }
        }
        owner_of_suspect.push(owners);
    }
    let mut marked = vec![0u64; r.n.div_ceil(64)];
    for &x in marks.keys() {
        marked[x as usize / 64] |= 1 << (x % 64);
    }
    let n = r.n;
    let mut owner = vec![u16::MAX; n + 1];
    for w in 1..=n {
        let x = r.vertex[w];
        owner[w] = if marked[x as usize / 64] & (1 << (x % 64)) != 0 { marks[&x] } else { owner[c.i.idom[w] as usize] };
    }
    let per_owner: HashMap<(u16, u32), (u64, i64)> = (1..n + 1)
        .into_par_iter()
        .with_min_len(1 << 14)
        .fold(HashMap::new, |mut acc: HashMap<(u16, u32), (u64, i64)>, w| {
            if owner[w] != u16::MAX {
                let x = r.vertex[w] as usize;
                let e = acc.entry((owner[w], r.class_of[x])).or_default();
                e.0 += 1;
                e.1 += expand_size(r.size[x]);
            }
            acc
        })
        .reduce(HashMap::new, |mut a, b| {
            for (k, (cnt, s)) in b {
                let e = a.entry(k).or_default();
                e.0 += cnt;
                e.1 += s;
            }
            a
        });
    owner_of_suspect
        .iter()
        .map(|owners| {
            let mut m: HashMap<u32, (u64, i64)> = HashMap::new();
            for (&(o, class), &(cnt, s)) in &per_owner {
                if owners.contains(&o) {
                    let e = m.entry(class).or_default();
                    e.0 += cnt;
                    e.1 += s;
                }
            }
            m
        })
        .collect()
}

fn composition(c: &Ctx, by_class: &HashMap<u32, (u64, i64)>, retained: i64, what: &str, out: &mut String) {
    let mut rows: Vec<(&u32, &(u64, i64))> = by_class.iter().collect();
    rows.sort_by(|a, b| b.1 .1.cmp(&a.1 .1).then(a.0.cmp(b.0)));
    let _ = writeln!(
        out,
        "What {what} retain{} is made of, by class (the shallow sizes add up to the retained size):\n",
        if what == "the suspect" { "s" } else { "" }
    );
    let _ = writeln!(out, "| Class | Objects | Shallow size | Share of what is retained |\n|---|---|---|---|");
    for (class, &(count, shallow)) in rows.iter().take(COMPOSITION_ROWS) {
        let share = if retained > 0 { shallow as f64 * 100.0 / retained as f64 } else { 0.0 };
        let _ = writeln!(
            out,
            "| `{}` | {} | {} | {}% |",
            cell(c.class_name(**class)),
            thousands(count),
            bytes(shallow),
            one_decimal(share)
        );
    }
    if rows.len() > COMPOSITION_ROWS {
        let _ = writeln!(out, "| ... {} more classes | | | |", rows.len() - COMPOSITION_ROWS);
    }
    out.push('\n');
}

fn top_consumers(c: &Ctx, out: &mut String) {
    let threshold = CONSUMER_PERCENT * c.total / 100;
    let top = c.children(None);
    let _ = writeln!(out, "## Top consumers\n");
    let _ = writeln!(
        out,
        "MAT's `top_consumers`: the objects at the top of the dominator tree, alone and grouped by class, by class \
         loader and by package, those retaining more than {CONSUMER_PERCENT}% of the used heap ({}).\n",
        bytes(threshold)
    );

    let _ = writeln!(out, "### Biggest objects\n");
    let big: Vec<u32> = top.iter().map(|&x| x as u32).take_while(|&x| c.retained(x) > threshold).collect();
    if big.is_empty() {
        let _ = writeln!(out, "None over {CONSUMER_PERCENT}%.\n");
    } else {
        let _ = writeln!(out, "| Object | Shallow | Retained | Share |\n|---|---|---|---|");
        for &x in &big {
            let _ = writeln!(
                out,
                "| {} | {} | {} | {} |",
                cell(&c.obj(x)),
                bytes(c.shallow(x)),
                bytes(c.retained(x)),
                c.pct(c.retained(x))
            );
        }
        out.push('\n');
    }

    let mut by_class: HashMap<u32, (u64, i64)> = HashMap::new();
    let mut by_loader: HashMap<u32, (u64, i64)> = HashMap::new();
    let mut by_package: HashMap<String, (u64, i64)> = HashMap::new();
    for &x in top {
        let x = x as u32;
        let ret = c.retained(x);
        let class = c.i.r.class_of[x as usize];
        let e = by_class.entry(class).or_default();
        e.0 += 1;
        e.1 += ret;
        let e = by_loader.entry(c.loader_of_object(x)).or_default();
        e.0 += 1;
        e.1 += ret;
        // every enclosing package counts it
        let pkg = package(c.class_name(class));
        let mut prefix = String::new();
        for part in pkg.split('.').filter(|p| !p.is_empty()) {
            if !prefix.is_empty() {
                prefix.push('.');
            }
            prefix.push_str(part);
            let e = by_package.entry(prefix.clone()).or_default();
            e.0 += 1;
            e.1 += ret;
        }
        if pkg.is_empty() {
            let e = by_package.entry("(no package)".to_string()).or_default();
            e.0 += 1;
            e.1 += ret;
        }
    }

    let _ = writeln!(out, "### Biggest classes\n");
    let mut rows: Vec<(u32, u64, i64)> =
        by_class.into_iter().filter(|(_, v)| v.1 > threshold).map(|(k, v)| (k, v.0, v.1)).collect();
    rows.sort_by(|a, b| b.2.cmp(&a.2).then(a.0.cmp(&b.0)));
    if rows.is_empty() {
        let _ = writeln!(out, "None over {CONSUMER_PERCENT}%.\n");
    } else {
        let _ = writeln!(out, "| Class | Objects at the top | Retained | Share |\n|---|---|---|---|");
        for (class, count, ret) in rows {
            let _ = writeln!(out, "| `{}` | {} | {} | {} |", cell(c.class_name(class)), thousands(count), bytes(ret), c.pct(ret));
        }
        out.push('\n');
    }

    let _ = writeln!(out, "### Biggest class loaders\n");
    let mut rows: Vec<(u32, u64, i64)> =
        by_loader.into_iter().filter(|(_, v)| v.1 > threshold).map(|(k, v)| (k, v.0, v.1)).collect();
    rows.sort_by(|a, b| b.2.cmp(&a.2).then(a.0.cmp(&b.0)));
    if rows.is_empty() {
        let _ = writeln!(out, "None over {CONSUMER_PERCENT}%.\n");
    } else {
        let _ = writeln!(out, "| Class loader | Objects at the top | Retained | Share |\n|---|---|---|---|");
        for (loader, count, ret) in rows {
            let _ = writeln!(out, "| {} | {} | {} | {} |", cell(&c.obj(loader)), thousands(count), bytes(ret), c.pct(ret));
        }
        out.push('\n');
    }

    let _ = writeln!(out, "### Biggest packages\n");
    let mut rows: Vec<(String, u64, i64)> =
        by_package.into_iter().filter(|(_, v)| v.1 > threshold).map(|(k, v)| (k, v.0, v.1)).collect();
    // as a tree: each package after its parent
    rows.sort_by(|a, b| a.0.cmp(&b.0));
    if rows.is_empty() {
        let _ = writeln!(out, "None over {CONSUMER_PERCENT}%.\n");
    } else {
        let _ = writeln!(out, "Each package includes its subpackages; indented under its parent.\n");
        for (pkg, count, ret) in rows {
            let depth = pkg.matches('.').count();
            let _ = writeln!(
                out,
                "{}- `{pkg}`: {} ({}), {} objects at the top",
                "  ".repeat(depth),
                bytes(ret),
                c.pct(ret),
                thousands(count)
            );
        }
        out.push('\n');
    }
}

fn histogram(c: &Ctx, out: &mut String) {
    let mut rows: Vec<(u32, u64, i64, i64)> = c
        .class_idx
        .keys()
        .map(|&class| {
            let (count, shallow) = c.per_class.get(&class).copied().unwrap_or((0, 0));
            (class, count, shallow, c.i.class_retained.get(&class).copied().unwrap_or(0))
        })
        .collect();
    rows.sort_by(|a, b| b.3.cmp(&a.3).then(b.2.cmp(&a.2)).then(a.0.cmp(&b.0)));
    let _ = writeln!(out, "## Class histogram\n");
    let _ = writeln!(
        out,
        "The {HISTOGRAM_ROWS} classes whose instances retain the most, of {}. *Retained* is MAT's approximate retained \
         size of all the class's instances together (as its histogram shows it): at least that much would be freed if \
         they were all collected.\n",
        thousands(rows.len() as u64)
    );
    let _ = writeln!(out, "| Class | Objects | Shallow size | Retained size | Share |\n|---|---|---|---|---|");
    for (class, count, shallow, ret) in rows.iter().take(HISTOGRAM_ROWS) {
        let _ = writeln!(
            out,
            "| `{}` | {} | {} | {} | {} |",
            cell(c.class_name(*class)),
            thousands(*count),
            bytes(*shallow),
            bytes(*ret),
            c.pct(*ret)
        );
    }
    out.push('\n');
}

/// Strings of equal values, all of them rather than MAT's sample of 100: each string's characters are hashed where
/// they lie in the dump, in parallel, and strings of an equal hash are then grouped by their characters.
fn duplicate_strings(c: &Ctx, out: &mut String) {
    use std::hash::{Hash, Hasher};
    let Some(h) = c.i.heap else { return };
    let r = c.i.r;
    let string_classes: HashSet<u32> =
        c.class_idx.keys().copied().filter(|&k| c.class_name(k) == "java.lang.String").collect();
    if string_classes.is_empty() {
        return;
    }
    let mut keyed: Vec<(u64, u32)> = (0..r.n as u32)
        .into_par_iter()
        .filter(|&id| string_classes.contains(&r.class_of[id as usize]))
        .map(|id| {
            // a string whose characters are not in the dump has no value: MAT groups those together, as null; the
            // others by MAT's name of them, which is cut after 1024 characters
            let mut hasher = std::collections::hash_map::DefaultHasher::new();
            h.string_chars(id).map(|(k, b)| crate::heap::mat_name(k, b)).hash(&mut hasher);
            (hasher.finish(), id)
        })
        .collect();
    let strings = keyed.len();
    keyed.par_sort_unstable();
    let runs: Vec<&[(u64, u32)]> = keyed.chunk_by(|a, b| a.0 == b.0).filter(|run| run.len() > 1).collect();
    // (freed by keeping one, retained by all, copies, the first string)
    let mut groups: Vec<(i64, i64, usize, u32)> = runs
        .par_iter()
        .flat_map_iter(|run| {
            let mut by_value: HashMap<_, Vec<u32>> = HashMap::new();
            for &(_, id) in *run {
                by_value.entry(h.string_chars(id).map(|(k, b)| crate::heap::mat_name(k, b))).or_default().push(id);
            }
            by_value.into_values().filter(|ids| ids.len() > 1).map(|ids| {
                let all: i64 = ids.iter().map(|&id| c.retained(id)).sum();
                let most = ids.iter().map(|&id| c.retained(id)).max().unwrap_or(0);
                (all - most, all, ids.len(), *ids.iter().min().unwrap())
            })
        })
        .collect();
    groups.sort_by(|a, b| b.0.cmp(&a.0).then(b.2.cmp(&a.2)).then(a.3.cmp(&b.3)));
    let copies: usize = groups.iter().map(|g| g.2).sum();
    let freed: i64 = groups.iter().map(|g| g.0).sum();
    let _ = writeln!(out, "## Duplicate strings\n");
    let _ = writeln!(
        out,
        "{} strings; {} of them hold one of {} values that more than one string holds. Keeping one string of each \
         value would free about {} ({} of the heap): what the other strings retain, with their character arrays \
         unless strings share them.\n",
        thousands(strings as u64),
        thousands(copies as u64),
        thousands(groups.len() as u64),
        bytes(freed),
        c.pct(freed)
    );
    let listed: Vec<_> = groups.iter().filter(|g| g.2 >= DUPLICATE_MIN).take(DUPLICATE_ROWS).collect();
    if listed.is_empty() {
        let _ = writeln!(out, "No value is held by {DUPLICATE_MIN} strings or more.\n");
        return;
    }
    let _ = writeln!(
        out,
        "The values held by {DUPLICATE_MIN} strings or more (as MAT's Component Report lists them), by what keeping \
         one string would free; one of the strings, for the server's tools:\n"
    );
    let _ = writeln!(out, "| Value | Strings | Retained by all | Freed by keeping one | One of them |\n|---|---|---|---|---|");
    for &&(freed, all, n, first) in &listed {
        let value = match h.string_chars(first) {
            Some((k, b)) => format!("\"{}\"", cell(&escape_controls(&decode(k, b, NAME_CHARS)).replace('`', "'"))),
            None => "<null>".to_string(),
        };
        let _ = writeln!(
            out,
            "| {} | {} | {} | {} | 0x{:x} |",
            value,
            thousands(n as u64),
            bytes(all),
            bytes(freed),
            c.i.addrs[first as usize]
        );
    }
    out.push('\n');
}

/// An instance and the hash of its class and field values: 12 bytes, as there is one for almost every object.
#[derive(Clone, Copy)]
#[repr(C, packed(4))]
struct Keyed {
    hash: u64,
    id: u32,
}

/// A hash of a few dozen bytes; strong enough, as instances of an equal hash are compared byte for byte.
fn fx_hash(class: u32, data: &[u8]) -> u64 {
    const K: u64 = 0x517c_c1b7_2722_0a95;
    let mut h = ((class as u64) << 32 | data.len() as u64).wrapping_mul(K);
    let mut words = data.chunks_exact(8);
    for w in &mut words {
        h = (h.rotate_left(5) ^ u64::from_le_bytes(w.try_into().unwrap())).wrapping_mul(K);
    }
    for &b in words.remainder() {
        h = (h.rotate_left(5) ^ b as u64).wrapping_mul(K);
    }
    h ^ (h >> 29)
}

/// Instances of the same class with the same value in every field: their bytes in the dump are equal, a reference
/// being equal when it is to the same object. Strings have their own section; arrays, `java.lang.Class` instances
/// (the primitive types' classes) and classes without instance fields (all of whose instances are alike, such as
/// `new Object()` locks) are left out.
fn identical_objects(c: &Ctx, out: &mut String) {
    let Some(h) = c.i.heap else { return };
    if !c.i.identical {
        let _ = writeln!(
            out,
            "## Identical objects\n\nNot looked for: `--identical-objects` adds the instances of a class with the same \
             field values, and what keeping one of each would free.\n"
        );
        return;
    }
    let r = c.i.r;
    let classes: HashSet<u32> = c
        .class_idx
        .keys()
        .copied()
        .filter(|&k| h.has_fields(k) && !c.class_name(k).ends_with("[]"))
        // a string is in Duplicate strings; a java.lang.Class instance (int.class...) is its identity
        .filter(|&k| !matches!(c.class_name(k), "java.lang.String" | "java.lang.Class"))
        .collect();
    let mut keyed: Vec<Keyed> = (0..r.n as u32)
        .into_par_iter()
        .filter(|&id| classes.contains(&r.class_of[id as usize]))
        .filter_map(|id| Some(Keyed { hash: fx_hash(r.class_of[id as usize], h.instance_data(id)?), id }))
        .collect();
    keyed.par_sort_unstable_by_key(|k| (k.hash, k.id));
    let runs: Vec<&[Keyed]> = keyed.chunk_by(|a, b| ({ a.hash }) == ({ b.hash })).filter(|run| run.len() > 1).collect();
    // (freed by keeping one, objects alike, the first, its class)
    let mut groups: Vec<(i64, usize, u32, u32)> = runs
        .par_iter()
        .flat_map_iter(|run| {
            let mut alike: HashMap<(u32, &[u8]), Vec<u32>> = HashMap::new();
            for k in *run {
                let id = k.id;
                if let Some(data) = h.instance_data(id) {
                    alike.entry((r.class_of[id as usize], data)).or_default().push(id);
                }
            }
            alike.into_iter().filter(|(_, ids)| ids.len() > 1).map(|((class, _), ids)| {
                let first = *ids.iter().min().unwrap();
                ((ids.len() as i64 - 1) * c.shallow(first), ids.len(), first, class)
            })
        })
        .collect();
    drop(keyed);
    groups.sort_by(|a, b| b.0.cmp(&a.0).then(b.1.cmp(&a.1)).then(a.2.cmp(&b.2)));
    let _ = writeln!(out, "## Identical objects\n");
    if groups.is_empty() {
        let _ = writeln!(out, "No two objects of a class have the same field values.\n");
        return;
    }
    let copies: u64 = groups.iter().map(|g| g.1 as u64 - 1).sum();
    let freed: i64 = groups.iter().map(|g| g.0).sum();
    let _ = writeln!(
        out,
        "{} objects are copies of another object of their class, of {} distinct values: the same class and the same \
         value in every field, a reference being the same when it is to the same object. Keeping one object of each \
         value would free about {} ({} of the heap), where the application can share them: not objects it changes, \
         compares by identity or locks on. Strings are in Duplicate strings; arrays, and classes without instance \
         fields, are left out.\n",
        thousands(copies),
        thousands(groups.len() as u64),
        bytes(freed),
        c.pct(freed)
    );
    // class: (copies, values, freed)
    let mut by_class: HashMap<u32, (u64, u64, i64)> = HashMap::new();
    for g in &groups {
        let e = by_class.entry(g.3).or_default();
        e.0 += g.1 as u64 - 1;
        e.1 += 1;
        e.2 += g.0;
    }
    let mut rows: Vec<(u32, (u64, u64, i64))> = by_class.into_iter().collect();
    rows.sort_by(|a, b| b.1 .2.cmp(&a.1 .2).then(a.0.cmp(&b.0)));
    let _ = writeln!(out, "By class, the {IDENTICAL_CLASS_ROWS} where keeping one of each would free the most:\n");
    let _ = writeln!(out, "| Class | Instances | Copies | Distinct values copied | Freed by keeping one of each |\n|---|---|---|---|---|");
    for (class, (n, values, freed)) in rows.iter().take(IDENTICAL_CLASS_ROWS) {
        let _ = writeln!(
            out,
            "| `{}` | {} | {} | {} | {} |",
            cell(c.class_name(*class)),
            thousands(c.per_class.get(class).map_or(0, |v| v.0)),
            thousands(*n),
            thousands(*values),
            bytes(*freed)
        );
    }
    out.push('\n');
    let _ = writeln!(out, "The {IDENTICAL_VALUE_ROWS} values whose copies would free the most, with one of the objects:\n");
    let _ = writeln!(out, "| Object | Objects alike | Freed by keeping one | Fields |\n|---|---|---|---|");
    for &(freed, n, first, _) in groups.iter().take(IDENTICAL_VALUE_ROWS) {
        let fields = h.fields(first);
        let mut shown: Vec<String> =
            fields.iter().take(IDENTICAL_FIELDS).map(|(name, v)| format!("{name}={}", value_text(c, *v))).collect();
        if fields.len() > IDENTICAL_FIELDS {
            shown.push(format!("and {} more", fields.len() - IDENTICAL_FIELDS));
        }
        let _ = writeln!(out, "| {} | {} | {} | {} |", cell(&c.obj(first)), thousands(n as u64), bytes(freed), cell(&shown.join(", ")));
    }
    out.push('\n');
}

/// A field's value as Java writes it; a reference as the object (a string with its text), short.
fn value_text(c: &Ctx, v: Value) -> String {
    match v {
        Value::Obj(None) => "null".to_string(),
        Value::Obj(Some(x)) => match c.i.heap.filter(|h| h.class_name(x) == "java.lang.String").and_then(|h| h.string(x, FIELD_CHARS)) {
            Some(text) => format!("\"{}\"", escape_controls(&text).replace('`', "'")),
            None => format!("{} @ 0x{:x}", short_name(c.class_name(c.i.r.class_of[x as usize])), c.i.addrs[x as usize]),
        },
        Value::Prim(ty, bits) => match ty {
            4 => (bits != 0).to_string(),
            5 => format!("'{}'", escape_controls(&char::from_u32(bits as u32).unwrap_or('\u{fffd}').to_string())),
            6 => f32::from_bits(bits as u32).to_string(),
            7 => f64::from_bits(bits).to_string(),
            8 => (bits as u8 as i8).to_string(),
            9 => (bits as u16 as i16).to_string(),
            10 => (bits as u32 as i32).to_string(),
            _ => (bits as i64).to_string(),
        },
    }
}

/// A class name without its package.
fn short_name(name: &str) -> &str {
    let element = name.trim_end_matches("[]");
    element.rfind('.').map_or(name, |k| &name[k + 1..])
}

/// MAT's Duplicate Classes: classes of the same name defined by more than one class loader.
fn duplicate_classes(c: &Ctx, out: &mut String) {
    let mut by_name: HashMap<&str, Vec<u32>> = HashMap::new();
    for &class in c.class_idx.keys() {
        by_name.entry(c.class_name(class)).or_default().push(class);
    }
    let mut rows: Vec<(&str, Vec<u32>)> = by_name.into_iter().filter(|(_, ids)| ids.len() > 1).collect();
    rows.sort_by(|a, b| b.1.len().cmp(&a.1.len()).then(a.0.cmp(b.0)));
    let _ = writeln!(out, "## Duplicate classes\n");
    if rows.is_empty() {
        let _ = writeln!(out, "No class name is defined by more than one class loader.\n");
        return;
    }
    let _ = writeln!(
        out,
        "{} class names are each defined by more than one class loader (MAT's Duplicate Classes), {} classes in all. \
         Many copies of an application's classes are the mark of class loaders that are not freed, as when an \
         application is redeployed.\n",
        thousands(rows.len() as u64),
        thousands(rows.iter().map(|r| r.1.len() as u64).sum::<u64>())
    );
    let _ = writeln!(out, "| Class | Classes | Instances | Class loaders |\n|---|---|---|---|");
    for (name, mut ids) in rows.into_iter().take(DUPLICATE_CLASS_ROWS) {
        ids.sort_unstable();
        let instances: u64 = ids.iter().map(|k| c.per_class.get(k).map_or(0, |v| v.0)).sum();
        let mut loaders: Vec<u32> = ids.iter().map(|&k| c.loader_of_class(k)).collect();
        loaders.sort_unstable();
        loaders.dedup();
        let mut shown: Vec<String> = loaders.iter().take(DUPLICATE_LOADERS).map(|&l| c.obj(l)).collect();
        if loaders.len() > DUPLICATE_LOADERS {
            shown.push(format!("and {} more", loaders.len() - DUPLICATE_LOADERS));
        }
        let _ = writeln!(
            out,
            "| `{}` | {} | {} | {} |",
            cell(name),
            ids.len(),
            thousands(instances),
            cell(&shown.join(", "))
        );
    }
    out.push('\n');
}

fn threads(c: &Ctx, out: &mut String) {
    let i = c.i;
    let mut threads: Vec<(u32, u32, Vec<u64>)> = Vec::new(); // (thread id, serial, frames)
    for (_, trace) in i.dump.traces.iter() {
        let Some(&addr) = i.model.thread2id.get(&trace.thread_serial) else { continue };
        let Some(id) = c.id_of(addr) else { continue };
        threads.push((id, trace.thread_serial, trace.frames.clone()));
    }
    let _ = writeln!(out, "## Threads\n");
    if threads.is_empty() {
        let _ = writeln!(out, "The dump has no thread stacks.\n");
        return;
    }
    threads.sort_by(|a, b| c.retained(b.0).cmp(&c.retained(a.0)).then(a.0.cmp(&b.0)));
    let _ = writeln!(
        out,
        "{} threads, by retained size (what each thread object keeps alive alone; objects its stack holds count only \
         if nothing else holds them).\n",
        thousands(threads.len() as u64)
    );
    let _ = writeln!(out, "| Thread | State | Daemon | Retained | Share | Stack frames |\n|---|---|---|---|---|---|");
    for (id, _, frames) in threads.iter().take(THREAD_ROWS) {
        let (state, daemon) = c.thread_state(*id);
        let _ = writeln!(
            out,
            "| {} | {} | {} | {} | {} | {} |",
            cell(&c.obj(*id)),
            state.unwrap_or("?"),
            daemon.map_or("?", |d| if d { "yes" } else { "no" }),
            bytes(c.retained(*id)),
            c.pct(c.retained(*id)),
            frames.len()
        );
    }
    if threads.len() > THREAD_ROWS {
        let _ = writeln!(out, "| ... {} more threads | | | | | |", threads.len() - THREAD_ROWS);
    }
    out.push('\n');
    for (id, serial, frames) in threads.iter().take(THREAD_DETAILS) {
        let _ = writeln!(out, "### Thread {}\n", c.obj(*id));
        let _ = writeln!(out, "Retains {} ({}).\n", bytes(c.retained(*id)), c.pct(c.retained(*id)));
        // locals by frame
        let mut locals: HashMap<i32, Vec<u32>> = HashMap::new();
        if let Some(list) = i.model.thread2locals.get(serial) {
            for &(addr, frame) in list {
                if let Some(x) = c.id_of(addr) {
                    locals.entry(frame).or_default().push(x);
                }
            }
        }
        out.push_str("```\n");
        for (k, &f) in frames.iter().enumerate().take(MAX_FRAMES) {
            let _ = writeln!(out, "at {}", frame_text(i.dump, f).unwrap_or_else(|| "?".to_string()));
            if let Some(xs) = locals.get_mut(&(k as i32)) {
                xs.sort_by(|a, b| c.retained(*b).cmp(&c.retained(*a)).then(a.cmp(b)));
                xs.dedup();
                for &x in xs.iter().take(LOCALS_PER_FRAME) {
                    let _ = writeln!(out, "    local {} retains {}", c.obj(x).replace('`', ""), bytes(c.retained(x)));
                }
                if xs.len() > LOCALS_PER_FRAME {
                    let _ = writeln!(out, "    ... {} more locals", xs.len() - LOCALS_PER_FRAME);
                }
            }
        }
        if frames.len() > MAX_FRAMES {
            let _ = writeln!(out, "... {} more frames", frames.len() - MAX_FRAMES);
        }
        out.push_str("```\n\n");
    }
}
