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

/// The reachable objects, renumbered from 0 in address order, as MAT's index files hold them.
pub struct Reachable {
    pub n: usize,
    /// Old (pre-cleaning) id to new id, NONE if unreachable.
    pub new_id: Vec<u32>,
    pub addrs: Vec<u64>,
    pub class_of: Vec<u32>,
    pub size: Vec<i32>,
    pub is_array: Vec<u64>,
    pub position: Vec<u64>,
    pub offsets: Vec<u64>,
    pub targets: Vec<u32>,
    pub is_root: Vec<u64>,
    /// Depth-first preorder from the GC roots: number of each object (from 1; 0 is the virtual root), the object of
    /// each number, and the number of each one's tree parent.
    pub pre: Vec<u32>,
    pub vertex: Vec<u32>,
    pub parent: Vec<u32>,
    /// The unreachable objects by class (old id): count and shallow size, in the order of MAT's histogram of them;
    /// None when every object is reachable.
    pub unreachable: Option<Vec<(u32, u32, i64)>>,
    /// See [`Objects::huge`]
    pub huge: Vec<(u32, i64)>,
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
            let t = targets[e as usize];
            if pre[t as usize] == NONE {
                pre[t as usize] = vertex.len() as u32;
                vertex.push(t);
                parent.push(pre[v as usize]);
                stack.push((t, offsets[t as usize]));
            }
        }
    }
    (pre, vertex, parent)
}

pub fn clean(addrs: &[u64], o: Objects, root_ids: &[u32], phase: &mut dyn FnMut(&str)) -> Reachable {
    let n0 = addrs.len();
    let mut roots = root_ids.to_vec();
    roots.sort_unstable();
    roots.dedup();
    let (mut pre, mut vertex, parent) = depth_first(n0, &roots, &o.offsets, &o.targets);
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
                    let c = o.class_of[i];
                    if in_chunk.insert(c) {
                        keys.push(c);
                    }
                    let t = totals.entry(c).or_insert((0, 0));
                    t.0 += 1;
                    t.1 += expand_size(o.size[i]);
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
    let keep: Vec<u32> = (0..n0 as u32).filter(|&i| pre[i as usize] != NONE).collect();
    let new_addrs: Vec<u64> = keep.par_iter().map(|&i| addrs[i as usize]).collect();
    let class_of: Vec<u32> = keep.par_iter().map(|&i| new_id[o.class_of[i as usize] as usize]).collect();
    let size: Vec<i32> = keep.par_iter().map(|&i| o.size[i as usize]).collect();
    let position: Vec<u64> = keep.par_iter().map(|&i| o.position[i as usize]).collect();
    let mut is_array = vec![0u64; n.div_ceil(64)];
    for (k, &i) in keep.iter().enumerate() {
        if bit(&o.is_array, i as usize) {
            is_array[k / 64] |= 1 << (k % 64);
        }
    }
    let mut offsets = vec![0u64; n + 1];
    for (k, &i) in keep.iter().enumerate() {
        offsets[k + 1] = offsets[k] + (o.offsets[i as usize + 1] - o.offsets[i as usize]);
    }
    let mut targets = vec![0u32; offsets[n] as usize];
    {
        let shared = SharedMut(targets.as_mut_ptr());
        keep.par_iter().enumerate().with_min_len(4096).for_each(|(k, &i)| {
            let shared = &shared;
            let (from, to) = (o.offsets[i as usize] as usize, o.offsets[i as usize + 1] as usize);
            for (x, &t) in o.targets[from..to].iter().enumerate() {
                // SAFETY: each new object writes its own range
                unsafe { *shared.0.add(offsets[k] as usize + x) = new_id[t as usize] };
            }
        });
    }
    let mut new_pre = vec![0u32; n];
    for (k, &i) in keep.iter().enumerate() {
        new_pre[k] = pre[i as usize];
    }
    pre = new_pre;
    vertex[1..].par_iter_mut().for_each(|v| *v = new_id[*v as usize]);
    let mut is_root = vec![0u64; n.div_ceil(64)];
    for &r in &roots {
        let k = new_id[r as usize] as usize;
        is_root[k / 64] |= 1 << (k % 64);
    }
    phase("renumber the reachable objects");
    Reachable { n, new_id, addrs: new_addrs, class_of, size, is_array, position, offsets, targets, is_root, pre, vertex, parent, unreachable, huge: o.huge }
}

/// Inbound references in `InboundWriter`'s order: for each object, first the objects whose class it is (in id
/// order), then its other referrers in id order. Also the number of the first kind.
pub struct Inbound {
    pub offsets: Vec<u64>,
    pub refs: Vec<u32>,
    pub pseudo: Vec<u32>,
}

pub fn inbound(r: &Reachable) -> Inbound {
    let n = r.n;
    let (off, tg) = (&r.offsets, &r.targets);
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

/// Immediate dominators by Semi-NCA, as the Java `Dominators`: a GC root has only the virtual root as predecessor.
/// Returns the immediate dominator of each preorder number.
pub fn dominators(r: &Reachable, inb: &Inbound) -> Vec<u32> {
    let n = r.n + 1;
    let mut idom = r.parent.clone();
    let mut ancestor = r.parent.clone();
    let mut semi: Vec<u32> = (0..n as u32).collect();
    let mut label: Vec<u32> = (0..n as u32).collect();
    let mut path: Vec<u32> = Vec::with_capacity(64);
    for w in (1..n).rev() {
        let id = r.vertex[w] as usize;
        if bit(&r.is_root, id) {
            semi[w] = 0;
            continue;
        }
        let linked = (w + 1) as u32;
        let mut best = idom[w];
        for e in inb.offsets[id]..inb.offsets[id + 1] {
            let v = r.pre[inb.refs[e as usize] as usize];
            let mut x = v;
            if ancestor[x as usize] >= linked {
                path.clear();
                while ancestor[x as usize] >= linked {
                    path.push(x);
                    x = ancestor[x as usize];
                }
                let mut top = x;
                let mut top_label = label[x as usize];
                while let Some(y) = path.pop() {
                    ancestor[y as usize] = ancestor[top as usize];
                    if semi[top_label as usize] < semi[label[y as usize] as usize] {
                        label[y as usize] = top_label;
                    } else {
                        top_label = label[y as usize];
                    }
                    top = y;
                }
            }
            best = best.min(semi[label[v as usize] as usize]);
        }
        semi[w] = best;
    }
    drop(ancestor);
    drop(label);
    for w in 1..n {
        let mut d = idom[w];
        while d > semi[w] {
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
    pub out_header: Vec<u64>,
}

pub fn dom_tree(r: &Reachable, idom: &[u32], phase: &mut dyn FnMut(&str)) -> DomTree {
    let n = r.n;
    let mut ts = vec![0i64; n + 1];
    ts[1..].par_iter_mut().enumerate().for_each(|(k, t)| *t = expand_size(r.size[r.vertex[k + 1] as usize]));
    for w in (1..=n).rev() {
        ts[idom[w] as usize] += ts[w];
    }
    // MAT numbers the dominator tree's nodes as object id + 2; 1 is the virtual root
    let dom_in: Vec<i32> = (0..n)
        .into_par_iter()
        .map(|id| {
            let d = idom[r.pre[id] as usize];
            if d == 0 {
                1
            } else {
                r.vertex[d as usize] as i32 + 2
            }
        })
        .collect();
    let retained: Vec<i64> = (0..n).into_par_iter().map(|id| ts[r.pre[id] as usize]).collect();
    drop(ts);
    phase("retained sizes");

    // DominatorTree.Calculator: ArrayUtils.sort(dom, objectIds, 2, n), then each node's children by retained size
    let mut dom = vec![0i32; n + 2];
    let mut ids = vec![0i32; n + 2];
    dom[2..].copy_from_slice(&dom_in);
    ids.par_iter_mut().enumerate().for_each(|(k, v)| *v = k as i32 - 2);
    sort_int(&mut dom, &mut ids, 2, n);
    phase("sort the dominator tree");

    // group of key k (1..=n+1): children of node k, at ids[start[k]..start[k + 1]]
    let mut start = vec![2usize; n + 3];
    {
        let mut q = 2;
        for key in 1..=n + 1 {
            start[key] = q;
            while q < n + 2 && dom[q] == key as i32 {
                q += 1;
            }
        }
        start[n + 2] = q;
    }
    drop(dom);
    let mut out_header = vec![0u64; n + 1];
    for j in 0..=n {
        let key = j + 1;
        out_header[j] = if j == 0 { 0 } else { out_header[j - 1] + 1 + (start[key] - start[key - 1]) as u64 };
    }
    let body_len = (n + 1) + n;
    let mut out_body = vec![0i32; body_len];
    {
        let shared = SharedMut(out_body.as_mut_ptr());
        let ids = &ids;
        let retained = &retained;
        (0..n + 1).into_par_iter().with_min_len(1024).for_each(|j| {
            let shared = &shared;
            let key = j + 1;
            let (a, b) = (start[key], start[key + 1]);
            let mut children: Vec<i32> = ids[a..b].to_vec();
            if children.len() > 1 {
                let mut totals: Vec<i64> = children.iter().map(|&c| retained[c as usize]).collect();
                sort_desc(&mut totals, &mut children);
            }
            let at = out_header[j] as usize;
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
