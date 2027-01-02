//! Which client a request counts against, for the rate limiter.
//!
//! The address of a request is that of the connection it came on. Behind a
//! reverse proxy that is the proxy's, and the client's is in
//! `X-Forwarded-For`; but anyone can write that header, so it is read only
//! when the connection comes from an address the operator declared to be a
//! proxy ([`TrustedProxies`]). Each proxy adds the address it was reached from
//! at the end: the last one that is no declared proxy is the client, and what
//! stands before it is what the client wrote.

use std::net::{IpAddr, Ipv6Addr, SocketAddr};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;

use axum::extract::ConnectInfo;
use axum::http::{HeaderMap, Request};
use ipnet::IpNet;
use tower_governor::key_extractor::KeyExtractor;
use tower_governor::GovernorError;

const FORWARDED_FOR: &str = "x-forwarded-for";

/// The addresses and networks whose `X-Forwarded-For` is believed
/// (`[server] trusted_proxies`). None by default.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct TrustedProxies(Arc<[IpNet]>);

impl TrustedProxies {
    /// Reads `entries`, each an address (`10.0.0.5`, `::1`) or a network
    /// (`10.0.0.0/8`).
    ///
    /// # Errors
    ///
    /// The first entry that is neither.
    pub fn parse<S: AsRef<str>>(entries: &[S]) -> anyhow::Result<Self> {
        let nets = entries.iter().map(|entry| {
            let entry = entry.as_ref();
            net_of(entry).ok_or_else(|| {
                anyhow::anyhow!(
                    "server.trusted_proxies: '{entry}' is not an IP address or a network \
                     (e.g. \"10.0.0.5\", \"10.0.0.0/8\", \"fd00::/8\")"
                )
            })
        });
        Ok(Self(nets.collect::<anyhow::Result<_>>()?))
    }

    fn contains(&self, address: IpAddr) -> bool {
        self.0.iter().any(|net| net.contains(&address))
    }
}

/// The network `entry` names; an IPv4 one written in IPv6 is the IPv4 one, as
/// the addresses it is compared with are ([`IpAddr::to_canonical`]).
fn net_of(entry: &str) -> Option<IpNet> {
    if let Ok(address) = entry.parse::<IpAddr>() {
        return Some(address.to_canonical().into());
    }
    let net: IpNet = entry.parse().ok()?;
    let IpAddr::V4(address) = net.addr().to_canonical() else {
        return Some(net);
    };
    let prefix = match net {
        IpNet::V4(net) => net.prefix_len(),
        // `::ffff:0:0/96` is all of IPv4.
        IpNet::V6(net) => net.prefix_len().checked_sub(96)?,
    };
    IpNet::new(address.into(), prefix).ok()
}

/// Finds the client of a request (module doc).
#[derive(Debug, Clone, Default)]
pub struct ClientAddress {
    proxies: TrustedProxies,
    /// Whether the log was told of a header that is not believed.
    told: Arc<AtomicBool>,
}

impl ClientAddress {
    /// Believes the `X-Forwarded-For` of `proxies`.
    #[must_use]
    pub fn behind(proxies: TrustedProxies) -> Self {
        Self {
            proxies,
            told: Arc::default(),
        }
    }

    /// The address of the client whose request came from `peer`.
    ///
    /// An entry that is no address ends the search: what stands before it was
    /// not vouched for. The request then counts against the last proxy found.
    fn of(&self, peer: IpAddr, headers: &HeaderMap) -> IpAddr {
        let mut client = peer.to_canonical();
        if !self.proxies.contains(client) {
            self.tell_once(client, headers);
            return client;
        }
        for hop in forwarded_for(headers) {
            let Some(hop) = hop else {
                break;
            };
            client = hop;
            if !self.proxies.contains(client) {
                break;
            }
        }
        client
    }

    /// Says, the first time, that `peer` sent a header that is not believed:
    /// behind a proxy nobody declared, all clients share one limit.
    fn tell_once(&self, peer: IpAddr, headers: &HeaderMap) {
        if headers.contains_key(FORWARDED_FOR) && !self.told.swap(true, Ordering::Relaxed) {
            tracing::warn!(
                %peer,
                "a request carries X-Forwarded-For and its sender is not in \
                 [server] trusted_proxies: the header is ignored and the rate limit \
                 counts the sender. If that address is your reverse proxy, all of its \
                 clients share one limit until it is added there \
                 (--trusted-proxies, VELESDB_TRUSTED_PROXIES). Said once."
            );
        }
    }
}

/// The addresses in `X-Forwarded-For`, the last one first, `None` for an entry
/// that is none. A header given on several lines is one list.
fn forwarded_for(headers: &HeaderMap) -> impl Iterator<Item = Option<IpAddr>> + '_ {
    let lines = headers.get_all(FORWARDED_FOR).iter().rev();
    lines.flat_map(|line| line.to_str().unwrap_or("?").rsplit(',').map(address_of))
}

/// The address in `10.0.0.5`, `10.0.0.5:4711`, `::1`, `[::1]` or `[::1]:4711`.
fn address_of(entry: &str) -> Option<IpAddr> {
    let entry = entry.trim();
    let bare = entry.strip_prefix('[').and_then(|it| it.strip_suffix(']'));
    let address = bare.unwrap_or(entry).parse();
    let address = address.or_else(|_| entry.parse().map(|it: SocketAddr| it.ip()));
    address.ok().map(|it| it.to_canonical())
}

/// What the limit of `client` is counted under: an IPv6 client is given a
/// whole /64 and could send each request from another address of it.
fn counted_as(client: IpAddr) -> IpAddr {
    match client {
        IpAddr::V4(_) => client,
        IpAddr::V6(address) => {
            Ipv6Addr::from_bits(address.to_bits() & !u128::from(u64::MAX)).into()
        }
    }
}

impl KeyExtractor for ClientAddress {
    type Key = IpAddr;

    fn extract<T>(&self, req: &Request<T>) -> Result<Self::Key, GovernorError> {
        let peer = req.extensions().get::<ConnectInfo<SocketAddr>>();
        let ConnectInfo(peer) = peer.ok_or(GovernorError::UnableToExtractKey)?;
        Ok(counted_as(self.of(peer.ip(), req.headers())))
    }
}

#[cfg(test)]
#[path = "client_address_tests.rs"]
mod tests;
