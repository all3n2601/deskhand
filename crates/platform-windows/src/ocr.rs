//! Text from a window's pixels on Windows with `Windows.Media.Ocr` (R2.6): the recogniser that ships with Windows 10 and 11,
//! on the machine, no network, nothing bundled. It reads the languages of the person's language list that have OCR support
//! (`OcrEngine::TryCreateFromUserProfileLanguages`); with none, the answer is `unavailable` with the command that adds one.
//!
//! The picture is of the app's main window taken with `PrintWindow` (`PW_RENDERFULLCONTENT`): the window paints itself into
//! a bitmap of its own, so what is in front of it, or half off screen, is not in the picture (the same promise `screenshot`
//! makes on macOS), and the app does not need to be in front. A minimised window is refused (Windows paints nothing for it).
//! Both halves run on the shared `ocr::shot` glue, which bounds the time, runs one read at a time and applies
//! `ocr::build`, so what is here is only the two Windows calls and the pure step between them:
//! - `merge_lines`: Windows gives words with boxes, grouped in lines; each line becomes one text with the union of its words'
//!   boxes (as Vision's observations are lines), and the confidence is `NO_CONFIDENCE` because Windows.Media.Ocr reports none.
//! - `winrt` (Windows only): `recognize`, `check` and `capture`.
//!
//! Verified in CI by the `windows-uia` job (a real WinForms window with known text, read through `deskhand ocr`); the unit
//! tests here run on every OS.
use deskhand_core::ocr::Observation;

/// What a text gets as its confidence: Windows.Media.Ocr does not report one, so every text it returns counts as sure
/// (and none is dropped for being unsure). A text it gets wrong is wrong with this confidence too; the tool says positions are
/// approximate and words can be misread.
pub const NO_CONFIDENCE: f32 = 1.0;

/// What to tell the person when no OCR language is installed.
pub const NO_LANGUAGE_HINT: &str = "Windows has no OCR language installed for the languages in the user profile, so text cannot be read from pixels: add one in Settings > Time & language > Language & region (Add a language, with the Optical character recognition feature ticked), or run in an elevated PowerShell `Add-WindowsCapability -Online -Name 'Language.OCR~~~en-US~~~~0.0.1.0'` (change en-US to the language)";

/// One line of recognised words: each word's text and its box `(left, top, width, height)` in picture pixels, top left origin.
pub type Words = Vec<Word>;

/// A word and its box `(left, top, width, height)` in picture pixels.
pub type Word = (String, (f64, f64, f64, f64));

/// The lines Windows gave as observations for a picture of `pic_w` by `pic_h` pixels: the words of a line joined with single
/// spaces, the box the union of the words' boxes. A line with no words with text, or with no usable box (not finite, no
/// size), is left out.
pub fn merge_lines(lines: &[Words], pic_w: u32, pic_h: u32) -> Vec<Observation> {
    lines.iter().filter_map(|words| {
        let words: Vec<&Word> = words.iter()
            .filter(|(t, (x, y, w, h))| !t.trim().is_empty() && [x, y, w, h].iter().all(|v| v.is_finite()) && *w > 0.0 && *h > 0.0)
            .collect();
        if words.is_empty() { return None; }
        let left = words.iter().map(|(_, b)| b.0).fold(f64::INFINITY, f64::min);
        let top = words.iter().map(|(_, b)| b.1).fold(f64::INFINITY, f64::min);
        let right = words.iter().map(|(_, b)| b.0 + b.2).fold(f64::NEG_INFINITY, f64::max);
        let bottom = words.iter().map(|(_, b)| b.1 + b.3).fold(f64::NEG_INFINITY, f64::max);
        let text = words.iter().map(|(t, _)| t.trim()).collect::<Vec<_>>().join(" ");
        Observation::from_pixels(text, NO_CONFIDENCE, [left, top, right - left, bottom - top], (pic_w, pic_h))
    }).collect()
}

#[cfg(windows)]
pub(crate) mod winrt {
    use super::{merge_lines, Words, NO_LANGUAGE_HINT};
    use deskhand_core::ocr::shot::{Failure, Shot, MAX_PIXELS, MAX_SIDE};
    use deskhand_core::ocr::{Observation, WindowRect};
    use deskhand_core::ErrorCode;
    use windows::Graphics::Imaging::{BitmapPixelFormat, SoftwareBitmap};
    use windows::Media::Ocr::OcrEngine;
    use windows::Storage::Streams::DataWriter;
    use windows::Win32::Foundation::{HWND, RECT};
    use windows::Win32::Graphics::Gdi::{
        CreateCompatibleDC, CreateDIBSection, DeleteDC, DeleteObject, GdiFlush, GetDC, ReleaseDC, SelectObject, BITMAPINFO, BITMAPINFOHEADER, BI_RGB, DIB_RGB_COLORS,
    };
    use windows::Win32::Storage::Xps::{PrintWindow, PRINT_WINDOW_FLAGS};
    use windows::Win32::System::Com::{CoInitializeEx, COINIT_MULTITHREADED};
    use windows::Win32::UI::WindowsAndMessaging::{GetWindowRect, IsIconic};

    /// `PW_RENDERFULLCONTENT`: the window renders itself in full, even a DirectX or XAML one, and not what is on top of it.
    const PW_RENDERFULLCONTENT: u32 = 2;

    /// Puts the calling thread in the multithreaded apartment, once, and leaves it there until the thread ends (a thread that is
    /// already in another apartment keeps it: the calls below work in either). It is never undone by hand: WinRT factories are
    /// cached for the process, and tearing the apartment down between two calls on one thread leaves them pointing at it.
    fn ensure_apartment() {
        std::thread_local! { static READY: std::cell::Cell<bool> = const { std::cell::Cell::new(false) }; }
        READY.with(|r| if !r.get() { let _ = unsafe { CoInitializeEx(None, COINIT_MULTITHREADED) }; r.set(true); });
    }

    /// A line on standard error saying where a read is, when `DESKHAND_OCR_TRACE` is set (CI sets it; a crash inside Windows
    /// leaves nothing else to go on). Never says what was recognised.
    fn trace(stage: &str) {
        if std::env::var_os("DESKHAND_OCR_TRACE").is_some() { eprintln!("ocr trace: {stage}"); }
    }

    fn no_language() -> Failure { Failure::new(ErrorCode::Unavailable, NO_LANGUAGE_HINT) }

    fn engine() -> Result<OcrEngine, Failure> {
        OcrEngine::TryCreateFromUserProfileLanguages().map_err(|_| no_language())
    }

    /// Whether an OCR engine can be made for the person's languages.
    pub fn check() -> Result<(), Failure> {
        ensure_apartment();
        trace("check");
        engine().map(|_| ())
    }

    /// Every line of text in the picture.
    pub fn recognize(shot: &Shot) -> Result<Vec<Observation>, Failure> {
        ensure_apartment();
        trace("recognize: start");
        let fail = |what: &str, e: windows::core::Error| Failure::new(ErrorCode::Unavailable, format!("Windows.Media.Ocr failed at {what}: {e}"));
        let engine = engine()?;
        trace("engine made");
        let max = OcrEngine::MaxImageDimension().unwrap_or(2600);
        if shot.width > max || shot.height > max {
            return Err(Failure::new(ErrorCode::Unsupported, format!("the window's picture is {}x{} pixels and Windows.Media.Ocr reads at most {max} on a side", shot.width, shot.height)));
        }
        trace("writing the buffer");
        let writer = DataWriter::new().map_err(|e| fail("DataWriter", e))?;
        writer.WriteBytes(&shot.bgra).map_err(|e| fail("WriteBytes", e))?;
        let buffer = writer.DetachBuffer().map_err(|e| fail("DetachBuffer", e))?;
        let bitmap = SoftwareBitmap::CreateCopyFromBuffer(&buffer, BitmapPixelFormat::Bgra8, shot.width as i32, shot.height as i32).map_err(|e| fail("SoftwareBitmap", e))?;
        trace("bitmap made; recognising");
        let result = engine.RecognizeAsync(&bitmap).and_then(|op| op.get()).map_err(|e| fail("RecognizeAsync", e))?;
        trace("recognised; reading lines");
        let mut lines: Vec<Words> = vec![];
        for line in &result.Lines().map_err(|e| fail("Lines", e))? {
            let mut words: Words = vec![];
            for word in &line.Words().map_err(|e| fail("Words", e))? {
                let (Ok(text), Ok(r)) = (word.Text(), word.BoundingRect()) else { continue };
                words.push((text.to_string(), (f64::from(r.X), f64::from(r.Y), f64::from(r.Width), f64::from(r.Height))));
            }
            lines.push(words);
        }
        trace("done");
        Ok(merge_lines(&lines, shot.width, shot.height))
    }

    /// A picture of the window `hwnd`: all of it, borders and title bar included, as the window paints itself, at the size
    /// `GetWindowRect` gives (one pixel to a point, which is what the tree's bounds are in).
    pub fn capture(hwnd: HWND) -> Result<Shot, Failure> {
        if unsafe { IsIconic(hwnd) }.as_bool() {
            return Err(Failure::new(ErrorCode::Unavailable, "the app's window is minimised and Windows paints nothing for a minimised window: restore it first"));
        }
        let mut rc = RECT::default();
        unsafe { GetWindowRect(hwnd, &mut rc) }.map_err(|_| Failure::new(ErrorCode::NotFound, "the app's window is gone"))?;
        let (w, h) = (i64::from(rc.right) - i64::from(rc.left), i64::from(rc.bottom) - i64::from(rc.top));
        if w <= 0 || h <= 0 || w > i64::from(MAX_SIDE) || h > i64::from(MAX_SIDE) || (w * h) as u64 > MAX_PIXELS {
            return Err(Failure::new(ErrorCode::InvalidInput, format!("the app's window is {w}x{h} pixels, which cannot be pictured")));
        }
        let (w, h) = (w as i32, h as i32);
        // SAFETY: GDI calls with handles made here and released before return; the DIB section's memory is read only while its
        // bitmap is alive, after the window has painted into it (`GdiFlush`), and is exactly `w * h * 4` bytes.
        unsafe {
            let screen = GetDC(None);
            let mem = CreateCompatibleDC(Some(screen));
            let info = BITMAPINFO {
                bmiHeader: BITMAPINFOHEADER { biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32, biWidth: w, biHeight: -h, biPlanes: 1, biBitCount: 32, biCompression: BI_RGB.0, ..Default::default() },
                ..Default::default()
            };
            let mut bits: *mut core::ffi::c_void = std::ptr::null_mut();
            let out = match CreateDIBSection(Some(screen), &info, DIB_RGB_COLORS, &mut bits, None, 0) {
                Ok(bmp) if !bits.is_null() => {
                    let old = SelectObject(mem, bmp.into());
                    let painted = PrintWindow(hwnd, mem, PRINT_WINDOW_FLAGS(PW_RENDERFULLCONTENT)).as_bool();
                    let _ = GdiFlush();
                    let shot = if painted {
                        let mut bgra = std::slice::from_raw_parts(bits as *const u8, w as usize * h as usize * 4).to_vec();
                        for px in bgra.as_chunks_mut::<4>().0 { px[3] = 255; } // PrintWindow leaves the alpha as it found it
                        Ok(Shot { win: WindowRect { x: f64::from(rc.left), y: f64::from(rc.top), w: f64::from(w), h: f64::from(h) }, width: w as u32, height: h as u32, bgra })
                    } else {
                        Err(Failure::new(ErrorCode::Unavailable, "the window would not paint itself into a picture (PrintWindow failed: a protected or elevated window, or one on another desktop)"))
                    };
                    SelectObject(mem, old);
                    let _ = DeleteObject(bmp.into());
                    shot
                }
                _ => Err(Failure::new(ErrorCode::Unavailable, "no bitmap could be made for the window's picture")),
            };
            let _ = DeleteDC(mem);
            ReleaseDC(None, screen);
            out
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn w(t: &str, x: f64, y: f64, wd: f64, h: f64) -> Word { (t.into(), (x, y, wd, h)) }

    #[test]
    fn the_words_of_a_line_are_one_text_with_the_union_box() {
        let lines = vec![vec![w("Hello", 10.0, 20.0, 40.0, 12.0), w("World", 60.0, 22.0, 50.0, 10.0)]];
        let o = merge_lines(&lines, 200, 100);
        assert_eq!(o.len(), 1);
        assert_eq!(o[0].text, "Hello World");
        // pixels (10,20) to (110,32) of a 200x100 picture, origin at the bottom left
        assert_eq!((o[0].x, o[0].y, o[0].w, o[0].h), (0.05, 1.0 - 32.0 / 100.0, 0.5, 0.12));
        assert_eq!(o[0].confidence, NO_CONFIDENCE);
    }

    #[test]
    fn lines_stay_apart_and_keep_their_order() {
        let lines = vec![vec![w("one", 0.0, 0.0, 10.0, 5.0)], vec![w("two", 0.0, 50.0, 10.0, 5.0)]];
        let o = merge_lines(&lines, 100, 100);
        assert_eq!(o.iter().map(|o| o.text.as_str()).collect::<Vec<_>>(), vec!["one", "two"]);
    }

    #[test]
    fn empty_words_and_unusable_boxes_are_left_out_and_a_line_of_nothing_is_dropped() {
        let lines = vec![
            vec![w("  ", 0.0, 0.0, 10.0, 5.0), w("ok", 20.0, 0.0, 10.0, 5.0), w("flat", 40.0, 0.0, 0.0, 5.0), w("nan", f64::NAN, 0.0, 5.0, 5.0)],
            vec![w("", 0.0, 10.0, 10.0, 5.0)],
            vec![],
        ];
        let o = merge_lines(&lines, 100, 100);
        assert_eq!(o.len(), 1);
        assert_eq!(o[0].text, "ok");
        assert_eq!((o[0].x, o[0].w), (0.2, 0.1), "the box is the usable word's alone");
    }

    #[test]
    fn a_picture_with_no_size_has_no_texts() {
        assert!(merge_lines(&[vec![w("a", 0.0, 0.0, 1.0, 1.0)]], 0, 10).is_empty());
    }

    #[test]
    fn the_hint_says_how_to_add_a_language() {
        assert!(NO_LANGUAGE_HINT.contains("Add-WindowsCapability") && NO_LANGUAGE_HINT.contains("Language.OCR~~~en-US"));
    }
}

/// The real engine on a picture of known text. Windows only, `--ignored`: CI's `windows-uia` job runs it (the runner has the
/// English OCR language).
#[cfg(all(test, windows))]
mod live {
    use deskhand_core::ocr::shot::{sample_caps, Recognizer};

    struct Real;
    impl Recognizer for Real {
        fn check(&self) -> Result<(), deskhand_core::ocr::shot::Failure> { super::winrt::check() }
        fn recognize(&self, shot: &deskhand_core::ocr::shot::Shot) -> Result<Vec<deskhand_core::ocr::Observation>, deskhand_core::ocr::shot::Failure> { super::winrt::recognize(shot) }
    }

    #[test]
    #[ignore = "runs the real Windows.Media.Ocr"]
    fn windows_ocr_reads_a_drawn_word_and_places_it() {
        let shot = sample_caps("HELLO WORLD", 8);
        Real.check().expect("an OCR language is installed");
        let obs = Real.recognize(&shot).expect("Windows.Media.Ocr runs");
        eprintln!("windows ocr: {obs:?}");
        let joined: Vec<String> = obs.iter().map(|o| o.text.to_uppercase()).collect();
        assert!(joined.iter().any(|t| t.contains("HELLO")), "{joined:?}");
        let b = deskhand_core::ocr::build(obs, &shot.win);
        let hello = b.nodes.iter().find(|n| n.title.to_uppercase().contains("HELLO")).expect("HELLO is a node");
        let r = hello.bounds.unwrap();
        assert!(f64::from(r.x) < shot.win.w / 2.0 && f64::from(r.y) < shot.win.h / 2.0, "{r:?} in {:?}", shot.win);
    }
}
