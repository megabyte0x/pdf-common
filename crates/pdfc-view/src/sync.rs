//! Locks that outlive a panic of another holder.
use std::sync::{Mutex, MutexGuard, PoisonError};

/// Locks, ignoring poison: every protected value stays valid at any point.
pub(crate) fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(PoisonError::into_inner)
}

pub(crate) fn knob(i: usize, or: usize) -> usize {
    static K: std::sync::OnceLock<Vec<Option<usize>>> = std::sync::OnceLock::new();
    K.get_or_init(|| {
        std::env::var("PDFC_KNOBS").unwrap_or_default().split(',').map(|x| x.parse().ok()).collect()
    }).get(i).copied().flatten().unwrap_or(or)
}
