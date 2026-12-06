//! Process-wide memory settings: `system.max_memory`, the limit for query
//! execution, and `system.block_cache_size`, the budget of the block cache.
//!
//! One memory pool serves every bundle in the process. A Flight server with
//! many sessions, or a notebook with several open bundles, then has one real
//! limit, not one limit per bundle. The limit can change after the pool is
//! created (`SET CONFIG`); a new limit applies to new reservations.
//!
//! The pool covers query execution only. Caches (block, layout, index) are
//! outside it; the block cache has its own budget.

use crate::bundle::block_cache::GLOBAL_BLOCK_CACHE;
use crate::bundle_config::Scope;
use crate::bundle_config::{BundleConfig, ConfigSource};
use crate::BundlebaseError;
use bundlebase_common::config::ConfigKey;
use bundlebase_common::system_config::{BLOCK_CACHE_SIZE_CFG, MAX_MEMORY_CFG};
use datafusion::error::{DataFusionError, Result};
use datafusion::execution::memory_pool::{
    MemoryLimit, MemoryPool, MemoryReservation, TrackConsumersPool,
};
use std::fmt::{Display, Formatter};
use std::num::NonZeroUsize;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, OnceLock};

/// Default limit, as a percent of system memory.
const DEFAULT_PERCENT: usize = 50;

/// A pool with a limit that can change. Grants reservations greedily, like
/// DataFusion's `GreedyMemoryPool`.
#[derive(Debug)]
struct ResizablePool {
    limit: Arc<AtomicUsize>,
    used: AtomicUsize,
}

impl MemoryPool for ResizablePool {
    fn name(&self) -> &str {
        "bundlebase"
    }

    fn grow(&self, _reservation: &MemoryReservation, additional: usize) {
        self.used.fetch_add(additional, Ordering::Relaxed);
    }

    fn shrink(&self, _reservation: &MemoryReservation, shrink: usize) {
        self.used.fetch_sub(shrink, Ordering::Relaxed);
    }

    fn try_grow(&self, reservation: &MemoryReservation, additional: usize) -> Result<()> {
        let limit = self.limit.load(Ordering::Relaxed);
        self.used
            .try_update(Ordering::Relaxed, Ordering::Relaxed, |used| {
                let new_used = used.checked_add(additional)?;
                (new_used <= limit).then_some(new_used)
            })
            .map_err(|used| {
                DataFusionError::ResourcesExhausted(format!(
                    "Failed to allocate {} bytes for {}: {} of the {} byte limit \
                     (system.max_memory) are in use",
                    additional,
                    reservation.consumer().name(),
                    used,
                    limit
                ))
            })?;
        Ok(())
    }

    fn reserved(&self) -> usize {
        self.used.load(Ordering::Relaxed)
    }

    fn memory_limit(&self) -> MemoryLimit {
        MemoryLimit::Finite(self.limit.load(Ordering::Relaxed))
    }
}

impl Display for ResizablePool {
    fn fmt(&self, f: &mut Formatter<'_>) -> std::fmt::Result {
        write!(
            f,
            "bundlebase(used: {}, limit: {})",
            self.used.load(Ordering::Relaxed),
            self.limit.load(Ordering::Relaxed)
        )
    }
}

struct ProcessPool {
    pool: Arc<dyn MemoryPool>,
    limit: Arc<AtomicUsize>,
}

fn process_pool() -> &'static ProcessPool {
    static POOL: OnceLock<ProcessPool> = OnceLock::new();
    POOL.get_or_init(|| {
        let limit = Arc::new(AtomicUsize::new(percent_of_system_memory(DEFAULT_PERCENT)));
        let inner = ResizablePool {
            limit: Arc::clone(&limit),
            used: AtomicUsize::new(0),
        };
        // Name the largest consumers in the error when the limit is reached.
        let top = NonZeroUsize::new(5).unwrap_or(NonZeroUsize::MIN);
        ProcessPool {
            pool: Arc::new(TrackConsumersPool::new(inner, top)),
            limit,
        }
    })
}

/// The memory pool shared by every bundle runtime in this process.
pub(crate) fn process_memory_pool() -> Arc<dyn MemoryPool> {
    Arc::clone(&process_pool().pool)
}

/// The current limit in bytes.
pub fn max_memory_bytes() -> usize {
    process_pool().limit.load(Ordering::Relaxed)
}

/// Parse a `system.max_memory` value to bytes: a size (`4GB`, `512M`, a byte
/// count) or a percent of system memory from 1% to 100% (`50%`).
pub fn parse_max_memory(text: &str) -> Result<usize, BundlebaseError> {
    let invalid = |reason: String| -> BundlebaseError {
        format!(
            "Invalid system.max_memory value: {reason}. Use a size such as 4GB or \
             512M, or a percent of system memory such as 50%."
        )
        .into()
    };
    let trimmed = text.trim();
    let bytes = match trimmed.strip_suffix('%') {
        Some(number) => {
            let percent = number
                .trim()
                .parse::<usize>()
                .ok()
                .filter(|p| (1..=100).contains(p))
                .ok_or_else(|| invalid(format!("'{trimmed}' is not a percent from 1% to 100%")))?;
            percent_of_system_memory(percent)
        }
        None => bundlebase_common::byte_size::parse_byte_size(trimmed).map_err(invalid)?,
    };
    if bytes == 0 {
        return Err(invalid(format!("'{trimmed}' is zero")));
    }
    Ok(bytes)
}

/// Set the limit from a `system.max_memory` value.
fn set_max_memory(text: &str) -> Result<(), BundlebaseError> {
    let bytes = parse_max_memory(text)?;
    process_pool().limit.store(bytes, Ordering::Relaxed);
    Ok(())
}

/// Parse a `system.block_cache_size` value to bytes. `0` turns the cache off.
pub fn parse_block_cache_size(text: &str) -> Result<usize, BundlebaseError> {
    bundlebase_common::byte_size::parse_byte_size(text).map_err(|reason| {
        format!("Invalid system.block_cache_size value: {reason}. Use a size such as 500M or 2GB.")
            .into()
    })
}

/// The process-wide keys. Each is runtime-only.
const PROCESS_KEYS: [ConfigKey; 2] = [MAX_MEMORY_CFG, BLOCK_CACHE_SIZE_CFG];

fn process_key(scope: &str, key: &str) -> Option<ConfigKey> {
    PROCESS_KEYS
        .into_iter()
        .find(|k| k.scope.name == scope && k.key == key)
}

/// Whether `scope`/`key` is a setting shared by every bundle in the process.
pub fn is_process_wide(scope: &Scope, key: &str) -> bool {
    process_key(scope.as_str(), key).is_some()
}

/// Check a value for a process-wide key without applying it. Other keys
/// pass.
pub(crate) fn validate_process_setting(
    scope: &Scope,
    key: &str,
    value: &str,
) -> Result<(), BundlebaseError> {
    match process_key(scope.as_str(), key) {
        Some(k) if k.key == MAX_MEMORY_CFG.key => parse_max_memory(value).map(|_| ()),
        Some(_) => parse_block_cache_size(value).map(|_| ()),
        None => Ok(()),
    }
}

/// Apply a value for a process-wide key. Other keys are ignored.
pub(crate) fn apply_process_setting(
    scope: &Scope,
    key: &str,
    value: &str,
) -> Result<(), BundlebaseError> {
    match process_key(scope.as_str(), key) {
        Some(k) if k.key == MAX_MEMORY_CFG.key => set_max_memory(value),
        Some(_) => {
            GLOBAL_BLOCK_CACHE.set_budget(parse_block_cache_size(value)?);
            Ok(())
        }
        None => Ok(()),
    }
}

/// Apply the process-wide keys that a source of `config` sets (passed
/// config, environment, runtime). A default does not reset a value that
/// another bundle in this process set.
pub(crate) fn apply_configured_process_settings(
    config: &BundleConfig,
) -> Result<(), BundlebaseError> {
    for entry in config.all_values()? {
        if entry.active
            && entry.source != ConfigSource::Default
            && is_process_wide(&entry.scope, &entry.key)
        {
            apply_process_setting(&entry.scope, &entry.key, &entry.value)?;
        }
    }
    Ok(())
}

/// `percent` of the system's physical memory. When that size is unknown,
/// no limit (`usize::MAX`).
fn percent_of_system_memory(percent: usize) -> usize {
    match total_system_memory() {
        Some(total) => total / 100 * percent,
        None => usize::MAX,
    }
}

#[cfg(unix)]
fn total_system_memory() -> Option<usize> {
    // SAFETY: sysconf only reads system values; it has no preconditions.
    let (pages, page_size) = unsafe {
        (
            libc::sysconf(libc::_SC_PHYS_PAGES),
            libc::sysconf(libc::_SC_PAGESIZE),
        )
    };
    if pages <= 0 || page_size <= 0 {
        return None;
    }
    usize::try_from(pages)
        .ok()?
        .checked_mul(usize::try_from(page_size).ok()?)
}

#[cfg(not(unix))]
fn total_system_memory() -> Option<usize> {
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_sizes_and_percents() -> Result<(), BundlebaseError> {
        assert_eq!(parse_max_memory("4MB")?, 4 * 1024 * 1024);
        assert_eq!(parse_max_memory("1048576")?, 1_048_576);
        if total_system_memory().is_some() {
            assert_eq!(parse_max_memory("100%")?, percent_of_system_memory(100));
            assert!(parse_max_memory("50%")? < parse_max_memory("100%")?);
        }
        Ok(())
    }

    #[test]
    fn rejects_bad_values() {
        for bad in ["lots", "0", "0%", "101%", "150%", "-5%", "%", "1.5G"] {
            assert!(parse_max_memory(bad).is_err(), "{bad:?} must be rejected");
        }
    }
}
