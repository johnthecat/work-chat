//! Windows: the system Geolocator. Windows asks the user the first time
//! (Settings → Privacy → Location, "Let desktop apps access your
//! location", decides for apps like this one).
//!
//! A thread asks for access, then reads the position every few seconds
//! (see [`super::polled`]).

use std::time::Duration;

use anyhow::{Result, bail};
use windows::{
    Devices::Geolocation::{GeolocationAccessStatus, Geolocator, PositionAccuracy},
    Win32::System::WinRT::{RO_INIT_MULTITHREADED, RoInitialize},
};

use super::{Fix, polled::Shared};

const POLL: Duration = Duration::from_secs(5);

pub(super) fn run(shared: &Shared) -> Result<()> {
    // SAFETY: initialises WinRT for this thread, which is ours alone.
    // Already initialised is fine too.
    let _ = unsafe { RoInitialize(RO_INIT_MULTITHREADED) };
    if Geolocator::RequestAccessAsync()?.join()? != GeolocationAccessStatus::Allowed {
        bail!("location access is off for this app");
    }
    shared.allow();
    let locator = Geolocator::new()?;
    // About a hundred metres, like on macOS: no need for GPS.
    locator.SetDesiredAccuracy(PositionAccuracy::Default)?;
    while !shared.stopped() {
        match read_fix(&locator) {
            Ok(fix) => shared.set(fix),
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
