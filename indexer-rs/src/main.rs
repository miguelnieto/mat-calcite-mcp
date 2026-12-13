mod analysis;
mod fail;
mod hprof;
mod matcol;
mod matindex;
mod model;
mod parse;

use fail::{Fail, Res};
use std::fs::File;
use std::path::{Path, PathBuf};
use std::time::Instant;

const USAGE: &str = "usage: hprof-indexer <dump.hprof> [--out PREFIX] [--model] [--threads N]

Writes the index files Eclipse MAT builds when it first opens an HPROF heap dump, except the master .index:
idx, o2c, a2s, o2hprof, outbound, inbound, domIn, domOut, o2ret and threads.

  --out      path prefix of the files (default: the dump's path without its extension, and a dot, as MAT)
  --model    also write PREFIXrsmodel: classes, GC roots and threads, from which the Java side writes the master
             index (see src/model.rs)
  --threads  worker threads (default: all cores)

Exit status: 0 done, 1 error, 2 usage, 3 a dump this indexer does not handle but MAT's own parser may.";

fn peak_rss_gb() -> f64 {
    std::fs::read_to_string("/proc/self/status")
        .ok()
        .and_then(|s| s.lines().find(|l| l.starts_with("VmHWM:"))?.split_whitespace().nth(1)?.parse::<f64>().ok())
        .map_or(0.0, |kb| kb / 1024.0 / 1024.0)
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

fn main() {
    let mut args = std::env::args().skip(1);
    let (mut path, mut prefix, mut with_model) = (None, None, false);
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
    if let Err(e) = run(&path, &prefix, with_model) {
        eprintln!("{e}");
        std::process::exit(match e {
            Fail::Unsupported(_) => 3,
            Fail::Bad(_) => 1,
        });
    }
}

fn run(path: &Path, prefix: &str, with_model: bool) -> Res<()> {
    let start = Instant::now();
    let mut last = start;
    let mut phase = |name: &str| {
        let now = Instant::now();
        println!("{:8.1}s  {name}  (peak RSS {:.1} GB)", (now - last).as_secs_f64(), peak_rss_gb());
        last = now;
    };
    let file = File::open(path)?;
    // SAFETY: the dump must not change while it is read.
    let data = unsafe { memmap2::Mmap::map(&file)? };
    let _ = data.advise(memmap2::Advice::Sequential);
    let dump = parse::open(&data)?;
    phase("read the record headers");

    let model = parse::model(&dump, &mut phase)?;
    let objects = parse::objects(&dump, &model, &data, &mut phase)?;
    let root_ids: Vec<u32> = {
        let lookup = parse::Lookup::new(&model.addrs);
        let mut ids: Vec<u32> = model.roots.iter().filter_map(|r| lookup.get(r.addr)).collect();
        ids.sort_unstable();
        ids.dedup();
        ids
    };
    let n0 = model.addrs.len();
    let r = analysis::clean(&model.addrs, objects, &root_ids, &mut phase);
    let n = r.n as u64;
    let file = |suffix: &str| PathBuf::from(format!("{prefix}{suffix}"));

    std::thread::scope(|s| -> Res<()> {
        // Files that need nothing more, while the inbound references and dominators are computed
        let early = s.spawn(|| -> std::io::Result<()> {
            matindex::write_long_index(&file("idx.index"), n, |i| r.addrs[i as usize] as i64)?;
            matindex::write_int_index(&file("o2c.index"), n, |i| r.class_of[i as usize] as i32)?;
            matindex::write_int_index(&file("a2s.index"), n, |i| {
                let i = i as usize;
                if r.is_array[i / 64] & (1 << (i % 64)) != 0 {
                    r.size[i]
                } else {
                    0
                }
            })?;
            matindex::write_long_index(&file("o2hprof.index"), n, |i| r.position[i as usize] as i64)?;
            matindex::write_sorted_1n(&file("outbound.index"), &r.offsets, |e| r.targets[e as usize] as i32)?;
            if let Some(threads) = parse::threads_file(&dump, &model) {
                std::fs::write(file("threads"), threads)?;
            }
            Ok(())
        });
        let inb = analysis::inbound(&r);
        phase("inbound references");
        let class_retained = std::thread::scope(|s2| -> Res<Option<std::collections::HashMap<u32, i64>>> {
            let late = s2.spawn(|| matindex::write_sorted_1n(&file("inbound.index"), &inb.offsets, |e| inb.refs[e as usize] as i32));
            let idom = analysis::dominators(&r, &inb);
            phase("dominator tree");
            let t = analysis::dom_tree(&r, &idom, &mut phase);
            matindex::write_int_index(&file("domIn.index"), n, |i| t.dom_in[i as usize])?;
            matindex::write_array_1n(&file("domOut.index"), t.out_body.len() as u64, |p| t.out_body[p as usize], n + 1, |j| t.out_header[j as usize])?;
            // what is left needs memory of its own: free what is written
            let retained = t.retained;
            let class_retained: Option<std::collections::HashMap<u32, i64>> = with_model.then(|| {
                let mut classes: Vec<u32> = model.classes.iter().map(|c| r.new_id[c.id as usize]).filter(|&c| c != u32::MAX).collect();
                classes.sort_unstable();
                let jlc = r.new_id[model.classes[model.java_lang_class].id as usize];
                let sizes = analysis::class_retained(&r, &idom, &retained, &classes, jlc);
                phase("retained size of each class's instances");
                classes.into_iter().zip(sizes).collect()
            });
            drop(idom);
            matindex::write_long_index(&file("o2ret.index"), n, |i| retained[i as usize])?;
            late.join().unwrap()?;
            Ok(class_retained)
        })?;
        if let Some(class_retained) = class_retained {
            model::write(&file("rsmodel"), &dump, &model, &r, &inb, &class_retained)?;
        }
        early.join().unwrap()?;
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
