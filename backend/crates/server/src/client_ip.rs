//! The client's address, as far as the hub can trust it.

use std::net::IpAddr;

use axum::http::HeaderMap;

/// The address to key rate limits on.
///
/// `X-Forwarded-For` is read only when the TCP `peer` is a trusted proxy. Each
/// proxy appends the address it saw, so the list (repeated headers are one
/// list, in order) is walked from the right and the first address that is not
/// itself a trusted proxy is the client. Entries to its left were sent by the
/// client and are never parsed, so they cannot change the result. If that
/// entry or a trusted one to its right does not parse (or a header is not
/// text), or the header is missing or made only of trusted proxies, the peer
/// is used. IPv4-mapped IPv6 addresses are compared as IPv4.
pub fn resolve(peer: IpAddr, headers: &HeaderMap, trusted: &[IpAddr]) -> IpAddr {
    let peer = peer.to_canonical();
    let is_trusted = |ip: IpAddr| trusted.iter().any(|t| t.to_canonical() == ip);
    if !is_trusted(peer) {
        return peer;
    }
    // `None` stands for a header value that is not text.
    let hops: Vec<Option<&str>> = headers
        .get_all("x-forwarded-for")
        .iter()
        .flat_map(|v| match v.to_str() {
            Ok(text) => text.split(',').map(Some).collect::<Vec<_>>(),
            Err(_) => vec![None],
        })
        .collect();
    for hop in hops.into_iter().rev() {
        let Some(ip) = hop.and_then(|h| h.trim().parse::<IpAddr>().ok()) else {
            return peer;
        };
        let ip = ip.to_canonical();
        if !is_trusted(ip) {
            return ip;
        }
    }
    peer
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
