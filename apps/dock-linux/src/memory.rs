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
