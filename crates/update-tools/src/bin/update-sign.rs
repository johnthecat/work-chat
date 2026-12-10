//! Sign a release's update files and describe them in `latest.json`, the
//! file the app checks for updates (crates/core/src/update.rs).
//!
//!     cargo run --release -p work-chat-update-tools --bin update-sign -- \
//!         --version 0.2.0 \
//!         --base-url https://github.com/<owner>/<repo>/releases/download/v0.2.0 \
//!         --page https://github.com/<owner>/<repo>/releases/tag/v0.2.0 \
//!         --out dist \
//!         macos=dist/WorkChat-0.2.0-macos.app.tar.gz \
//!         linux-x86_64=dist/WorkChat-0.2.0-linux-x86_64.tar.gz ...
//!
//! The secret key comes from UPDATE_SIGNING_KEY (the key file's contents) or
//! UPDATE_SIGNING_KEY_FILE, its password from UPDATE_SIGNING_PASSWORD (or a
//! prompt). Each file gets a `.minisig` next to it, whose trusted comment
//! names the version and the file. Every signature is checked against
//! `packaging/update/minisign.pub` (or WORK_CHAT_UPDATE_KEY), the key the app
//! is built with, before `latest.json` is written: a release signed with any
//! other key would be refused by every installed copy.

use std::collections::BTreeMap;

use anyhow::{Context as _, Result, bail, ensure};
use work_chat_update_tools::trusted_comment;

fn main() -> Result<()> {
    let mut version = None;
    let mut base_url = None;
    let mut page = None;
    let mut out = None;
    let mut files = Vec::new();
    let mut args = std::env::args().skip(1);
    while let Some(arg) = args.next() {
        let mut value = || args.next().with_context(|| format!("{arg} needs a value"));
        match arg.as_str() {
            "--version" => version = Some(value()?),
            "--base-url" => base_url = Some(value()?),
            "--page" => page = Some(value()?),
            "--out" => out = Some(value()?),
            _ => match arg.split_once('=') {
                Some((platform, path)) => files.push((platform.to_owned(), std::path::PathBuf::from(path))),
                None => bail!("unexpected argument {arg}"),
            },
        }
    }
    let version = semver::Version::parse(version.context("--version")?.trim_start_matches('v'))?;
    let base_url = base_url.context("--base-url")?;
    let base_url = base_url.trim_end_matches('/');
    let out = std::path::PathBuf::from(out.context("--out")?);
    ensure!(!files.is_empty(), "no files: give platform=path pairs");

    let key = match std::env::var("UPDATE_SIGNING_KEY") {
        Ok(key) => key,
        Err(_) => std::fs::read_to_string(
            std::env::var("UPDATE_SIGNING_KEY_FILE").context("UPDATE_SIGNING_KEY or UPDATE_SIGNING_KEY_FILE")?,
        )?,
    };
    // Without a password: an unencrypted key (a test key), or else a prompt.
    let boxed = || minisign::SecretKeyBox::from_string(&key);
    // An empty password is none: an unset secret reaches CI as "".
    let secret = match std::env::var("UPDATE_SIGNING_PASSWORD").ok().filter(|password| !password.is_empty()) {
        Some(password) => boxed()?.into_secret_key(Some(password))?,
        None => match boxed()?.into_unencrypted_secret_key() {
            Ok(secret) => secret,
            Err(_) => boxed()?.into_secret_key(None)?,
        },
    };
    // WORK_CHAT_UPDATE_KEY overrides the file, as it does for the build (a test key).
    let public = match std::env::var("WORK_CHAT_UPDATE_KEY") {
        Ok(key) => key,
        Err(_) => {
            let file = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../packaging/update/minisign.pub");
            std::fs::read_to_string(&file)
                .context("packaging/update/minisign.pub: make the key first (update-keygen)")?
        }
    };
    let public = public
        .lines()
        .map(str::trim)
        .rfind(|line| !line.is_empty() && !line.starts_with("untrusted comment:"))
        .context("an empty public key file")?;
    let public =
        minisign_verify::PublicKey::from_base64(public).map_err(|error| anyhow::anyhow!("the public key: {error}"))?;

    let mut platforms = BTreeMap::new();
    for (platform, path) in files {
        let name = path.file_name().context("a file without a name")?.to_string_lossy().into_owned();
        let data = std::fs::read(&path).with_context(|| format!("reading {}", path.display()))?;
        let comment = trusted_comment(&version, &name);
        let signature =
            minisign::sign(None, &secret, &data[..], Some(&comment), Some("signed by the Work Chat release workflow"))?
                .into_string();

        // The app's own check.
        let decoded = minisign_verify::Signature::decode(&signature).map_err(|error| anyhow::anyhow!("{error}"))?;
        public
            .verify(&data, &decoded, false)
            .map_err(|_| anyhow::anyhow!("UPDATE_SIGNING_KEY is not the key in packaging/update/minisign.pub"))?;

        std::fs::write(path.with_file_name(format!("{name}.minisig")), &signature)?;
        platforms.insert(
            platform,
            serde_json::json!({ "url": format!("{base_url}/{name}"), "size": data.len(), "signature": signature }),
        );
        println!("signed {name}");
    }
    let manifest = serde_json::json!({ "version": version.to_string(), "page": page, "platforms": platforms });
    std::fs::write(out.join("latest.json"), serde_json::to_vec_pretty(&manifest)?)?;
    println!("wrote {}", out.join("latest.json").display());
    Ok(())
}
