//! Linux desktop backend over AT-SPI (the accessibility bus).
//!
//! Layout, so most of it can be tested without a Linux desktop:
//! - `roles`: AT-SPI role names -> the AX-style roles the rest of deskhand uses (pure).
//! - `model`: the `A11y` trait (what we ask an accessibility tree), plus tree walking, id resolution,
//!   click and verified append written against that trait. Tested with an in-memory tree.
//! - `act`: `Perform`, `TypeText`, `Key`, `Launch` and `Activate`, on the same trait. AT-SPI interfaces work
//!   on any session; keys (XTEST through `xdotool`) and activation (`_NET_ACTIVE_WINDOW`) are X11 only, and
//!   Wayland, which has no safe synthetic input, says `unsupported`.
//! - `window`: `list_windows` and `manage_window` (R3.6) as EWMH requests to the window manager (X11 only).
//! - `input`: the pure rules for that (session, keysym names, launchable names).
//! - `bus`: the real `A11y` over D-Bus (zbus), and the helper tools. Reads and `append` are exercised in CI
//!   against a GTK app on a virtual display; the input calls are not.
//!
//! Change events come from AT-SPI signals; the frontmost app is whichever has a window in the ACTIVE
//! state (which needs a window manager). The focus watch (`focus`, R5.2) is X11 only: it reads
//! `_NET_ACTIVE_WINDOW` through `x11` and asks the window manager for the old window when an action took the front;
//! a Wayland session has none, on purpose.
//! - `shot` (R2.5): `screenshot` of an app's window on X11, read from the screen with `GetImage` (`x11`); Wayland says
//!   `unsupported`. Zoom is not built here.
//! - `ocr` (R2.6): text from a window's pixels with the optional `tesseract` program, over the picture `shot` takes.
mod act;
pub mod bus;
pub mod focus;
pub mod input;
pub mod model;
pub mod ocr;
pub mod roles;
mod shot;
mod window;
mod x11;

pub use bus::LinuxPlatform;
