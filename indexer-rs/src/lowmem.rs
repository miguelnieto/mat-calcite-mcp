//! Whether the memory, and the disk, are enough to index a dump: checked once the first pass has counted the objects,
//! before the work that needs the memory, so that the indexer stops with a message rather than being killed by the
//! system partway through.
//!
//! The peak memory is about [`BYTES_PER_OBJECT`] per object (the inbound references, built while the outbound ones
//! are held). When the memory available is less, `--low-memory` lets the indexer use the system's swap for the rest:
//! slower, as the arrays are read at random, but it finishes. The system writes a page to swap only when the memory is
//! needed, which suits this work far better than arrays in files of their own (tried: the system writes such files'
//! pages back early, and the indexer, changing them at random, had them written many times over).

/// The peak memory of the indexer, per object: about 70 measured, with some margin.
pub const BYTES_PER_OBJECT: u64 = 80;

/// The disk the index files take, per object: about 57 measured on the bench dumps.
pub const INDEX_BYTES_PER_OBJECT: u64 = 60;

/// A test's override of what the system says (`HPROF_INDEXER_TEST_MEMORY` and `HPROF_INDEXER_TEST_SWAP`, bytes).
fn test_value(name: &str) -> Option<u64> {
    std::env::var(name).ok()?.parse().ok()
}

/// The memory the program can still take, in bytes: what the system says is available, and at most what is left under
/// the limits of the control groups it runs in (a container's memory limit), counting the pages of files the system
/// can drop as free. None when unknown.
pub fn available() -> Option<u64> {
    if let Some(v) = test_value("HPROF_INDEXER_TEST_MEMORY") {
        return Some(v);
    }
    #[cfg(target_os = "linux")]
    {
        let mut free = meminfo("MemAvailable:")?;
        if let Some(left) = cgroup_left(false) {
            free = free.min(left);
        }
        Some(free)
    }
    #[cfg(target_os = "macos")]
    {
        sysctl_u64(c"hw.memsize")
    }
    #[cfg(not(any(target_os = "linux", target_os = "macos")))]
    {
        None
    }
}

/// The free swap the program can use, in bytes: the system's, and at most what the control groups' swap limits leave.
/// None when unknown (macOS, which makes its swap as it needs it, and Windows).
pub fn swap() -> Option<u64> {
    if let Some(v) = test_value("HPROF_INDEXER_TEST_SWAP") {
        return Some(v);
    }
    #[cfg(target_os = "linux")]
    {
        let mut free = meminfo("SwapFree:")?;
        if let Some(left) = cgroup_left(true) {
            free = free.min(left);
        }
        Some(free)
    }
    #[cfg(not(target_os = "linux"))]
    {
        None
    }
}

#[cfg(target_os = "linux")]
fn meminfo(field: &str) -> Option<u64> {
    let meminfo = std::fs::read_to_string("/proc/meminfo").ok()?;
    let kb: u64 = meminfo.lines().find(|l| l.starts_with(field))?.split_whitespace().nth(1)?.parse().ok()?;
    Some(kb * 1024)
}

/// What is left under the memory (or swap) limits of the control groups the program is in, the least of them: cgroup
/// v2, and v1's memory controller. Of the memory used, the pages of files (the dump's) count as free, as the system
/// drops them when it needs room.
#[cfg(target_os = "linux")]
fn cgroup_left(swap: bool) -> Option<u64> {
    use std::path::Path;
    let groups = std::fs::read_to_string("/proc/self/cgroup").ok()?;
    let read = |p: &Path| std::fs::read_to_string(p).ok().and_then(|s| s.trim().parse::<u64>().ok());
    let stat = |p: &Path, key: &str| -> Option<u64> {
        let s = std::fs::read_to_string(p).ok()?;
        s.lines().find_map(|l| l.strip_prefix(key)?.strip_prefix(' ')?.trim().parse().ok())
    };
    let mut least: Option<u64> = None;
    for line in groups.lines() {
        let mut parts = line.splitn(3, ':');
        let (_, controllers, path) = (parts.next(), parts.next().unwrap_or(""), parts.next().unwrap_or(""));
        let v2 = controllers.is_empty();
        if !v2 && !controllers.split(',').any(|c| c == "memory") {
            continue;
        }
        let root = if v2 { "/sys/fs/cgroup" } else { "/sys/fs/cgroup/memory" };
        // the group and each of its parents may have a limit
        let mut dir = Path::new(root).join(path.trim_start_matches('/'));
        loop {
            let left = if v2 && swap {
                read(&dir.join("memory.swap.max")).zip(read(&dir.join("memory.swap.current"))).map(|(m, u)| m.saturating_sub(u))
            } else if v2 {
                let files = stat(&dir.join("memory.stat"), "file").unwrap_or(0);
                read(&dir.join("memory.max"))
                    .zip(read(&dir.join("memory.current")))
                    .map(|(m, u)| m.saturating_sub(u.saturating_sub(files)))
            } else if swap {
                // v1 limits memory and swap together
                None
            } else {
                let files = stat(&dir.join("memory.stat"), "total_cache").unwrap_or(0);
                read(&dir.join("memory.limit_in_bytes"))
                    .zip(read(&dir.join("memory.usage_in_bytes")))
                    .map(|(m, u)| m.saturating_sub(u.saturating_sub(files)))
            };
            if let Some(left) = left {
                least = Some(least.map_or(left, |l| l.min(left)));
            }
            if dir.as_path() == Path::new(root) || !dir.pop() {
                break;
            }
        }
    }
    least
}

#[cfg(target_os = "macos")]
fn sysctl_u64(name: &std::ffi::CStr) -> Option<u64> {
    let mut v: u64 = 0;
    let mut len = std::mem::size_of::<u64>();
    // SAFETY: a NUL-terminated name, and a buffer of the size given
    let r = unsafe { libc::sysctlbyname(name.as_ptr(), &mut v as *mut u64 as *mut libc::c_void, &mut len, std::ptr::null_mut(), 0) };
    (r == 0).then_some(v)
}

/// The free space on the disk of a folder, in bytes, for a program that is not root. None when unknown.
pub fn free_disk(dir: &std::path::Path) -> Option<u64> {
    #[cfg(unix)]
    {
        use std::os::unix::ffi::OsStrExt;
        let name = std::ffi::CString::new(dir.as_os_str().as_bytes()).ok()?;
        // SAFETY: statvfs fills the struct it is given
        let mut st: libc::statvfs = unsafe { std::mem::zeroed() };
        let r = unsafe { libc::statvfs(name.as_ptr(), &mut st) };
        (r == 0).then(|| st.f_bavail as u64 * st.f_frsize as u64)
    }
    #[cfg(not(unix))]
    {
        let _ = dir;
        None
    }
}

/// GB with one decimal, for messages, or MB under 1 GB.
pub fn gb(bytes: u64) -> String {
    if bytes < 1 << 30 {
        format!("{:.0} MB", (bytes as f64 / (1u64 << 20) as f64).ceil())
    } else {
        format!("{:.1} GB", bytes as f64 / (1u64 << 30) as f64)
    }
}

/// What the check decides.
#[derive(Debug, PartialEq)]
pub enum Verdict {
    /// The memory is enough.
    Fits,
    /// With --low-memory, the memory is not enough but with swap it is: this much is to come from swap.
    Swap(u64),
    /// Not enough: why, and what to do.
    Refuse(String),
}

/// Whether `need` more bytes fit, given the memory and swap available (None when unknown), with or without
/// --low-memory.
pub fn decide(objects: u64, need: u64, memory: Option<u64>, swap: Option<u64>, low_memory: bool) -> Verdict {
    let Some(memory) = memory else { return Verdict::Fits };
    if memory >= need {
        return Verdict::Fits;
    }
    let short = need - memory;
    let what = format!("indexing {objects} objects needs about {} more memory, and {} is available", gb(need), gb(memory));
    match (low_memory, swap) {
        (true, Some(swap)) if swap >= short => Verdict::Swap(short),
        (true, Some(swap)) => Verdict::Refuse(format!(
            "{what}, and {} of swap is free, {} short: add swap (or memory), or run with --no-memory-check to try anyway",
            gb(swap),
            gb(short - swap)
        )),
        // swap unknown: macOS makes its own as it needs it
        (true, None) => Verdict::Swap(short),
        (false, Some(swap)) if swap >= short => Verdict::Refuse(format!(
            "{what}: --low-memory lets it use the system's swap for the other {} ({} free), slower; or give it more memory",
            gb(short),
            gb(swap)
        )),
        (false, Some(swap)) => Verdict::Refuse(format!(
            "{what}, and only {} of swap is free: give it more memory, or add at least {} of swap and run with \
             --low-memory (slower)",
            gb(swap),
            gb(short - swap)
        )),
        (false, None) => Verdict::Refuse(format!(
            "{what}: give it more memory, or run with --low-memory to let the system swap (slower)"
        )),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    const G: u64 = 1 << 30;

    #[test]
    fn fits_or_says_what_to_do() {
        assert_eq!(decide(1, 4 * G, Some(5 * G), Some(0), false), Verdict::Fits);
        assert_eq!(decide(1, 4 * G, None, None, false), Verdict::Fits);
        // short by 3 GB, with 8 GB of swap
        assert!(matches!(decide(1, 4 * G, Some(G), Some(8 * G), false), Verdict::Refuse(m) if m.contains("--low-memory lets it use")));
        assert_eq!(decide(1, 4 * G, Some(G), Some(8 * G), true), Verdict::Swap(3 * G));
        // short by 3 GB, with 1 GB of swap
        assert!(matches!(decide(1, 4 * G, Some(G), Some(G), false), Verdict::Refuse(m) if m.contains("add at least 2.0 GB of swap")));
        assert!(matches!(decide(1, 4 * G, Some(G), Some(G), true), Verdict::Refuse(m) if m.contains("2.0 GB short")));
        assert_eq!(decide(1, 4 * G, Some(G), None, true), Verdict::Swap(3 * G));
    }
}
