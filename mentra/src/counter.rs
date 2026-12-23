//! Identifiers counted up in an atomic.

use std::sync::atomic::{AtomicU64, Ordering};

/// Takes the counter's current value and advances it, or returns `None`,
/// leaving it alone, once it cannot advance without repeating a value.
//
// `fetch_update` was renamed `try_update` in a release newer than the minimum
// supported Rust. Remove the allowance when that minimum has the new name.
#[allow(deprecated)]
pub(crate) fn take_next(counter: &AtomicU64) -> Option<u64> {
    counter
        .fetch_update(Ordering::Relaxed, Ordering::Relaxed, |id| id.checked_add(1))
        .ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_counter_advances_until_it_would_repeat() {
        let counter = AtomicU64::new(u64::MAX - 1);
        assert_eq!(take_next(&counter), Some(u64::MAX - 1));
        assert_eq!(take_next(&counter), None);
        assert_eq!(counter.load(Ordering::Relaxed), u64::MAX);
    }
}
