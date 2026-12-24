//! R2.5 (zoom) and R2.6 (text from pixels), with the screenshot they stand on: all three of the scratch window, in the
//! background. Needs Screen Recording for deskhand; without it each answers so and the check fails saying which.
use super::{done, Step};
use crate::selftest::model::Verdict;
use crate::selftest::{Ctx, APP};
use serde_json::json;

pub fn run(ctx: &mut Ctx) -> Verdict { done(go(ctx)) }

fn go(ctx: &mut Ctx) -> Step<Verdict> {
    ctx.scratch()?;
    let shot = ctx.tool("screenshot", json!({"app": APP, "max_side": 800}));
    let ocr = ctx.tool("ocr", json!({"app": APP}));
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
        .with("ocr_found_marker", ocr_ok))
}

pub(super) fn first_line(s: &str) -> String { s.lines().next().unwrap_or_default().chars().take(300).collect() }
