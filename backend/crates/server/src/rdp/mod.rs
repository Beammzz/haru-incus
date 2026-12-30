//! Microsoft RD Gateway (`MS-TSGU` over WebSocket) and `.rdp` token management.
//! See `docs/specs/spec-rdp-gateway.md`.

pub mod api;
pub mod gateway;
pub mod store;
pub mod tsgu;

pub use store::RdpState;
