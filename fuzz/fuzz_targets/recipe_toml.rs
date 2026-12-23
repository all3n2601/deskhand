#![no_main]
use deskhand_recipes::{parse_duration, Recipe, Schedule, Trigger, MAX_FILE_BYTES, MAX_SCHEDULE_BYTES};
use libfuzzer_sys::fuzz_target;
use std::collections::BTreeMap;

fuzz_target!(|data: &[u8]| {
    let Ok(text) = std::str::from_utf8(data) else { return };

    // 1. Recipe TOML parser + sample render/expand invariants.
    let recipe = Recipe::parse(text);
    if text.len() > MAX_FILE_BYTES {
        assert!(recipe.is_err());
    }
    if let Ok(r) = recipe {
        let _ = r.render();
        // Expanding with empty overrides succeeds iff no required parameter lacks a default.
        let _ = r.expand(&BTreeMap::new());
    }

    // 2. Schedule TOML parser.
    let sched = Schedule::parse("fuzz-sched", text);
    if text.len() > MAX_SCHEDULE_BYTES {
        assert!(sched.is_err());
    }
    if let Ok(s) = sched {
        let _ = s.summary();
        let _ = s.when();
    }

    // 3. Trigger TOML parser.
    let trig = Trigger::parse("fuzz-trig", text);
    if text.len() > MAX_SCHEDULE_BYTES {
        assert!(trig.is_err());
    }
    if let Ok(t) = trig {
        let _ = t.summary();
    }

    // 4. Duration helper.
    let _ = parse_duration(text);
});
