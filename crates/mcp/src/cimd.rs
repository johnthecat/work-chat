//! Client ID Metadata Documents: an agent's client ID is an HTTPS URL, and
//! the document there names it. The site vouches for the name, which the
//! approval dialog shows.
//!
//! Fetching a URL a client chose is a way to make the app reach where the
//! client can't (SSRF), so only public HTTPS addresses are fetched, at the
//! address checked, without following redirects, small and quickly.

use std::{net::IpAddr, time::Duration};

use anyhow::{Context as _, Result, bail, ensure};
use serde::Deserialize;
use url::Url;

const TIMEOUT: Duration = Duration::from_secs(5);
const MAX_BYTES: usize = 16 * 1024;

#[derive(Clone, Debug, Deserialize)]
pub struct Document {
    pub client_id: String,
    pub client_name: String,
    pub redirect_uris: Vec<String>,
}

pub async fn fetch(client_id: &str) -> Result<Document> {
    let url = Url::parse(client_id).context("the client ID is not a URL")?;
    ensure!(url.scheme() == "https", "the client ID must be an https URL");
    ensure!(url.username().is_empty() && url.password().is_none(), "the client ID can't hold credentials");
    ensure!(url.fragment().is_none(), "the client ID can't have a fragment");
    ensure!(url.path() != "/" && !url.path().is_empty(), "the client ID must have a path");
    let Some(url::Host::Domain(host)) = url.host() else { bail!("the client ID must name a host") };
    let port = url.port_or_known_default().unwrap_or(443);

    let addresses: Vec<_> = tokio::time::timeout(TIMEOUT, tokio::net::lookup_host((host, port)))
        .await
        .context("looking up the client's host timed out")?
        .context("looking up the client's host")?
        .collect();
    ensure!(!addresses.is_empty(), "the client's host has no address");
    if let Some(private) = addresses.iter().find(|address| !is_public(address.ip())) {
        bail!("the client's host is not on the public internet ({})", private.ip());
    }

    let client = reqwest::Client::builder()
        .redirect(reqwest::redirect::Policy::none())
        .timeout(TIMEOUT)
        .https_only(true)
        // Straight there: a proxy would look the host up again itself.
        .no_proxy()
        // The address just checked, not whatever a second lookup says.
        .resolve(host, addresses[0])
        .build()?;
    let mut response = client.get(url.clone()).header("Accept", "application/json").send().await?;
    ensure!(response.status() == reqwest::StatusCode::OK, "the client's metadata answered {}", response.status());
    let mut body = Vec::new();
    while let Some(chunk) = response.chunk().await? {
        body.extend_from_slice(&chunk);
        ensure!(body.len() <= MAX_BYTES, "the client's metadata is too large");
    }
    let document: Document = serde_json::from_slice(&body).context("the client's metadata is not valid")?;
    ensure!(document.client_id == client_id, "the client's metadata names another client ID");
    ensure!(!document.client_name.trim().is_empty(), "the client's metadata has no name");
    ensure!(!document.redirect_uris.is_empty(), "the client's metadata lists no redirect URIs");
    Ok(document)
}

/// An address on the public internet: not this computer, a private
/// network, a link or anything reserved.
fn is_public(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(ip) => {
            let [a, b, ..] = ip.octets();
            !(ip.is_loopback()
                || ip.is_private()
                || ip.is_link_local()
                || ip.is_unspecified()
                || ip.is_broadcast()
                || ip.is_documentation()
                || ip.is_multicast()
                || a == 0
                || (a == 100 && (64..128).contains(&b))
                || (a == 198 && (b == 18 || b == 19))
                || a >= 240)
        }
        IpAddr::V6(ip) => {
            if let Some(v4) = ip.to_ipv4_mapped() {
                return is_public(IpAddr::V4(v4));
            }
            let [first, second, ..] = ip.segments();
            !(ip.is_loopback()
                || ip.is_unspecified()
                || ip.is_multicast()
                || (first & 0xfe00) == 0xfc00
                // Link-local, and the old site-local.
                || (first & 0xff80) == 0xfe80 || (first & 0xffc0) == 0xfec0
                || first == 0x2001 && second == 0x0db8
                // Ways to an IPv4 address: NAT64, 6to4, and IPv4-compatible.
                || first == 0x0064 && second == 0xff9b
                || first == 0x2002
                || ip.segments()[..6] == [0; 6])
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_public_addresses() {
        for private in
            ["127.0.0.1", "10.1.2.3", "192.168.1.1", "172.16.0.1", "169.254.169.254", "100.64.0.1", "0.0.0.0"]
        {
            assert!(!is_public(private.parse().unwrap()), "{private}");
        }
        for private in
            ["::1", "fd00::1", "fe80::1", "fec0::1", "::ffff:10.0.0.1", "::10.0.0.1", "64:ff9b::a00:1", "2002:a00:1::1"]
        {
            assert!(!is_public(private.parse().unwrap()), "{private}");
        }
        assert!(is_public("1.1.1.1".parse().unwrap()));
        assert!(is_public("2606:4700::1111".parse().unwrap()));
    }

    #[tokio::test]
    async fn refuses_unsafe_client_ids() {
        for id in [
            "http://example.com/client.json",
            "https://example.com",
            "https://127.0.0.1/client.json",
            "https://user:pw@example.com/client.json",
            "https://localhost/client.json",
        ] {
            assert!(fetch(id).await.is_err(), "{id}");
        }
    }
}
