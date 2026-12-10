//! Make the project's update signing key, once.
//!
//!     cargo run --release -p work-chat-update-tools --bin update-keygen -- <secret key file>
//!
//! Asks for a password (or takes UPDATE_SIGNING_PASSWORD) and writes the
//! password-protected secret key to the file you name: keep it out of the
//! repository, in a password manager. Writes the public key to
//! `packaging/update/minisign.pub`, which every build of the app carries;
//! commit that. See docs/RELEASING.md, "Updates".

use std::io::Write as _;

use anyhow::{Context as _, Result, bail};
use minisign::{KeyAlgorithm, KeyPair};

const PUBLIC_KEY: &str = "packaging/update/minisign.pub";

fn main() -> Result<()> {
    let secret_path = std::env::args_os().nth(1).context("usage: update-keygen <secret key file>")?;
    let public_path = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../..").join(PUBLIC_KEY);
    if public_path.exists() {
        bail!("{PUBLIC_KEY} exists: the app already trusts a key. Delete it first to replace the key.");
    }
    // None: minisign asks for it, twice.
    let password = std::env::var("UPDATE_SIGNING_PASSWORD").ok();
    // Ed25519: what minisign-verify, in the app, checks.
    let pair = KeyPair::generate_encrypted_keypair(KeyAlgorithm::Ed25519, password)?;

    let mut options = std::fs::OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o600);
    let mut secret = options.open(&secret_path).context("creating the secret key file")?;
    secret.write_all(pair.sk.to_box(Some("Work Chat update signing key"))?.to_string().as_bytes())?;

    std::fs::create_dir_all(public_path.parent().unwrap())?;
    std::fs::write(&public_path, pair.pk.to_box()?.to_string())?;
    println!("Secret key: {} (keep it safe, out of the repository)", std::path::Path::new(&secret_path).display());
    println!("Public key: {PUBLIC_KEY} (commit it)");
    println!("Next: add the secret key file's contents and its password to the `release`");
    println!("environment as UPDATE_SIGNING_KEY and UPDATE_SIGNING_PASSWORD.");
    Ok(())
}
