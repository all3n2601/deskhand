//! The shared half of OCR on a backend that takes a picture of a window and hands it to a recogniser
//! (Windows.Media.Ocr on Windows, the `tesseract` program on Linux; macOS has its own path through Vision).
//! A backend supplies two small pieces, a [`WindowPicture`] (the window's pixels and where the window is) and a
//! [`Recognizer`] (pixels in, texts with boxes out); [`ShotOcr`] joins them into a `PixelProvider`: it asks the
//! recogniser whether it can run at all before it takes a picture, bounds the time one read may take, never
//! runs two reads at once, and passes what was recognised to `ocr::build`, which every backend shares (the
//! confidence filter, merging duplicates, reading order, the cap, and the conversion to screen points).
//! Everything here is pure or runs on fakes, so it is tested on any machine.
use super::{build, Observation, PixelRead, WindowRect};
use crate::{ErrorCode, Node, PixelProvider};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

/// The longest side a picture may have, in pixels. Larger is refused: a recogniser has its own limits, and the
/// bytes of the picture go through memory (and, on Linux, through a pipe).
pub const MAX_SIDE: u32 = 8192;
/// The most pixels a picture may have (about a 6K display).
pub const MAX_PIXELS: u64 = 40_000_000;
/// How long one read may take before the call gives up (the work may carry on in its own thread).
pub const READ_WAIT: Duration = Duration::from_secs(20);

/// Why a piece of a read failed: the code the tool answers with, and, when there is something more useful
/// than the code to tell the person or the model (what to install, what is missing), the sentence.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Failure {
    pub code: ErrorCode,
    pub detail: Option<String>,
}

impl Failure {
    pub fn new(code: ErrorCode, detail: impl Into<String>) -> Self { Self { code, detail: Some(detail.into()) } }
}

impl From<ErrorCode> for Failure {
    fn from(code: ErrorCode) -> Self { Self { code, detail: None } }
}

/// A picture of a window: BGRA, four bytes a pixel, rows from the top, no padding.
#[derive(Debug, Clone, PartialEq)]
pub struct Shot {
    /// Where the window is on screen and how big, in the points clicks use. The picture is of exactly this
    /// rectangle, however many pixels it has.
    pub win: WindowRect,
    pub width: u32,
    pub height: u32,
    pub bgra: Vec<u8>,
}

impl Shot {
    /// A picture, or `InvalidInput` when it is empty, too large, or its bytes are not `width * height * 4`.
    pub fn new(win: WindowRect, width: u32, height: u32, bgra: Vec<u8>) -> Result<Self, ErrorCode> {
        let s = Self { win, width, height, bgra };
        s.check()?;
        Ok(s)
    }

    /// The rules `new` applies, for a picture built another way.
    pub fn check(&self) -> Result<(), ErrorCode> {
        let pixels = u64::from(self.width) * u64::from(self.height);
        if self.width == 0 || self.height == 0 || self.width > MAX_SIDE || self.height > MAX_SIDE || pixels > MAX_PIXELS { return Err(ErrorCode::InvalidInput); }
        if self.bgra.len() as u64 != pixels * 4 { return Err(ErrorCode::InvalidInput); }
        Ok(())
    }

    /// The picture as a PNG, colour only (the alpha is dropped), in stored (uncompressed) deflate blocks: no
    /// compression library, and the recognisers read it all the same.
    pub fn to_png(&self) -> Vec<u8> {
        let (w, h) = (self.width as usize, self.height as usize);
        let mut raw = Vec::with_capacity((w * 3 + 1) * h);
        for row in self.bgra.chunks_exact(w * 4) {
            raw.push(0); // filter: none
            for px in row.as_chunks::<4>().0 { raw.extend([px[2], px[1], px[0]]); }
        }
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
        let mut ihdr = self.width.to_be_bytes().to_vec();
        ihdr.extend(self.height.to_be_bytes());
        ihdr.extend([8, 2, 0, 0, 0]); // 8 bit, RGB
        chunk(&mut png, b"IHDR", &ihdr);
        chunk(&mut png, b"IDAT", &z);
        chunk(&mut png, b"IEND", &[]);
        png
    }
}

fn chunk(out: &mut Vec<u8>, kind: &[u8; 4], body: &[u8]) {
    out.extend((body.len() as u32).to_be_bytes());
    let mut c = kind.to_vec();
    c.extend(body);
    out.extend(&c);
    let mut crc = !0u32;
    for b in &c { crc ^= u32::from(*b); for _ in 0..8 { crc = if crc & 1 == 1 { 0xedb8_8320 ^ (crc >> 1) } else { crc >> 1 }; } }
    out.extend((!crc).to_be_bytes());
}

impl Observation {
    /// A recognised text whose box is in the picture's pixels with the origin at the TOP left (what Windows.Media.Ocr
    /// and tesseract give), as an `Observation` (fractions of the picture, origin at the BOTTOM left). `None` for a
    /// picture with no size.
    pub fn from_pixels(text: impl Into<String>, confidence: f32, [left, top, w, h]: [f64; 4], (pic_w, pic_h): (u32, u32)) -> Option<Self> {
        if pic_w == 0 || pic_h == 0 { return None; }
        let (pw, ph) = (f64::from(pic_w), f64::from(pic_h));
        Some(Self { text: text.into(), confidence, x: left / pw, y: 1.0 - (top + h) / ph, w: w / pw, h: h / ph })
    }
}

/// Takes the picture of an app's main window.
pub trait WindowPicture: Send + Sync {
    fn capture(&self, app: &str) -> Result<Shot, Failure>;
}

/// Turns a picture into texts with boxes.
pub trait Recognizer: Send + Sync {
    /// Whether this recogniser can run at all (the program is installed, a language is present). Asked before a
    /// picture is taken, so a missing piece is reported even where the picture cannot be taken yet.
    fn check(&self) -> Result<(), Failure>;
    /// Every text in the picture, unfiltered, with its box as `Observation::from_pixels` makes it.
    fn recognize(&self, shot: &Shot) -> Result<Vec<Observation>, Failure>;
}

/// A `PixelProvider` over a [`WindowPicture`] and a [`Recognizer`].
pub struct ShotOcr {
    picture: Arc<dyn WindowPicture>,
    recognizer: Arc<dyn Recognizer>,
    wait: Duration,
    /// A read that was given up on may still be running in its thread: another read waits for it (it is refused)
    /// instead of starting a second recogniser beside it.
    running: Arc<AtomicBool>,
    detail: Mutex<Option<String>>,
}

impl ShotOcr {
    pub fn new(picture: Arc<dyn WindowPicture>, recognizer: Arc<dyn Recognizer>) -> Self {
        Self { picture, recognizer, wait: READ_WAIT, running: Arc::new(AtomicBool::new(false)), detail: Mutex::new(None) }
    }

    /// How long one read may take (default `READ_WAIT`).
    pub fn with_wait(mut self, wait: Duration) -> Self { self.wait = wait; self }

    fn run(&self, app: &str) -> Result<PixelRead, Failure> {
        self.recognizer.check()?;
        let shot = self.picture.capture(app)?;
        shot.check().map_err(|c| Failure::new(c, "the window's picture has no usable size (empty, or larger than 8192 pixels on a side or 40 million in all)"))?;
        let win = shot.win;
        if self.running.compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire).is_err() {
            return Err(Failure::new(ErrorCode::Unavailable, "an earlier text read is still running; try again in a moment"));
        }
        let recognizer = Arc::clone(&self.recognizer);
        let running = Arc::clone(&self.running);
        let (tx, rx) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            let out = recognizer.recognize(&shot);
            running.store(false, Ordering::Release);
            let _ = tx.send(out);
        });
        match rx.recv_timeout(self.wait) {
            Ok(Ok(obs)) => Ok(build(obs, &win)),
            Ok(Err(f)) => Err(f),
            Err(_) => Err(Failure::new(ErrorCode::Timeout, format!("recognising the text took longer than {} s; the work carries on, so a later read may be quicker", self.wait.as_secs().max(1)))),
        }
    }
}

impl PixelProvider for ShotOcr {
    fn read(&self, app: &str) -> Result<Vec<Node>, ErrorCode> { self.read_region(app).map(|r| r.nodes) }

    fn read_region(&self, app: &str) -> Result<PixelRead, ErrorCode> {
        let out = self.run(app);
        let mut d = self.detail.lock().unwrap_or_else(|p| p.into_inner());
        match out {
            Ok(r) => { *d = None; Ok(r) }
            Err(f) => { *d = f.detail; Err(f.code) }
        }
    }

    fn failure_detail(&self) -> Option<String> { self.detail.lock().unwrap_or_else(|p| p.into_inner()).take() }
}

/// A plain picture of capital letters for tests and CI: black on white, `scale` pixels to a dot of a 5 by 7 font that
/// has the letters of `HELLO WORLD` and a space, the text in the top left with a margin. The window it shows is
/// `width x height` points at the origin (one point to a pixel).
pub fn sample_caps(text: &str, scale: usize) -> Shot {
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
    let margin = 6 * scale;
    let (w, h) = (margin * 2 + text.chars().count() * 6 * scale, margin * 2 + 7 * scale);
    let chars: Vec<char> = text.chars().collect();
    let mut bgra = Vec::with_capacity(w * h * 4);
    for y in 0..h {
        for x in 0..w {
            let (gx, gy) = (x.wrapping_sub(margin) / scale, y.wrapping_sub(margin) / scale);
            let (ci, col) = (gx / 6, gx % 6);
            let ink = x >= margin && y >= margin && gy < 7 && col < 5 && chars.get(ci).is_some_and(|c| glyph(*c)[gy] >> (4 - col) & 1 == 1);
            let v = if ink { 0 } else { 255 };
            bgra.extend([v, v, v, 255]);
        }
    }
    Shot { win: WindowRect { x: 0.0, y: 0.0, w: w as f64, h: h as f64 }, width: w as u32, height: h as u32, bgra }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::AtomicUsize;

    fn win() -> WindowRect { WindowRect { x: 100.0, y: 50.0, w: 400.0, h: 200.0 } }
    fn tiny(win: WindowRect) -> Shot { Shot::new(win, 40, 20, vec![255; 40 * 20 * 4]).unwrap() }

    struct Pic(Result<Shot, Failure>);
    impl WindowPicture for Pic { fn capture(&self, _: &str) -> Result<Shot, Failure> { self.0.clone() } }

    struct Reco { check: Result<(), Failure>, out: Result<Vec<Observation>, Failure>, delay: Duration, calls: AtomicUsize, checks: AtomicUsize }
    impl Reco {
        fn new(out: Result<Vec<Observation>, Failure>) -> Self { Self { check: Ok(()), out, delay: Duration::ZERO, calls: AtomicUsize::new(0), checks: AtomicUsize::new(0) } }
    }
    impl Recognizer for Reco {
        fn check(&self) -> Result<(), Failure> { self.checks.fetch_add(1, Ordering::SeqCst); self.check.clone() }
        fn recognize(&self, _: &Shot) -> Result<Vec<Observation>, Failure> {
            self.calls.fetch_add(1, Ordering::SeqCst);
            std::thread::sleep(self.delay);
            self.out.clone()
        }
    }

    fn obs(text: &str, confidence: f32, left: f64, top: f64, w: f64, h: f64) -> Observation { Observation::from_pixels(text, confidence, [left, top, w, h], (40, 20)).unwrap() }

    fn provider(pic: Result<Shot, Failure>, reco: Arc<Reco>) -> ShotOcr { ShotOcr::new(Arc::new(Pic(pic)), reco) }

    #[test]
    fn pixel_boxes_become_fractions_with_the_origin_at_the_bottom_left() {
        // a box in the top left quarter of a 40x20 picture
        let o = Observation::from_pixels("a", 1.0, [0.0, 0.0, 20.0, 10.0], (40, 20)).unwrap();
        assert_eq!((o.x, o.y, o.w, o.h), (0.0, 0.5, 0.5, 0.5));
        // a box at the bottom right
        let o = Observation::from_pixels("a", 1.0, [20.0, 10.0, 20.0, 10.0], (40, 20)).unwrap();
        assert_eq!((o.x, o.y, o.w, o.h), (0.5, 0.0, 0.5, 0.5));
        assert_eq!(Observation::from_pixels("a", 1.0, [0.0, 0.0, 1.0, 1.0], (0, 20)), None);
    }

    #[test]
    fn the_picture_is_placed_in_the_window_whatever_its_pixel_size() {
        // 40x20 pixels of a 400x200 point window: one pixel is ten points
        let reco = Arc::new(Reco::new(Ok(vec![obs("Start", 0.9, 4.0, 2.0, 10.0, 4.0)])));
        let read = provider(Ok(tiny(win())), reco).read_region("App").unwrap();
        assert_eq!(read.nodes.len(), 1);
        assert_eq!(read.nodes[0].title, "Start");
        assert_eq!(read.nodes[0].bounds, Some(crate::Bounds::new(140, 70, 100, 40)));
        assert_eq!(read.bounds, Some(crate::Bounds::new(100, 50, 400, 200)));
    }

    #[test]
    fn what_the_shared_build_drops_is_dropped_here_too() {
        let reco = Arc::new(Reco::new(Ok(vec![
            obs("keep", 0.9, 0.0, 0.0, 10.0, 4.0),
            obs("keep", 0.8, 0.0, 0.0, 10.0, 4.0),     // the same text over the same place: one
            obs("noise", 0.1, 0.0, 10.0, 10.0, 4.0),   // below the confidence floor
            obs("   ", 0.9, 20.0, 10.0, 10.0, 4.0),   // nothing to read
        ])));
        let read = provider(Ok(tiny(win())), reco).read_region("App").unwrap();
        assert_eq!(read.nodes.iter().map(|n| n.title.as_str()).collect::<Vec<_>>(), vec!["keep"]);
    }

    #[test]
    fn a_recogniser_that_cannot_run_is_reported_before_any_picture_is_taken() {
        struct Panics;
        impl WindowPicture for Panics { fn capture(&self, _: &str) -> Result<Shot, Failure> { panic!("no picture when the recogniser cannot run") } }
        let mut reco = Reco::new(Ok(vec![]));
        reco.check = Err(Failure::new(ErrorCode::Unavailable, "install tesseract"));
        let p = ShotOcr::new(Arc::new(Panics), Arc::new(reco));
        assert_eq!(p.read_region("App").unwrap_err(), ErrorCode::Unavailable);
        assert_eq!(p.failure_detail().as_deref(), Some("install tesseract"));
        assert_eq!(p.failure_detail(), None, "taken once");
    }

    #[test]
    fn a_picture_that_cannot_be_taken_says_why_and_the_recogniser_never_runs() {
        let reco = Arc::new(Reco::new(Ok(vec![])));
        let p = provider(Err(Failure::new(ErrorCode::Unsupported, "no window capture here")), Arc::clone(&reco));
        assert_eq!(p.read_region("App").unwrap_err(), ErrorCode::Unsupported);
        assert_eq!(p.failure_detail().as_deref(), Some("no window capture here"));
        assert_eq!(reco.calls.load(Ordering::SeqCst), 0);
    }

    #[test]
    fn a_success_clears_an_old_detail() {
        let reco = Arc::new(Reco::new(Ok(vec![])));
        let p = provider(Ok(tiny(win())), reco);
        *p.detail.lock().unwrap() = Some("stale".into());
        p.read_region("App").unwrap();
        assert_eq!(p.failure_detail(), None);
    }

    #[test]
    fn an_unusable_picture_is_refused_not_passed_on() {
        let mut bad = tiny(win());
        bad.bgra.pop();
        let reco = Arc::new(Reco::new(Ok(vec![])));
        let p = provider(Ok(bad), Arc::clone(&reco));
        assert_eq!(p.read_region("App").unwrap_err(), ErrorCode::InvalidInput);
        assert_eq!(reco.calls.load(Ordering::SeqCst), 0);
        assert_eq!(Shot::new(win(), 0, 5, vec![]).unwrap_err(), ErrorCode::InvalidInput);
        assert_eq!(Shot::new(win(), MAX_SIDE + 1, 1, vec![0; (MAX_SIDE as usize + 1) * 4]).unwrap_err(), ErrorCode::InvalidInput);
    }

    #[test]
    fn a_slow_recogniser_times_out_and_a_second_read_waits_for_it() {
        let mut reco = Reco::new(Ok(vec![obs("late", 0.9, 0.0, 0.0, 10.0, 4.0)]));
        reco.delay = Duration::from_millis(400);
        let reco = Arc::new(reco);
        let p = provider(Ok(tiny(win())), Arc::clone(&reco)).with_wait(Duration::from_millis(50));
        assert_eq!(p.read_region("App").unwrap_err(), ErrorCode::Timeout);
        assert!(p.failure_detail().unwrap().contains("took longer"));
        // still running: no second recogniser beside it
        assert_eq!(p.read_region("App").unwrap_err(), ErrorCode::Unavailable);
        assert!(p.failure_detail().unwrap().contains("still running"));
        assert_eq!(reco.calls.load(Ordering::SeqCst), 1);
        std::thread::sleep(Duration::from_millis(600));
        let p = p.with_wait(Duration::from_secs(5));
        assert_eq!(p.read_region("App").unwrap().nodes.len(), 1, "free again once it finished");
    }

    #[test]
    fn a_recogniser_that_fails_gives_its_code_and_reason() {
        let reco = Arc::new(Reco::new(Err(Failure::new(ErrorCode::Unavailable, "no language pack"))));
        let p = provider(Ok(tiny(win())), reco);
        assert_eq!(p.read_region("App").unwrap_err(), ErrorCode::Unavailable);
        assert_eq!(p.failure_detail().as_deref(), Some("no language pack"));
        // and the flag is free again afterwards
        assert_eq!(p.read_region("App").unwrap_err(), ErrorCode::Unavailable);
        assert_eq!(p.failure_detail().as_deref(), Some("no language pack"));
    }

    #[test]
    fn the_png_has_the_signature_the_size_and_valid_checksums() {
        let s = Shot::new(win(), 3, 2, vec![10, 20, 30, 255, 1, 2, 3, 255, 0, 0, 0, 255, 255, 255, 255, 255, 9, 9, 9, 255, 8, 8, 8, 255]).unwrap();
        let png = s.to_png();
        assert_eq!(&png[..8], b"\x89PNG\r\n\x1a\n");
        assert_eq!(&png[16..24], &[0, 0, 0, 3, 0, 0, 0, 2]);
        assert_eq!(&png[24..29], &[8, 2, 0, 0, 0]);
        // the first pixel is stored as RGB (the picture is BGRA): after the filter byte of row one
        let idat = png.windows(4).position(|w| w == b"IDAT").unwrap();
        assert_eq!(&png[idat + 4 + 2 + 5..idat + 4 + 2 + 5 + 4], &[0, 30, 20, 10]);
        // every chunk's CRC checks
        let mut at = 8;
        while at < png.len() {
            let len = u32::from_be_bytes(png[at..at + 4].try_into().unwrap()) as usize;
            let body = &png[at + 4..at + 8 + len];
            let mut crc = !0u32;
            for b in body { crc ^= u32::from(*b); for _ in 0..8 { crc = if crc & 1 == 1 { 0xedb8_8320 ^ (crc >> 1) } else { crc >> 1 }; } }
            assert_eq!(u32::from_be_bytes(png[at + 8 + len..at + 12 + len].try_into().unwrap()), !crc, "chunk at {at}");
            at += 12 + len;
        }
    }

    #[test]
    fn the_sample_picture_is_white_with_black_ink_inside_its_margin() {
        let s = sample_caps("HELLO", 4);
        assert!(s.check().is_ok());
        assert_eq!(&s.bgra[..4], &[255, 255, 255, 255], "corner is paper");
        assert!(s.bgra.as_chunks::<4>().0.iter().any(|p| p[0] == 0), "has ink");
        assert_eq!((s.win.w, s.win.h), (f64::from(s.width), f64::from(s.height)));
    }
}
