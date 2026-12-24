//! Opening the hub's listeners.

use std::io::{self, ErrorKind};
use std::net::SocketAddr;
use std::time::Duration;

use anyhow::Context;
use tokio::net::TcpListener;
use tokio::time::Instant;

/// How long an address that no interface has is waited for.
const WAIT: Duration = Duration::from_secs(120);
const RETRY: Duration = Duration::from_millis(500);

/// Listen on `addr`. Its interface may not be up yet, as a VPN's at boot or
/// when an update restarts the VPN along with the hub. That is waited for: to
/// exit would make systemd, and so the update, call the hub failed.
pub async fn bind(addr: SocketAddr) -> anyhow::Result<TcpListener> {
    once_available(addr, || TcpListener::bind(addr))
        .await
        .with_context(|| format!("binding {addr}"))
}

/// The result of `bind`, tried again for up to [`WAIT`] while there is no `addr`.
async fn once_available<T, F>(addr: SocketAddr, mut bind: impl FnMut() -> F) -> io::Result<T>
where
    F: Future<Output = io::Result<T>>,
{
    let deadline = Instant::now() + WAIT;
    let mut waiting = false;
    loop {
        match bind().await {
            Err(e) if e.kind() == ErrorKind::AddrNotAvailable && Instant::now() < deadline => {
                if !waiting {
                    let limit = WAIT.as_secs();
                    tracing::warn!("no interface has {}, waiting up to {limit} s", addr.ip());
                    waiting = true;
                }
                tokio::time::sleep(RETRY).await;
            }
            result => return result,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const ADDR: SocketAddr = SocketAddr::new(
        std::net::IpAddr::V4(std::net::Ipv4Addr::new(192, 0, 2, 1)),
        8484,
    );

    #[tokio::test(start_paused = true)]
    async fn waits_until_the_address_is_there() {
        let start = Instant::now();
        let ready = start + Duration::from_secs(17);
        let bound = once_available(ADDR, || async move {
            if Instant::now() < ready {
                return Err(ErrorKind::AddrNotAvailable.into());
            }
            Ok("bound")
        });
        assert_eq!(bound.await.unwrap(), "bound");
        assert!(start.elapsed() < Duration::from_secs(18));
    }

    /// A mistyped address has to show.
    #[tokio::test(start_paused = true)]
    async fn gives_up_on_an_address_that_never_comes() {
        let start = Instant::now();
        // For documentation only (RFC 5737): no interface has it.
        let error = bind(ADDR).await.unwrap_err();
        assert!(format!("{error:#}").starts_with("binding 192.0.2.1:8484: "));
        assert!(start.elapsed() >= WAIT);
    }

    #[tokio::test(start_paused = true)]
    async fn any_other_error_is_final() {
        let start = Instant::now();
        let taken = bind("127.0.0.1:0".parse().unwrap()).await.unwrap();
        let error = bind(taken.local_addr().unwrap()).await.unwrap_err();
        let error = error.downcast_ref::<io::Error>().unwrap();
        assert_eq!(error.kind(), ErrorKind::AddrInUse);
        assert!(start.elapsed() < RETRY);
    }
}
