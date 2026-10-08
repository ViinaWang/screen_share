//! Signaling hub and viewer-page hosting.
//!
//! Used in two ways:
//! * embedded in the sharer (LAN mode: zero deployment, the sharer serves the viewer page), and
//! * as the standalone `screen-share-signal` binary (external server, e.g. for a future public deployment).

pub mod hub;
pub mod server;

pub use hub::{Hub, HubConfig, HubInfo, PublisherConn, ViewerConn};
pub use server::{ServeOptions, ServerHandle, TlsMode, default_cert_names, router, serve};
