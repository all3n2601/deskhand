//! `deskhand doctor --fix`: open System Settings at each permission a failing check needs.
//!
//! What to open and how is pure and tested; the one function that spawns a process (`open_url`) is only
//! reached from `doctor --fix` and is never called by a test.
use deskhand_core::{settings_url, Check};
use std::io::Write;

/// The program and arguments that open a settings deep link. `open` is the macOS launcher; the URL is
/// passed as one argument (never through a shell), so nothing in it can be read as a command.
pub fn open_command(url: &str) -> (&'static str, Vec<String>) {
    ("open", vec![url.to_string()])
}

/// The panes to open for these checks: one per failing check that has a pane, in order, without repeats.
pub fn panes_to_open(checks: &[Check]) -> Vec<(String, String)> {
    let mut out: Vec<(String, String)> = vec![];
    for c in checks.iter().filter(|c| !c.ok) {
        if let Some(url) = settings_url(&c.name) {
            if !out.iter().any(|(_, u)| *u == url) {
                out.push((c.name.clone(), url));
            }
        }
    }
    out
}

/// Open the pane for each failing permission through `opener`, telling the person what to do in each.
/// Nothing is opened when everything passes. Returns how many panes were opened.
pub fn run_fix(checks: &[Check], out: &mut dyn Write, opener: &mut dyn FnMut(&str) -> Result<(), String>) -> usize {
    let panes = panes_to_open(checks);
    if panes.is_empty() {
        let manual = checks.iter().filter(|c| !c.ok && c.fix.is_some()).count();
        let _ = if manual > 0 {
            writeln!(out, "--fix: nothing to open for the failing checks; follow the `fix:` line under each")
        } else {
            writeln!(out, "--fix: nothing to fix")
        };
        return 0;
    }
    let mut opened = 0;
    for (name, url) in &panes {
        match opener(url) {
            Ok(()) => {
                opened += 1;
                let _ = writeln!(out, "--fix: opened System Settings for {name}: switch deskhand's host app on, then restart that app");
            }
            Err(e) => { let _ = writeln!(out, "--fix: could not open System Settings for {name}: {e}; use the `fix:` line above"); }
        }
    }
    let _ = writeln!(out, "--fix: run `deskhand doctor` again when you are done");
    opened
}

/// Really open a URL. macOS only: elsewhere there is no System Settings to open.
pub fn open_url(url: &str) -> Result<(), String> {
    if !cfg!(target_os = "macos") {
        return Err("--fix opens macOS System Settings, which this OS does not have".to_string());
    }
    let (prog, args) = open_command(url);
    let status = std::process::Command::new(prog).args(&args).status().map_err(|e| e.to_string())?;
    if status.success() { Ok(()) } else { Err(format!("`open` exited with {status}")) }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn checks() -> Vec<Check> {
        vec![
            Check::new("accessibility", false, "not granted").with_fix("grant it"),
            Check::new("screen recording", true, "granted"),
            Check::new("focus detection", false, "blind").with_fix("grant accessibility first"),
        ]
    }

    #[test]
    fn open_passes_the_url_as_one_argument() {
        let (prog, args) = open_command("x-apple.systempreferences:com.apple.preference.security?Privacy_Accessibility");
        assert_eq!(prog, "open");
        assert_eq!(args, vec!["x-apple.systempreferences:com.apple.preference.security?Privacy_Accessibility".to_string()]);
    }

    #[test]
    fn only_failing_checks_with_a_pane_are_opened() {
        let panes = panes_to_open(&checks());
        assert_eq!(panes.len(), 1, "screen recording passes, focus detection has no pane: {panes:?}");
        assert_eq!(panes[0].0, "accessibility");
        assert!(panes[0].1.ends_with("Privacy_Accessibility"));
    }

    #[test]
    fn run_fix_uses_the_opener_and_never_a_real_process() {
        let mut opened: Vec<String> = vec![];
        let mut out = Vec::new();
        let n = run_fix(&checks(), &mut out, &mut |u| { opened.push(u.to_string()); Ok(()) });
        assert_eq!(n, 1);
        assert_eq!(opened, vec!["x-apple.systempreferences:com.apple.preference.security?Privacy_Accessibility".to_string()]);
        let text = String::from_utf8(out).unwrap();
        assert!(text.contains("opened System Settings for accessibility") && text.contains("run `deskhand doctor` again"), "{text}");
    }

    #[test]
    fn nothing_is_opened_when_everything_passes() {
        let ok = vec![Check::new("accessibility", true, "granted"), Check::new("screen recording", true, "granted")];
        let mut out = Vec::new();
        let n = run_fix(&ok, &mut out, &mut |_| panic!("must not open anything"));
        assert_eq!(n, 0);
        assert!(String::from_utf8(out).unwrap().contains("nothing to fix"));
    }

    #[test]
    fn an_opener_failure_is_reported_and_not_counted() {
        let mut out = Vec::new();
        let n = run_fix(&checks(), &mut out, &mut |_| Err("boom".into()));
        assert_eq!(n, 0);
        assert!(String::from_utf8(out).unwrap().contains("could not open System Settings for accessibility: boom"));
    }
}
