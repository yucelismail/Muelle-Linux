//! Memory that the allocator keeps for later.

/// Gives what is free back to the system. While apps come and go, icons are
/// drawn in several sizes that are soon gone again, and glibc would keep up to
/// 3 MiB of that for as long as the dock runs.
pub fn give_back() {
    // Other allocators do not have it.
    #[cfg(target_env = "gnu")]
    // SAFETY: it may be called at any time, from any thread.
    unsafe {
        libc::malloc_trim(0);
    }
}

/// Has what is free at the end of a heap go back as soon as it is this much.
/// Otherwise glibc raises that with each large picture that is let go of, and
/// `give_back` does not reach the ends of the heaps of other threads. Before
/// there are any.
pub fn keep_little() {
    #[cfg(target_env = "gnu")]
    // SAFETY: it only sets a number of the allocator.
    unsafe {
        libc::mallopt(libc::M_TRIM_THRESHOLD, 128 * 1024);
    }
}
