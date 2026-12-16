//! Windows desktop backend over UI Automation.
//!
//! Layout, so most of it can be tested without Windows:
//! - `roles`: control-type ids -> the AX-style roles the rest of deskhand uses (pure).
//! - `model`: the `Uia` trait plus tree walking, id resolution, click and verified append,
//!   event translation, `frontmost`. Tested with an in-memory tree.
//! - `bus`: the real `IUIAutomation` transport. Only built on Windows.
//!
//! An app's name is the process image name without `.exe` (`notepad`, not `notepad.exe`),
//! compared as a plain string. `doctor` lists those names. Click uses Invoke, then Toggle,
//! then SelectionItem — never a synthesized mouse move. Append reads the value, sets
//! `before + text` (SetValue replaces the whole value), and reads it back.
pub mod bus;
pub mod model;
pub mod roles;

pub use bus::WindowsPlatform;
