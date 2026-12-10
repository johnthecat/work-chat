//! Windows: the system Geolocator. Windows asks the user the first time
//! (Settings → Privacy → Location, "Let desktop apps access your
//! location", decides for apps like this one).
//!
//! A thread asks for access, then reads the position every few seconds;
//! the locator only looks at what it last read.

use std::{
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, AtomicU8, Ordering},
    },
    time::Duration,
};

use anyhow::{Result, bail};
use windows::{
    Devices::Geolocation::{GeolocationAccessStatus, Geolocator, PositionAccuracy},
    Win32::System::WinRT::{RO_INIT_MULTITHREADED, RoInitialize},
};

use super::{Access, Fix};

const POLL: Duration = Duration::from_secs(5);

const ASKING: u8 = 0;
const ALLOWED: u8 = 1;
const DENIED: u8 = 2;

/// Keeps location updates running until dropped.
pub struct Locator {
    access: Arc<AtomicU8>,
    latest: Arc<Mutex<Option<Fix>>>,
    stop: Arc<AtomicBool>,
}

impl Locator {
    pub fn start() -> Self {
        let access = Arc::new(AtomicU8::new(ASKING));
        let latest = Arc::new(Mutex::new(None));
        let stop = Arc::new(AtomicBool::new(false));
        let (thread_access, thread_latest, thread_stop) = (access.clone(), latest.clone(), stop.clone());
        let spawned = std::thread::Builder::new().name("geolocator".into()).spawn(move || {
            if let Err(error) = run(&thread_access, &thread_latest, &thread_stop) {
                tracing::warn!("location: {error:#}");
                thread_access.store(DENIED, Ordering::Relaxed);
            }
        });
        if spawned.is_err() {
            access.store(DENIED, Ordering::Relaxed);
        }
        Self { access, latest, stop }
    }

    pub fn access(&self) -> Access {
        match self.access.load(Ordering::Relaxed) {
            ALLOWED => Access::Allowed,
            DENIED => Access::Denied,
            _ => Access::Asking,
        }
    }

    /// The latest position, once there is one.
    pub fn latest(&self) -> Option<Fix> {
        *self.latest.lock().ok()?
    }
}

impl Drop for Locator {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
    }
}

fn run(access: &AtomicU8, latest: &Mutex<Option<Fix>>, stop: &AtomicBool) -> Result<()> {
    // SAFETY: initialises WinRT for this thread, which is ours alone.
    // Already initialised is fine too.
    let _ = unsafe { RoInitialize(RO_INIT_MULTITHREADED) };
    if Geolocator::RequestAccessAsync()?.join()? != GeolocationAccessStatus::Allowed {
        bail!("location access is off for this app");
    }
    access.store(ALLOWED, Ordering::Relaxed);
    let locator = Geolocator::new()?;
    // About a hundred metres, like on macOS: no need for GPS.
    locator.SetDesiredAccuracy(PositionAccuracy::Default)?;
    while !stop.load(Ordering::Relaxed) {
        match read_fix(&locator) {
            Ok(fix) => {
                if let Ok(mut latest) = latest.lock() {
                    *latest = Some(fix);
                }
            }
            Err(error) => tracing::debug!("location: {error}"),
        }
        std::thread::sleep(POLL);
    }
    Ok(())
}

fn read_fix(locator: &Geolocator) -> windows::core::Result<Fix> {
    let coordinate = locator.GetGeopositionAsync()?.join()?.Coordinate()?;
    let position = coordinate.Point()?.Position()?;
    Ok(Fix { latitude: position.Latitude, longitude: position.Longitude, accuracy: coordinate.Accuracy()? })
}
