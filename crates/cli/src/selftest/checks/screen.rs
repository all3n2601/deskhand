//! R2.5 (zoom) and R2.6 (text from pixels), with the screenshot they stand on: all three of the scratch window, in the
//! background. Needs Screen Recording for deskhand; without it each answers so and the check fails saying which. `ocr` is asked
//! again while it answers `timeout`: the daemon's first Vision request loads the models and outlasts one call.
use super::{done, Step};
use crate::selftest::model::Verdict;
use crate::selftest::{Ctx, APP};
use serde_json::json;

/// How many times `ocr` is asked when it answers `timeout` (Vision still loading); about 55 s at most in all.
const OCR_TRIES: u32 = 4;

pub fn run(ctx: &mut Ctx) -> Verdict { done(go(ctx)) }

fn go(ctx: &mut Ctx) -> Step<Verdict> {
    ctx.scratch()?;
    let shot = ctx.tool("screenshot", json!({"app": APP, "max_side": 800}));
    // The first Vision request in the daemon loads its models (25 s or more, measured): the call gives up after 10 s with
    // `timeout` and the load goes on, so the next call finds it warm. A timeout is asked again, a few times, never anything else.
    let mut ocr = ctx.tool("ocr", json!({"app": APP}));
    let mut tries = 1;
    while ocr.error && ocr.says("timeout") && tries < OCR_TRIES {
        ctx.svc.sleep(std::time::Duration::from_secs(5));
        ocr = ctx.tool("ocr", json!({"app": APP}));
        tries += 1;
    }
    let zoom = ctx.tool("zoom", json!({"app": APP, "x": 0, "y": 0, "w": 240, "h": 80, "max_side": 480}));
    let shot_ok = !shot.error && shot.images > 0;
    let ocr_ok = !ocr.error && ocr.text.to_uppercase().contains("QUICK BROWN FOX");
    let zoom_ok = !zoom.error && zoom.images > 0;
    let mut bad = vec![];
    if !shot_ok { bad.push(format!("screenshot: {}", first_line(&shot.text))); }
    if !ocr_ok { bad.push(format!("ocr did not read the seeded line QUICK BROWN FOX: {}", first_line(&ocr.text))); }
    if !zoom_ok { bad.push(format!("zoom: {}", first_line(&zoom.text))); }
    Ok(Verdict::check(bad.is_empty(), "a screenshot and a zoom came back as pictures, and ocr read the seeded line", bad.join("; "))
        .with("screenshot_bytes_base64", shot.image_bytes)
        .with("zoom_bytes_base64", zoom.image_bytes)
        .with("ocr_found_marker", ocr_ok).with("ocr_tries", tries))
}

pub(super) fn first_line(s: &str) -> String { s.lines().next().unwrap_or_default().chars().take(300).collect() }
