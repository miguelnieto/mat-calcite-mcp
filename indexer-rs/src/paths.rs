//! Shortest paths from GC roots to an object, as MAT's `PathsFromGCRootsComputerImpl` finds them for the Leak Suspects
//! report: a breadth-first search backwards over the inbound references (read back from `inbound.index`), which ends
//! at the first GC root found, and skips a referrer that refers to the object only through an excluded field: the
//! `referent` of a `java.lang.ref.Reference` (weak, soft, phantom and final references) and the static
//! `java.lang.ref.Finalizer.unfinalized`, as `find_leaks` excludes them.
//!
//! For the instances of a class suspect, [`Paths::from_roots`] is MAT's `MultiplePathsFromGCRootsComputerImpl`: one
//! breadth-first search forward from all the GC roots over the outbound references (`outbound.index`), which gives
//! each instance the path MAT gives it, so the common path and its accumulation point are MAT's.

use crate::heap::Heap;
use crate::matindex::SortedListsReader;
use rayon::prelude::*;
use std::collections::{HashMap, VecDeque};

/// The search gives up after visiting this many objects.
const MAX_VISITED: usize = 20_000_000;

pub struct Paths<'h, 'a> {
    heap: &'h Heap<'a>,
    inbound: SortedListsReader,
    outbound: SortedListsReader,
    /// GC root types (MAT's `GCRootInfo.Type` bits) by object id.
    roots: HashMap<u32, i32>,
    /// The objects each thread's stack holds, by thread id.
    locals: HashMap<u32, Vec<u32>>,
}

/// A step of a path: the object, and the names of the references from it to the next object.
pub struct Step {
    pub id: u32,
    pub via: Vec<String>,
}

impl<'h, 'a> Paths<'h, 'a> {
    pub fn new(
        heap: &'h Heap<'a>,
        inbound: SortedListsReader,
        outbound: SortedListsReader,
        roots: HashMap<u32, i32>,
        locals: HashMap<u32, Vec<u32>>,
    ) -> Self {
        Paths { heap, inbound, outbound, roots, locals }
    }

    /// The path from a GC root to each target, the root first, as MAT's `MultiplePathsFromGCRootsComputerImpl` finds
    /// them: a breadth-first search from all the GC roots (not the objects on threads' stacks, which MAT reaches
    /// through their thread), level by level, each level in the order of the object ids and each object's references
    /// in their order, an object's parent being the first that reaches it. References held only through excluded
    /// fields are not followed; if then no target is reached, the search is made again following them all, as
    /// `FindLeaksQuery` does. None for a target not reached.
    pub fn from_roots(&self, n: usize, targets: &[u32]) -> Vec<Option<Vec<u32>>> {
        let paths = self.bfs(n, targets, true);
        if paths.iter().any(|p| p.is_some()) {
            paths
        } else {
            self.bfs(n, targets, false)
        }
    }

    fn bfs(&self, n: usize, targets: &[u32], exclude: bool) -> Vec<Option<Vec<u32>>> {
        const NOT_VISITED: u32 = u32::MAX;
        const NO_PARENT: u32 = u32::MAX - 1;
        let h = self.heap;
        // the referrers whose references may be excluded: instances of Reference's subclasses, Finalizer's class
        let mut reference_class = vec![false; n];
        for c in h.classes_instance_of("java.lang.ref.Reference") {
            reference_class[c as usize] = true;
        }
        let finalizer: Vec<u32> = h.classes_instance_of("java.lang.ref.Finalizer").into_iter().collect();
        let mut parent = vec![NOT_VISITED; n];
        let mut wanted = vec![false; n];
        let mut count = 0usize;
        for &t in targets {
            if !wanted[t as usize] {
                wanted[t as usize] = true;
                count += 1;
            }
        }
        let mut next: Vec<u32> = self.roots.keys().copied().collect();
        for &x in &next {
            parent[x as usize] = NO_PARENT;
        }
        while !next.is_empty() && count > 0 {
            let mut current = std::mem::take(&mut next);
            current.par_sort_unstable();
            for &x in &current {
                if count == 0 {
                    break;
                }
                if wanted[x as usize] {
                    count -= 1;
                }
                // only a reference's referent and Finalizer's unfinalized are excluded, so most need no check
                let check = exclude && (reference_class[h.class_id_of(x) as usize] || finalizer.contains(&x));
                self.outbound.for_each(x as u64, |child| {
                    if parent[child as usize] != NOT_VISITED || (check && self.excluded(x, child)) {
                        return;
                    }
                    parent[child as usize] = x;
                    next.push(child);
                });
            }
        }
        targets
            .iter()
            .map(|&t| {
                if parent[t as usize] == NOT_VISITED {
                    return None;
                }
                let mut path = vec![t];
                let mut x = t;
                while parent[x as usize] != NO_PARENT {
                    x = parent[x as usize];
                    path.push(x);
                }
                path.reverse();
                Some(path)
            })
            .collect()
    }

    pub fn root_types(&self, id: u32) -> Option<String> {
        let ty = *self.roots.get(&id)?;
        // GCRootInfo.getTypeAsString
        let names = [
            (1, "Unknown"),
            (2, "System Class"),
            (4, "JNI Local"),
            (8, "JNI Global"),
            (16, "Thread Block"),
            (32, "Busy Monitor"),
            (64, "Java Local"),
            (128, "Native Stack"),
            (256, "Thread"),
            (512, "Finalizable"),
            (1024, "Unfinalized"),
            (2048, "Unreachable"),
            (4096, "Java Stack Frame"),
        ];
        Some(names.iter().filter(|(bit, _)| ty & bit != 0).map(|(_, n)| *n).collect::<Vec<_>>().join(", "))
    }

    /// Whether `from` refers to `to` only through excluded fields (`SnapshotImpl.refersOnlyThroughExcluded`).
    fn excluded(&self, from: u32, to: u32) -> bool {
        let h = self.heap;
        let fields: &[&str] = if h.is_class(from) {
            if h.class_name_of_class(from) != Some("java.lang.ref.Finalizer") {
                return false;
            }
            &["unfinalized"]
        } else if h.is_instance_of(from, "java.lang.ref.Reference") {
            &["referent"]
        } else {
            return false;
        };
        h.references(from, to).iter().all(|r| fields.contains(&r.as_str()))
    }

    /// The shortest path from a GC root to the object, the root first; None when none is found.
    pub fn shortest(&self, target: u32) -> Option<Vec<Step>> {
        let (toward, found) = self.search(target, MAX_VISITED);
        let mut path = Vec::new();
        let mut x = found?;
        loop {
            if x == target {
                path.push(Step { id: x, via: Vec::new() });
                return Some(path);
            }
            let next = toward[&x];
            let mut via = self.heap.references(x, next);
            if via.is_empty() && self.locals.get(&x).is_some_and(|l| l.contains(&next)) {
                via.push("<Java Local>".to_string());
            }
            path.push(Step { id: x, via });
            x = next;
        }
    }

    /// The objects of the shortest path from a GC root, the root first, visiting at most `max` objects; and how
    /// many it visited.

    /// The breadth-first search: for each object visited, the next object toward the target; and the GC root found.
    fn search(&self, target: u32, max: usize) -> (HashMap<u32, u32>, Option<u32>) {
        let mut toward: HashMap<u32, u32> = HashMap::new();
        let found = if self.roots.contains_key(&target) {
            Some(target)
        } else {
            let mut queue = VecDeque::from([target]);
            toward.insert(target, target);
            let mut found = None;
            'search: while let Some(x) = queue.pop_front() {
                let referrers = self.inbound.list(x as u64);
                // a referrer that is a GC root ends the path; the others are searched further
                for &p in &referrers {
                    if p != x && !toward.contains_key(&p) && self.roots.contains_key(&p) && !self.excluded(p, x) {
                        toward.insert(p, x);
                        found = Some(p);
                        break 'search;
                    }
                }
                for &p in &referrers {
                    if p != x && !toward.contains_key(&p) && !self.excluded(p, x) {
                        toward.insert(p, x);
                        queue.push_back(p);
                    }
                }
                if toward.len() > max {
                    break;
                }
            }
            found
        };
        (toward, found)
    }
}
