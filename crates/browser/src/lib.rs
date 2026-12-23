//! deskhand-browser: drive a web browser through our own extension.
//!
//! ```text
//!   page <-> extension (content script + service worker)
//!                 | Chrome native messaging (4-byte length + JSON on stdio)
//!           `deskhand browser-host`   <- launched by the browser, not by us
//!                 | unix socket, one JSON message per line
//!           BrowserBridge inside the daemon  ->  BrowserPlatform (implements `Platform`)
//! ```
//! The element tree, actions and events look exactly like the desktop backends' (same `Node`,
//! `Action`, `Event`), so policy, leases, audit, MCP and the eval harness work on web pages unchanged.
pub mod bridge;
pub mod domkey;
mod dropdown;
pub mod host;
pub mod install;
pub mod liveness;
pub mod peer;
mod forms;
mod pageclock;
pub mod pagetext;
mod platform;
mod xframes;
pub mod site;
pub mod upload;

pub use bridge::{bridge_path, BrowserBridge, BrowserStatus, PeerRefusal};
pub use peer::{BridgeAuth, token_path};
pub use liveness::{Health, Timing};
pub use platform::{BrowserPlatform, Composite};
pub use site::SitePolicy;
pub use upload::UploadPolicy;
