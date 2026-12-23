//! The attached displays, as `list_displays` shows them: index, size and position in the points clicks use, and the main one.
//! Nothing is captured and no app is involved: it is what the system reports about the machine's screens.

/// One display: where it sits and how big it is, in points.
#[derive(Debug, Clone, Copy, PartialEq)]
#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
pub struct Display { pub x: f64, pub y: f64, pub w: f64, pub h: f64, pub main: bool }

/// The text the tool answers with: a count, then one line per display in the order the system lists them.
#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
pub fn render(displays: &[Display]) -> String {
    let mut out = format!("{} display{}:", displays.len(), if displays.len() == 1 { "" } else { "s" });
    for (i, d) in displays.iter().enumerate() {
        out.push_str(&format!("\n[{i}] {:.0}x{:.0}  at ({:.0}, {:.0}){}", d.w, d.h, d.x, d.y, if d.main { "  MAIN" } else { "" }));
    }
    out
}

#[cfg(target_os = "macos")]
pub use live::{list, main_bounds};

#[cfg(target_os = "macos")]
mod live {
    use super::*;
    use deskhand_core::ErrorCode;

    #[repr(C)]
    #[derive(Clone, Copy)]
    struct CgPoint { x: f64, y: f64 }
    #[repr(C)]
    #[derive(Clone, Copy)]
    struct CgSize { width: f64, height: f64 }
    #[repr(C)]
    #[derive(Clone, Copy)]
    struct CgRect { origin: CgPoint, size: CgSize }

    #[link(name = "CoreGraphics", kind = "framework")]
    extern "C" {
        fn CGGetActiveDisplayList(max: u32, ids: *mut u32, count: *mut u32) -> i32;
        fn CGDisplayBounds(id: u32) -> CgRect;
        fn CGDisplayIsMain(id: u32) -> u32;
        fn CGMainDisplayID() -> u32;
    }

    /// The main display's position and size in points, `(x, y, width, height)`, top-left origin.
    pub fn main_bounds() -> (f64, f64, f64, f64) {
        // SAFETY: both calls only read.
        let r = unsafe { CGDisplayBounds(CGMainDisplayID()) };
        (r.origin.x, r.origin.y, r.size.width, r.size.height)
    }

    pub fn list() -> Result<String, ErrorCode> {
        const MAX: usize = 32;
        let mut ids = [0u32; MAX];
        let mut n = 0u32;
        // SAFETY: `ids` has room for `MAX` entries, which is what is passed; `n` receives how many were written.
        let err = unsafe { CGGetActiveDisplayList(MAX as u32, ids.as_mut_ptr(), &mut n) };
        if err != 0 || n == 0 {
            crate::note_unavailable("", "could not list active displays from CoreGraphics. Check that a graphical session is active.");
            return Err(ErrorCode::Unavailable);
        }
        let displays: Vec<Display> = ids[..(n as usize).min(MAX)].iter().map(|&id| {
            // SAFETY: `id` came from the system's own list a moment ago; both calls only read.
            let (r, main) = unsafe { (CGDisplayBounds(id), CGDisplayIsMain(id) != 0) };
            Display { x: r.origin.x, y: r.origin.y, w: r.size.width, h: r.size.height, main }
        }).collect();
        Ok(render(&displays))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn displays_are_numbered_in_order_and_the_main_one_is_marked() {
        let d = [Display { x: 0.0, y: 0.0, w: 1512.0, h: 982.0, main: true }, Display { x: -1920.0, y: 100.0, w: 1920.0, h: 1080.0, main: false }];
        assert_eq!(render(&d), "2 displays:\n[0] 1512x982  at (0, 0)  MAIN\n[1] 1920x1080  at (-1920, 100)");
        assert_eq!(render(&d[..1]), "1 display:\n[0] 1512x982  at (0, 0)  MAIN");
    }
}
