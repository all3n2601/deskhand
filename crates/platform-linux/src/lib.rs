//! Linux desktop backend over AT-SPI (the accessibility bus).
//!
//! Layout, so most of it can be tested without a Linux desktop:
//! - `roles`: AT-SPI role names -> the AX-style roles the rest of deskhand uses (pure).
//! - `model`: the `A11y` trait (what we ask an accessibility tree), plus tree walking, id resolution,
//!   click and verified append written against that trait. Tested with an in-memory tree.
//! - `bus`: the real `A11y` over D-Bus (zbus). Exercised in CI against a GTK app on a virtual display.
//!
//! Change events come from AT-SPI signals; the frontmost app is whichever has a window in the ACTIVE
//! state (which needs a window manager). Not built yet: screenshots.
pub mod bus;
pub mod model;
pub mod roles;

pub use bus::LinuxPlatform;
