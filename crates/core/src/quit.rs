//! `quit_app`: ask an app to quit, the way the person would (cmd+q), and say honestly whether it did.
//!
//! There is no force. The platform sends the system's own polite request (macOS: `NSRunningApplication`
//! `terminate`), which an app with unsaved documents answers with a sheet instead of exiting, and which a
//! few apps refuse outright. The result then is `verify_failed` with the detail below, never a kill and never
//! a success that did not happen.
//!
//! This file holds the parts that are decisions, so they are tested on every OS: how long to wait, what is
//! said when the app is still running, and which processes may not be quit at all.
use crate::ErrorCode;

/// How long the platform waits for the app to be gone after asking, in milliseconds.
pub const WAIT_MS: u64 = 5_000;

/// What is said when the app asked to quit is still running at the end of the wait.
pub fn still_running_detail() -> String {
    format!("the app was asked to quit and is still running after {} s. It may be asking whether to save or discard changes (look at it with read_tree or screenshot), or it may not quit on request. deskhand never forces a quit: ask the person, or answer the app's own dialog", WAIT_MS / 1000)
}

/// The detail for a failed quit, where there is more to say than the code.
pub fn failure_detail(code: ErrorCode) -> Option<String> {
    match code {
        ErrorCode::VerifyFailed => Some(still_running_detail()),
        ErrorCode::Conflict => Some("the system did not accept the quit request (the app is already quitting, or cannot be quit). Nothing was forced".into()),
        ErrorCode::Stopped => Some("the person pressed Escape twice while the app was being waited for: the quit request had already been sent, and deskhand stopped waiting. Look at the app (list_apps) before doing anything else".into()),
        _ => None,
    }
}

/// System components that are never quit, whatever the policy says: quitting them ends the person's session or
/// their desktop, or interrupts an install or a disk operation. Names and bundle identifiers, compared the way a
/// policy deny is (case, a `.app` suffix, look-alike letters and invisible characters folded), so no spelling of
/// one gets through.
pub const HARD_DENY: &[&str] = &[
    "Finder",
    "System Settings",
    "System Preferences",
    "Installer",
    "Software Update",
    "Migration Assistant",
    "Disk Utility",
    "Setup Assistant",
    "Archive Utility",
    "Boot Camp Assistant",
    "loginwindow",
    "SystemUIServer",
    "Dock",
    "WindowServer",
    "com.apple.finder",
    "com.apple.systempreferences",
    "com.apple.installer",
    "com.apple.SoftwareUpdate",
    "com.apple.MigrationAssistant",
    "com.apple.DiskUtility",
    "com.apple.loginwindow",
    "com.apple.systemuiserver",
    "com.apple.dock",
    "com.apple.WindowServer",
    "com.apple.SetupAssistant",
    "com.apple.archiveutility",
    "com.apple.bootcampassistant",
];

/// Families named by a prefix, compared after the same folding: the macOS installers (`Install macOS Sonoma`, whose
/// bundle identifiers are `com.apple.InstallAssistant.*`). A name is in a family when it is the prefix alone or the prefix
/// and then a space (or, for an identifier, a dot), so `Install macOSX` and `My Install macOS` are not.
const HARD_DENY_FAMILIES: &[(&str, char)] =
    &[("install macos", ' '), ("com.apple.installassistant", '.')];

/// Whether any of these names or identifiers is a system component that is never quit (see `HARD_DENY`).
pub fn hard_denied(names: &[&str]) -> bool {
    let p = crate::Policy::deny(HARD_DENY.iter().map(|s| (*s).to_string()).collect());
    if !p.allows_names(names, names) {
        return true;
    }
    names.iter().any(|n| {
        let f = crate::policy::folded(n);
        HARD_DENY_FAMILIES.iter().any(|(prefix, sep)| {
            f == *prefix
                || f.strip_prefix(prefix)
                    .is_some_and(|rest| rest.starts_with(*sep))
        })
    })
}

/// What a refusal says for a session that has seen more processes on its socket than can be kept in step.
pub fn saturated_detail() -> String {
    "protected_app: host_chain_saturated: so many processes have operated on this session's socket that deskhand can no longer tell which app runs the agent, so it quits nothing for this session. Ask the person, or open a new session".into()
}

/// What a refusal for a system component says.
pub fn hard_deny_detail() -> String {
    "protected_app: that is a system component (Finder, System Settings, Dock, the login window and the like) that deskhand never quits, whatever the policy says. Ask the person to do it".into()
}

/// What `wait` saw at one look.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Probe {
    /// The process asked to quit is gone.
    Gone,
    /// It is there, or it could not be told (a look that fails is not an exit).
    Running,
    /// The person pressed Escape twice.
    Stopped,
}

/// How a wait ended.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Waited {
    /// Gone, after this many milliseconds.
    Exited(u64),
    Stopped,
    TimedOut,
}

/// Look every `step_ms` until the process is gone, the person stops it, or `limit_ms` have passed. The stop is looked
/// at on every round, before the process, so a wait never goes on after the person said stop. `elapsed` and `sleep`
/// are the clock, so the loop is tested without waiting.
pub fn wait(
    limit_ms: u64,
    step_ms: u64,
    mut probe: impl FnMut() -> Probe,
    mut elapsed: impl FnMut() -> u64,
    mut sleep: impl FnMut(u64),
) -> Waited {
    loop {
        match probe() {
            Probe::Stopped => return Waited::Stopped,
            Probe::Gone => return Waited::Exited(elapsed()),
            Probe::Running => {}
        }
        if elapsed() >= limit_ms {
            return Waited::TimedOut;
        }
        sleep(step_ms);
    }
}

/// One process in the chain that runs deskhand: its pid and the full path of its executable.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ChainProc {
    pub pid: i32,
    pub exe: String,
}

/// The folder of the innermost app bundle around an executable, with a closing slash:
/// `/Applications/Claude.app/Contents/MacOS/Claude` -> `/Applications/Claude.app/`. `None` for a bare binary.
fn bundle_root(exe: &str) -> Option<&str> {
    let end = exe.rfind(".app/Contents/MacOS/")? + ".app/".len();
    Some(&exe[..end])
}

/// Why `target` (the process an app name resolves to, with its executable) may not be quit, or `None`. `chain` is
/// the process running deskhand first, then its parent, its parent's parent and so on. Quitting any of them would
/// end deskhand or the agent that is using it, so the request is refused whatever the policy says:
/// - the target is one of them (deskhand itself, the shell, the terminal, the agent's own process); or
/// - one of them runs from inside the target's app bundle (a helper process of the same app: the agent's host
///   is often a helper inside the app that was named, and quitting the app takes its helpers with it).
pub fn protected(target_pid: i32, target_exe: Option<&str>, chain: &[ChainProc]) -> Option<String> {
    if chain.first().is_some_and(|me| me.pid == target_pid) {
        return Some("that is deskhand's own process".into());
    }
    if chain.iter().any(|p| p.pid == target_pid) {
        return Some("that app is running this agent (deskhand was started from it)".into());
    }
    let root = target_exe.and_then(bundle_root)?;
    chain.iter().find(|p| p.exe.starts_with(root)).map(|_| {
        "that app is running this agent (deskhand was started from one of its processes)"
            .to_string()
    })
}

/// What a refused quit tells the caller.
pub fn refusal_detail(why: &str) -> String {
    if why.starts_with("protected_app:") {
        return why.to_string();
    }
    format!("quitting was refused: {why}. deskhand never quits itself or the app that is running the agent; ask the person to do it")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn p(pid: i32, exe: &str) -> ChainProc {
        ChainProc {
            pid,
            exe: exe.into(),
        }
    }

    fn chain() -> Vec<ChainProc> {
        vec![
            p(900, "/usr/local/bin/deskhand"),
            p(850, "/bin/zsh"),
            p(
                800,
                "/Applications/iTerm.app/Contents/MacOS/iTermServer-3.5.0",
            ),
            p(1, "/sbin/launchd"),
        ]
    }

    #[test]
    fn deskhand_itself_is_never_quit() {
        let why = protected(900, Some("/usr/local/bin/deskhand"), &chain()).expect("refused");
        assert!(why.contains("own process"), "{why}");
    }

    #[test]
    fn the_processes_above_deskhand_are_never_quit() {
        assert!(
            protected(850, Some("/bin/zsh"), &chain()).is_some(),
            "the shell it was started from"
        );
        assert!(
            protected(
                800,
                Some("/Applications/iTerm.app/Contents/MacOS/iTermServer-3.5.0"),
                &chain()
            )
            .is_some(),
            "the terminal's own process"
        );
    }

    #[test]
    fn an_app_whose_helper_runs_the_agent_is_never_quit() {
        // the chain runs through iTermServer; the app the person means is iTerm2 (another process of the same bundle)
        let why = protected(
            700,
            Some("/Applications/iTerm.app/Contents/MacOS/iTerm2"),
            &chain(),
        )
        .expect("refused");
        assert!(why.contains("running this agent"), "{why}");
        // a helper app nested inside the bundle counts too
        let nested = vec![p(900, "/usr/local/bin/deskhand"), p(800, "/Applications/Claude.app/Contents/Frameworks/Claude Helper.app/Contents/MacOS/Claude Helper")];
        assert!(protected(
            100,
            Some("/Applications/Claude.app/Contents/MacOS/Claude"),
            &nested
        )
        .is_some());
    }

    #[test]
    fn other_apps_may_be_quit() {
        assert_eq!(
            protected(
                300,
                Some("/System/Applications/TextEdit.app/Contents/MacOS/TextEdit"),
                &chain()
            ),
            None
        );
        // a bundle whose name only starts the same is another app
        let c = vec![
            p(900, "/usr/local/bin/deskhand"),
            p(800, "/Applications/iTerm.app/Contents/MacOS/iTermServer"),
        ];
        assert_eq!(
            protected(
                300,
                Some("/Applications/iTerm.app2/Contents/MacOS/Other"),
                &c
            ),
            None
        );
        assert_eq!(
            protected(
                300,
                Some("/Applications/iTerm Beta.app/Contents/MacOS/iTerm"),
                &c
            ),
            None
        );
        // no executable known and no pid match: nothing to compare, so nothing to refuse on
        assert_eq!(protected(300, None, &chain()), None);
        // an empty chain (a platform that could not read its own ancestry) protects nothing by itself
        assert_eq!(
            protected(300, Some("/Applications/X.app/Contents/MacOS/X"), &[]),
            None
        );
    }

    #[test]
    fn system_components_are_never_quit_in_any_spelling() {
        for n in [
            "Finder",
            "finder",
            "Finder.app",
            "FINDER.APP",
            "System Settings",
            "system settings.app",
            "System Preferences",
            "Installer",
            "Software Update",
            "Migration Assistant",
            "Disk Utility",
            "loginwindow",
            "SystemUIServer",
            "Dock",
            "WindowServer",
            "ＦＩＮＤＥＲ",
            "Fin\u{200d}der",
            "com.apple.finder",
            "COM.APPLE.DOCK",
        ] {
            assert!(hard_denied(&[n]), "{n:?}");
        }
        // any of the names an app goes by is enough, and an ordinary app is not caught by a name that merely contains one
        assert!(hard_denied(&["Some Helper", "Dock"]));
        for n in [
            "TextEdit",
            "Finder Pro",
            "Docker",
            "Dock Tools",
            "Installers",
            "Notes",
        ] {
            assert!(!hard_denied(&[n]), "{n:?}");
        }
        assert!(!hard_denied(&[]));
        assert!(hard_deny_detail().starts_with("protected_app:"));
    }

    #[test]
    fn the_installer_family_and_the_setup_tools_are_never_quit_either() {
        for n in [
            "Install macOS Sonoma",
            "Install macOS Sequoia.app",
            "install macos 27",
            "INSTALL MACOS",
            "Install macOS",
            "Install\u{200b} macOS Tahoe",
            "Setup Assistant",
            "Archive Utility",
            "Boot Camp Assistant",
            "com.apple.InstallAssistant.macOSSonoma",
            "com.apple.installassistant.Seed",
            "com.apple.InstallAssistant",
            "com.apple.SetupAssistant",
            "com.apple.archiveutility",
            "com.apple.bootcampassistant",
        ] {
            assert!(hard_denied(&[n]), "{n:?}");
        }
        // a prefix match is for those families only: an app that merely mentions them, or Terminal, is not caught
        for n in [
            "Terminal",
            "com.apple.Terminal",
            "Installer Helper Pro",
            "Install",
            "Install macOSX",
            "My Install macOS",
            "com.apple.InstallAssist",
            "com.example.InstallAssistant.x",
            "Archive Utilities",
            "Time Machine",
        ] {
            assert!(!hard_denied(&[n]), "{n:?}");
        }
        // either name of an app is enough
        assert!(hard_denied(&[
            "Whatever",
            "com.apple.InstallAssistant.macOS27"
        ]));
    }

    #[test]
    fn the_wait_ends_at_the_exit_the_stop_or_the_limit_and_a_stop_is_seen_before_an_exit() {
        use std::cell::Cell;
        let t = Cell::new(0u64);
        let run = |script: Vec<Probe>, limit: u64| {
            t.set(0);
            let mut i = 0;
            wait(
                limit,
                50,
                || {
                    let p = script.get(i).copied().unwrap_or(Probe::Running);
                    i += 1;
                    p
                },
                || t.get(),
                |ms| t.set(t.get() + ms),
            )
        };
        assert_eq!(run(vec![Probe::Gone], 5000), Waited::Exited(0));
        assert_eq!(
            run(vec![Probe::Running, Probe::Running, Probe::Gone], 5000),
            Waited::Exited(100)
        );
        assert_eq!(
            run(vec![], 5000),
            Waited::TimedOut,
            "a process that never goes"
        );
        assert_eq!(t.get(), 5000, "and the wait was no longer than the limit");
        assert_eq!(
            run(vec![Probe::Running, Probe::Stopped, Probe::Gone], 5000),
            Waited::Stopped,
            "stopped: not waited for any more"
        );
        assert_eq!(t.get(), 50);
    }

    #[test]
    fn a_bare_binary_has_no_bundle_to_match() {
        assert_eq!(bundle_root("/usr/bin/vim"), None);
        assert_eq!(bundle_root("/A/B.app/Contents/MacOS/B"), Some("/A/B.app/"));
        assert_eq!(
            bundle_root("/A/B.app/Contents/Frameworks/H.app/Contents/MacOS/H"),
            Some("/A/B.app/Contents/Frameworks/H.app/"),
            "the innermost bundle"
        );
    }

    #[test]
    fn still_running_is_said_plainly_and_only_for_a_failed_read_back() {
        let d = failure_detail(ErrorCode::VerifyFailed).unwrap();
        assert!(
            d.contains("still running after 5 s") && d.contains("never forces"),
            "{d}"
        );
        assert_eq!(failure_detail(ErrorCode::NotFound), None);
    }
}
