//! Memory this process has freed but the allocator still holds.

/// Hand it back to the system.
///
/// glibc keeps a separate heap per thread and returns only the free end of
/// each. gwt starts and opens pages on many threads at once, and what they
/// needed for a moment stayed with the process for as long as it ran: about
/// half of what it held (docs/perf/issue-8631/seats.md). Other systems' allocators are
/// left to themselves.
///
/// It takes some 10 ms when there is little to return. Call it from a thread
/// of its own, about once a minute.
pub fn release() {
    #[cfg(all(target_os = "linux", target_env = "gnu"))]
    // SAFETY: malloc_trim has no preconditions and is thread-safe.
    unsafe {
        libc::malloc_trim(0);
    }
}

#[cfg(all(test, target_os = "linux", target_env = "gnu"))]
mod tests {
    use super::*;

    fn resident_mb() -> usize {
        let statm = std::fs::read_to_string("/proc/self/statm").expect("statm");
        let pages: usize = statm
            .split_whitespace()
            .nth(1)
            .and_then(|pages| pages.parse().ok())
            .expect("resident pages");
        pages * 4 / 1024
    }

    #[test]
    fn what_a_burst_left_behind_goes_back_to_the_system() {
        let mut blocks: Vec<Vec<u8>> = (0..128 * 1024).map(|_| vec![1; 1024]).collect();
        // A block at the end keeps glibc from returning anything by itself.
        let last = blocks.pop();
        drop(blocks);
        let held = resident_mb();

        release();

        let kept = resident_mb();
        assert!(kept + 64 < held, "{held} MB before, {kept} MB after");
        drop(last);
    }
}
