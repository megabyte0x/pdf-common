//! Locks that outlive a panic of another holder, and what stands in for
//! threads and time where there are none.
use std::sync::{Mutex, MutexGuard, PoisonError};
#[cfg(not(all(target_family = "wasm", target_os = "unknown")))]
pub(crate) use std::time::Instant;

/// A WebAssembly module without imports can start no thread and ask for no
/// time: there, the thread that asks for a page does all of the work.
pub(crate) const HAS_THREADS: bool = !cfg!(all(target_family = "wasm", target_os = "unknown"));

/// A clock that stands still, for where asking the time would panic. A time
/// limit never comes then: the host has to end a page that takes too long.
#[cfg(all(target_family = "wasm", target_os = "unknown"))]
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) struct Instant(std::time::Duration);

#[cfg(all(target_family = "wasm", target_os = "unknown"))]
impl Instant {
    pub(crate) fn now() -> Self {
        Self(std::time::Duration::ZERO)
    }

    pub(crate) fn elapsed(self) -> std::time::Duration {
        Self::now().saturating_duration_since(self)
    }

    pub(crate) fn saturating_duration_since(self, earlier: Self) -> std::time::Duration {
        self.0.saturating_sub(earlier.0)
    }
}

#[cfg(all(target_family = "wasm", target_os = "unknown"))]
impl std::ops::Sub for Instant {
    type Output = std::time::Duration;

    fn sub(self, earlier: Self) -> Self::Output {
        self.saturating_duration_since(earlier)
    }
}

#[cfg(all(target_family = "wasm", target_os = "unknown"))]
impl std::ops::Add<std::time::Duration> for Instant {
    type Output = Self;

    fn add(self, more: std::time::Duration) -> Self {
        Self(self.0.saturating_add(more))
    }
}

/// Locks, ignoring poison: every protected value stays valid at any point.
pub(crate) fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(PoisonError::into_inner)
}
