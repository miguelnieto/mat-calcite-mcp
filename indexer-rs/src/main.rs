mod analysis;
mod fail;
mod heap;
mod hprof;
mod matcol;
mod huge;
mod lowmem;
mod matindex;
mod model;
mod report;
mod parse;
mod paths;

use fail::{Fail, Res};
use analysis::Located;

#[global_allocator]
static ALLOCATOR: huge::HugePages = huge::HugePages;
use std::collections::HashMap;
use std::sync::Arc;
use std::fs::File;
use std::path::{Path, PathBuf};
use std::time::Instant;

const USAGE: &str = "usage: hprof-indexer <dump.hprof> [--out PREFIX] [--model] [--report [--identical-objects]] [--threads N]
       [--low-memory] [--no-memory-check]

Writes the index files Eclipse MAT builds when it first opens an HPROF heap dump, except the master .index:
idx, o2c, a2s, o2hprof, outbound, inbound, domIn, domOut, o2ret and threads.

  --out      path prefix of the files (default: the dump's path without its extension, and a dot, as MAT)
  --report   also write PREFIXreport.md: what MAT's System Overview and Leak Suspects reports tell, as one Markdown
             file (see src/report.rs)
  --identical-objects
             with --report: also find the instances of a class with the same field values (12 bytes per instance
             while they are grouped, about a second for 40 million objects)
  --model    also write PREFIXrsmodel: classes, GC roots and threads, from which the Java side writes the master
             index (see src/model.rs)
  --threads  worker threads (default: all cores)
  --low-memory
             index even when the memory available is less than the indexing needs (about 80 bytes per object), as
             long as the system's free swap makes up the rest: slower, the more so the more comes from swap and the
             slower its disk. Without it the indexer stops, once it has counted the objects, when the memory is short
  --no-memory-check
             index whatever the memory and swap available look like (the system may then stop the indexer partway)

Exit status: 0 done, 1 error, 2 usage, 3 a dump this indexer does not handle but MAT's own parser may, 4 not enough
memory or disk (found before the work that needs it).";

/// A field of /proc/self/status in GB (Linux; 0 elsewhere).
fn status_gb(field: &str) -> f64 {
    std::fs::read_to_string("/proc/self/status")
        .ok()
        .and_then(|s| s.lines().find(|l| l.starts_with(field))?.split_whitespace().nth(1)?.parse::<f64>().ok())
        .map_or(0.0, |kb| kb / 1024.0 / 1024.0)
}

/// The most memory of the program's own (not the dump's pages, which the kernel can drop and read again) seen since
/// the last phase, in KB: sampled, as Linux keeps no such peak.
static PEAK_ANON_KB: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

fn sample_anon() {
    std::thread::spawn(|| loop {
        let kb = (status_gb("RssAnon:") * 1024.0 * 1024.0) as u64;
        PEAK_ANON_KB.fetch_max(kb, std::sync::atomic::Ordering::Relaxed);
        std::thread::sleep(std::time::Duration::from_millis(20));
    });
}

/// MAT's prefix for a dump's index files: the path without the extension, and a dot.
fn default_prefix(dump: &Path) -> String {
    let name = dump.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
    let stem = match name.rfind('.') {
        Some(p) => name[..=p].to_string(),
        None => format!("{name}."),
    };
    dump.with_file_name(stem).to_string_lossy().into_owned()
}

/// How the memory is checked: with swap (--low-memory), or not at all (--no-memory-check).
struct Room {
    low_memory: bool,
    check: bool,
}

fn main() {
    let mut args = std::env::args().skip(1);
    let (mut path, mut prefix, mut with_model, mut with_report, mut identical) = (None, None, false, false, false);
    let (mut low_memory, mut check) = (false, true);
    while let Some(a) = args.next() {
        let mut value = || {
            args.next().unwrap_or_else(|| {
                eprintln!("{a} needs a value\n{USAGE}");
                std::process::exit(2)
            })
        };
        match a.as_str() {
            "--threads" => {
                let n: usize = value().parse().unwrap_or_else(|_| {
                    eprintln!("--threads takes a number");
                    std::process::exit(2)
                });
                rayon::ThreadPoolBuilder::new().num_threads(n).build_global().unwrap();
            }
            "--out" => prefix = Some(value()),
            "--model" => with_model = true,
            "--report" => with_report = true,
            "--identical-objects" => identical = true,
            "--low-memory" => low_memory = true,
            "--no-memory-check" => check = false,
            "-h" | "--help" => {
                println!("{USAGE}");
                return;
            }
            _ if a.starts_with('-') => {
                eprintln!("unknown option {a}\n{USAGE}");
                std::process::exit(2);
            }
            _ => path = Some(PathBuf::from(a)),
        }
    }
    let Some(path) = path else {
        eprintln!("{USAGE}");
        std::process::exit(2);
    };
    let prefix = prefix.unwrap_or_else(|| default_prefix(&path));
    if identical && !with_report {
        eprintln!("--identical-objects needs --report\n{USAGE}");
        std::process::exit(2);
    }
    if let Err(e) = run(&path, &prefix, with_model, with_report, identical, Room { low_memory, check }) {
        eprintln!("{e}");
        std::process::exit(match e {
            Fail::Unsupported(_) => 3,
            Fail::Bad(_) => 1,
            Fail::NoRoom(_) => 4,
        });
    }
}

/// Whether the disk and the memory are enough for `objects` objects: checked once they are counted, before the work
/// that needs the memory (see [`lowmem`]).
fn check_room(objects: u64, prefix: &str, room: &Room) -> Res<()> {
    let dir = match Path::new(prefix).parent() {
        Some(p) if !p.as_os_str().is_empty() => p.to_path_buf(),
        _ => PathBuf::from("."),
    };
    let index = objects * lowmem::INDEX_BYTES_PER_OBJECT;
    if let Some(free) = lowmem::free_disk(&dir) {
        if free < index {
            return Err(Fail::NoRoom(format!(
                "the index files of {objects} objects need about {} on the disk of {}, which has {} free",
                lowmem::gb(index),
                dir.display(),
                lowmem::gb(free)
            )));
        }
    }
    if !room.check {
        return Ok(());
    }
    // what the program holds already counts toward its peak (not under a test's figures, which stand for all of it)
    let held = if std::env::var_os("HPROF_INDEXER_TEST_MEMORY").is_some() {
        0
    } else {
        (status_gb("RssAnon:") * (1u64 << 30) as f64) as u64
    };
    let need = (objects * lowmem::BYTES_PER_OBJECT).saturating_sub(held);
    match lowmem::decide(objects, need, lowmem::available(), lowmem::swap(), room.low_memory) {
        lowmem::Verdict::Fits => Ok(()),
        lowmem::Verdict::Swap(short) => {
            println!("low memory: about {} is to come from swap, which makes the indexing slower", lowmem::gb(short));
            Ok(())
        }
        lowmem::Verdict::Refuse(why) => Err(Fail::NoRoom(why)),
    }
}

fn run(path: &Path, prefix: &str, with_model: bool, with_report: bool, identical: bool, room: Room) -> Res<()> {
    let start = Instant::now();
    let mut last = start;
    sample_anon();
    let mut phase = |name: &str| {
        let now = Instant::now();
        let anon = status_gb("RssAnon:");
        let peak = PEAK_ANON_KB.swap(0, std::sync::atomic::Ordering::Relaxed) as f64 / 1024.0 / 1024.0;
        println!(
            "{:8.1}s  {name}  (memory {:.1} GB, at most {:.1} GB; dump pages {:.1} GB; peak RSS {:.1} GB)",
            (now - last).as_secs_f64(),
            anon,
            peak.max(anon),
            status_gb("RssFile:"),
            status_gb("VmHWM:")
        );
        last = now;
    };
    let file = File::open(path)?;
    // SAFETY: the dump must not change while it is read.
    let data = unsafe { memmap2::Mmap::map(&file)? };
    // the whole dump is read in order (memmap2 has madvise on Unix only)
    #[cfg(unix)]
    let _ = data.advise(memmap2::Advice::Sequential);
    let dump = parse::open(&data)?;
    phase("read the record headers");

    let mut model = parse::model(&dump, &mut phase)?;
    check_room(model.addrs.len() as u64, prefix, &room)?;
    let objects = parse::objects(&dump, &model, &data, &mut phase)?;
    let root_ids: Vec<u32> = {
        let lookup = parse::Lookup::new(&model.addrs);
        let mut ids: Vec<u32> = model.roots.iter().filter_map(|r| lookup.get(r.addr)).collect();
        ids.sort_unstable();
        ids.dedup();
        ids
    };
    let old_ids = with_model.then(|| model::OldIds::new(&model));
    let n0 = model.addrs.len();
    // Memory is what limits the size of a dump this handles, so each array goes as soon as it is done with
    let addrs = std::mem::take(&mut model.addrs);
    let (r, graph, dfs, located) = analysis::clean(addrs, objects, &root_ids, &mut phase);
    let n = r.n as u64;
    let file = |suffix: &str| PathBuf::from(format!("{prefix}{suffix}"));
    let (r, model, dump, file) = (&r, &model, &dump, &file);

    std::thread::scope(|s| -> Res<()> {
        // Files that need nothing more, while the inbound references and dominators are computed
        // the report names objects by address: then they are kept
        let Located { addrs, position } = located;
        let addrs = Arc::new(addrs);
        let report_addrs = with_report.then(|| Arc::clone(&addrs));
        let early = s.spawn(move || -> std::io::Result<()> {
            matindex::write_long_index(&file("idx.index"), n, |i| addrs[i as usize] as i64)?;
            drop(addrs);
            matindex::write_long_index(&file("o2hprof.index"), n, |i| position[i as usize] as i64)?;
            drop(position);
            matindex::write_int_index(&file("o2c.index"), n, |i| r.class_of[i as usize] as i32)?;
            matindex::write_int_index(&file("a2s.index"), n, |i| {
                let i = i as usize;
                if r.is_array[i / 64] & (1 << (i % 64)) != 0 {
                    r.size[i]
                } else {
                    0
                }
            })?;
            if let Some(threads) = parse::threads_file(dump, model) {
                std::fs::write(file("threads"), threads)?;
            }
            Ok(())
        });
        let graph = Arc::new(graph);
        let outbound = {
            let g = Arc::clone(&graph);
            s.spawn(move || matindex::write_sorted_1n(&file("outbound.index"), &g.offsets, |e| g.targets[e as usize] as i32))
        };
        let inb = Arc::new(analysis::inbound(r.n, &graph));
        phase("inbound references");
        outbound.join().unwrap()?;
        drop(graph);

        let late = {
            let inb = Arc::clone(&inb);
            s.spawn(move || matindex::write_sorted_1n(&file("inbound.index"), &inb.offsets, |e| inb.refs[e as usize] as i32))
        };
        let preds = analysis::predecessors(r, &dfs, &inb);
        let class_keys = with_model.then(|| model::class_keys(model, r, &inb));
        phase("predecessors in depth-first order");
        late.join().unwrap()?;
        drop(inb);
        phase("wait for the inbound index");
        let idom = analysis::dominators(r, dfs, preds);
        phase("dominator tree");

        let analysis::DomTree { dom_in, retained, out_body, out_header } = analysis::dom_tree(r, &idom, &mut phase);
        matindex::write_int_index(&file("domIn.index"), n, |i| dom_in[i as usize])?;
        drop(dom_in);
        matindex::write_array_1n(&file("domOut.index"), out_body.len() as u64, |p| out_body[p as usize], n + 1, |j| out_header[j as usize] as u64)?;
        // the report walks the dominator tree
        let (out_body, out_header) = if with_report { (out_body, out_header) } else { (Vec::new(), Vec::new()) };
        matindex::write_long_index(&file("o2ret.index"), n, |i| retained[i as usize])?;
        let class_retained: Option<HashMap<u32, i64>> = (with_model || with_report).then(|| {
            let mut classes: Vec<u32> = model.classes.iter().map(|c| r.new_id[c.id as usize]).filter(|&c| c != u32::MAX).collect();
            classes.sort_unstable();
            let jlc = r.new_id[model.classes[model.java_lang_class].id as usize];
            let sizes = analysis::class_retained(r, &idom, &retained, &classes, jlc);
            phase("retained size of each class's instances");
            classes.into_iter().zip(sizes).collect()
        });
        if let (Some(old_ids), Some(class_keys), Some(class_retained)) = (&old_ids, &class_keys, &class_retained) {
            model::write(&file("rsmodel"), dump, model, old_ids, r, class_keys, class_retained)?;
        }
        // the report reads objects through o2hprof.index
        early.join().unwrap()?;
        if let (Some(addrs), Some(class_retained)) = (&report_addrs, &class_retained) {
            let heap = match matindex::LongIndexReader::open(&file("o2hprof.index")) {
                Ok(o2hprof) => Some(heap::Heap::new(&data, dump, model, r, addrs, o2hprof)),
                Err(e) => {
                    eprintln!("the report has no field values: {e}");
                    None
                }
            };
            let paths = heap.as_ref().and_then(|h| match matindex::SortedListsReader::open(&file("inbound.index")) {
                Ok(inbound) => {
                    let id_of = |a: u64| addrs.binary_search(&a).ok().map(|k| k as u32);
                    let mut roots: HashMap<u32, i32> = HashMap::new();
                    for root in &model.roots {
                        if let Some(x) = id_of(root.addr) {
                            *roots.entry(x).or_default() |= root.ty;
                        }
                    }
                    let locals = model
                        .thread_locals
                        .iter()
                        .filter_map(|(t, list)| Some((id_of(*t)?, list.iter().filter_map(|l| id_of(l.addr)).collect())))
                        .collect();
                    match matindex::SortedListsReader::open(&file("outbound.index")) {
                        Ok(outbound) => Some(paths::Paths::new(h, inbound, outbound, roots, locals)),
                        Err(e) => {
                            eprintln!("the report has no paths from GC roots: {e}");
                            None
                        }
                    }
                }
                Err(e) => {
                    eprintln!("the report has no paths from GC roots: {e}");
                    None
                }
            });
            let dump_name = path.file_name().map_or_else(|| path.to_string_lossy(), |f| f.to_string_lossy());
            report::write(
                &file("report.md"),
                &report::Input {
                    dump_name: &dump_name,
                    dump,
                    model,
                    r,
                    addrs,
                    retained: &retained,
                    idom: &idom,
                    out_body: &out_body,
                    out_header: &out_header,
                    class_retained,
                    gc_roots: root_ids.len(),
                    heap: heap.as_ref(),
                    paths: paths.as_ref(),
                    identical,
                },
            )?;
            phase("heap report");
        }
        drop(idom);
        Ok(())
    })?;
    phase("write the index files");
    println!("{:8.1}s  TOTAL", start.elapsed().as_secs_f64());
    let used: i64 = r.size.iter().map(|&s| matcol::expand_size(s)).sum();
    println!(
        "\nobjects: {n} ({} unreachable removed), classes: {}, GC roots: {}, used heap: {used} bytes, reference size: {}, alignment: {}",
        n0 - r.n,
        model.classes.iter().filter(|c| r.new_id[c.id as usize] != u32::MAX).count(),
        root_ids.len(),
        model.ref_size,
        model.object_align
    );
    Ok(())
}
