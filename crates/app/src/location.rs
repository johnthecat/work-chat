//! Where this computer is, for sharing a live location. Asked of the OS only
//! while a share runs; the OS asks the user for permission the first time:
//! CoreLocation on macOS, GeoClue on Linux, the Geolocator on Windows.
//!
//! The location manager lives on the main thread (CoreLocation delivers
//! updates on the run loop that created it), so a [`Locator`] is not `Send`.

/// A position fix.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Fix {
    pub latitude: f64,
    pub longitude: f64,
    /// Radius of uncertainty, in metres.
    pub accuracy: f64,
}

impl Fix {
    /// As a `geo:` URI (RFC 5870), with the uncertainty.
    pub fn geo_uri(&self) -> String {
        format!("geo:{:.6},{:.6};u={:.0}", self.latitude, self.longitude, self.accuracy.max(0.))
    }
}

/// Where the user turns location access back on.
pub const TURN_ON: &str = if cfg!(target_os = "macos") {
    "Turn it on in System Settings \u{2192} Privacy & Security \u{2192} Location Services."
} else if cfg!(windows) {
    "Turn it on in Settings \u{2192} Privacy & security \u{2192} Location."
} else {
    "Turn on location services in the system\u{2019}s privacy settings. It needs GeoClue."
};

/// Whether the app may read the location.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Access {
    /// The user hasn't answered the system's question yet.
    Asking,
    Allowed,
    /// Turned off for this app, or for the whole computer.
    Denied,
}

#[cfg(target_os = "macos")]
pub use mac::Locator;

#[cfg(target_os = "macos")]
mod mac {
    use objc2::rc::Retained;
    use objc2_core_location::{CLAuthorizationStatus, CLLocationManager};

    use super::{Access, Fix};

    /// Keeps location updates running until dropped.
    pub struct Locator {
        manager: Retained<CLLocationManager>,
    }

    impl Locator {
        /// Start updates, asking for permission if it was never asked.
        pub fn start() -> Self {
            // SAFETY: plain CoreLocation calls, on the main thread.
            unsafe {
                let manager = CLLocationManager::new();
                // About a building's accuracy is plenty, and spares the
                // battery; small moves don't need to be reported.
                manager.setDesiredAccuracy(100.0);
                manager.setDistanceFilter(25.0);
                if manager.authorizationStatus() == CLAuthorizationStatus::NotDetermined {
                    manager.requestWhenInUseAuthorization();
                }
                manager.startUpdatingLocation();
                Self { manager }
            }
        }

        pub fn access(&self) -> Access {
            // SAFETY: plain CoreLocation calls, on the main thread.
            unsafe {
                if !CLLocationManager::locationServicesEnabled_class() {
                    return Access::Denied;
                }
                match self.manager.authorizationStatus() {
                    CLAuthorizationStatus::NotDetermined => Access::Asking,
                    CLAuthorizationStatus::AuthorizedAlways | CLAuthorizationStatus::AuthorizedWhenInUse => {
                        Access::Allowed
                    }
                    _ => Access::Denied,
                }
            }
        }

        /// The latest position, once there is one.
        pub fn latest(&self) -> Option<Fix> {
            // SAFETY: plain CoreLocation calls, on the main thread.
            unsafe {
                let location = self.manager.location()?;
                let coordinate = location.coordinate();
                let accuracy = location.horizontalAccuracy();
                // A negative accuracy marks an invalid fix.
                (accuracy >= 0.0).then_some(Fix {
                    latitude: coordinate.latitude,
                    longitude: coordinate.longitude,
                    accuracy,
                })
            }
        }
    }

    impl Drop for Locator {
        fn drop(&mut self) {
            // SAFETY: plain CoreLocation call, on the main thread.
            unsafe { self.manager.stopUpdatingLocation() };
        }
    }
}

#[cfg(any(target_os = "linux", windows))]
pub use polled::Locator;

// Also on macOS with the portable feature, for its tests.
#[cfg(any(target_os = "linux", windows, all(target_os = "macos", feature = "portable")))]
mod polled;

// Linux; on macOS too with the portable feature, for its tests.
#[cfg(any(target_os = "linux", all(target_os = "macos", feature = "portable")))]
mod geoclue;

#[cfg(windows)]
mod winrt;

#[cfg(test)]
mod tests {
    use super::Fix;

    #[test]
    fn geo_uri_has_coordinates_and_uncertainty() {
        let fix = Fix { latitude: 52.520008, longitude: 13.404954, accuracy: 35.4 };
        assert_eq!(fix.geo_uri(), "geo:52.520008,13.404954;u=35");
    }
}
