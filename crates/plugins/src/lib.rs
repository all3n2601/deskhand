//! deskhand-plugins: load, start and supervise plugins, and gate what they may ask of the kernel.
mod host;
mod manifest;

pub use host::{Grants, PluginHost, PluginStatus};
pub use manifest::{discover, Manifest, Permission, ToolDecl, PROTOCOL_MAJOR};
