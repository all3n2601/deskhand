//! Windows desktop backend over UI Automation.
//!
//! Layout, so most of it can be tested without Windows:
//! - `roles`: control-type ids -> the AX-style roles the rest of deskhand uses (pure).
//! - `model`: the `Uia` trait plus tree walking, id resolution, click and verified append,
//!   event translation, `frontmost`. Tested with an in-memory tree.
//! - `act`: `Perform`, `TypeText`, `Key`, `Launch` and `Activate`, on the same trait. UI Automation patterns
//!   reach background windows; `SendInput` (keys, and text for controls with no usable pattern) only goes out
//!   when the app is the foreground app and the person has been idle (see its module docs).
//! - `window`: `list_windows` and `manage_window` (R3.6) through the window patterns, on the same trait.
//! - `input`: the pure rules for that (key codes, Unicode text, the person's idle time, launchable names).
//! - `ocr` (R2.6): text from a window's pixels with `Windows.Media.Ocr`, on a `PrintWindow` picture of the app's main window.
//! - `bus`: the real `IUIAutomation` and `SendInput` transport. Only built on Windows.
//!
//! An app's name is the process image name without `.exe` (`notepad`, not `notepad.exe`),
//! compared as a plain string. `doctor` lists those names. Click presses a classic Win32 button with `BM_CLICK`
//! (a pattern call on one brings its window forward); otherwise it uses Invoke, then Toggle,
//! then SelectionItem — never a synthesized mouse move. A write to a classic Win32 edit control is a
//! `WM_SETTEXT` for the same reason (see `Uia::set_text_quiet`). Append reads the value, sets
//! `before + text` (SetValue replaces the whole value), and reads it back.
mod act;
pub mod bus;
pub mod focus;
pub mod input;
pub mod model;
pub mod ocr;
pub mod roles;
mod window;

pub use bus::WindowsPlatform;
