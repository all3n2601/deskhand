//! Text from a window's pixels with Apple's Vision framework (R2.6): `VNRecognizeTextRequest`, accurate level,
//! language correction on, run on the same window picture `screenshot` takes (`capture_window`: the app may be in
//! the background). No new crates, no network, no downloaded models: Vision ships with the OS and runs on the
//! machine. It is driven through the Objective-C runtime like the rest of this crate's Cocoa code.
//!
//! What it reads is whatever is in the window, a password a page reveals included: the same as a screenshot,
//! with the same policy. Nothing it recognises is logged or kept here; the core turns the observations into
//! nodes (`deskhand_core::ocr`), where the conversion to screen points and every rule about the result are
//! tested without a display.
use super::{capture_window, ErrorCode};
use deskhand_core::ocr::{self, Observation, PixelRead, WindowRect};
use deskhand_core::{Node, PixelProvider};
use std::ffi::{c_char, c_void, CStr};

/// The pixel provider for apps whose accessibility tree is empty, and for the `ocr` tool.
pub struct MacOcr;

impl PixelProvider for MacOcr {
    fn read(&self, app: &str) -> Result<Vec<Node>, ErrorCode> { self.read_region(app).map(|r| r.nodes) }

    fn read_region(&self, app: &str) -> Result<PixelRead, ErrorCode> {
        // the largest picture the capture makes (4096 on the long side): shrinking costs accuracy, and a retina
        // window is rarely more
        let shot = capture_window(app, Some(4096))?;
        let observations = recognize_within(shot.png, VISION_WAIT)?;
        Ok(ocr::build(observations, &WindowRect { x: shot.win.x, y: shot.win.y, w: shot.win.w, h: shot.win.h }))
    }
}

/// How long one call waits for Vision. The first request in a process can take 25 seconds or more while the system
/// loads its models (measured: 26.6 s, then 0.25 s), longer than most MCP clients wait for a tool. Past this the
/// call gives up with `Timeout`; the work carries on in its own thread, so the next call finds Vision warm.
const VISION_WAIT: std::time::Duration = std::time::Duration::from_secs(10);

/// One request at a time (Vision is warmed once, and two calls must not load it twice).
static VISION: std::sync::Mutex<()> = std::sync::Mutex::new(());

fn recognize_within(png: Vec<u8>, wait: std::time::Duration) -> Result<Vec<Observation>, ErrorCode> {
    within(wait, move || {
        let _one_at_a_time = VISION.lock().unwrap_or_else(|p| p.into_inner());
        vision::recognize(&png)
    })
    .unwrap_or(Err(ErrorCode::Timeout))
}

/// Run `work` on its own thread and wait up to `wait` for its answer. `None` when it is not ready by then; the work
/// still finishes in its thread (nobody is listening for the answer, which is fine).
fn within<T: Send + 'static>(wait: std::time::Duration, work: impl FnOnce() -> T + Send + 'static) -> Option<T> {
    let (tx, rx) = std::sync::mpsc::channel();
    std::thread::spawn(move || { let _ = tx.send(work()); });
    rx.recv_timeout(wait).ok()
}

#[cfg(test)]
mod within_tests {
    use super::within;
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::sync::Arc;
    use std::time::Duration;

    #[test]
    fn a_slow_call_is_given_up_on_but_still_finishes_in_the_background() {
        let done = Arc::new(AtomicBool::new(false));
        let d = Arc::clone(&done);
        let r = within(Duration::from_millis(50), move || { std::thread::sleep(Duration::from_millis(300)); d.store(true, Ordering::SeqCst); 7 });
        assert_eq!(r, None, "not ready in 50 ms");
        assert!(!done.load(Ordering::SeqCst));
        std::thread::sleep(Duration::from_millis(500));
        assert!(done.load(Ordering::SeqCst), "the work carried on after the caller gave up");
    }

    #[test]
    fn a_quick_call_returns_its_answer() {
        assert_eq!(within(Duration::from_secs(2), || 42), Some(42));
    }
}

/// Run the text recogniser on a PNG (or any picture ImageIO decodes) and give every observation, unfiltered.
#[cfg_attr(not(test), allow(dead_code))]
pub fn recognize_png(png: &[u8]) -> Result<Vec<Observation>, ErrorCode> { vision::recognize(png) }

mod vision {
    use super::*;

    #[link(name = "Foundation", kind = "framework")]
    extern "C" {}
    #[link(name = "Vision", kind = "framework")]
    extern "C" {}
    #[link(name = "objc")]
    extern "C" {
        fn objc_getClass(name: *const c_char) -> *mut c_void;
        fn sel_registerName(name: *const c_char) -> *mut c_void;
        fn objc_msgSend();
        #[cfg(target_arch = "x86_64")]
        fn objc_msgSend_stret();
        fn objc_autoreleasePoolPush() -> *mut c_void;
        fn objc_autoreleasePoolPop(pool: *mut c_void);
    }

    type Id = *mut c_void;

    /// `CGRect`: a point and a size, in the picture's normalised space for a Vision box.
    #[repr(C)]
    #[derive(Clone, Copy, Default)]
    struct CgRect { x: f64, y: f64, w: f64, h: f64 }

    /// `VNRequestTextRecognitionLevelAccurate`.
    const LEVEL_ACCURATE: isize = 0;

    fn sel(name: &CStr) -> Id { unsafe { sel_registerName(name.as_ptr()) } }

    /// An Objective-C message with the argument and return types the selector takes. The caller guarantees
    /// that `$obj` is an object (or class) that implements `$sel` with exactly those types.
    macro_rules! send {
        ($ret:ty, $obj:expr, $sel:expr $(, $arg:expr => $ty:ty)*) => {{
            let f: extern "C" fn(Id, Id $(, $ty)*) -> $ret = std::mem::transmute(objc_msgSend as *const ());
            f($obj, sel($sel) $(, $arg)*)
        }};
    }

    /// `[obj boundingBox]`: a struct that does not fit in registers on Intel comes back through a pointer.
    unsafe fn bounding_box(obj: Id) -> CgRect {
        #[cfg(target_arch = "x86_64")]
        {
            let f: extern "C" fn(*mut CgRect, Id, Id) = std::mem::transmute(objc_msgSend_stret as *const ());
            let mut out = CgRect::default();
            f(&mut out, obj, sel(c"boundingBox"));
            out
        }
        #[cfg(not(target_arch = "x86_64"))]
        { send!(CgRect, obj, c"boundingBox") }
    }

    /// An `NSString` as a Rust string (empty for nil).
    unsafe fn string(s: Id) -> String {
        if s.is_null() { return String::new(); }
        let p = send!(*const c_char, s, c"UTF8String");
        if p.is_null() { String::new() } else { CStr::from_ptr(p).to_string_lossy().into_owned() }
    }

    pub fn recognize(png: &[u8]) -> Result<Vec<Observation>, ErrorCode> {
        // SAFETY: standard Objective-C messages with the types each selector takes (Vision, Foundation). Every
        // object made with alloc is released; the autorelease pool frees the rest, on this thread, before return.
        unsafe {
            let pool = objc_autoreleasePoolPush();
            let out = run(png);
            objc_autoreleasePoolPop(pool);
            out
        }
    }

    unsafe fn run(png: &[u8]) -> Result<Vec<Observation>, ErrorCode> {
        let (data_cls, dict_cls, array_cls) = (objc_getClass(c"NSData".as_ptr()), objc_getClass(c"NSDictionary".as_ptr()), objc_getClass(c"NSArray".as_ptr()));
        let (handler_cls, request_cls) = (objc_getClass(c"VNImageRequestHandler".as_ptr()), objc_getClass(c"VNRecognizeTextRequest".as_ptr()));
        if [data_cls, dict_cls, array_cls, handler_cls, request_cls].iter().any(|c| c.is_null()) { return Err(ErrorCode::Unavailable); }

        let data = send!(Id, data_cls, c"dataWithBytes:length:", png.as_ptr().cast::<c_void>() => *const c_void, png.len() => usize);
        let options = send!(Id, dict_cls, c"dictionary");
        if data.is_null() || options.is_null() { return Err(ErrorCode::Unavailable); }
        let handler = send!(Id, send!(Id, handler_cls, c"alloc"), c"initWithData:options:", data => Id, options => Id);
        let request = send!(Id, send!(Id, request_cls, c"alloc"), c"init");
        let release = |o: Id| { if !o.is_null() { send!((), o, c"release"); } };
        if handler.is_null() || request.is_null() { release(handler); release(request); return Err(ErrorCode::Unavailable); }
        send!((), request, c"setRecognitionLevel:", LEVEL_ACCURATE => isize);
        send!((), request, c"setUsesLanguageCorrection:", true => bool);

        let requests = send!(Id, array_cls, c"arrayWithObject:", request => Id);
        let mut error: Id = std::ptr::null_mut();
        let ok = send!(bool, handler, c"performRequests:error:", requests => Id, &mut error => *mut Id);
        let result = if ok { Ok(collect(request)) } else { Err(ErrorCode::Unavailable) };
        release(request);
        release(handler);
        result
    }

    /// Each observation's best reading, its confidence and its box.
    unsafe fn collect(request: Id) -> Vec<Observation> {
        let results = send!(Id, request, c"results");
        if results.is_null() { return vec![]; }
        let n = send!(usize, results, c"count");
        let mut out = Vec::with_capacity(n);
        for i in 0..n {
            let obs = send!(Id, results, c"objectAtIndex:", i => usize);
            if obs.is_null() { continue; }
            let top = send!(Id, obs, c"topCandidates:", 1usize => usize);
            if top.is_null() || send!(usize, top, c"count") == 0 { continue; }
            let best = send!(Id, top, c"objectAtIndex:", 0usize => usize);
            if best.is_null() { continue; }
            let text = string(send!(Id, best, c"string"));
            let confidence = send!(f32, best, c"confidence");
            let b = bounding_box(obs);
            out.push(Observation { text, confidence, x: b.x, y: b.y, w: b.w, h: b.h });
        }
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A 5x7 bitmap of each letter used below (row by row, 1 = ink).
    fn glyph(c: char) -> [u8; 7] {
        match c {
            'H' => [0b10001, 0b10001, 0b10001, 0b11111, 0b10001, 0b10001, 0b10001],
            'E' => [0b11111, 0b10000, 0b10000, 0b11110, 0b10000, 0b10000, 0b11111],
            'L' => [0b10000, 0b10000, 0b10000, 0b10000, 0b10000, 0b10000, 0b11111],
            'O' => [0b01110, 0b10001, 0b10001, 0b10001, 0b10001, 0b10001, 0b01110],
            'W' => [0b10001, 0b10001, 0b10001, 0b10101, 0b10101, 0b11011, 0b10001],
            'R' => [0b11110, 0b10001, 0b10001, 0b11110, 0b10100, 0b10010, 0b10001],
            'D' => [0b11110, 0b10001, 0b10001, 0b10001, 0b10001, 0b10001, 0b11110],
            _ => [0; 7],
        }
    }

    /// A grey PNG of black capital letters on white, `scale` pixels per bitmap dot, with the text in the top left
    /// and a margin: enough of a picture for the recogniser, with no image library (stored deflate blocks).
    fn png_of(text: &str, scale: usize) -> (Vec<u8>, usize, usize) {
        let margin = 6 * scale;
        let (w, h) = (margin * 2 + text.len() * 6 * scale, margin * 2 + 7 * scale);
        let mut raw = Vec::with_capacity((w + 1) * h);
        for y in 0..h {
            raw.push(0); // filter: none
            for x in 0..w {
                let (gx, gy) = (x.wrapping_sub(margin) / scale, y.wrapping_sub(margin) / scale);
                let (ci, col) = (gx / 6, gx % 6);
                let ink = x >= margin && y >= margin && gy < 7 && col < 5 && text.chars().nth(ci).is_some_and(|c| glyph(c)[gy] >> (4 - col) & 1 == 1);
                raw.push(if ink { 0 } else { 255 });
            }
        }
        let crc = |bytes: &[u8]| {
            let mut c = !0u32;
            for b in bytes { c ^= u32::from(*b); for _ in 0..8 { c = if c & 1 == 1 { 0xedb8_8320 ^ (c >> 1) } else { c >> 1 }; } }
            !c
        };
        let chunk = |out: &mut Vec<u8>, kind: &[u8; 4], body: &[u8]| {
            out.extend((body.len() as u32).to_be_bytes());
            let mut c = kind.to_vec();
            c.extend(body);
            out.extend(&c);
            out.extend(crc(&c).to_be_bytes());
        };
        let mut z = vec![0x78, 0x01];
        let blocks: Vec<&[u8]> = raw.chunks(65_535).collect();
        for (i, b) in blocks.iter().enumerate() {
            z.push(u8::from(i + 1 == blocks.len()));
            z.extend((b.len() as u16).to_le_bytes());
            z.extend((!(b.len() as u16)).to_le_bytes());
            z.extend(*b);
        }
        let (mut a, mut s2) = (1u32, 0u32);
        for b in &raw { a = (a + u32::from(*b)) % 65_521; s2 = (s2 + a) % 65_521; }
        z.extend(((s2 << 16) | a).to_be_bytes());
        let mut png = b"\x89PNG\r\n\x1a\n".to_vec();
        let mut ihdr = (w as u32).to_be_bytes().to_vec();
        ihdr.extend((h as u32).to_be_bytes());
        ihdr.extend([8, 0, 0, 0, 0]); // 8 bit grey
        chunk(&mut png, b"IHDR", &ihdr);
        chunk(&mut png, b"IDAT", &z);
        chunk(&mut png, b"IEND", &[]);
        (png, w, h)
    }

    /// Needs a Mac with Vision (every supported macOS has it); a CI image without a GPU runs it on the CPU, slowly.
    /// `cargo test -p deskhand-platform-macos -- --ignored vision`
    #[test]
    #[ignore = "runs the real Vision framework"]
    fn vision_reads_a_drawn_word_and_places_it() {
        let (png, w, h) = png_of("HELLO WORLD", 8);
        let t = std::time::Instant::now();
        let obs = recognize_png(&png).expect("Vision runs");
        eprintln!("vision: {} observations in {} ms for a {w}x{h} picture", obs.len(), t.elapsed().as_millis());
        let joined: Vec<String> = obs.iter().map(|o| o.text.to_uppercase()).collect();
        assert!(joined.iter().any(|t| t.contains("HELLO")), "{joined:?}");
        // the text starts a margin in from the left and is in the top of the picture (Vision's y is from the bottom)
        let o = obs.iter().find(|o| o.text.to_uppercase().contains("HELLO")).unwrap();
        assert!(o.confidence > 0.3, "{}", o.confidence);
        assert!(o.x > 0.0 && o.x < 0.2 && o.y + o.h > 0.5, "box {:?}", (o.x, o.y, o.w, o.h));
        // and through the pure conversion it lands inside the window it was drawn for
        let b = ocr::build(obs, &WindowRect { x: -200.0, y: 50.0, w: (w / 2) as f64, h: (h / 2) as f64 });
        assert!(b.nodes.iter().any(|n| n.title.to_uppercase().contains("HELLO") && n.bounds.is_some_and(|r| r.x >= -200 && r.y >= 50)), "{:?}", b.nodes);
    }

    /// The live check of R2.6: Vision on a picture `screenshot` took, placed in the window that picture shows.
    /// `DESKHAND_OCR_PNG=/path/w.png DESKHAND_OCR_WIN=x,y,w,h cargo test -p deskhand-platform-macos live -- --ignored --nocapture`
    #[test]
    #[ignore = "reads a picture named by the environment"]
    fn live_a_screenshot_picture_read_by_vision() {
        let (Ok(path), Ok(win)) = (std::env::var("DESKHAND_OCR_PNG"), std::env::var("DESKHAND_OCR_WIN")) else { return };
        let v: Vec<f64> = win.split(',').map(|n| n.trim().parse().unwrap()).collect();
        let w = WindowRect { x: v[0], y: v[1], w: v[2], h: v[3] };
        let png = std::fs::read(path).unwrap();
        for run in 1..=3 {
            let t = std::time::Instant::now();
            let obs = recognize_png(&png).unwrap();
            eprintln!("run {run}: {} observations in {} ms", obs.len(), t.elapsed().as_millis());
            if run == 3 {
                for o in &obs { eprintln!("  {:?} confidence {:.3} box x{:.4} y{:.4} w{:.4} h{:.4} -> {:?}", o.text, o.confidence, o.x, o.y, o.w, o.h, ocr::to_bounds(o.x, o.y, o.w, o.h, &w)); }
            }
        }
    }

    #[test]
    fn the_test_picture_is_a_valid_png_of_the_size_it_says() {
        let (png, w, h) = png_of("HELLO", 4);
        assert_eq!(super::super::png_size(&png), Some((w as u32, h as u32)));
    }
}
