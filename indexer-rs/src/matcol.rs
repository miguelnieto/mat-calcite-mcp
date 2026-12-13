//! Parts of MAT's collections whose exact behaviour shows in the index files: the iteration order of its
//! `HashMapLongObject`, the sorts of its `ArrayUtils` (whose order of equal keys depends on the algorithm), and the
//! compression of sizes into ints.

/// `PrimeFinder.findNextPrime`
fn next_prime(mut floor: i32) -> i32 {
    loop {
        floor += 1;
        let sqrt = (floor as f64).sqrt() as i32;
        if (2..=sqrt).all(|i| floor / i * i != floor) {
            return floor;
        }
    }
}

/// `PrimeFinder.findPrevPrime`
fn prev_prime(mut ceil: i32) -> i32 {
    loop {
        ceil -= 1;
        let sqrt = if ceil < 0 { 0 } else { (ceil as f64).sqrt() as i32 };
        if (2..=sqrt).all(|i| ceil / i * i != ceil) {
            return ceil;
        }
    }
}

/// MAT's `HashMapLongObject` (open addressing with a prime capacity), reproduced for its iteration order.
pub struct MatLongMap<V> {
    capacity: i32,
    step: i32,
    limit: i32,
    size: i32,
    slots: Vec<Option<(i64, V)>>,
}

impl<V> MatLongMap<V> {
    pub fn new() -> Self {
        Self::with_capacity(10)
    }

    pub fn with_capacity(initial: i32) -> Self {
        let mut m = MatLongMap { capacity: 0, step: 0, limit: 0, size: 0, slots: Vec::new() };
        m.init(initial);
        m
    }

    fn init(&mut self, initial: i32) {
        self.capacity = next_prime(initial);
        self.step = prev_prime(initial / 3).max(1);
        self.limit = (self.capacity as f64 * 0.75) as i32;
        self.slots = (0..self.capacity).map(|_| None).collect();
    }

    fn hash(&self, key: i64) -> usize {
        let h = (key.wrapping_mul(0x9e3779b97f4a7c15u64 as i64) as u64) >> 31;
        ((h.wrapping_mul(self.capacity as u64)) >> 33) as usize
    }

    fn next(&self, h: usize) -> usize {
        let mut h = h as i64 + self.step as i64;
        if h >= self.capacity as i64 {
            h -= self.capacity as i64;
        }
        h as usize
    }

    pub fn put(&mut self, key: i64, value: V) {
        let mut h = self.hash(key);
        while let Some((k, v)) = &mut self.slots[h] {
            if *k == key {
                *v = value;
                return;
            }
            h = self.next(h);
        }
        if self.size == self.limit {
            const BIG: i32 = 2147483629 - 1; // PrimeFinder.findPrevPrime(Integer.MAX_VALUE - 8 + 1) - 1
            let c = self.capacity;
            let new_capacity = if c <= BIG >> 1 { c << 1 } else if c < BIG { BIG } else { c + 1 };
            let old = std::mem::take(&mut self.slots);
            self.init(new_capacity);
            for (k, v) in old.into_iter().flatten() {
                let mut h = self.hash(k);
                while self.slots[h].is_some() {
                    h = self.next(h);
                }
                self.slots[h] = Some((k, v));
            }
            h = self.hash(key);
            while self.slots[h].is_some() {
                h = self.next(h);
            }
        }
        self.slots[h] = Some((key, value));
        self.size += 1;
    }

    pub fn len(&self) -> usize {
        self.size as usize
    }

    /// Entries in the order MAT iterates them.
    pub fn iter(&self) -> impl Iterator<Item = (i64, &V)> {
        self.slots.iter().flatten().map(|(k, v)| (*k, v))
    }
}

/// `IndexWriter.SizeIndexCollectorUncompressed.compress`
pub fn compress_size(y: i64) -> i32 {
    if y < 0 {
        -1
    } else if y <= i32::MAX as i64 {
        y as i32
    } else if y <= 0x4_0000_0000 {
        ((y / 8) as i32).wrapping_add(0x7000_0000)
    } else {
        0xf000_0000u32 as i32
    }
}

/// `IndexWriter.SizeIndexCollectorUncompressed.expand`
pub fn expand_size(x: i32) -> i64 {
    if x >= -1 {
        x as i64
    } else if x < 0xf000_0000u32 as i32 {
        (x as i64 & 0x7fff_ffff) * 8 + 0x8000_0000
    } else {
        0x4_0000_0000
    }
}

// ---------------------------------------------------------------------------------------------------- ArrayUtils

const USE_SELECTION: i32 = 12;
const USE_RADIX: i32 = 1_000_000;

/// `ArrayUtils.sort(keys, values, offset, length)`: ascending by key, moving the values along. The two sides of
/// each split are sorted in parallel, which gives the same order as MAT's sequential sort.
pub fn sort_int(keys: &mut [i32], values: &mut [i32], offset: usize, length: usize) {
    let p = Ptrs(keys.as_mut_ptr(), values.as_mut_ptr());
    hybridsort_par(&p, offset as i32, offset as i32 + length as i32 - 1, true);
}

struct Ptrs(*mut i32, *mut i32);
unsafe impl Sync for Ptrs {}
unsafe impl Send for Ptrs {}

/// `hybridsort` from `left` to `right` (absolute indices), starting with `use_median`. Each call touches only its
/// range, and the ranges of parallel calls are disjoint.
fn hybridsort_par(p: &Ptrs, left: i32, right: i32, use_median: bool) {
    if right - left >= 1 {
        let len = (right - left + 1) as usize;
        // SAFETY: [left, right] is this call's own range
        let (keys, values) = unsafe {
            (std::slice::from_raw_parts_mut(p.0.add(left as usize), len), std::slice::from_raw_parts_mut(p.1.add(left as usize), len))
        };
        if right - left <= USE_RADIX {
            hybridsort(keys, values, 0, len as i32 - 1);
            return;
        }
        // The split as MAT makes it; the randomized pivot depends on the absolute indices
        let pivot = if use_median { None } else { Some(randomized_index(left, right) - left) };
        let (a, b) = split_int(keys, values, 0, len as i32 - 1, pivot);
        let (i0, i1) = (a + left, b + left);
        let size_left = i0 - left;
        let size_right = right - i1;
        let use_median = good_split(size_left, size_right, right - left);
        if size_left <= size_right {
            let (l, r) = (left, i0 - 1);
            let (nl, nr) = (i1 + 1, right);
            rayon::join(|| hybridsort_par(p, l, r, true), || hybridsort_par(p, nl, nr, use_median));
        } else {
            let (l, r) = (i1 + 1, right);
            let (nl, nr) = (left, i0 - 1);
            rayon::join(|| hybridsort_par(p, l, r, true), || hybridsort_par(p, nl, nr, use_median));
        }
    }
}

/// `ArrayUtils.sortDesc(keys, values)`: descending by key, moving the values along.
pub fn sort_desc(keys: &mut [i64], values: &mut [i32]) {
    let n = keys.len() as i32;
    hybridsort_desc(keys, values, 0, n - 1);
}

fn randomized_index(left: i32, right: i32) -> i32 {
    left + (((right - left) >> 2) ^ left ^ right) % (right - left)
}

fn good_split(size_left: i32, size_right: i32, size_all: i32) -> bool {
    (size_all - size_left.max(size_right) + 50) > size_all / 10
}

fn split_int(keys: &mut [i32], values: &mut [i32], left: i32, right: i32, splitting: Option<i32>) -> (i32, i32) {
    let s = match splitting {
        Some(s) => s,
        None => {
            let middle = left + ((right - left) >> 1);
            let (l, m, r) = (left as usize, middle as usize, right as usize);
            if keys[l] > keys[m] {
                keys.swap(l, m);
                values.swap(l, m);
            }
            if keys[m] > keys[r] {
                keys.swap(m, r);
                values.swap(m, r);
            }
            if keys[l] > keys[m] {
                keys.swap(l, m);
                values.swap(l, m);
            }
            middle
        }
    };
    let value = keys[s as usize];
    let swap = |keys: &mut [i32], values: &mut [i32], a: i32, b: i32| {
        keys.swap(a as usize, b as usize);
        values.swap(a as usize, b as usize);
    };
    swap(keys, values, s, right);
    let mut i = left;
    let mut c = 0;
    for j in left..right {
        let k = keys[j as usize];
        if k < value {
            swap(keys, values, i, j);
            if c > 0 {
                swap(keys, values, i + c, j);
            }
            i += 1;
        } else if k == value {
            swap(keys, values, i + c, j);
            c += 1;
        }
    }
    swap(keys, values, i + c, right);
    (i, i + c)
}

fn split_desc(keys: &mut [i64], values: &mut [i32], left: i32, right: i32, splitting: Option<i32>) -> (i32, i32) {
    let swap = |keys: &mut [i64], values: &mut [i32], a: i32, b: i32| {
        keys.swap(a as usize, b as usize);
        values.swap(a as usize, b as usize);
    };
    let s = match splitting {
        Some(s) => s,
        None => {
            let middle = left + ((right - left) >> 1);
            if keys[left as usize] < keys[middle as usize] {
                swap(keys, values, left, middle);
            }
            if keys[middle as usize] < keys[right as usize] {
                swap(keys, values, middle, right);
            }
            if keys[left as usize] < keys[middle as usize] {
                swap(keys, values, left, middle);
            }
            middle
        }
    };
    let value = keys[s as usize];
    swap(keys, values, s, right);
    let mut i = left;
    let mut c = 0;
    for j in left..right {
        let k = keys[j as usize];
        if k > value {
            swap(keys, values, i, j);
            if c > 0 {
                swap(keys, values, i + c, j);
            }
            i += 1;
        } else if k == value {
            swap(keys, values, i + c, j);
            c += 1;
        }
    }
    swap(keys, values, i + c, right);
    (i, i + c)
}

fn hybridsort(keys: &mut [i32], values: &mut [i32], mut left: i32, mut right: i32) {
    let mut use_median = true;
    while right - left >= 1 {
        if right - left <= USE_RADIX {
            if right - left < USE_SELECTION {
                for i in left..=right {
                    let mut j = i;
                    while j > left && keys[(j - 1) as usize] > keys[j as usize] {
                        keys.swap(j as usize, (j - 1) as usize);
                        values.swap(j as usize, (j - 1) as usize);
                        j -= 1;
                    }
                }
                return;
            }
            radixsort(keys, values, left as usize, (right - left + 1) as usize);
            break;
        }
        let (i0, i1) =
            if use_median { split_int(keys, values, left, right, None) } else { split_int(keys, values, left, right, Some(randomized_index(left, right))) };
        let size_left = i0 - left;
        let size_right = right - i1;
        use_median = good_split(size_left, size_right, right - left);
        if size_left <= size_right {
            hybridsort(keys, values, left, i0 - 1);
            left = i1 + 1;
        } else {
            hybridsort(keys, values, i1 + 1, right);
            right = i0 - 1;
        }
    }
}

fn hybridsort_desc(keys: &mut [i64], values: &mut [i32], mut left: i32, mut right: i32) {
    let mut use_median = true;
    while right - left >= 1 {
        if right - left <= USE_RADIX {
            if right - left < 12 {
                for i in left..=right {
                    let mut j = i;
                    while j > left && keys[(j - 1) as usize] < keys[j as usize] {
                        keys.swap(j as usize, (j - 1) as usize);
                        values.swap(j as usize, (j - 1) as usize);
                        j -= 1;
                    }
                }
                return;
            }
            radixsort_desc(keys, values, left as usize, (right - left + 1) as usize);
            break;
        }
        let (i0, i1) = if use_median {
            split_desc(keys, values, left, right, None)
        } else {
            split_desc(keys, values, left, right, Some(randomized_index(left, right)))
        };
        let size_left = i0 - left;
        let size_right = right - i1;
        use_median = good_split(size_left, size_right, right - left);
        if size_left <= size_right {
            hybridsort_desc(keys, values, left, i0 - 1);
            left = i1 + 1;
        } else {
            hybridsort_desc(keys, values, i1 + 1, right);
            right = i0 - 1;
        }
    }
}

/// LSD radix sort by bytes, the sign byte last: stable, so equal keys keep their order.
fn radixsort(keys: &mut [i32], values: &mut [i32], offset: usize, length: usize) {
    let mut tk = vec![0i32; length];
    let mut tv = vec![0i32; length];
    for byte in 0..4u32 {
        let (k, v) = (&mut keys[offset..offset + length], &mut values[offset..offset + length]);
        if byte % 2 == 0 {
            countsort(k, &mut tk, v, &mut tv, byte, |x| ((x >> (8 * byte)) & 0xff) as usize, byte == 3);
        } else {
            countsort(&tk, k, &tv, v, byte, |x| ((x >> (8 * byte)) & 0xff) as usize, byte == 3);
        }
    }
}

fn countsort(src: &[i32], dst: &mut [i32], sv: &[i32], dv: &mut [i32], _byte: u32, digit: impl Fn(i32) -> usize, sign: bool) {
    let mut count = [0usize; 256];
    for &k in src {
        count[digit(k)] += 1;
    }
    let mut index = [0usize; 256];
    if sign {
        for i in 129..256 {
            index[i] = index[i - 1] + count[i - 1];
        }
        index[0] = index[255] + count[255];
        for i in 1..128 {
            index[i] = index[i - 1] + count[i - 1];
        }
    } else {
        for i in 1..256 {
            index[i] = index[i - 1] + count[i - 1];
        }
    }
    for (i, &k) in src.iter().enumerate() {
        let d = digit(k);
        dst[index[d]] = k;
        dv[index[d]] = sv[i];
        index[d] += 1;
    }
}

/// LSD radix sort by bytes, descending, the sign byte last: stable.
fn radixsort_desc(keys: &mut [i64], values: &mut [i32], offset: usize, length: usize) {
    let mut tk = vec![0i64; length];
    let mut tv = vec![0i32; length];
    for byte in 0..8u32 {
        let (k, v) = (&mut keys[offset..offset + length], &mut values[offset..offset + length]);
        if byte % 2 == 0 {
            countsort_desc(k, &mut tk, v, &mut tv, byte);
        } else {
            countsort_desc(&tk, k, &tv, v, byte);
        }
    }
}

fn countsort_desc(src: &[i64], dst: &mut [i64], sv: &[i32], dv: &mut [i32], byte: u32) {
    let digit = |x: i64| ((x >> (8 * byte)) & 0xff) as usize;
    let mut count = [0usize; 256];
    for &k in src {
        count[digit(k)] += 1;
    }
    let mut index = [0usize; 256];
    if byte == 7 {
        for i in (0..=126).rev() {
            index[i] = index[i + 1] + count[i + 1];
        }
        index[255] = index[0] + count[0];
        for i in (128..=254).rev() {
            index[i] = index[i + 1] + count[i + 1];
        }
    } else {
        for i in (0..=254).rev() {
            index[i] = index[i + 1] + count[i + 1];
        }
    }
    for (i, &k) in src.iter().enumerate() {
        let d = digit(k);
        dst[index[d]] = k;
        dv[index[d]] = sv[i];
        index[d] += 1;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sorts_sort() {
        let mut keys: Vec<i32> = (0..5000).map(|i| ((i * 7919) % 1013) - 500).collect();
        let mut values: Vec<i32> = (0..5000).collect();
        let n = keys.len();
        sort_int(&mut keys, &mut values, 0, n);
        assert!(keys.windows(2).all(|w| w[0] <= w[1]));
        // stable for the radix range
        for w in 0..n - 1 {
            if keys[w] == keys[w + 1] {
                assert!(values[w] < values[w + 1]);
            }
        }
        let mut keys: Vec<i64> = (0..5000).map(|i| ((i * 7919) % 1013) as i64 - 500).collect();
        let mut values: Vec<i32> = (0..5000).collect();
        sort_desc(&mut keys, &mut values);
        assert!(keys.windows(2).all(|w| w[0] >= w[1]));
    }

    #[test]
    fn sizes() {
        for y in [0i64, 1, 8, i32::MAX as i64, 0x8000_0000, 0x4_0000_0000, 0x5_0000_0000] {
            let e = expand_size(compress_size(y));
            assert!(e <= y.min(0x4_0000_0000) && e > y.min(0x4_0000_0000) - 8, "{y} {e}");
        }
    }
}
