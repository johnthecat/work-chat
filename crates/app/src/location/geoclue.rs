//! Linux: GeoClue2, the desktop's location service, over the system D-Bus.
//! GeoClue asks the user through the desktop's agent (GNOME and KDE show a
//! prompt for the app named by its desktop id) and can be turned off in
//! the desktop's privacy settings.
//!
//! A thread holds the client and reads the position every few seconds;
//! the locator only looks at what it last read. Also built on macOS with
//! the `portable` feature, for its tests.
#![cfg_attr(target_os = "macos", allow(dead_code))]

use std::{
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, AtomicU8, Ordering},
    },
    time::Duration,
};

use anyhow::{Context as _, Result};
use zbus::{
    blocking::{Connection, Proxy},
    zvariant::OwnedObjectPath,
};

use super::{Access, Fix};

const SERVICE: &str = "org.freedesktop.GeoClue2";
/// GeoClue's "street" level: about a hundred metres, like on macOS.
const ACCURACY_STREET: u32 = 6;
/// Metres moved before GeoClue reports a new position.
const DISTANCE: u32 = 25;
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
        let spawned = std::thread::Builder::new().name("geoclue".into()).spawn(move || {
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
        access_of(self.access.load(Ordering::Relaxed))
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

fn access_of(state: u8) -> Access {
    match state {
        ALLOWED => Access::Allowed,
        DENIED => Access::Denied,
        _ => Access::Asking,
    }
}

/// Start a GeoClue client, then read its position until told to stop.
fn run(access: &AtomicU8, latest: &Mutex<Option<Fix>>, stop: &AtomicBool) -> Result<()> {
    let bus = Connection::system().context("no system bus")?;
    let manager = Proxy::new(&bus, SERVICE, "/org/freedesktop/GeoClue2/Manager", "org.freedesktop.GeoClue2.Manager")
        .context("GeoClue is not available")?;
    let path: OwnedObjectPath = manager.call("GetClient", &()).context("GeoClue is not available")?;
    let client = Proxy::new(&bus, SERVICE, path, "org.freedesktop.GeoClue2.Client")?;
    // The desktop file GeoClue's agent names when it asks the user.
    client.set_property("DesktopId", crate::APP_ID)?;
    client.set_property("RequestedAccuracyLevel", ACCURACY_STREET)?;
    client.set_property("DistanceThreshold", DISTANCE)?;
    // Waits for the user's answer to the agent's prompt; fails if denied.
    client.call::<_, _, ()>("Start", &()).context("location access was refused")?;
    access.store(ALLOWED, Ordering::Relaxed);
    while !stop.load(Ordering::Relaxed) {
        if let Some(fix) = read_fix(&bus, &client)
            && let Ok(mut latest) = latest.lock()
        {
            *latest = Some(fix);
        }
        std::thread::sleep(POLL);
    }
    client.call::<_, _, ()>("Stop", &()).ok();
    Ok(())
}

/// The client's current position: "/" until there is one.
fn read_fix(bus: &Connection, client: &Proxy) -> Option<Fix> {
    let path: OwnedObjectPath = client.get_property("Location").ok()?;
    if path.as_str() == "/" {
        return None;
    }
    let location = Proxy::new(bus, SERVICE, path, "org.freedesktop.GeoClue2.Location").ok()?;
    fix(
        location.get_property("Latitude").ok()?,
        location.get_property("Longitude").ok()?,
        location.get_property("Accuracy").ok()?,
    )
}

/// A fix, if the numbers make one.
fn fix(latitude: f64, longitude: f64, accuracy: f64) -> Option<Fix> {
    let valid = (-90.0..=90.0).contains(&latitude) && (-180.0..=180.0).contains(&longitude) && accuracy >= 0.0;
    valid.then_some(Fix { latitude, longitude, accuracy })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_real_coordinates_make_a_fix() {
        assert_eq!(fix(52.5, 13.4, 30.0), Some(Fix { latitude: 52.5, longitude: 13.4, accuracy: 30.0 }));
        assert_eq!(fix(91.0, 13.4, 30.0), None);
        assert_eq!(fix(52.5, 181.0, 30.0), None);
        assert_eq!(fix(52.5, 13.4, -1.0), None);
    }

    #[test]
    fn the_thread_state_reads_as_access() {
        assert_eq!(access_of(ASKING), Access::Asking);
        assert_eq!(access_of(ALLOWED), Access::Allowed);
        assert_eq!(access_of(DENIED), Access::Denied);
    }
}
