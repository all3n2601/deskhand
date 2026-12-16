//! Linux desktop backend over AT-SPI (the accessibility bus).
//!
//! Layout, so most of it can be tested without a Linux desktop:
//! - `roles`: AT-SPI role names -> the AX-style roles the rest of deskhand uses (pure).
//! - `model`: the `A11y` trait (what we ask an accessibility tree), plus tree walking, id resolution,
//!   click and verified append written against that trait. Tested with an in-memory tree.
//! - `bus`: the real `A11y` over D-Bus (zbus). Exercised in CI against a GTK app on a virtual display.
//!
//! Not built yet: change events (needs AT-SPI signal registration), frontmost-app detection (differs
//! between X11 and Wayland), screenshots.
pub mod bus;
pub mod model;
pub mod roles;

pub use bus::LinuxPlatform;
