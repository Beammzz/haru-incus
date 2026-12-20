//! The client's address, as far as the hub can trust it.

use std::net::IpAddr;

use axum::http::HeaderMap;

/// The address to key rate limits on.
///
/// `X-Forwarded-For` is read only when the TCP `peer` is a trusted proxy. Each
/// proxy appends the address it saw, so the list is walked from the right and
/// the first address that is not itself a trusted proxy is the client; the
/// part to its left was sent by the client and is ignored. A missing or
/// unparsable header, or one made only of trusted proxies, gives the peer.
/// Repeated headers are one list, in order. IPv4-mapped IPv6 addresses are
/// compared as IPv4.
pub fn resolve(peer: IpAddr, headers: &HeaderMap, trusted: &[IpAddr]) -> IpAddr {
    let peer = peer.to_canonical();
    let is_trusted = |ip: IpAddr| trusted.iter().any(|t| t.to_canonical() == ip);
    if !is_trusted(peer) {
        return peer;
    }
    let mut hops = Vec::new();
    for value in headers.get_all("x-forwarded-for") {
        let Ok(text) = value.to_str() else {
            return peer;
        };
        for part in text.split(',') {
            match part.trim().parse::<IpAddr>() {
                Ok(ip) => hops.push(ip.to_canonical()),
                Err(_) => return peer,
            }
        }
    }
    hops.into_iter()
        .rev()
        .find(|ip| !is_trusted(*ip))
        .unwrap_or(peer)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mapped_ipv6_peer_matches_ipv4_proxy() {
        let mut h = HeaderMap::new();
        h.insert("x-forwarded-for", "203.0.113.5".parse().unwrap());
        let peer: IpAddr = "::ffff:192.0.2.1".parse().unwrap();
        let trusted = ["192.0.2.1".parse().unwrap()];
        assert_eq!(
            resolve(peer, &h, &trusted),
            "203.0.113.5".parse::<IpAddr>().unwrap()
        );
    }
}
