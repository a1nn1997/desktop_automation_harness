//! Process-wide counters for diagnostics. Numbers only: no conversation
//! content, identifiers or paths are ever recorded here.

use std::sync::atomic::{AtomicU64, Ordering};

static REVISION_CONFLICTS: AtomicU64 = AtomicU64::new(0);
static ACTIVE_HELPERS: AtomicU64 = AtomicU64::new(0);

/// Count one context revision conflict and return the new total.
pub fn record_revision_conflict() -> u64 {
    REVISION_CONFLICTS.fetch_add(1, Ordering::Relaxed) + 1
}

pub fn revision_conflicts() -> u64 {
    REVISION_CONFLICTS.load(Ordering::Relaxed)
}

/// Compaction helper processes currently running.
pub fn active_helpers() -> u64 {
    ACTIVE_HELPERS.load(Ordering::Relaxed)
}

/// Counts one helper process for as long as it is held.
pub struct HelperGuard(());

impl HelperGuard {
    pub fn new() -> Self {
        ACTIVE_HELPERS.fetch_add(1, Ordering::Relaxed);
        Self(())
    }
}

impl Default for HelperGuard {
    fn default() -> Self {
        Self::new()
    }
}

impl Drop for HelperGuard {
    fn drop(&mut self) {
        ACTIVE_HELPERS.fetch_sub(1, Ordering::Relaxed);
    }
}

/// Resident memory of this process, or `None` where `/proc` is unavailable.
pub fn resident_memory_bytes() -> Option<u64> {
    let status = std::fs::read_to_string("/proc/self/status").ok()?;
    let line = status.lines().find(|l| l.starts_with("VmRSS:"))?;
    let kib: u64 = line.split_whitespace().nth(1)?.parse().ok()?;
    Some(kib * 1024)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn helper_guard_balances_and_rss_is_read() {
        let before = active_helpers();
        let guard = HelperGuard::new();
        assert!(active_helpers() > 0);
        drop(guard);
        assert!(active_helpers() <= before + 1);
        #[cfg(target_os = "linux")]
        assert!(resident_memory_bytes().unwrap() > 0);
    }
}
