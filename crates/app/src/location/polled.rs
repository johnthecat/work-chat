//! A locator whose platform code runs on a thread of its own, asking for
//! access and then reading the position every few seconds; the locator
//! only looks at what the thread last read. GeoClue (Linux) and the
//! Geolocator (Windows) work this way.
#![cfg_attr(target_os = "macos", allow(dead_code))]

use std::sync::{
    Arc, Mutex,
    atomic::{AtomicBool, AtomicU8, Ordering},
};

use super::{Access, Fix};

const ASKING: u8 = 0;
const ALLOWED: u8 = 1;
const DENIED: u8 = 2;

/// What the thread and the locator share.
pub(super) struct Shared {
    access: AtomicU8,
    latest: Mutex<Option<Fix>>,
    stop: AtomicBool,
}

impl Shared {
    /// The user let the app read the location.
    pub fn allow(&self) {
        self.access.store(ALLOWED, Ordering::Relaxed);
    }

    pub fn set(&self, fix: Fix) {
        if let Ok(mut latest) = self.latest.lock() {
            *latest = Some(fix);
        }
    }

    /// The locator is gone: the thread should end.
    pub fn stopped(&self) -> bool {
        self.stop.load(Ordering::Relaxed)
    }
}

/// Keeps location updates running until dropped.
pub struct Locator {
    shared: Arc<Shared>,
}

impl Locator {
    pub fn start() -> Self {
        #[cfg(windows)]
        let (name, run) = ("geolocator", super::winrt::run);
        #[cfg(not(windows))]
        let (name, run) = ("geoclue", super::geoclue::run);
        let shared =
            Arc::new(Shared { access: AtomicU8::new(ASKING), latest: Mutex::new(None), stop: AtomicBool::new(false) });
        let thread_shared = shared.clone();
        let spawned = std::thread::Builder::new().name(name.into()).spawn(move || {
            if let Err(error) = run(&thread_shared) {
                tracing::warn!("location: {error:#}");
                thread_shared.access.store(DENIED, Ordering::Relaxed);
            }
        });
        if spawned.is_err() {
            shared.access.store(DENIED, Ordering::Relaxed);
        }
        Self { shared }
    }

    pub fn access(&self) -> Access {
        access_of(self.shared.access.load(Ordering::Relaxed))
    }

    /// The latest position, once there is one.
    pub fn latest(&self) -> Option<Fix> {
        *self.shared.latest.lock().ok()?
    }
}

impl Drop for Locator {
    fn drop(&mut self) {
        self.shared.stop.store(true, Ordering::Relaxed);
    }
}

fn access_of(state: u8) -> Access {
    match state {
        ALLOWED => Access::Allowed,
        DENIED => Access::Denied,
        _ => Access::Asking,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_thread_state_reads_as_access() {
        assert_eq!(access_of(ASKING), Access::Asking);
        assert_eq!(access_of(ALLOWED), Access::Allowed);
        assert_eq!(access_of(DENIED), Access::Denied);
    }
}
