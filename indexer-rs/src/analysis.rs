//! What MAT computes after reading the dump: the removal of unreachable objects (`GarbageCleaner`), the inbound
//! references (`InboundWriter`'s order), and the dominator tree with retained sizes (`DominatorTree`), following the
//! Java `FastParser`, whose files match MAT's byte for byte.

use crate::matcol::{expand_size, sort_desc, sort_int};
use crate::parse::Objects;
use rayon::prelude::*;
use std::collections::HashMap;
use std::sync::atomic::{AtomicU32, Ordering::Relaxed};

const NONE: u32 = u32::MAX;

struct SharedMut<T>(*mut T);
unsafe impl<T> Sync for SharedMut<T> {}
unsafe impl<T> Send for SharedMut<T> {}

#[inline]
fn bit(bits: &[u64], i: usize) -> bool {
    bits[i / 64] & (1 << (i % 64)) != 0
}

/// The reachable objects, renumbered from 0 in address order, as MAT's index files hold them: what is needed to the
/// end. What is needed only for a while is apart ([`Graph`], [`Dfs`], [`Located`]), to be freed when done with.
pub struct Reachable {
    pub n: usize,
    /// Old (pre-cleaning) id to new id, NONE if unreachable.
    pub new_id: Vec<u32>,
    pub class_of: Vec<u32>,
    pub size: Vec<i32>,
    pub is_array: Vec<u64>,
    /// The object of each depth-first preorder number (from 1; 0 is the virtual root).
    pub vertex: Vec<u32>,
    /// The unreachable objects by class (old id): count and shallow size, in the order of MAT's histogram of them;
    /// None when every object is reachable.
    pub unreachable: Option<Vec<(u32, u32, i64)>>,
    /// See [`Objects::huge`]
    pub huge: Vec<(u32, i64)>,
}

/// The outbound references of each object: `targets[offsets[i]..offsets[i + 1]]`, its class first.
pub struct Graph {
    pub offsets: Vec<u64>,
    pub targets: Vec<u32>,
}

/// The depth-first search from the GC roots, for the dominators: each object's preorder number, the number of each
/// number's tree parent, and the GC roots.
pub struct Dfs {
    pub pre: Vec<u32>,
    pub parent: Vec<u32>,
    pub is_root: Vec<u64>,
}

/// Each object's address and position in the dump, for two files.
pub struct Located {
    pub addrs: Vec<u64>,
    pub position: Vec<u64>,
}

/// `GarbageCleaner.PARALLEL_CHUNK_SIZE`
const GC_CHUNK: usize = 16 * 1024 * 1024;

/// The iteration order of `new HashMap<Integer, ?>(initial_capacity)` after putting `keys` in order: by bucket,
/// then by insertion within a bucket.
fn hash_map_order(keys: &[u32], initial_capacity: i32) -> Vec<u32> {
    let mut capacity: i32 = if initial_capacity <= 1 { 1 } else { (1i32 << (31 - (initial_capacity - 1).leading_zeros())).wrapping_shl(1) };
    if capacity <= 0 || capacity > (1 << 30) {
        capacity = 1 << 30;
    }
    while capacity < (1 << 30) && keys.len() as i64 > (capacity as f32 * 0.75f32) as i64 {
        capacity <<= 1;
    }
    let mask = capacity - 1;
    let mut order: Vec<usize> = (0..keys.len()).collect();
    order.sort_by_key(|&k| ((((keys[k] as i32) ^ ((keys[k] >> 16) as i32)) & mask), k));
    order.into_iter().map(|k| keys[k]).collect()
}

/// `GarbageCleaner.createHistogramOfUnreachableObjects`'s order: per-chunk maps merged, in chunk order, into a map
/// sized for all objects (as the Java `FastParser.histogramOrder`).
fn histogram_order(chunk_keys: &[Vec<u32>], chunk_lengths: &[usize], n0: usize) -> Vec<u32> {
    let mut seen = std::collections::HashSet::new();
    let mut all = Vec::new();
    for (keys, &len) in chunk_keys.iter().zip(chunk_lengths) {
        for k in hash_map_order(keys, len as i32) {
            if seen.insert(k) {
                all.push(k);
            }
        }
    }
    hash_map_order(&all, n0 as i32)
}

/// Depth-first search from the roots, in id order.
/// Asks the processor to start loading the cache line of `p`: the sequential graph walks wait on memory, one random
/// read after another, and reads known ahead can be in flight together.
#[inline(always)]
fn prefetch<T>(p: &T) {
    #[cfg(target_arch = "x86_64")]
    // SAFETY: a prefetch only hints; it does not fault
    unsafe {
        std::arch::x86_64::_mm_prefetch(p as *const T as *const i8, std::arch::x86_64::_MM_HINT_T0)
    }
    #[cfg(not(target_arch = "x86_64"))]
    let _ = p;
}

/// A depth-first search from the GC roots: each object's preorder number, the object of each number, and the number of
/// each one's tree parent. It cannot be parallel and waits on memory: while it checks one reference, it starts
/// loading what the checks of the next few read, which do not depend on this one. (Pushing all of an object's
/// references at once, to load what all their checks read together, was faster on randomly linked heaps and slower
/// on orderly ones, and its stack can grow to all the references.)
fn depth_first(n0: usize, roots: &[u32], offsets: &[u64], targets: &[u32]) -> (Vec<u32>, Vec<u32>, Vec<u32>) {
    let mut pre = vec![NONE; n0];
    let mut vertex = vec![NONE];
    let mut parent = vec![0u32];
    let mut stack: Vec<(u32, u64)> = Vec::new();
    for &root in roots {
        if pre[root as usize] != NONE {
            continue;
        }
        pre[root as usize] = vertex.len() as u32;
        vertex.push(root);
        parent.push(0);
        stack.push((root, offsets[root as usize]));
        while let Some(top) = stack.last_mut() {
            let (v, e) = *top;
            if e == offsets[v as usize + 1] {
                stack.pop();
                continue;
            }
            top.1 = e + 1;
            // the checks of the references ahead do not wait on this one: start loading what they read
            const AHEAD: u64 = 4;
            if e + AHEAD < offsets[v as usize + 1] {
                let ahead = targets[(e + AHEAD) as usize] as usize;
                prefetch(&pre[ahead]);
                prefetch(&offsets[ahead]);
            }
            let t = targets[e as usize];
            if pre[t as usize] == NONE {
                pre[t as usize] = vertex.len() as u32;
                vertex.push(t);
                parent.push(pre[v as usize]);
                let start = offsets[t as usize];
                stack.push((t, start));
                for a in start..offsets[t as usize + 1].min(start + AHEAD) {
                    let ahead = targets[a as usize] as usize;
                    prefetch(&pre[ahead]);
                    prefetch(&offsets[ahead]);
                }
            }
        }
    }
    (pre, vertex, parent)
}

/// Finds the reachable objects and renumbers them, in place: the kept objects only move down, so each array is
/// compacted where it is, rather than copied, which would need the memory of both.
pub fn clean(mut addrs: Vec<u64>, o: Objects, root_ids: &[u32], phase: &mut dyn FnMut(&str)) -> (Reachable, Graph, Dfs, Located) {
    let Objects { mut class_of, mut size, is_array: old_is_array, mut position, mut offsets, mut targets, huge } = o;
    let n0 = addrs.len();
    let mut roots = root_ids.to_vec();
    roots.sort_unstable();
    roots.dedup();
    let (mut pre, mut vertex, parent) = depth_first(n0, &roots, &offsets, &targets);
    let n = vertex.len() - 1;
    phase(&format!("find the objects reachable from the GC roots ({} of {})", n, n0));

    let unreachable = if n < n0 {
        let mut totals: HashMap<u32, (u32, i64)> = HashMap::new();
        let (mut chunk_keys, mut chunk_lengths) = (Vec::new(), Vec::new());
        for start in (0..n0).step_by(GC_CHUNK) {
            let end = (start + GC_CHUNK).min(n0);
            let mut keys = Vec::new();
            let mut in_chunk = std::collections::HashSet::new();
            for i in start..end {
                if pre[i] == NONE {
                    let c = class_of[i];
                    if in_chunk.insert(c) {
                        keys.push(c);
                    }
                    let t = totals.entry(c).or_insert((0, 0));
                    t.0 += 1;
                    t.1 += expand_size(size[i]);
                }
            }
            chunk_keys.push(keys);
            chunk_lengths.push(end - start);
        }
        Some(histogram_order(&chunk_keys, &chunk_lengths, n0).into_iter().map(|c| (c, totals[&c].0, totals[&c].1)).collect())
    } else {
        None
    };

    let mut new_id = vec![NONE; n0];
    let mut j = 0u32;
    for i in 0..n0 {
        if pre[i] != NONE {
            new_id[i] = j;
            j += 1;
        }
    }
    // The references of reachable objects are to reachable objects; those of the others are dropped below
    targets.par_iter_mut().with_min_len(1 << 16).for_each(|t| *t = new_id[*t as usize]);
    let mut is_array = vec![0u64; n.div_ceil(64)];
    let (mut k, mut written, mut start) = (0usize, 0u64, 0u64);
    for i in 0..n0 {
        // offsets[i + 1] is still the old one: what is written so far ends at k <= i
        let end = offsets[i + 1];
        if pre[i] != NONE {
            if written != start {
                targets.copy_within(start as usize..end as usize, written as usize);
            }
            written += end - start;
            addrs[k] = addrs[i];
            class_of[k] = new_id[class_of[i] as usize];
            size[k] = size[i];
            position[k] = position[i];
            pre[k] = pre[i];
            if bit(&old_is_array, i) {
                is_array[k / 64] |= 1 << (k % 64);
            }
            k += 1;
            offsets[k] = written;
        }
        start = end;
    }
    drop(old_is_array);
    fn shrink<T>(v: &mut Vec<T>, len: usize) {
        v.truncate(len);
        v.shrink_to_fit();
    }
    shrink(&mut addrs, n);
    shrink(&mut class_of, n);
    shrink(&mut size, n);
    shrink(&mut position, n);
    shrink(&mut pre, n);
    shrink(&mut offsets, n + 1);
    shrink(&mut targets, written as usize);
    vertex[1..].par_iter_mut().for_each(|v| *v = new_id[*v as usize]);
    let mut is_root = vec![0u64; n.div_ceil(64)];
    for &r in &roots {
        let k = new_id[r as usize] as usize;
        is_root[k / 64] |= 1 << (k % 64);
    }
    phase("renumber the reachable objects");
    (
        Reachable { n, new_id, class_of, size, is_array, vertex, unreachable, huge },
        Graph { offsets, targets },
        Dfs { pre, parent, is_root },
        Located { addrs, position },
    )
}

/// Inbound references in `InboundWriter`'s order: for each object, first the objects whose class it is (in id
/// order), then its other referrers in id order. Also the number of the first kind.
pub struct Inbound {
    pub offsets: Vec<u64>,
    pub refs: Vec<u32>,
    pub pseudo: Vec<u32>,
}

pub fn inbound(n: usize, g: &Graph) -> Inbound {
    let (off, tg) = (&g.offsets, &g.targets);
    let count: Vec<AtomicU32> = (0..n).map(|_| AtomicU32::new(0)).collect();
    (0..n).into_par_iter().with_min_len(1 << 14).for_each(|i| {
        for e in off[i] + 1..off[i + 1] {
            count[tg[e as usize] as usize].fetch_add(1, Relaxed);
        }
    });
    // Class references: counted per chunk of referrers, then each chunk fills its part, in referrer order
    let chunk = (n / (rayon::current_num_threads() * 8)).max(1 << 16);
    let chunks: Vec<(usize, usize)> = (0..n).step_by(chunk).map(|a| (a, (a + chunk).min(n))).collect();
    let per_chunk: Vec<HashMap<u32, u32>> = chunks
        .par_iter()
        .map(|&(a, b)| {
            let mut m: HashMap<u32, u32> = HashMap::new();
            for i in a..b {
                *m.entry(tg[off[i] as usize]).or_default() += 1;
            }
            m
        })
        .collect();
    let mut pseudo = vec![0u32; n];
    let mut cursors: Vec<HashMap<u32, u32>> = Vec::with_capacity(chunks.len());
    for m in &per_chunk {
        let mut cur = HashMap::with_capacity(m.len());
        for (&c, &k) in m {
            cur.insert(c, pseudo[c as usize]);
            pseudo[c as usize] += k;
        }
        cursors.push(cur);
    }
    drop(per_chunk);
    let mut offsets = vec![0u64; n + 1];
    for t in 0..n {
        offsets[t + 1] = offsets[t] + count[t].load(Relaxed) as u64 + pseudo[t] as u64;
    }
    let mut refs = vec![0u32; offsets[n] as usize];
    {
        let shared = SharedMut(refs.as_mut_ptr());
        chunks.par_iter().zip(cursors.into_par_iter()).for_each(|(&(a, b), mut cur)| {
            let shared = &shared;
            for i in a..b {
                let c = tg[off[i] as usize];
                let k = cur.get_mut(&c).unwrap();
                // SAFETY: the chunks' cursors give each its own slots
                unsafe { *shared.0.add((offsets[c as usize] + *k as u64) as usize) = i as u32 };
                *k += 1;
            }
        });
    }
    count.par_iter().for_each(|c| c.store(0, Relaxed));
    {
        let shared = SharedMut(refs.as_mut_ptr());
        (0..n).into_par_iter().with_min_len(1 << 14).for_each(|i| {
            let shared = &shared;
            for e in off[i] + 1..off[i + 1] {
                let t = tg[e as usize] as usize;
                let k = count[t].fetch_add(1, Relaxed) as u64;
                // SAFETY: each slot is claimed by one atomic increment
                unsafe { *shared.0.add((offsets[t] + pseudo[t] as u64 + k) as usize) = i as u32 };
            }
        });
    }
    // sort the other referrers of each object
    {
        let shared = SharedMut(refs.as_mut_ptr());
        (0..n).into_par_iter().with_min_len(1 << 12).for_each(|t| {
            let shared = &shared;
            let (from, to) = ((offsets[t] + pseudo[t] as u64) as usize, offsets[t + 1] as usize);
            if to - from > 1 {
                // SAFETY: disjoint ranges
                let s = unsafe { std::slice::from_raw_parts_mut(shared.0.add(from), to - from) };
                s.sort_unstable();
            }
        });
    }
    Inbound { offsets, refs, pseudo }
}

/// The predecessors of each node of the depth-first tree, by preorder number, for the dominators: their numbers,
/// at `pred[off[w]..off[w + 1]]` for number w. A GC root has none (only the virtual root, as in the Java
/// `Dominators`), and is marked in `root`.
pub struct Preds {
    off: Vec<u64>,
    pred: Vec<u32>,
    root: Vec<u64>,
}

/// The inbound references rewritten for the dominators, in parallel: so that their loop, which cannot be parallel,
/// reads its predecessors in order rather than at random.
pub fn predecessors(r: &Reachable, dfs: &Dfs, inb: &Inbound) -> Preds {
    let n = r.n;
    let is_root = |w: usize| bit(&dfs.is_root, r.vertex[w] as usize);
    let counts: Vec<u64> = (0..n + 1)
        .into_par_iter()
        .with_min_len(1 << 14)
        .map(|w| {
            let id = r.vertex[w] as usize;
            if w == 0 || is_root(w) {
                0
            } else {
                inb.offsets[id + 1] - inb.offsets[id]
            }
        })
        .collect();
    let mut off = vec![0u64; n + 2];
    for w in 0..=n {
        off[w + 1] = off[w] + counts[w];
    }
    drop(counts);
    let mut pred = vec![0u32; off[n + 1] as usize];
    {
        let shared = SharedMut(pred.as_mut_ptr());
        let off = &off;
        (1..n + 1).into_par_iter().with_min_len(1 << 12).for_each(|w| {
            let shared = &shared;
            let id = r.vertex[w] as usize;
            let at = off[w] as usize;
            for (k, e) in (off[w]..off[w + 1]).zip(inb.offsets[id]..) {
                let _ = k;
                // SAFETY: each number writes its own range
                unsafe { *shared.0.add(at + (k - off[w]) as usize) = dfs.pre[inb.refs[e as usize] as usize] };
            }
        });
    }
    let mut root = vec![0u64; (n + 1).div_ceil(64)];
    for w in 1..=n {
        if is_root(w) {
            root[w / 64] |= 1 << (w % 64);
        }
    }
    Preds { off, pred, root }
}

/// What the dominators' loop reads of a node at once, in one cache line rather than four arrays.
#[derive(Clone, Copy)]
#[repr(C, align(16))]
struct Node {
    ancestor: u32,
    label: u32,
    semi: u32,
    parent: u32,
}

/// Immediate dominators by Semi-NCA, as the Java `Dominators`: a GC root has only the virtual root as predecessor.
/// Returns the immediate dominator of each preorder number.
pub fn dominators(r: &Reachable, dfs: Dfs, p: Preds) -> Vec<u32> {
    let n = r.n + 1;
    let Dfs { pre, parent, is_root } = dfs;
    drop(pre);
    drop(is_root);
    let mut node: Vec<Node> =
        (0..n).into_par_iter().map(|w| Node { ancestor: parent[w], label: w as u32, semi: w as u32, parent: parent[w] }).collect();
    drop(parent);
    let Preds { off, pred, root } = p;
    // how many predecessors ahead to start loading
    const AHEAD: usize = 8;
    let mut path: Vec<u32> = Vec::with_capacity(64);
    for w in (1..n).rev() {
        if bit(&root, w) {
            node[w].semi = 0;
            continue;
        }
        let linked = (w + 1) as u32;
        let mut best = node[w].parent;
        // last to first: the numbers go down, and so, from one node to the next, do the predecessors' places
        for e in (off[w] as usize..off[w + 1] as usize).rev() {
            if e >= AHEAD {
                prefetch(&node[pred[e - AHEAD] as usize]);
            }
            let v = pred[e];
            let mut x = v;
            if node[x as usize].ancestor >= linked {
                path.clear();
                while node[x as usize].ancestor >= linked {
                    path.push(x);
                    x = node[x as usize].ancestor;
                }
                let mut top = x;
                let mut top_label = node[x as usize].label;
                while let Some(y) = path.pop() {
                    node[y as usize].ancestor = node[top as usize].ancestor;
                    if node[top_label as usize].semi < node[node[y as usize].label as usize].semi {
                        node[y as usize].label = top_label;
                    } else {
                        top_label = node[y as usize].label;
                    }
                    top = y;
                }
            }
            best = best.min(node[node[v as usize].label as usize].semi);
        }
        node[w].semi = best;
    }
    drop(pred);
    drop(off);
    // the dominator of w is the nearest ancestor of it at or above its semidominator; those before w are final
    let mut idom = vec![0u32; n];
    for w in 1..n {
        let (mut d, semi) = (node[w].parent, node[w].semi);
        while d > semi {
            d = idom[d as usize];
        }
        idom[w] = d;
    }
    idom
}

/// The dominator files' contents: dominator of each object (domIn), retained sizes (o2ret), and the dominated
/// objects of the virtual root and of each object, biggest first (domOut), as one body with its header.
pub struct DomTree {
    pub dom_in: Vec<i32>,
    pub retained: Vec<i64>,
    pub out_body: Vec<i32>,
    /// Where each list starts in `out_body`: below 2^32, as there are fewer than 2^31 objects.
    pub out_header: Vec<u32>,
}

pub fn dom_tree(r: &Reachable, idom: &[u32], phase: &mut dyn FnMut(&str)) -> DomTree {
    let n = r.n;
    let mut ts = vec![0i64; n + 1];
    ts[1..].par_iter_mut().enumerate().for_each(|(k, t)| *t = expand_size(r.size[r.vertex[k + 1] as usize]));
    for w in (1..=n).rev() {
        ts[idom[w] as usize] += ts[w];
    }
    // MAT numbers the dominator tree's nodes as object id + 2; 1 is the virtual root. By object, from the preorder.
    let mut dom_in = vec![0i32; n];
    let mut retained = vec![0i64; n];
    {
        let (dom_s, ret_s) = (SharedMut(dom_in.as_mut_ptr()), SharedMut(retained.as_mut_ptr()));
        (1..n + 1).into_par_iter().with_min_len(1 << 14).for_each(|w| {
            let (dom_s, ret_s) = (&dom_s, &ret_s);
            let d = idom[w];
            let id = r.vertex[w] as usize;
            // SAFETY: vertex is a permutation, so each number writes its own object
            unsafe {
                *dom_s.0.add(id) = if d == 0 { 1 } else { r.vertex[d as usize] as i32 + 2 };
                *ret_s.0.add(id) = ts[w];
            }
        });
    }
    drop(ts);
    phase("retained sizes");

    // DominatorTree.Calculator: ArrayUtils.sort(dom, objectIds, 2, n), then each node's children by retained size
    let mut dom = vec![0i32; n + 2];
    let mut ids = vec![0i32; n + 2];
    dom[2..].copy_from_slice(&dom_in);
    ids.par_iter_mut().enumerate().for_each(|(k, v)| *v = k as i32 - 2);
    sort_int(&mut dom, &mut ids, 2, n);
    phase("sort the dominator tree");

    // List j holds the children of node j + 1 (the virtual root, then the objects), which are the keys j + 1 of the
    // sorted dom, at ids[2 + out_header[j] - j..]: each list before it takes its length and a slot for that length
    let body_len = (n + 1) + n;
    assert!(body_len <= u32::MAX as usize, "MAT's ids are below 2^31");
    let mut out_header = vec![0u32; n + 1];
    {
        let (mut q, mut h) = (2usize, 0u32);
        for (j, header) in out_header.iter_mut().enumerate() {
            *header = h;
            let a = q;
            while q < n + 2 && dom[q] == (j + 1) as i32 {
                q += 1;
            }
            h += 1 + (q - a) as u32;
        }
    }
    drop(dom);
    let mut out_body = vec![0i32; body_len];
    {
        let shared = SharedMut(out_body.as_mut_ptr());
        let ids = &ids;
        let retained = &retained;
        let out_header = &out_header;
        (0..n + 1).into_par_iter().with_min_len(1024).for_each(|j| {
            let shared = &shared;
            let at = out_header[j] as usize;
            let next = if j == n { body_len } else { out_header[j + 1] as usize };
            let a = 2 + at - j;
            let mut children: Vec<i32> = ids[a..a + (next - at - 1)].to_vec();
            if children.len() > 1 {
                let mut totals: Vec<i64> = children.iter().map(|&c| retained[c as usize]).collect();
                sort_desc(&mut totals, &mut children);
            }
            // SAFETY: each group writes its own range
            unsafe {
                *shared.0.add(at) = children.len() as i32;
                std::ptr::copy_nonoverlapping(children.as_ptr(), shared.0.add(at + 1), children.len());
            }
        });
    }
    phase("dominated objects by retained size");
    DomTree { dom_in, retained, out_body, out_header }
}

/// What MAT's `SnapshotImpl.calculateMinRetainedHeapSizeForClasses` caches for each class (stored negated, as an
/// approximation): the retained sizes of those of the class object and its instances that none of the others
/// dominates, summed. MAT walks the list of the class and its instances, where java.lang.Class appears twice (as
/// the class and as an instance of itself), and counts it twice; so does this. By index in `classes`, sorted ids.
///
/// Without walking the tree, which is slow (one random read after another down long chains): the subtree sizes,
/// then a preorder of the dominator tree in which each subtree is a range, both from `idom` in DFS order (a
/// dominator comes before the nodes it dominates); then one pass over the objects in that preorder, with, for each
/// class, where the subtree of the last object that counted ends: an object counts when it is past it.
pub fn class_retained(r: &Reachable, idom: &[u32], retained: &[i64], classes: &[u32], java_lang_class: u32) -> Vec<i64> {
    let n = r.n;
    let mut size = vec![1u32; n + 1];
    for w in (1..=n).rev() {
        size[idom[w] as usize] += size[w];
    }
    // pos[w]: where node w comes in the preorder, the virtual root first; next[w]: where its next child goes
    let mut pos = vec![0u32; n + 1];
    let mut next = vec![0u32; n + 1];
    next[0] = 1;
    for w in 1..=n {
        let d = idom[w] as usize;
        pos[w] = next[d];
        next[d] += size[w];
        next[w] = pos[w] + 1;
    }
    drop(next);
    let index = |id: u32| classes.binary_search(&id).map_or(u32::MAX, |c| c as u32);
    // By position: retained size, end of the subtree, class, and the class an object is when it is a class object
    let mut ret_at = vec![0i64; n + 1];
    let mut end_at = vec![0u32; n + 1];
    let mut class_at = vec![u32::MAX; n + 1];
    let selves: Vec<(u32, u32)> = {
        let (ret_s, end_s, class_s) = (SharedMut(ret_at.as_mut_ptr()), SharedMut(end_at.as_mut_ptr()), SharedMut(class_at.as_mut_ptr()));
        (1..n + 1)
            .into_par_iter()
            .with_min_len(4096)
            .filter_map(|w| {
                let (ret_s, end_s, class_s) = (&ret_s, &end_s, &class_s);
                let x = r.vertex[w];
                let p = pos[w] as usize;
                let c = r.class_of[x as usize];
                // SAFETY: pos is a permutation, so each node writes its own position
                unsafe {
                    *ret_s.0.add(p) = retained[x as usize];
                    *end_s.0.add(p) = pos[w] + size[w];
                    *class_s.0.add(p) = index(c);
                }
                (c == java_lang_class).then(|| (p as u32, index(x)))
            })
            .collect()
    };
    drop(pos);
    drop(size);
    let selves: HashMap<u32, u32> = selves.into_iter().collect();
    let mut total = vec![0i64; classes.len()];
    let mut covered = vec![0u32; classes.len()];
    for p in 1..=n {
        let members = [Some(class_at[p]), selves.get(&(p as u32)).copied()];
        // both checks before either update: java.lang.Class is both, and counts twice
        let counts: [bool; 2] = members.map(|c| c.is_some_and(|c| c != u32::MAX && p as u32 >= covered[c as usize]));
        for (c, counts) in members.iter().zip(counts) {
            if counts {
                let c = c.unwrap() as usize;
                total[c] += ret_at[p];
                covered[c] = end_at[p];
            }
        }
    }
    total
}
