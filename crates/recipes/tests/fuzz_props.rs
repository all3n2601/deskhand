//! Deterministic property and seed-corpus tests for recipe, schedule, and trigger TOML
//! parsers (roadmap R4.7).
use deskhand_recipes::{
    builtin_recipes, parse_duration, Recipe, Schedule, Trigger, MAX_FILE_BYTES, MAX_SCHEDULE_BYTES,
};
use std::collections::BTreeMap;
use std::path::PathBuf;

struct Rng(u64);
impl Rng {
    fn next_u64(&mut self) -> u64 {
        self.0 = self.0.wrapping_add(0x9e37_79b9_7f4a_7c15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
        z ^ (z >> 31)
    }
    fn usize(&mut self, upper: usize) -> usize {
        if upper == 0 { 0 } else { (self.next_u64() as usize) % upper }
    }
}

fn corpus_files(target: &str) -> Vec<(PathBuf, Vec<u8>)> {
    let dir = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../../fuzz/corpus")
        .join(target);
    let mut entries: Vec<_> = std::fs::read_dir(&dir)
        .unwrap_or_else(|e| panic!("missing corpus dir {}: {e}", dir.display()))
        .map(|e| e.unwrap().path())
        .filter(|p| p.is_file())
        .collect();
    entries.sort();
    assert!(!entries.is_empty(), "corpus dir {} must not be empty", dir.display());
    entries.into_iter().map(|p| { let d = std::fs::read(&p).unwrap(); (p, d) }).collect()
}

#[test]
fn recipe_corpus_seeds_never_panic() {
    for (_path, data) in corpus_files("recipe_toml") {
        let Ok(text) = std::str::from_utf8(&data) else { continue };
        if let Ok(r) = Recipe::parse(text) {
            let rendered = r.render();
            assert!(!rendered.contains('\x1b'), "escape leaked into render()");
            let _ = r.expand(&BTreeMap::new());
        }
        let _ = Schedule::parse("seed", text);
        let _ = Trigger::parse("seed", text);
        let _ = parse_duration(text);
    }
}

#[test]
fn builtin_recipes_parse_and_render_without_control_escapes() {
    let builtins = builtin_recipes();
    assert!(!builtins.is_empty());
    for (name, text) in builtins {
        let r = Recipe::parse(text).unwrap_or_else(|e| panic!("built-in {name} failed: {e}"));
        let rendered = r.render();
        assert!(!rendered.contains('\x1b'), "built-in {name} leaked ESC");
        assert!(r.name == *name);
    }
}

#[test]
fn recipe_schedule_and_trigger_reject_oversize_inputs() {
    let big_recipe = "#".repeat(MAX_FILE_BYTES + 1);
    assert!(Recipe::parse(&big_recipe).unwrap_err().to_string().contains("too large"));

    let big_sched = "#".repeat(MAX_SCHEDULE_BYTES + 1);
    assert!(Schedule::parse("s", &big_sched).unwrap_err().to_string().contains("at most"));
    assert!(Trigger::parse("t", &big_sched).unwrap_err().to_string().contains("at most"));
}

#[test]
fn recipe_toml_deterministic_fuzz_never_panics() {
    let mut rng = Rng(0x3141_5926_5358_0005);
    let parts = [
        "name = \"r\"\n", "description = \"d\"\n", "app = \"TextEdit\"\n", "recipe = \"r\"\n",
        "watch = \"Notes\"\n", "every = \"30m\"\n", "at = \"09:00\"\n", "cooldown = \"10s\"\n",
        "max_per_hour = 5\n", "on_failure = \"retry\"\n", "retries = 2\n", "retry_delay = \"5s\"\n",
        "on = [\"value_changed\"]\n", "contains = \"x\"\n", "[params.a]\n", "type = \"string\"\n",
        "type = \"int\"\n", "type = \"bool\"\n", "choices = [\"x\", \"y\"]\n", "min = -5\n",
        "max = 5\n", "max_len = 10\n", "multiline = true\n", "default = \"x\"\n",
        "[[steps]]\n", "tool = \"type_text\"\n", "tool = \"press_key\"\n", "tool = \"run_steps\"\n",
        "text = \"{{a}}\"\n", "text = \"{{{{a}}}}\"\n", "key = \"Return\"\n",
        "a = { b = { c = 1 } }\n", "x = [1, 2, [3, 4]]\n", "'''\n", "'''", "\"\"\"",
        "\u{1b}[31m", "\u{202e}", "\u{0}", "9999999999999999999999", "90s", "1d",
        "[[", "]]", "{{", "}}", "=", ".", "\"", "\n",
    ];
    for iter in 0..800 {
        let n = rng.usize(24);
        let text: String = (0..n).map(|_| parts[rng.usize(parts.len())]).collect();
        if let Ok(r) = Recipe::parse(&text) {
            let rendered = r.render();
            assert!(!rendered.contains('\x1b'), "iter {iter}: ESC in render()");
            let _ = r.expand(&BTreeMap::new());
        }
        if let Ok(s) = Schedule::parse("fuzz", &text) {
            assert!(!s.summary().contains('\x1b'), "iter {iter}: ESC in schedule summary");
        }
        if let Ok(t) = Trigger::parse("fuzz", &text) {
            assert!(!t.summary().contains('\x1b'), "iter {iter}: ESC in trigger summary");
        }
        let _ = parse_duration(&text);
    }

    // Deeply nested inline tables/arrays within MAX_FILE_BYTES must fail cleanly, never stack overflow.
    let deep = format!("a = {}{}", "[".repeat(400), "]".repeat(400));
    assert!(deep.len() < MAX_FILE_BYTES);
    assert!(Recipe::parse(&deep).is_err());
    assert!(Schedule::parse("deep", &deep).is_err());
    assert!(Trigger::parse("deep", &deep).is_err());
}
