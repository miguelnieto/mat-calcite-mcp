//! MAT's index file formats, written byte for byte as `org.eclipse.mat.parser.index.IndexWriter` writes them.
//!
//! - `IntIndexStreamer` / `LongIndexStreamer`: the values in pages of 1,000,000 ints or 500,000 longs, each page
//!   compressed (`ArrayIntCompressed` / `ArrayLongCompressed`); then the file position of every page and of the end,
//!   as longs; then the page size and the number of values, as ints.
//! - `IntArray1NWriter` / `IntArray1NSortedWriter`: a body (an int stream of the lists), then a header (an int stream,
//!   or a long stream when a position needs more than 32 bits) of where each list starts, then the body's length.
//!
//! Pages are compressed in parallel and written in order.

use rayon::prelude::*;
use std::fs::File;
use std::io::{self, BufWriter, Write};
use std::path::Path;

pub const PAGE_SIZE_INT: u64 = 1_000_000;
pub const PAGE_SIZE_LONG: u64 = 500_000;
/// Pages compressed at once.
const BATCH: u64 = 64;

pub struct Out {
    w: BufWriter<File>,
    pub pos: u64,
}

impl Out {
    pub fn create(path: &Path) -> io::Result<Out> {
        Ok(Out { w: BufWriter::with_capacity(4 << 20, File::create(path)?), pos: 0 })
    }
    fn bytes(&mut self, b: &[u8]) -> io::Result<()> {
        self.pos += b.len() as u64;
        self.w.write_all(b)
    }
    fn int(&mut self, v: i32) -> io::Result<()> {
        self.bytes(&v.to_be_bytes())
    }
    fn long(&mut self, v: i64) -> io::Result<()> {
        self.bytes(&v.to_be_bytes())
    }
    pub fn finish(mut self) -> io::Result<()> {
        self.w.flush()
    }
}

/// Packs `values >>> trailing` in `bits` bits each, most significant bit first, after the two header bytes.
fn pack(values: impl Iterator<Item = u64>, n: usize, bits: u32, trailing: u32) -> Vec<u8> {
    let total = n as i64 * bits as i64;
    let len = 2 + ((total - 1) / 8) as usize + 1;
    let mut data = vec![0u8; len];
    data[0] = bits as u8;
    data[1] = trailing as u8;
    if bits == 0 {
        return data;
    }
    let mut acc: u128 = 0;
    let mut have: u32 = 0;
    let mut at = 2;
    for v in values {
        let v = if trailing >= 64 { 0 } else { v >> trailing };
        acc = (acc << bits) | (v as u128 & ((1u128 << bits) - 1));
        have += bits;
        while have >= 8 {
            have -= 8;
            data[at] = (acc >> have) as u8;
            at += 1;
        }
    }
    if have > 0 {
        data[at] = (acc << (8 - have)) as u8;
    }
    data
}

/// `ArrayIntCompressed(int[], offset, length).toByteArray()`
pub fn compress_ints(values: &[i32]) -> Vec<u8> {
    let mask = values.iter().fold(0u32, |m, &v| m | v as u32);
    let (lead, trail) = if mask == 0 { (32, 0) } else { (mask.leading_zeros(), mask.trailing_zeros()) };
    pack(values.iter().map(|&v| v as u32 as u64), values.len(), 32 - lead - trail, trail)
}

/// `ArrayLongCompressed(long[], offset, length).toByteArray()`. MAT finds the leading and trailing clear bits with
/// int shifts (`1 << n` rather than `1L << n`), so the test masks are sign-extended ints; this follows it exactly.
pub fn compress_longs(values: &[i64]) -> Vec<u8> {
    let mask = values.iter().fold(0i64, |m, &v| m | v);
    let test = |n: i32| (1i32.wrapping_shl((n & 31) as u32)) as i64;
    let mut lead = 0i32;
    while (mask & test(63 - lead)) == 0 && lead < 64 {
        lead += 1;
    }
    let mut trail = 0i32;
    while (mask & test(trail)) == 0 && trail < 64 - lead {
        trail += 1;
    }
    pack(values.iter().map(|&v| v as u64), values.len(), (64 - lead - trail) as u32, trail as u32)
}

/// `IntIndexStreamer.writeTo(out, position, values)`; returns the bytes written (MAT's "divider").
pub fn int_stream(out: &mut Out, n: u64, get: impl Fn(u64) -> i32 + Sync) -> io::Result<u64> {
    let start = out.pos;
    let pages = n.div_ceil(PAGE_SIZE_INT);
    let mut starts = vec![start as i64];
    let mut p = 0;
    while p < pages {
        let end = (p + BATCH).min(pages);
        let done: Vec<Vec<u8>> = (p..end)
            .into_par_iter()
            .map(|k| {
                let from = k * PAGE_SIZE_INT;
                let to = (from + PAGE_SIZE_INT).min(n);
                let page: Vec<i32> = (from..to).map(&get).collect();
                compress_ints(&page)
            })
            .collect();
        for b in done {
            out.bytes(&b)?;
            starts.push(out.pos as i64);
        }
        p = end;
    }
    for &s in &starts {
        out.long(s)?;
    }
    out.int(PAGE_SIZE_INT as i32)?;
    let size = if n <= i32::MAX as u64 { n as i32 } else { -(((n + PAGE_SIZE_INT - 1) % PAGE_SIZE_INT + 1) as i32) };
    out.int(size)?;
    Ok(out.pos - start)
}

/// `LongIndexStreamer.writeTo(out, position, values)`; returns the bytes written.
pub fn long_stream(out: &mut Out, n: u64, get: impl Fn(u64) -> i64 + Sync) -> io::Result<u64> {
    let start = out.pos;
    let pages = n.div_ceil(PAGE_SIZE_LONG);
    let mut starts = vec![start as i64];
    let mut p = 0;
    while p < pages {
        let end = (p + BATCH).min(pages);
        let done: Vec<Vec<u8>> = (p..end)
            .into_par_iter()
            .map(|k| {
                let from = k * PAGE_SIZE_LONG;
                let to = (from + PAGE_SIZE_LONG).min(n);
                let page: Vec<i64> = (from..to).map(&get).collect();
                compress_longs(&page)
            })
            .collect();
        for b in done {
            out.bytes(&b)?;
            starts.push(out.pos as i64);
        }
        p = end;
    }
    for &s in &starts {
        out.long(s)?;
    }
    out.int(PAGE_SIZE_LONG as i32)?;
    out.int(n as i32)?;
    Ok(out.pos - start)
}

pub fn write_int_index(path: &Path, n: u64, get: impl Fn(u64) -> i32 + Sync) -> io::Result<()> {
    let mut out = Out::create(path)?;
    int_stream(&mut out, n, get)?;
    out.finish()
}

pub fn write_long_index(path: &Path, n: u64, get: impl Fn(u64) -> i64 + Sync) -> io::Result<()> {
    let mut out = Out::create(path)?;
    long_stream(&mut out, n, get)?;
    out.finish()
}

/// An `IntArray1NWriter` file: the body (`body_len` ints), then the header (`header_len` positions), then the body's
/// length in bytes.
pub fn write_array_1n(
    path: &Path,
    body_len: u64,
    body: impl Fn(u64) -> i32 + Sync,
    header_len: u64,
    header: impl Fn(u64) -> u64 + Sync,
) -> io::Result<()> {
    let mut out = Out::create(path)?;
    let divider = int_stream(&mut out, body_len, body)?;
    let wide = (0..header_len).into_par_iter().any(|i| header(i) >> 32 != 0);
    if wide {
        long_stream(&mut out, header_len, |i| header(i) as i64)?;
    } else {
        int_stream(&mut out, header_len, |i| header(i) as u32 as i32)?;
    }
    out.long(divider as i64)?;
    out.finish()
}

/// An `IntArray1NSortedWriter` file of lists in CSR form: list i is `values[offsets[i]..offsets[i + 1]]`. An empty
/// list is one that was never set: its header is 0.
pub fn write_sorted_1n(path: &Path, offsets: &[u64], value: impl Fn(u64) -> i32 + Sync) -> io::Result<()> {
    let n = offsets.len() as u64 - 1;
    write_array_1n(path, offsets[n as usize], value, n, |i| {
        let (a, b) = (offsets[i as usize], offsets[i as usize + 1]);
        if a == b {
            0
        } else {
            a + 1
        }
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    /// MAT's `ArrayIntCompressed.set`, element by element, to check the packing against.
    fn mat_ints(values: &[i32]) -> Vec<u8> {
        let mask = values.iter().fold(0i32, |m, &v| m | v);
        let mut lead = 0;
        while (mask & (1i32.wrapping_shl((31 - lead) as u32 & 31))) == 0 && lead < 32 {
            lead += 1;
        }
        let mut trail = 0;
        while (mask & (1i32.wrapping_shl(trail as u32 & 31))) == 0 && trail < 32 - lead {
            trail += 1;
        }
        let bits = 32 - lead - trail;
        let len = 2 + ((values.len() as i64 * bits as i64 - 1) / 8) as usize + 1;
        let mut data = vec![0u8; len];
        data[0] = bits as u8;
        data[1] = trail as u8;
        for (index, &v) in values.iter().enumerate() {
            let value = ((v as u32) >> trail) as i32;
            let pos = index as i64 * bits as i64;
            let mut idx = 2 + (pos >> 3) as usize;
            let mut off = (pos as i32 & 7) + bits;
            if off > 8 {
                off -= 8;
                data[idx] &= !((1i32.wrapping_shl((bits - off) as u32) - 1) as u8);
                data[idx] |= ((value as u32) >> off) as u8;
                idx += 1;
                while off > 8 {
                    off -= 8;
                    data[idx] = ((value as u32) >> off) as u8;
                    idx += 1;
                }
            }
            let m = (2i32.wrapping_shl((bits - 1) as u32 & 31)).wrapping_sub(1).wrapping_shl((8 - off) as u32 & 31);
            data[idx] &= !(m as u8);
            data[idx] |= (value.wrapping_shl((8 - off) as u32 & 31)) as u8;
        }
        data
    }

    #[test]
    fn ints_pack_as_mat_does() {
        let cases: Vec<Vec<i32>> = vec![
            vec![],
            vec![0, 0, 0],
            vec![1, 2, 3, 4, 5],
            vec![8, 16, 24, 1 << 20],
            vec![-1, 0, 7],
            (0..1000).map(|i| i * 37 % 1001).collect(),
            vec![i32::MIN, i32::MAX],
        ];
        for c in cases {
            assert_eq!(compress_ints(&c), mat_ints(&c), "{c:?}");
        }
    }

    #[test]
    fn longs_keep_their_bits() {
        for c in [vec![0i64, 1 << 40, 3 << 33], vec![5, 1 << 31], vec![-8, 16], vec![0, 0]] {
            let b = compress_longs(&c);
            let (bits, trail) = (b[0] as u32, b[1] as u32);
            // decode
            let mut pos = 0u64;
            for &v in &c {
                let mut x: u128 = 0;
                for _ in 0..bits {
                    let byte = b[2 + (pos / 8) as usize];
                    x = (x << 1) | ((byte >> (7 - pos % 8)) & 1) as u128;
                    pos += 1;
                }
                assert_eq!(((x as u64) << trail) as i64, v, "{c:?}");
            }
        }
    }
}

/// One `IntIndexStreamer` or `LongIndexStreamer` stream in a mapped file, whose trailer ends at a given position.
struct Stream {
    /// Absolute file positions of the pages, and of the end of the last.
    starts: Vec<u64>,
    page_size: u64,
    n: u64,
}

impl Stream {
    /// The stream that starts at `start` and whose trailer ends at `end`.
    fn at(map: &[u8], start: usize, end: usize) -> Option<Stream> {
        let page_size = i32::from_be_bytes(map.get(end.checked_sub(8)?..end - 4)?.try_into().ok()?) as u64;
        let size = i32::from_be_bytes(map.get(end - 4..end)?.try_into().ok()?);
        if page_size == 0 {
            return None;
        }
        // an int stream of more than 2^31 values stores minus the size of its last page
        let pages = |n: u64| n.div_ceil(page_size) as usize;
        let long_at = |at: usize| -> Option<u64> { Some(i64::from_be_bytes(map.get(at..at + 8)?.try_into().ok()?) as u64) };
        let (n, count) = if size >= 0 {
            (size as u64, pages(size as u64))
        } else {
            // the page positions go up from the stream's start: going back from the trailer, the first one equal to
            // the start is the first page's
            let last = (-(size as i64)) as u64;
            let mut count = 0usize;
            while long_at(end.checked_sub(8 + 8 * (count + 1))?)? != start as u64 {
                count += 1;
            }
            if count == 0 {
                return None;
            }
            ((count as u64 - 1) * page_size + last, count)
        };
        if long_at(end.checked_sub(8 + 8 * (count + 1))?)? != start as u64 {
            return None;
        }
        let at = end.checked_sub(8 + 8 * (count + 1))?;
        let starts = (0..=count).map(|k| i64::from_be_bytes(map[at + 8 * k..at + 8 * k + 8].try_into().unwrap()) as u64).collect();
        Some(Stream { starts, page_size, n })
    }

    /// The value as stored, shifted back: the caller casts it to i32 or i64.
    fn get(&self, map: &[u8], i: u64) -> Option<u64> {
        if i >= self.n {
            return None;
        }
        let page = self.starts[(i / self.page_size) as usize] as usize;
        let (bits, trailing) = (*map.get(page)? as u64, *map.get(page + 1)? as u32);
        if bits == 0 {
            return Some(0);
        }
        let first = (i % self.page_size) * bits;
        let (from, to) = (first / 8, (first + bits - 1) / 8);
        let mut v: u128 = 0;
        for b in from..=to {
            v = (v << 8) | *map.get(page + 2 + b as usize)? as u128;
        }
        let shift = (to + 1) * 8 - (first + bits);
        let v = ((v >> shift) & ((1u128 << bits) - 1)) as u64;
        Some(if trailing >= 64 { 0 } else { v << trailing })
    }
}

fn map_file(path: &Path) -> io::Result<memmap2::Mmap> {
    let file = File::open(path)?;
    // SAFETY: the file was written by this process and is not changed while it is read.
    unsafe { memmap2::Mmap::map(&file) }
}

fn not_an_index(path: &Path) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, format!("{} is not an index file this program wrote", path.display()))
}

/// Reads single values back from a `LongIndexStreamer` file, such as `o2hprof.index`, without loading it.
pub struct LongIndexReader {
    map: memmap2::Mmap,
    s: Stream,
}

impl LongIndexReader {
    pub fn open(path: &Path) -> io::Result<LongIndexReader> {
        let map = map_file(path)?;
        let s = Stream::at(&map, 0, map.len()).filter(|s| s.page_size == PAGE_SIZE_LONG).ok_or_else(|| not_an_index(path))?;
        Ok(LongIndexReader { map, s })
    }

    pub fn get(&self, i: u64) -> Option<i64> {
        self.s.get(&self.map, i).map(|v| v as i64)
    }
}

/// Reads lists back from an `IntArray1NSortedWriter` file, such as `inbound.index`, without loading it.
pub struct SortedListsReader {
    map: memmap2::Mmap,
    body: Stream,
    header: Stream,
}

impl SortedListsReader {
    pub fn open(path: &Path) -> io::Result<SortedListsReader> {
        let map = map_file(path)?;
        let len = map.len();
        let divider = len
            .checked_sub(8)
            .and_then(|at| map.get(at..len))
            .map(|b| i64::from_be_bytes(b.try_into().unwrap()) as usize)
            .ok_or_else(|| not_an_index(path))?;
        let header = Stream::at(&map, divider, len - 8).ok_or_else(|| not_an_index(path))?;
        let body = Stream::at(&map, 0, divider).filter(|s| s.page_size == PAGE_SIZE_INT).ok_or_else(|| not_an_index(path))?;
        Ok(SortedListsReader { map, body, header })
    }

    /// Calls `f` with each value of list `i`, in order, without collecting them.
    pub fn for_each(&self, i: u64, mut f: impl FnMut(u32)) {
        let at = match self.header.get(&self.map, i) {
            Some(0) | None => return,
            Some(p) => p - 1,
        };
        let mut end = self.body.n;
        let mut j = i + 1;
        while let Some(p) = self.header.get(&self.map, j) {
            if p != 0 {
                end = p - 1;
                break;
            }
            j += 1;
        }
        for k in at..end {
            if let Some(v) = self.body.get(&self.map, k) {
                f(v as u32);
            }
        }
    }

    /// List `i`, in the order it was written.
    pub fn list(&self, i: u64) -> Vec<u32> {
        let mut v = Vec::new();
        self.for_each(i, |x| v.push(x));
        v
    }
}

#[cfg(test)]
mod reader_tests {
    use super::*;

    #[test]
    fn long_index_reads_back_what_was_written() {
        let dir = std::env::temp_dir().join(format!("matindex-test-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("o2hprof.index");
        let n = 1_200_003u64;
        let value = |i: u64| (i * 7919 % 1_000_003 * 24 + 48) as i64;
        write_long_index(&path, n, value).unwrap();
        let r = LongIndexReader::open(&path).unwrap();
        for i in (0..n).step_by(997).chain([0, 499_999, 500_000, n - 1]) {
            assert_eq!(r.get(i), Some(value(i)), "value {i}");
        }
        assert_eq!(r.get(n), None);
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn sorted_lists_read_back_what_was_written() {
        let dir = std::env::temp_dir().join(format!("matindex-lists-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("inbound.index");
        // list i has i % 5 values, so some are empty
        let n = 2_500_001usize;
        let mut offsets = vec![0u64];
        let mut values = Vec::new();
        for i in 0..n {
            for k in 0..i % 5 {
                values.push(((i * 31 + k * 7) % 3_000_017) as i32);
            }
            offsets.push(values.len() as u64);
        }
        write_sorted_1n(&path, &offsets, |e| values[e as usize]).unwrap();
        let r = SortedListsReader::open(&path).unwrap();
        for i in (0..n).step_by(1013).chain([0, 1, 4, 5, n - 1]) {
            let expected: Vec<u32> = values[offsets[i] as usize..offsets[i + 1] as usize].iter().map(|&v| v as u32).collect();
            assert_eq!(r.list(i as u64), expected, "list {i}");
        }
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
