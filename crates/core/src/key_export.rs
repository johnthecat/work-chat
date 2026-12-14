//! Exporting message keys to a passphrase-protected file, and importing
//! such a file (from this app or another Matrix client).

use std::path::PathBuf;

use anyhow::{Context as _, Result};

use crate::Session;

/// The shortest passphrase accepted for an export.
pub const MIN_PASSPHRASE: usize = 12;

impl Session {
    /// Write every message key this device holds to `path`, encrypted with
    /// `passphrase` (the standard Matrix key export format).
    pub async fn export_room_keys(&self, path: PathBuf, passphrase: &str) -> Result<()> {
        crate::activity::act("export message keys".to_owned(), async move {
            anyhow::ensure!(
                passphrase.chars().count() >= MIN_PASSPHRASE,
                "the passphrase needs at least {MIN_PASSPHRASE} characters"
            );
            self.client()
                .encryption()
                .export_room_keys(path.clone(), passphrase, |_| true)
                .await
                .context("exporting the keys")?;
            // The file is encrypted, but nobody else on this computer needs it.
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt as _;
                std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o600))
                    .context("protecting the exported file")?;
            }
            Ok(())
        })
        .await
    }

    /// Read a key export. Returns how many keys were new, and how many the
    /// file held.
    pub async fn import_room_keys(&self, path: PathBuf, passphrase: &str) -> Result<(usize, usize)> {
        crate::activity::act("import message keys".to_owned(), async move {
            let result =
                self.client().encryption().import_room_keys(path, passphrase).await.map_err(|error| match error {
                    matrix_sdk::encryption::RoomKeyImportError::Export(_) => {
                        anyhow::anyhow!("wrong passphrase, or not a key file")
                    }
                    other => anyhow::Error::new(other).context("importing the keys"),
                })?;
            Ok((result.imported_count, result.total_count))
        })
        .await
    }
}
