//! Hand-rolled argument parsing: four commands do not need a framework.

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Target {
    Id(String),
    Role(String),
}

/// `recipe list|show <name>|validate <file>|run <name>`
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RecipeCmd {
    List,
    Show(String),
    Validate(String),
    Run(String),
    /// `recipe from-trace <trace>`: turn a recording into a recipe file.
    FromTrace(String),
}

/// `schedule list|validate <file>|run <name>|resume <name>`
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ScheduleCmd {
    List,
    Validate(String),
    Run(String),
    Resume(String),
}

/// `trigger list|validate <file>|run <name>|resume <name>`
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TriggerCmd {
    List,
    Validate(String),
    Run(String),
    Resume(String),
}

/// `leaderboard add <results.json>` / `leaderboard render`: the eval history and the page made from it (R7.4).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LeaderboardCmd {
    Add(String),
    Render,
}

/// The options of `eval` (model agent, real apps, results files) and `leaderboard` (R7.4).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct EvalOpts {
    /// `eval --llm`: run the model agent over the fake desktop suite and the browser tasks (needs ANTHROPIC_API_KEY).
    pub llm: bool,
    pub model: Option<String>,
    pub base_url: Option<String>,
    pub max_turns: Option<u32>,
    /// `eval --tasks a,b`: only these task ids.
    pub tasks: Vec<String>,
    /// `eval --out-dir`: write `results.json` and `results.md` here.
    pub out_dir: Option<String>,
    /// `eval --real-apps --daemon`: the real-app suite, through a daemon, with a model.
    pub real_apps: bool,
    pub allow_foreground: bool,
    /// `leaderboard`: the history file (default `docs/leaderboard-history.jsonl`).
    pub history: Option<String>,
    pub commit: Option<String>,
    pub run_id: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Command {
    Daemon,
    Audit,
    /// `audit export`: export a range/time-window of the hash-chained audit log as JSONL or CSV (R4.6).
    AuditExport,
    /// `top [--once] [--interval SECONDS] [--daemon | --socket <path>]`: live view of daemon metrics (R7.8).
    Top,
    Eval,
    /// `leaderboard add|render` (R7.4).
    Leaderboard(LeaderboardCmd),
    Mcp,
    /// `plugin list` / `plugin call <plugin> <tool> [json]`
    Plugin { call: Option<(String, String, String)> },
    /// `browser install` / `browser uninstall`
    Browser { install: bool },
    /// `replay <trace.jsonl> [--dry-run] [--verify] [--no-stop-on-diverge] [--speed N] [--json] [--html out.html]`
    Replay { file: String },
    /// `recipe list|show|validate|run`: named, parameterised step sequences (see docs/recipes.md).
    Recipe(RecipeCmd),
    /// `schedule list|validate|run|resume`: recipes on a timer, with failure policies (see docs/recipes.md).
    Schedule(ScheduleCmd),
    /// `trigger list|validate|run|resume`: recipes started by a change in an app (see docs/recipes.md).
    Trigger(TriggerCmd),
    /// `scheduler [--for SECONDS]`: run every schedule when it is due, through a daemon.
    Scheduler,
    /// `record --app <name> --out <file> [--duration SECS]`: observe accessibility events and write a draft recipe.
    Record,
    /// `view <trace.jsonl|audit.jsonl> [--out file.html] [--include-text]`
    View { file: String },
    /// `doctor [--fix]`: `--fix` opens the System Settings pane for each failing permission (macOS).
    Doctor { fix: bool },
    /// Lift a user stop (Escape twice) on the running daemon.
    Resume,
    /// `approvals list|approve <id>|deny <id>|--watch`: the person's side of `ask` (R4.2). Needs a daemon.
    Approvals { op: ApprovalsOp },
    /// `leases list | take-back <app> [<window>] [--for SECS] | give-back <app> [<window>]`: who holds which app or window, and the person
    /// taking one back (R7.6). Needs a daemon.
    Leases { op: LeasesOp },
    /// `policy explain <app|-> <capability|all>` / `policy check`: how the policy (flags and `--policy-file`) decides, offline (R4.1).
    Policy { op: PolicyOp },
    Watch { app: String },
    Tree { app: String },
    Press { app: String, id: String },
    Append { app: String, target: Target, text: String },
    Help,
}

/// `deskhand policy ...` (R4.1).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PolicyOp {
    /// Every step of the decision for one capability (`None`: all seven) of one app (`None`, written `-`: no app, the clipboard).
    Explain { app: Option<String>, cap: Option<deskhand_core::Cap> },
    /// Load the policy (fail closed on any error) and print its hash, version and rules.
    Check,
}

/// `replay --speed`: a number above 0 (checked when parsed, so never NaN and `Eq` holds).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Speed(pub f64);
impl Eq for Speed {}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ApprovalsOp {
    List,
    Approve(String),
    Deny(String),
    /// Print each new request as it arrives, until stopped (or `--count`/`--for`).
    Watch,
}

/// What `deskhand leases` does. `window` is an id from `list_windows`; none means the whole app.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LeasesOp {
    List,
    TakeBack { app: String, window: Option<String> },
    GiveBack { app: String, window: Option<String> },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Cli {
    pub command: Command,
    pub json: bool,
    pub metrics: bool,
    pub allow: Option<Vec<String>>,
    pub deny: Vec<String>,
    /// Talk to a running daemon at this socket instead of acting in-process.
    pub socket: Option<String>,
    /// Same, at the default socket path.
    pub daemon: bool,
    /// Use the in-memory fake backend (tests and demos; no real apps are touched).
    pub fake: bool,
    /// Audit log path (daemon writes it; `audit` reads it).
    pub audit: Option<String>,
    /// `daemon`: rotate the audit log when it would pass this many bytes (0 = never).
    pub audit_max_bytes: Option<u64>,
    /// `daemon`: previous audit files to keep when rotating.
    pub audit_keep: Option<usize>,
    /// `daemon`: write every session's reads and actions to a trace file in this directory (R7.2).
    pub record: Option<String>,
    /// `audit`: stream new records as they are written.
    pub follow: bool,
    /// `audit`: check the whole chain (all rotated files) and exit non-zero if it is broken.
    pub verify: bool,
    /// `watch`: only these event kinds (snake_case names).
    pub kinds: Option<Vec<String>>,
    /// `watch`: stop after this many events.
    pub count: Option<u64>,
    /// `watch`: stop after this many seconds.
    pub for_secs: Option<u64>,
    /// `record`: stop after this many seconds.
    pub duration_secs: Option<u64>,
    /// `schedule` and `scheduler`: the directory of schedule files (default `~/.config/deskhand/schedules`).
    pub schedule_dir: Option<String>,
    /// `trigger` and `scheduler`: the directory of trigger files (default `~/.config/deskhand/triggers`).
    pub trigger_dir: Option<String>,
    /// `eval`: write each run's trace into this directory.
    pub traces: Option<String>,
    /// `eval` and `leaderboard` options (R7.4).
    pub evalopts: EvalOpts,
    /// `daemon`: also accept browser extensions on the bridge socket.
    pub browser_bridge: bool,
    /// `browser install|uninstall`: chrome, chromium, firefox or zen.
    pub browser: Option<String>,
    /// `browser install`: extension id(s) allowed to use the host (default: this repo's own build).
    pub extension_ids: Vec<String>,
    /// `browser install|uninstall`: write to this directory instead of the browser's own.
    pub dir: Option<String>,
    /// `daemon --browser-bridge`: bridge socket path.
    pub bridge: Option<String>,
    /// `daemon --browser-bridge`: a native-host program to accept besides the ones the browsers' manifests name and the one next to
    /// the daemon (for a host installed with `browser install --dir`, which no browser reads).
    pub bridge_hosts: Vec<String>,
    /// `browser install`: copy the host binary here (default: the per-user data dir).
    pub host_dir: Option<String>,
    /// `daemon --browser-bridge`: websites the agent may use (and their subdomains).
    pub allow_sites: Option<Vec<String>>,
    pub deny_sites: Vec<String>,
    /// `daemon --browser-bridge`: folders a page's file field may take files from (`browser_upload_file`); none: no uploads.
    pub upload_dirs: Vec<String>,
    /// `daemon --browser-bridge`: explicitly allow every http(s) site.
    pub allow_all_sites: bool,
    /// `daemon --browser-bridge`: let the agent reach this machine and the local network (loopback, `localhost`, private ranges, link-local and
    /// cloud metadata addresses), which is blocked even under `--allow-all-sites`.
    pub allow_private_network: bool,
    /// `daemon`: directory of plugins to start; `plugin list`: directory to inspect.
    pub plugins: Option<String>,
    /// `daemon`: `name=perm,perm` grants (repeatable). A plugin gets only what it requests AND is granted here.
    pub grants: Vec<(String, Vec<String>)>,
    /// Re-find an element when the UI moved since the agent read it (one extra read per action).
    pub self_heal: bool,
    /// `mcp` and `daemon` turn self-heal on by default; this turns it off.
    pub no_self_heal: bool,
    /// Wait this many ms after a press and look at the frontmost app once more (0 = off).
    pub focus_settle_ms: u64,
    /// Bring the previous app back after an action pulls another to the front (see `restores`).
    pub restore_focus: bool,
    pub no_restore_focus: bool,
    /// `mcp` / `daemon`: do not show the on-screen sign that an app is being used (macOS; see `shows_indicator`).
    pub no_indicator: bool,
    /// `mcp` / `daemon`: whether callers may use the clipboard (default off).
    pub clipboard: deskhand_core::ClipboardMode,
    /// `mcp` / `daemon`: refuse presses on Send, Delete, Buy ... (default: allow, i.e. no gate).
    pub risky: deskhand_core::RiskyMode,
    /// `mcp` / `daemon`: per-session limits (default: none).
    pub budgets: deskhand_core::Budgets,
    /// `mcp` / `daemon`: what a pointer action or a `cmd` chord on an app that is not in front does (default block:
    /// `foreground_required`). Set by `--foreground` and the policy file's `foreground` (the stricter, when both say).
    pub foreground: deskhand_core::ForegroundRule,
    /// `tree`: show everything (closed menus and elements scrolled out of view are left out by default; ids are the same either way).
    pub full: bool,
    // ---- taint guard and shadow policy (wave 2) ----
    /// `mcp` / `daemon`: the taint-tracking firewall (default off) and its two lists.
    pub taint: deskhand_core::TaintConfig,
    /// `mcp` / `daemon`: stricter rules to preview without enforcing them (default none).
    pub shadow: deskhand_core::ShadowConfig,
    /// `audit --shadow` / `shadow-report`: summarise the `shadow` events in the audit log.
    pub shadow_report: bool,
    // ---- end taint guard and shadow policy ----
    // ---- r4.5 secrets ----
    /// `mcp` / `daemon`: JSON object of secret name to value. Mode 0600, owned by the current user.
    pub secrets_file: Option<String>,
    /// `mcp` / `daemon`: `name=App1,App2`. A secret with no binding is refused.
    pub secret_binds: Vec<(String, Vec<String>)>,
    // ---- end r4.5 secrets ----
    // ---- r4.2 approvals ----
    /// `mcp` / `daemon`: what to ask a person about (`--ask`, `--ask-sites`, `--ask-actions`, and the policy file's `ask`).
    pub ask: deskhand_core::AskRules,
    /// `mcp` / `daemon`: how long a request waits for a person, and how long an approval stays usable.
    pub approval_ttl_ms: Option<u64>,
    /// `daemon`: decisions come from the daemon's own on-screen prompt, and a decision sent over the socket is refused.
    pub approver_prompt: bool,
    /// `daemon --approver auth`: the same, answered with Touch ID or the account password instead of a click.
    pub approver_auth: bool,
    /// `daemon --approver notify`: post an OS notification for each parked `ask`; socket decisions stay open.
    pub approver_notify: bool,
    /// `mcp --elicit-approvals`: put a parked `ask` to the agent's own MCP client (form elicitation). Off by default: the
    /// agent's host answers, so it is the weaker approver. In-process it needs `--audit`.
    pub elicit_approvals: bool,
    // ---- r4.6 audit export ----
    /// `audit export`: `jsonl` (default) or `csv`.
    pub export_format: Option<String>,
    /// `audit export`: inclusive lower sequence number bound.
    pub from_seq: Option<u64>,
    /// `audit export`: inclusive upper sequence number bound.
    pub to_seq: Option<u64>,
    /// `audit export`: inclusive lower timestamp bound (epoch ms or UTC ISO-8601).
    pub since: Option<String>,
    /// `audit export`: inclusive upper timestamp bound (epoch ms or UTC ISO-8601).
    pub until: Option<String>,
    /// `audit export`: write the JSON chain proof to this file.
    pub proof: Option<String>,
    /// `audit export`: export even if the hash chain is broken (flagged in proof and stderr).
    pub allow_broken: bool,
    /// `audit export`: replace an existing `--out` / `--proof` file (refused without it).
    pub force: bool,
    // ---- end r4.6 audit export ----
    /// `mcp` / `daemon`: a policy file was given (already merged into `allow`, `deny`, `ask` and `risky`).
    pub policy_file: Option<String>,
    // ---- R4.1 policy v2 and hot reload ----
    /// The rules from the flags alone, before the policy file: what a reload of the file is merged with.
    pub policy_flags: deskhand_core::PolicyFlags,
    /// The capability matrix (from the policy file; there is no flag for it).
    pub capabilities: deskhand_core::CapRules,
    /// The policy file's version (0: none) and `sha256:` hash, as read at startup.
    pub policy_version: u32,
    pub policy_hash: Option<String>,
    /// `--no-policy-reload`: read the policy file once at startup, as before R4.1, and never again.
    pub no_policy_reload: bool,
    // ---- end R4.1 ----
    /// `approvals approve`: do not ask for a yes first (what a script that is not a terminal has to say).
    pub yes: bool,
    // ---- end r4.2 approvals ----
    /// `recipe run`: `name=value` for each parameter (repeatable).
    pub params: Vec<(String, String)>,
    /// `recipe run`: run a recipe found only in `./recipes` (a directory that comes with wherever you are).
    pub trust_project_recipes: bool,
    /// `recipe run`: run a recipe that has a `quit_app` step (quitting can lose unsaved work; replay refuses it unless `--risky allow`).
    pub allow_quit: bool,
    /// `recipe run`: return the app's UI tree after the final step.
    pub return_state: bool,
    /// `recipe run`: run steps the recipe marks `risky` (a Save, a Move to Trash). The engine's `--risky` gate still applies.
    pub allow_risky: bool,
    /// `recipe`: extra directories searched before `./recipes` and `~/.config/deskhand/recipes` (repeatable).
    pub recipe_dirs: Vec<String>,
    /// `recipe from-trace`: the new recipe's name.
    pub recipe_name: Option<String>,
    /// `recipe from-trace`: the app (every step of the recording must be for it).
    pub recipe_app: Option<String>,
    /// `recipe from-trace`: write the recorded id for a step that cannot be named by role and title.
    pub keep_ids: bool,
    /// `view`: output HTML path (default: input basename with `.html`). `recipe from-trace`: the recipe file to write.
    pub out: Option<String>,
    /// `view`: keep typed text and element values in the page (default: redact).
    pub include_text: bool,
    // ---- r7.2 replay ----
    /// `replay`: plan every step and execute none.
    pub dry_run: bool,
    /// `replay`: stop at the first divergence (default on; `--no-stop-on-diverge` carries on past one).
    pub stop_on_diverge: bool,
    /// `replay`: settle waits last 1/N as long (default 1).
    pub speed: Option<Speed>,
    /// `replay`: also write the trace page with the replay laid over it.
    pub html: Option<String>,
    /// `replay`: allow acting on this machine's real desktop (needs `--allow`; see `evalcmd::choose_backend`).
    pub live: bool,
    /// `replay`: also replay pointer steps aimed at a raw screen point (never re-resolved).
    pub allow_coordinates: bool,
    // ---- end r7.2 replay ----
    // ---- r7.8 observability ----
    /// `top`: print one frame and exit.
    pub once: bool,
    /// `top`: refresh interval in seconds (default 1).
    pub interval_secs: Option<u64>,
    /// `daemon`: opt-in OpenTelemetry OTLP/HTTP JSON metrics endpoint URL.
    pub otel_endpoint: Option<String>,
    /// `daemon`: allow plaintext `http://` OTLP export to non-loopback hosts.
    pub otel_insecure_remote: bool,
    /// `daemon`: OTLP export interval in seconds (default 10).
    pub otel_interval_secs: Option<u64>,
    // ---- end r7.8 observability ----
}

impl Command {
    /// Commands that build an engine to act with, and so take the engine's gates (`--allow`, `--risky`, the
    /// `--max-*` limits, the taint guard, the clipboard and secrets flags). A recipe run is one of them.
    pub fn acts(&self) -> bool { matches!(self, Command::Mcp | Command::Daemon | Command::Recipe(RecipeCmd::Run(_))) }
}

impl Cli {
    /// The sites the browser bridge lets agents reach, from `--allow-sites` or `--allow-all-sites`, `--deny-sites` and
    /// `--allow-private-network`. A deny list is kept under `--allow-all-sites`, an allow entry for this machine or the local
    /// network needs `--allow-private-network` (the daemon will not start with an entry the policy would never match), and without
    /// that flag this machine and the local network are blocked whatever the allow list is.
    pub fn site_policy(&self) -> Result<deskhand_browser::SitePolicy, String> {
        // a blocklist unless --allow-sites names the only sites (or --allow-all-sites says so); --deny-sites wins either way
        let allow = if self.allow_all_sites { None } else { self.allow_sites.clone() };
        deskhand_browser::SitePolicy::try_with(allow, self.deny_sites.clone(), self.allow_private_network)
    }

    /// Whether a focus steal is undone. Long-lived servers default to yes; they are the ones that outlive an action.
    pub fn restores(&self) -> bool {
        self.restore_focus || (matches!(self.command, Command::Mcp | Command::Daemon) && !self.no_restore_focus)
    }

    /// Whether the on-screen sign that an app is being used is shown: macOS, a long-lived server (`mcp`, `daemon`) that drives real apps
    /// (not `--fake`), unless `--no-indicator` or `DESKHAND_NO_INDICATOR` is set.
    #[cfg_attr(not(target_os = "macos"), allow(dead_code))]
    pub fn shows_indicator(&self) -> bool {
        cfg!(target_os = "macos") && matches!(self.command, Command::Mcp | Command::Daemon) && !self.fake && !self.no_indicator
            && std::env::var_os("DESKHAND_NO_INDICATOR").is_none()
    }

    /// Whether the engine re-finds the element an id meant if the UI moved. Long-lived servers
    /// (`mcp`, `daemon`) default to yes: their ids come from an earlier read, and without it a stale
    /// id acts on whatever is now at that position (found by the benchmark, in TextEdit).
    pub fn heals(&self) -> bool {
        self.self_heal || (matches!(self.command, Command::Mcp | Command::Daemon) && !self.no_self_heal)
    }

    pub fn remote(&self) -> bool { self.socket.is_some() || self.daemon }

    /// Whether anything here can park an action for approval: an `ask` rule, `--risky ask` or `--foreground ask`.
    pub fn policy_has_ask(&self) -> bool {
        !self.ask.is_empty() || self.risky == deskhand_core::RiskyMode::Ask || self.foreground == deskhand_core::ForegroundRule::Ask || self.capabilities.has_ask()
    }

    /// What `doctor` says about the policy file read at startup (`None`: no file).
    pub fn policy_note(&self) -> Option<String> {
        let path = self.policy_file.as_deref()?;
        Some(format!("policy file {} {} (version {}), {}", deskhand_core::policy_file_name(std::path::Path::new(path)), self.policy_hash.as_deref().unwrap_or("?"), self.policy_version, if self.no_policy_reload { "read once (--no-policy-reload)" } else { "watched for changes" }))
    }
}

pub const USAGE: &str = "\
deskhand: computer-use engine (M1.5)

USAGE:
  deskhand daemon [--socket <path>] [--audit <path>]
                  [--otel-endpoint <url> [--otel-insecure-remote] [--otel-interval SECONDS]]
  deskhand audit [--audit <path>] [--follow | --verify]
  deskhand audit export [--audit <path>] [--format jsonl|csv] [--from-seq N] [--to-seq N]
                        [--since TS] [--until TS] [--out <file>] [--proof <file>] [--allow-broken] [--force] [--json]
  deskhand top [--once] [--interval SECONDS] [--daemon | --socket <path>] [--json]
  deskhand daemon ... [--plugins <dir> [--grant name=read_tree,act]...]
  deskhand plugin list [--plugins <dir> | --daemon]
  deskhand plugin call <plugin> <tool> [json-args] --daemon
  deskhand browser install --browser chrome|chromium|firefox|zen [--extension-id ID] [--dir D] [--host-dir D]
  deskhand browser uninstall --browser chrome|chromium|firefox|zen [--dir D]
  deskhand mcp [--daemon | --socket <path>] [--allow a,b] [--deny a,b] [--clipboard read|write|both]
               [--risky deny] [--max-actions-per-minute N] [--max-read-bytes-per-minute N] [--max-focus-steals N]
               [--taint-guard off|warn|enforce [--taint-trust a,b] [--taint-untrusted a,b]]
               [--shadow-risky deny] [--shadow-taint enforce] [--shadow-allow a,b] [--shadow-deny a,b]
               [--secrets-file path] [--secret-bind name=App1,App2]
               [--elicit-approvals [--audit <path>]]
               [--policy-file path] [--ask a,b] [--ask-sites a.com,b.org] [--ask-actions type_text,press_key] [--approval-ttl SECONDS]
               [--foreground block|ask|allow]
  deskhand shadow-report [--audit <path>]
  deskhand recipe list | show <name> | validate <file> [--recipe-dir <dir>]...
  deskhand recipe from-trace <trace.jsonl> --name <name> [--app A] [--param name=text]... [--keep-ids] [--out file]
  deskhand recipe run <name> [--param k=v]... [--dry-run] [--return-state] [--trust-project-recipes] [--allow-quit] [--allow-risky] [--recipe-dir <dir>]... [--allow ..] [--risky deny] [--daemon]
  deskhand schedule list | validate <file> | run <name> [--dry-run] | resume <name>   [--schedule-dir <dir>] [--recipe-dir <dir>]... [--json]
  deskhand trigger list | validate <file> | run <name> [--dry-run] | resume <name>   [--trigger-dir <dir>] [--recipe-dir <dir>]... [--json]
  deskhand scheduler (--daemon | --socket <path>) [--for SECONDS] [--schedule-dir <dir>] [--trigger-dir <dir>] [--recipe-dir <dir>]...
  deskhand record --app <name> --out <file> [--duration SECS] [--name <name>] [--daemon | --socket <path>]
  deskhand eval [--json] [--traces <dir>] [--out-dir <dir>] [--commit <sha>] [--run-id <id>]
  deskhand eval --llm [--model <id>] [--base-url <url>] [--max-turns N] [--tasks a,b] [--out-dir <dir>]   (model agent; key from ANTHROPIC_API_KEY)
  deskhand eval --real-apps (--daemon | --socket <path>) [--allow-foreground] [--tasks a,b] [--out-dir <dir>]   (a real desktop; never in CI)
  deskhand leaderboard add <results.json> [--history <file>]
  deskhand leaderboard render [--history <file>] [--out <file.md>] [--html <file.html>]
  deskhand replay <trace.jsonl> [--live] [--allow-coordinates] [--dry-run] [--verify] [--no-stop-on-diverge] [--speed N] [--json] [--html out.html]
                  [--allow a,b] [--deny a,b] [--risky deny] [--max-actions-per-minute N] [--taint-guard enforce]
                  [--secrets-file path] [--secret-bind name=App1,App2] [--fake | --daemon | --socket <path>]
  deskhand view <trace.jsonl|audit.jsonl> [--out file.html] [--include-text]
  deskhand doctor [--fix]
  deskhand selftest [--list] [--results <dir>] [--only ids] [--rerun] [--no-foreground] [--no-browser] ...   (live check kit, macOS; docs/live-checks.md)
  deskhand resume (--daemon | --socket <path>)
  deskhand approvals (list | approve <id> [--yes] | deny <id> | --watch) (--daemon | --socket <path>) [--json] [--count N] [--for SECONDS]
  deskhand policy (explain <app|-> <capability|all> | check) [--policy-file p] [--allow ..] [--deny ..] [--ask ..] [--json]
  deskhand tree <app> [--json]
  deskhand watch <app> [--kinds k1,k2] [--count N] [--for SECONDS] [--json]
  deskhand press <app> <element-id>
  deskhand append <app> (<element-id> | --role <AXRole>) <text>

OPTIONS:
  --json           machine-readable output
  --kinds a,b      watch: value_changed, title_changed, focus_changed, window_created, element_destroyed
  --count N        watch: exit after N events
  --for SECONDS    watch: exit after this long
  --duration SECS  record: stop observing after SECS seconds
  --fix            doctor: open System Settings at each permission that is missing (macOS)
  --metrics        print counters (reads, bytes, focus steals ...) to stderr
  --allow a,b      only these apps may be touched
  --deny a,b       never touch these apps (wins over --allow)
  --clipboard m    let the agent use the clipboard: read, write or both (default: not at all; the daemon owns it)
  --risky m        `mcp`/`daemon`: deny = refuse a press, perform, pointer click or menu choice on a control labelled
                   Send, Delete, Buy, Pay, Submit, Post, Transfer, Erase ... (`risky_blocked`); allow = no gate
                   (default); ask = park the press until a person approves exactly it (`approval_required`), refused when nobody
                   is connected to approve. A heuristic on the label, not a security boundary. A client of a daemon
                   cannot set it: pass it to `deskhand daemon`.
  --ask a,b        `mcp`/`daemon`: acting in these apps needs a person's approval (matched like --deny: case, `.app`, accents).
                   Deny beats ask beats allow. With nobody connected to approve, an ask is a refusal (`approval_denied`)
  --ask-sites a,b  `mcp`/`daemon`: opening, navigating to or open_resource of these sites (and subdomains) needs approval
  --ask-actions k  `mcp`/`daemon`: these kinds of action need approval in every app: press, append_text, set_value, perform,
                   type_text, type_secret, press_key, launch_app, activate_app, menu_action, undo, click_at, hover, drag,
                   scroll, manage_window, clipboard_write, open_resource, file_picker_choose, browser_open_tab, browser_select_tab, browser_navigate, browser_handle_dialog
  --foreground m   `mcp`/`daemon`: a pointer action (click_at, hover, drag, a point or pixel scroll) or a cmd chord on an app
                   that is not in front. block (default): refused (`foreground_required`). allow: bring the app forward for
                   that one action, act, then hand the front back to the app that was in front. ask: the same once a person
                   approves (`approval_required` first; one approval, one use). Never while the person is using the keyboard
                   or mouse; the allow and deny lists, the stop key, budgets and --risky still apply. A client of a daemon
                   cannot set it: pass it to `deskhand daemon`.
  --policy-file p  `mcp`/`daemon`/`policy`: a JSON object with allow, deny, ask (apps, sites, actions, risky), foreground and (version 2)
                   capabilities, merged with the flags above. Anything it does not understand makes the command refuse to start.
                   Watched while running: an edit is applied without a restart, and an edit that is not valid blocks everything
                   until it is fixed (see docs/policy.md). It must be writable by its owner only
  --no-policy-reload `mcp`/`daemon`: read --policy-file once at startup and never again (changes need a restart)
  --approver m     `daemon`: who decides an `ask`. socket (default): any connection with no session, e.g. `deskhand approvals approve`.
                   notify: post an OS notification when an action parks (cannot approve by itself; socket decisions stay open)
                   prompt: the daemon shows a dialog on screen (macOS) and a decision sent over the socket is refused
                   auth: the same, but the person proves who they are with Touch ID or the account password (macOS): a program cannot click through that
  --elicit-approvals
                   `mcp`: put a request an `ask` rule holds to the agent's own MCP client (form elicitation), if it
                   supports that. OFF by default: the agent's host answers, so it protects nothing when the host is the
                   agent. In-process it needs --audit <path> (every decision is written there first); see docs/trust.md
  --approval-ttl N `mcp`/`daemon`: seconds a request waits for a person, and an approval stays usable (default 120)
  --watch          approvals: print each new request as it arrives (with --count N or --for SECONDS to stop by itself)
  --yes            approvals approve: do not ask for a y first (required when stdin is not a terminal)
                   Approving is meant to be a person's act, but the daemon cannot tell a person from an agent that has a
                   shell on the same account and can run this command itself: this is NOT a boundary against such an
                   agent (see docs/trust.md). It keeps an agent's tools, and its session, from approving its own request
  --max-actions-per-minute N, --max-read-bytes-per-minute N, --max-focus-steals N
                   `mcp`/`daemon`: per-session limits (off by default). Over one: `rate_limited`, with a retry hint.
  --taint-guard m  `mcp`/`daemon`: off (default), warn or enforce. Once a session has read an app that carries other
                   people's text (mail, chat, a browser, or the clipboard), enforce refuses its actions in any other
                   app (`tainted`) and raises the risky gate to deny, for the rest of that session; warn only says so
                   on each result. Per session, names and counters only. A heuristic on app names, not a boundary.
  --taint-trust a,b       apps whose content does not taint (take a built-in mail, chat or browser app off the list)
  --taint-untrusted a,b   apps to add to the built-in list (wins over --taint-trust)
  --shadow-risky deny, --shadow-taint enforce, --shadow-allow a,b, --shadow-deny a,b
                   `mcp`/`daemon`: evaluate a stricter rule for every call WITHOUT enforcing it, count what it would
                   have blocked in `metrics` and write `shadow` audit events. Never changes an outcome.
  --shadow         audit: print the shadow-rule summary instead of the last records (same as `shadow-report`)
  --secrets-file p `mcp`/`daemon`: JSON object of secret name to value. Must be mode 0600 and owned by you,
                   or every `type_secret` is refused. The value is never sent to the model. The daemon owns this.
  --secret-bind n=App1,App2
                   `mcp`/`daemon`: apps allowed to receive secret `n` (repeatable). A secret with no binding is
                   refused. Names match the way a deny list does (case and a trailing .app do not matter).
  --param k=v      recipe run: a value for the recipe's parameter k (repeatable); values are data, checked against the
                   parameter's rules, and never change which tool or app a step uses
  --name n         recipe from-trace: the new recipe's name (a-z 0-9 - _)
  --app A          recipe from-trace: the app (the recording's steps must all be for it)
  --keep-ids       recipe from-trace: write the recorded id for a press or an element that role and title cannot name (an id is a position)
  --param n=text   recipe from-trace: the text typed in the recording becomes parameter n (its recorded value the default)
  --schedule-dir d schedule, scheduler: the directory of schedule files (default ~/.config/deskhand/schedules); state and the log
                   are kept in <d>/.state. A schedule runs a recipe every so often through a daemon, never at start-up, never
                   to catch up, never a recipe that quits an app or one from ./recipes; see docs/recipes.md
  --trigger-dir d  trigger, scheduler: the directory of trigger files (default ~/.config/deskhand/triggers). A trigger runs a
                   recipe when an app changes (what changed never reaches the recipe), at most max_per_hour times, then it is
                   paused; see docs/recipes.md
  --dry-run        recipe run: say what each step would do (through run_steps' own dry run) and run nothing
  --recipe-dir d   recipe: search this directory first (repeatable), then ~/.config/deskhand/recipes, the recipes
                   built into the binary, and last ./recipes. A ./recipes file may not take the name of a built-in or
                   user recipe, and runs only with --trust-project-recipes (naming the directory here counts as
                   trusting it). A recipe runs through run_steps, so the gates the engine was given apply
  --trust-project-recipes
                   recipe run: allow a recipe found only in ./recipes (it came with the directory you are in)
  --allow-quit     recipe run: allow a recipe with a quit_app step to run (quitting an app can lose unsaved work; a
                   dry run needs no flag)
  --allow-risky    recipe run: allow the steps a recipe marks risky (Finder's Move to Trash, Calendar's Save) to run;
                   without it such a recipe is refused (a dry run needs no flag). The engine's --risky gate still applies:
                   under deny (or ask) a marked step is refused even with this flag
  --return-state   recipe run: print the app's state after the last step (Calculator's result, a Settings pane)
  --daemon         send the command to the running daemon (default socket)
  --socket <path>  same, at this socket (also where `daemon` listens)
  --audit <path>   audit log file (default: per-user state dir or $DESKHAND_AUDIT)
  --audit-max-bytes N  daemon: rotate the audit log at N bytes (default 10485760; 0 never)
  --record <dir>   daemon: write each session's reads and actions to a trace file in <dir> (owner-only; it holds what was on screen and what was typed); replay it with `deskhand replay <file> --live --allow <app>`
  --audit-keep N   daemon: keep only the newest N rotated audit files and DELETE older ones (default 0: keep every file)
  --follow         audit: print the newest records, then each new one as it is written
  --verify         audit: check the hash chain across all rotated files; exit 1 if it is broken.
  --format f       audit export: jsonl (default, verbatim lines) or csv (formula-neutralized text columns)
  --from-seq N, --to-seq N
                   audit export: inclusive sequence-number range
  --since TS, --until TS
                   audit export: inclusive time window (Unix epoch ms or UTC ISO-8601, e.g. 2026-12-23T00:00:00Z)
  --proof <file>   audit export: write the JSON chain proof (first/last hash, head hash, integrity) to a file
  --allow-broken   audit export: export even when the hash chain is broken (flagged in the proof and stderr)
  --force          audit export: replace an --out or --proof file that already exists (refused without it)
                   replay: after each step compare the read-back and the re-read tree with the recording
  --allow-coordinates
                   replay: also replay pointer steps aimed at a raw screen point (never found again, so off by default)
  --live           replay: act on this machine's real desktop. Needs --allow <app>[,<app>] (a trace picks its own apps, so
                   an allow-list says which it may touch); refused without both. A fake-backend trace needs neither, and
                   `--daemon` replays under the daemon's own policy. --dry-run also needs --allow but not --live
  --dry-run        replay: plan every step through the engine and execute none (reads are still made)
  --stop-on-diverge, --no-stop-on-diverge
                   replay: stop at the first divergence (default), or carry on past divergences. A refusal or an
                   error always stops the run
  --speed N        replay: settle waits last 1/N as long (default 1; about 500 and up turns them off; at most 1000)
  --html file      replay: also write the trace page with the replay laid over each step
  --browser-bridge daemon: accept the browser extension (see extension/); needs one of:
  --deny-sites x.com          daemon: never these sites or their subdomains. With no --allow-sites, every other http(s) site is open (denying localhost, 127.0.0.1, 0.0.0.0, [::1] or [::] denies them all)
  --allow-sites a.com,b.org   daemon: only these sites (and their subdomains) instead; --deny-sites still wins
  --allow-all-sites           daemon: every http(s) site except --deny-sites (what you get with neither flag)
  --allow-private-network     daemon: also let the agent reach this machine and the local network (localhost, 127.x, 10.x, 192.168.x, 169.254.x
                              and the like, names with no dot, .local and .internal, localtest.me and nip.io style names). Blocked even under --allow-all-sites without this flag
  --upload-dirs /a,/b         daemon: folders browser_upload_file and file_picker_choose may hand files from (none by default: no files;
                              never the home folder or the root; keys and credentials are refused anywhere)
  --bridge <path>  daemon: bridge socket (default $DESKHAND_BRIDGE, else deskhand-bridge.sock beside the daemon socket)
  --bridge-host <path>  daemon: also accept this deskhand-browser-host program on the bridge (repeatable). Without it only the host a
                   browser manifest names (`browser install`) and the one next to the daemon may connect; a host installed with
                   `browser install --dir` (which no browser reads) needs this
  --traces <dir>   eval: save every run's trace here
  --out-dir <dir>  eval: write results.json and results.md (one record per agent and suite: pass rate, harm, steps, tokens, latency per task)
  --llm            eval: run a model through the Anthropic Messages API over the fake desktop suite and the browser tasks. The key
                   is read from the ANTHROPIC_API_KEY environment variable and nowhere else; it costs money, and nothing runs without it
  --model <id>     eval --llm / --real-apps: the model (default claude-opus-5-5)
  --base-url <u>   eval --llm / --real-apps: the API address (default https://api.anthropic.com; https only, or http to this machine)
  --max-turns N    eval --llm / --real-apps: API calls per task (default 25)
  --tasks a,b      eval --llm / --real-apps: only these task ids (desktop notes-append@normal, browser web-form-fill)
  --real-apps      eval: the real-app suite (TextEdit, Calculator) through a daemon, with a model. A person runs it on their own
                   machine; it refuses in CI. Only tasks that work in the background run unless --allow-foreground
  --allow-foreground  eval --real-apps: also run the tasks that need the app in front (start the daemon with --foreground ask|allow)
  --history <f>    leaderboard: the history file, one run a line (default docs/leaderboard-history.jsonl)
  --commit <sha>, --run-id <id>   eval: recorded in the results (the run id defaults to its UTC time)
  --self-heal      act on the element the agent meant even if the UI moved since it read it (refuses when unsure).
                   On by default for `mcp` and `daemon`; `--no-self-heal` turns it off
  --restore-focus  after an action pulls another app to the front, bring the previous one back (only if you have not
                   touched the keyboard or mouse since the action began). On by default for `mcp` and `daemon`;
                   `--no-restore-focus` turns it off. One-shot commands exit before a late steal, so they only see
                   steals that happen while the action runs
  --focus-settle-ms N  after a press, wait N ms and check once more whether the app pulled itself to the front
                   (off by default: it adds N ms to every press, and no late steal has been seen yet)
  --full           `tree`: show closed menus, elements scrolled out of view and every line, not the compact view
  --fake           use the in-memory fake backend (tests and demos; no real apps are touched)
  --no-indicator   mcp/daemon: no on-screen pill saying which app is being used (macOS; also DESKHAND_NO_INDICATOR=1)
  --once           top: print one frame without terminal control codes and exit
  --interval N     top: refresh interval in seconds (default 1)
  --otel-endpoint URL       daemon: opt-in OTLP/HTTP JSON metrics exporter (or DESKHAND_OTEL_ENDPOINT / OTEL_EXPORTER_OTLP_*_ENDPOINT)
  --otel-insecure-remote    daemon: allow plaintext http:// OTLP export to non-loopback hosts
  --otel-interval N         daemon: OTLP metrics export interval in seconds (default 10)
  --fake           in-memory fake backend; touches no real apps (tests, demos)

The daemon owns the policy: pass --allow/--deny to `deskhand daemon`, not to
client commands (a client that tries is refused). Default socket:
$DESKHAND_SOCKET, else $XDG_RUNTIME_DIR/deskhand.sock, else (macOS, when $TMPDIR is private to you) $TMPDIR/deskhand.sock,
else a private <tmpdir>/deskhand-<uid>/deskhand.sock (the daemon makes that folder 0700; the daemon and clients refuse a
folder, or $XDG_RUNTIME_DIR, that is not a real 0700 folder of yours).
On Windows that file is an AF_UNIX socket private to the current user, and the path must be under 108 bytes.

Element ids come from `deskhand tree`. `--role AXTextArea` picks the first
element with that role instead of an id.";

/// A whole number of at least 1: a limit of 0 would refuse everything, which `--deny` says better.
fn positive<T: std::str::FromStr + PartialEq + Default>(v: Option<&String>, flag: &str) -> Result<T, String> {
    let n: T = v.ok_or(format!("{flag} needs a value"))?.parse().map_err(|_| format!("{flag} needs a whole number"))?;
    if n == T::default() { return Err(format!("{flag} must be at least 1")); }
    Ok(n)
}

fn list(v: &str) -> Vec<String> {
    v.split(',').map(str::trim).filter(|s| !s.is_empty()).map(String::from).collect()
}

/// How an error about a watched policy file begins: `main` prints it alone, without the usage text (the command line was fine).
pub const POLICY_FILE_REFUSED: &str = "the policy file cannot be used: ";

pub fn parse(args: &[String]) -> Result<Cli, String> {
    let mut json = false;
    let mut metrics = false;
    let mut fix = false;
    let mut allow = None;
    let mut deny = vec![];
    let mut role = None;
    let mut socket = None;
    let mut daemon = false;
    let mut fake = false;
    let mut audit = None;
    let mut audit_max_bytes = None;
    let mut audit_keep = None;
    let mut record: Option<String> = None;
    let mut follow = false;
    let mut verify = false;
    let mut kinds = None;
    let mut count = None;
    let mut for_secs = None;
    let mut duration_secs = None;
    let mut schedule_dir: Option<String> = None;
    let mut trigger_dir: Option<String> = None;
    let mut traces = None;
    let mut evalopts = EvalOpts::default();
    let mut browser_bridge = false;
    let mut browser = None;
    let mut extension_ids: Vec<String> = vec![];
    let mut dir = None;
    let mut bridge = None;
    let mut bridge_hosts: Vec<String> = vec![];
    let mut host_dir = None;
    let mut allow_sites = None;
    let mut deny_sites = vec![];
    let mut upload_dirs = vec![];
    let mut allow_all_sites = false;
    let mut allow_private_network = false;
    let mut plugins = None;
    let mut grants: Vec<(String, Vec<String>)> = vec![];
    let mut self_heal = false;
    let mut no_self_heal = false;
    let mut focus_settle_ms = 0u64;
    let mut restore_focus = false;
    let mut no_restore_focus = false;
    let mut no_indicator = false;
    let mut clipboard = deskhand_core::ClipboardMode::Off;
    let mut risky = deskhand_core::RiskyMode::Allow;
    let mut risky_given = false;
    let mut foreground: Option<deskhand_core::ForegroundRule> = None;
    let mut budgets = deskhand_core::Budgets::default();
    let mut full = false;
    // ---- taint guard and shadow policy (wave 2) ----
    let mut taint = deskhand_core::TaintConfig::default();
    let mut shadow = deskhand_core::ShadowConfig::default();
    let mut shadow_report = false;
    // ---- end taint guard and shadow policy ----
    // ---- r4.5 secrets ----
    let mut secrets_file = None;
    let mut secret_binds: Vec<(String, Vec<String>)> = vec![];
    // ---- end r4.5 secrets ----
    // ---- r4.2 approvals ----
    let mut ask = deskhand_core::AskRules::default();
    let mut approval_ttl_ms: Option<u64> = None;
    let mut approver_prompt = false;
    let mut approver_auth = false;
    let mut approver_notify = false;
    let mut elicit_approvals = false;
    let mut export_format: Option<String> = None;
    let mut from_seq: Option<u64> = None;
    let mut to_seq: Option<u64> = None;
    let mut since: Option<String> = None;
    let mut until: Option<String> = None;
    let mut proof: Option<String> = None;
    let mut allow_broken = false;
    let mut force = false;
    let mut policy_file: Option<String> = None;
    let mut watch_flag = false;
    let mut yes = false;
    let mut no_policy_reload = false;
    // ---- end r4.2 approvals ----
    let mut params: Vec<(String, String)> = vec![];
    let mut trust_project_recipes = false;
    let mut allow_quit = false;
    let mut return_state = false;
    let mut allow_risky = false;
    let mut recipe_dirs: Vec<String> = vec![];
    let mut out = None;
    let mut recipe_name: Option<String> = None;
    let mut recipe_app: Option<String> = None;
    let mut keep_ids = false;
    let mut include_text = false;
    // ---- r7.2 replay ----
    let mut dry_run = false;
    let mut stop_on_diverge = true;
    let mut speed = None;
    let mut html = None;
    let mut live = false;
    let mut allow_coordinates = false;
    // ---- end r7.2 replay ----
    // ---- r7.8 observability ----
    let mut once = false;
    let mut interval_secs: Option<u64> = None;
    let mut otel_endpoint: Option<String> = None;
    let mut otel_insecure_remote = false;
    let mut otel_interval_secs: Option<u64> = None;
    // ---- end r7.8 observability ----
    let mut pos: Vec<String> = vec![];

    let mut it = args.iter();
    while let Some(a) = it.next() {
        match a.as_str() {
            "--json" => json = true,
            "--metrics" => metrics = true,
            "--fix" => fix = true,
            "-h" | "--help" => pos.insert(0, "help".into()),
            "--allow" => allow = Some(list(it.next().ok_or("--allow needs a value")?)),
            "--deny" => deny = list(it.next().ok_or("--deny needs a value")?),
            "--kinds" => kinds = Some(list(it.next().ok_or("--kinds needs a value")?)),
            "--count" => count = Some(it.next().ok_or("--count needs a value")?.parse().map_err(|_| "--count needs a number")?),
            "--for" => for_secs = Some(it.next().ok_or("--for needs a value")?.parse().map_err(|_| "--for needs a number of seconds")?),
            "--duration" => duration_secs = Some(positive::<u64>(it.next(), "--duration")?),
            "--browser-bridge" => browser_bridge = true,
            "--bridge" => bridge = Some(it.next().ok_or("--bridge needs a value")?.clone()),
            "--bridge-host" => bridge_hosts.push(it.next().ok_or("--bridge-host needs a value")?.clone()),
            "--browser" => browser = Some(it.next().ok_or("--browser needs a value")?.clone()),
            "--extension-id" => extension_ids.push(it.next().ok_or("--extension-id needs a value")?.clone()),
            "--self-heal" => self_heal = true,
            "--no-self-heal" => no_self_heal = true,
            "--clipboard" => clipboard = deskhand_core::ClipboardMode::parse(it.next().ok_or("--clipboard needs a value")?).ok_or("--clipboard takes read, write, both or off")?,
            "--risky" => {
                risky_given = true;
                risky = deskhand_core::RiskyMode::parse(it.next().ok_or("--risky needs allow, ask or deny")?).ok_or("--risky takes allow, ask or deny")?;
            }
            "--foreground" => {
                if foreground.is_some() { return Err("--foreground is given twice".into()); }
                foreground = Some(deskhand_core::ForegroundRule::parse(it.next().ok_or("--foreground needs block, ask or allow")?).ok_or("--foreground takes block, ask or allow")?);
            }
            // ---- r4.2 approvals ----
            "--ask" => ask.apps.extend(list(it.next().ok_or("--ask needs a value")?)),
            "--ask-sites" => ask.sites.extend(list(it.next().ok_or("--ask-sites needs a value")?)),
            "--ask-actions" => ask.actions.extend(list(it.next().ok_or("--ask-actions needs a value")?)),
            "--approver" => match it.next().ok_or("--approver needs a value")?.as_str() {
                "prompt" => { approver_prompt = true; approver_auth = false; approver_notify = false; }
                "auth" => { approver_prompt = true; approver_auth = true; approver_notify = false; }
                "notify" => { approver_prompt = false; approver_auth = false; approver_notify = true; }
                "socket" => { approver_prompt = false; approver_auth = false; approver_notify = false; }
                other => return Err(format!("--approver takes socket, notify, prompt or auth, not {other:?}")),
            },
            "--format" => export_format = Some(it.next().ok_or("--format needs jsonl or csv")?.clone()),
            "--from-seq" => from_seq = Some(positive::<u64>(it.next(), "--from-seq")?),
            "--to-seq" => to_seq = Some(positive::<u64>(it.next(), "--to-seq")?),
            "--since" => since = Some(it.next().ok_or("--since needs a timestamp")?.clone()),
            "--until" => until = Some(it.next().ok_or("--until needs a timestamp")?.clone()),
            "--proof" => proof = Some(it.next().ok_or("--proof needs a path")?.clone()),
            "--allow-broken" => allow_broken = true,
            "--force" => force = true,
            "--elicit-approvals" => elicit_approvals = true,
            "--approval-ttl" => approval_ttl_ms = Some(positive::<u64>(it.next(), "--approval-ttl")?.saturating_mul(1000)),
            "--policy-file" => {
                if policy_file.is_some() { return Err("--policy-file is given twice".into()); }
                policy_file = Some(it.next().ok_or("--policy-file needs a path")?.clone());
            }
            "--watch" => watch_flag = true,
            "--yes" => yes = true,
            "--no-policy-reload" => no_policy_reload = true,
            // ---- end r4.2 approvals ----
            "--max-actions-per-minute" => budgets.actions_per_minute = Some(positive(it.next(), "--max-actions-per-minute")?),
            "--max-read-bytes-per-minute" => budgets.read_bytes_per_minute = Some(positive(it.next(), "--max-read-bytes-per-minute")?),
            "--max-focus-steals" => budgets.max_focus_steals = Some(positive(it.next(), "--max-focus-steals")?),
            // ---- taint guard and shadow policy (wave 2) ----
            "--taint-guard" => taint.mode = deskhand_core::TaintMode::parse(it.next().ok_or("--taint-guard needs off, warn or enforce")?).ok_or("--taint-guard takes off, warn or enforce")?,
            "--taint-trust" => taint.trusted = list(it.next().ok_or("--taint-trust needs a value")?),
            "--taint-untrusted" => taint.untrusted = list(it.next().ok_or("--taint-untrusted needs a value")?),
            "--shadow-risky" => shadow.risky = match it.next().ok_or("--shadow-risky needs deny or allow")?.as_str() {
                "deny" => true,
                "allow" => false,
                _ => return Err("--shadow-risky takes deny or allow".into()),
            },
            "--shadow-taint" => shadow.taint = match it.next().ok_or("--shadow-taint needs enforce or off")?.as_str() {
                "enforce" => true,
                "off" => false,
                "warn" => return Err("--shadow-taint warn would preview nothing (a warning blocks nothing): use enforce, or --taint-guard warn to see warnings".into()),
                _ => return Err("--shadow-taint takes enforce or off".into()),
            },
            "--shadow-allow" => shadow.allow = Some(list(it.next().ok_or("--shadow-allow needs a value")?)),
            "--shadow-deny" => shadow.deny = list(it.next().ok_or("--shadow-deny needs a value")?),
            "--shadow" => shadow_report = true,
            // ---- end taint guard and shadow policy ----
            // ---- r4.5 secrets ----
            "--secrets-file" => {
                if secrets_file.is_some() { return Err("--secrets-file is given twice".into()); }
                secrets_file = Some(it.next().ok_or("--secrets-file needs a path")?.clone());
            }
            "--secret-bind" => {
                let v = it.next().ok_or("--secret-bind needs name=App1,App2")?;
                let (n, apps) = v.split_once('=').ok_or("--secret-bind needs name=App1,App2")?;
                if !deskhand_core::valid_secret_name(n) {
                    return Err(format!("--secret-bind name {n:?} must be 1 to 64 characters of letters, digits, '.', '_' or '-'"));
                }
                let apps: Vec<String> = list(apps).into_iter().filter(|a| !a.is_empty()).collect();
                if apps.is_empty() { return Err("--secret-bind needs at least one app".into()); }
                if secret_binds.iter().any(|(e, _)| e == n) { return Err(format!("--secret-bind {n} is given twice")); }
                secret_binds.push((n.to_string(), apps));
            }
            // ---- end r4.5 secrets ----
            "--restore-focus" => restore_focus = true,
            "--no-restore-focus" => no_restore_focus = true,
            "--no-indicator" => no_indicator = true,
            "--focus-settle-ms" => focus_settle_ms = it.next().ok_or("--focus-settle-ms needs a value")?.parse().map_err(|_| "--focus-settle-ms needs a number of milliseconds")?,
            "--full" => full = true,
            "--plugins" => plugins = Some(it.next().ok_or("--plugins needs a value")?.clone()),
            "--grant" => {
                let v = it.next().ok_or("--grant needs name=perm,perm")?;
                let (n, p) = v.split_once('=').ok_or("--grant needs name=perm,perm")?;
                grants.push((n.to_string(), list(p)));
            }
            "--allow-sites" => allow_sites = Some(list(it.next().ok_or("--allow-sites needs a value")?)),
            "--deny-sites" => deny_sites = list(it.next().ok_or("--deny-sites needs a value")?),
            "--upload-dirs" => upload_dirs = list(it.next().ok_or("--upload-dirs needs a value")?),
            "--allow-all-sites" => allow_all_sites = true,
            "--allow-private-network" => allow_private_network = true,
            "--host-dir" => host_dir = Some(it.next().ok_or("--host-dir needs a value")?.clone()),
            "--dir" => dir = Some(it.next().ok_or("--dir needs a value")?.clone()),
            "--traces" => traces = Some(it.next().ok_or("--traces needs a value")?.clone()),
            "--llm" => evalopts.llm = true,
            "--model" => evalopts.model = Some(it.next().ok_or("--model needs a model id")?.clone()),
            "--base-url" => evalopts.base_url = Some(it.next().ok_or("--base-url needs a URL")?.clone()),
            "--max-turns" => evalopts.max_turns = Some(it.next().ok_or("--max-turns needs a number")?.parse().map_err(|_| "--max-turns needs a number")?),
            "--tasks" => evalopts.tasks = list(it.next().ok_or("--tasks needs a comma-separated list of task ids")?),
            "--out-dir" => evalopts.out_dir = Some(it.next().ok_or("--out-dir needs a directory")?.clone()),
            "--real-apps" => evalopts.real_apps = true,
            "--allow-foreground" => evalopts.allow_foreground = true,
            "--history" => evalopts.history = Some(it.next().ok_or("--history needs a file")?.clone()),
            "--commit" => evalopts.commit = Some(it.next().ok_or("--commit needs a value")?.clone()),
            "--run-id" => evalopts.run_id = Some(it.next().ok_or("--run-id needs a value")?.clone()),
            "--audit" => audit = Some(it.next().ok_or("--audit needs a value")?.clone()),
            "--audit-max-bytes" => audit_max_bytes = Some(it.next().ok_or("--audit-max-bytes needs a value")?.parse().map_err(|_| "--audit-max-bytes needs a number of bytes (0 turns rotation off)")?),
            "--record" => record = Some(it.next().ok_or("--record needs a directory")?.clone()),
            "--audit-keep" => audit_keep = Some(it.next().ok_or("--audit-keep needs a value")?.parse().map_err(|_| "--audit-keep needs a number of files")?),
            "--follow" => follow = true,
            "--verify" => verify = true,
            "--daemon" => daemon = true,
            "--fake" => fake = true,
            "--socket" => socket = Some(it.next().ok_or("--socket needs a value")?.clone()),
            "--role" => role = Some(it.next().ok_or("--role needs a value")?.clone()),
            "--name" => recipe_name = Some(it.next().ok_or("--name needs a value")?.clone()),
            "--app" => recipe_app = Some(it.next().ok_or("--app needs a value")?.clone()),
            "--keep-ids" => keep_ids = true,
            "--trigger-dir" => trigger_dir = Some(it.next().ok_or("--trigger-dir needs a directory")?.clone()),
            "--schedule-dir" => schedule_dir = Some(it.next().ok_or("--schedule-dir needs a directory")?.clone()),
            "--out" => out = Some(it.next().ok_or("--out needs a value")?.clone()),
            "--include-text" => include_text = true,
            "--param" => {
                let v = it.next().ok_or("--param needs name=value")?;
                let (k, val) = v.split_once('=').ok_or("--param needs name=value")?;
                if params.iter().any(|(e, _)| e == k) { return Err(format!("--param {k} is given twice")); }
                params.push((k.to_string(), val.to_string()));
            }
            "--trust-project-recipes" => trust_project_recipes = true,
            "--allow-quit" => allow_quit = true,
            "--return-state" => return_state = true,
            "--allow-risky" => allow_risky = true,
            "--recipe-dir" => recipe_dirs.push(it.next().ok_or("--recipe-dir needs a directory")?.clone()),
            // ---- r7.2 replay ----
            "--dry-run" => dry_run = true,
            "--stop-on-diverge" => stop_on_diverge = true,
            "--no-stop-on-diverge" => stop_on_diverge = false,
            "--speed" => {
                let n: f64 = it.next().ok_or("--speed needs a value")?.parse().map_err(|_| "--speed needs a number")?;
                if !(n.is_finite() && n > 0.0 && n <= deskhand_trace::MAX_SPEED) {
                    return Err(format!("--speed must be above 0 and at most {}", deskhand_trace::MAX_SPEED));
                }
                speed = Some(Speed(n));
            }
            "--live" => live = true,
            "--allow-coordinates" => allow_coordinates = true,
            "--html" => html = Some(it.next().ok_or("--html needs a value")?.clone()),
            // ---- end r7.2 replay ----
            // ---- r7.8 observability ----
            "--once" => once = true,
            "--interval" => interval_secs = Some(positive(it.next(), "--interval")?),
            "--otel-endpoint" => {
                if otel_endpoint.is_some() { return Err("--otel-endpoint is given twice".into()); }
                otel_endpoint = Some(it.next().ok_or("--otel-endpoint needs a URL")?.clone());
            }
            "--otel-insecure-remote" => otel_insecure_remote = true,
            "--otel-interval" => otel_interval_secs = Some(positive(it.next(), "--otel-interval")?),
            // ---- end r7.8 observability ----
            s if s.starts_with("--") => return Err(format!("unknown option {s}")),
            _ => pos.push(a.clone()),
        }
    }

    let need = |n: usize, what: &str| -> Result<(), String> {
        if pos.len() == n { Ok(()) } else { Err(format!("usage: {what}")) }
    };

    let command = match pos.first().map(String::as_str) {
        None | Some("help") => Command::Help,
        Some("daemon") => { need(1, "deskhand daemon [--socket <path>] [--audit <path>]")?; Command::Daemon }
        Some("plugin") => match pos.get(1).map(String::as_str) {
            Some("list") if pos.len() == 2 => Command::Plugin { call: None },
            Some("call") if (4..=5).contains(&pos.len()) => Command::Plugin {
                call: Some((pos[2].clone(), pos[3].clone(), pos.get(4).cloned().unwrap_or_else(|| "{}".into()))),
            },
            _ => return Err("usage: deskhand plugin list | deskhand plugin call <plugin> <tool> [json-args]".into()),
        },
        Some("browser") => match pos.get(1).map(String::as_str) {
            Some("install") if pos.len() == 2 => Command::Browser { install: true },
            Some("uninstall") if pos.len() == 2 => Command::Browser { install: false },
            _ => return Err("usage: deskhand browser install|uninstall --browser chrome|chromium|firefox|zen".into()),
        },
        Some("mcp") => { need(1, "deskhand mcp [--daemon | --socket <path>]")?; Command::Mcp }
        Some("eval") => { need(1, "deskhand eval [--json] [--traces <dir>] [--out-dir <dir>] [--llm [--model id] [--base-url url] [--max-turns N] [--tasks a,b]] [--real-apps --daemon [--allow-foreground]]")?; Command::Eval }
        Some("leaderboard") => match pos.get(1).map(String::as_str) {
            Some("add") if pos.len() == 3 => Command::Leaderboard(LeaderboardCmd::Add(pos[2].clone())),
            Some("render") if pos.len() == 2 => Command::Leaderboard(LeaderboardCmd::Render),
            _ => return Err("usage: deskhand leaderboard add <results.json> [--history <file>] | deskhand leaderboard render [--history <file>] [--out <file.md>] [--html <file.html>]".into()),
        },
        Some("replay") => { need(2, "deskhand replay <trace.jsonl> [--dry-run] [--verify] [--no-stop-on-diverge] [--speed N] [--json] [--html out.html]")?; Command::Replay { file: pos[1].clone() } }
        Some("view") => { need(2, "deskhand view <trace.jsonl|audit.jsonl> [--out file.html]")?; Command::View { file: pos[1].clone() } }
        Some("audit") => match pos.get(1).map(String::as_str) {
            None => Command::Audit,
            Some("export") if pos.len() == 2 => Command::AuditExport,
            _ => return Err("usage: deskhand audit [--audit <path>] [--follow | --verify | --shadow] | deskhand audit export [--audit <path>] [--format jsonl|csv] [--from-seq N] [--to-seq N] [--since TS] [--until TS] [--out <file>] [--proof <file>] [--allow-broken] [--force]".into()),
        },
        Some("top") => { need(1, "deskhand top [--once] [--interval SECONDS] [--daemon | --socket <path>]")?; Command::Top }
        // the shadow-rule summary: `audit --shadow` by another name (wave 2)
        Some("shadow-report") => { need(1, "deskhand shadow-report [--audit <path>]")?; shadow_report = true; Command::Audit }
        Some("recipe") => match pos.get(1).map(String::as_str) {
            Some("list") if pos.len() == 2 => Command::Recipe(RecipeCmd::List),
            Some("show") if pos.len() == 3 => Command::Recipe(RecipeCmd::Show(pos[2].clone())),
            Some("validate") if pos.len() == 3 => Command::Recipe(RecipeCmd::Validate(pos[2].clone())),
            Some("run") if pos.len() == 3 => Command::Recipe(RecipeCmd::Run(pos[2].clone())),
            Some("from-trace") if pos.len() == 3 => Command::Recipe(RecipeCmd::FromTrace(pos[2].clone())),
            _ => return Err("usage: deskhand recipe list | show <name> | validate <file> | run <name> [--param k=v]... [--dry-run] | from-trace <trace> --name <name> [--app A] [--param name=text]... [--keep-ids] [--out file]".into()),
        },
        Some("schedule") => match pos.get(1).map(String::as_str) {
            Some("list") if pos.len() == 2 => Command::Schedule(ScheduleCmd::List),
            Some("validate") if pos.len() == 3 => Command::Schedule(ScheduleCmd::Validate(pos[2].clone())),
            Some("run") if pos.len() == 3 => Command::Schedule(ScheduleCmd::Run(pos[2].clone())),
            Some("resume") if pos.len() == 3 => Command::Schedule(ScheduleCmd::Resume(pos[2].clone())),
            _ => return Err("usage: deskhand schedule list | validate <file> | run <name> [--dry-run] | resume <name> [--schedule-dir <dir>] [--recipe-dir <dir>]...".into()),
        },
        Some("trigger") => match pos.get(1).map(String::as_str) {
            Some("list") if pos.len() == 2 => Command::Trigger(TriggerCmd::List),
            Some("validate") if pos.len() == 3 => Command::Trigger(TriggerCmd::Validate(pos[2].clone())),
            Some("run") if pos.len() == 3 => Command::Trigger(TriggerCmd::Run(pos[2].clone())),
            Some("resume") if pos.len() == 3 => Command::Trigger(TriggerCmd::Resume(pos[2].clone())),
            _ => return Err("usage: deskhand trigger list | validate <file> | run <name> [--dry-run] | resume <name> [--trigger-dir <dir>] [--recipe-dir <dir>]...".into()),
        },
        Some("scheduler") => { need(1, "deskhand scheduler (--daemon | --socket <path>) [--for SECONDS] [--schedule-dir <dir>] [--trigger-dir <dir>] [--recipe-dir <dir>]...")?; Command::Scheduler }
        Some("record") => { need(1, "deskhand record --app <name> --out <file> [--duration SECS]")?; Command::Record }
        Some("doctor") => { need(1, "deskhand doctor [--fix]")?; Command::Doctor { fix } }
        Some("resume") => { need(1, "deskhand resume (--daemon | --socket <path>)")?; Command::Resume }
        Some("approvals") => {
            let usage = "deskhand approvals (list | approve <id> | deny <id> | --watch) (--daemon | --socket <path>)";
            let op = match (pos.get(1).map(String::as_str), watch_flag) {
                (Some("list"), false) if pos.len() == 2 => ApprovalsOp::List,
                (Some("list"), true) if pos.len() == 2 => ApprovalsOp::Watch,
                (None, true) => ApprovalsOp::Watch,
                (Some("approve"), false) if pos.len() == 3 => ApprovalsOp::Approve(pos[2].clone()),
                (Some("deny"), false) if pos.len() == 3 => ApprovalsOp::Deny(pos[2].clone()),
                _ => return Err(format!("usage: {usage}")),
            };
            Command::Approvals { op }
        }
        Some("leases") => {
            let usage = "deskhand leases (list | take-back <app> [<window>] [--for SECONDS] | give-back <app> [<window>]) (--daemon | --socket <path>)";
            let op = match pos.get(1).map(String::as_str) {
                Some("list") if pos.len() == 2 => LeasesOp::List,
                Some("take-back") if (3..=4).contains(&pos.len()) => LeasesOp::TakeBack { app: pos[2].clone(), window: pos.get(3).cloned() },
                Some("give-back") if (3..=4).contains(&pos.len()) => LeasesOp::GiveBack { app: pos[2].clone(), window: pos.get(3).cloned() },
                _ => return Err(format!("usage: {usage}")),
            };
            Command::Leases { op }
        }
        Some("policy") => {
            let usage = "deskhand policy (explain <app|-> <capability|all> | check) [--policy-file p] [--allow ..] [--deny ..] [--ask ..] [--json]";
            let op = match pos.get(1).map(String::as_str) {
                Some("explain") if pos.len() == 4 => {
                    let app = (pos[2] != "-").then(|| pos[2].clone());
                    let cap = match pos[3].as_str() {
                        "all" => None,
                        c => Some(deskhand_core::Cap::parse(c).ok_or_else(|| format!("{c:?} is not a capability (use {} or all)", deskhand_core::CAPS.iter().map(|c| c.as_str()).collect::<Vec<_>>().join(", ")))?),
                    };
                    PolicyOp::Explain { app, cap }
                }
                Some("check") if pos.len() == 2 => PolicyOp::Check,
                _ => return Err(format!("usage: {usage}")),
            };
            Command::Policy { op }
        }
        Some("watch") => { need(2, "deskhand watch <app> [--kinds ..] [--count N] [--for SECONDS]")?; Command::Watch { app: pos[1].clone() } }
        Some("tree") => { need(2, "deskhand tree <app> [--json] [--full]")?; Command::Tree { app: pos[1].clone() } }
        Some("press") => {
            need(3, "deskhand press <app> <element-id>")?;
            Command::Press { app: pos[1].clone(), id: pos[2].clone() }
        }
        Some("append") => match role {
            Some(r) => {
                need(3, "deskhand append <app> --role <AXRole> <text>")?;
                Command::Append { app: pos[1].clone(), target: Target::Role(r), text: pos[2].clone() }
            }
            None => {
                need(4, "deskhand append <app> <element-id> <text>")?;
                Command::Append { app: pos[1].clone(), target: Target::Id(pos[2].clone()), text: pos[3].clone() }
            }
        },
        Some(other) => return Err(format!("unknown command {other}")),
    };
    if fix && !matches!(command, Command::Doctor { .. }) {
        return Err("--fix only applies to `doctor`".into());
    }
    let replays = matches!(command, Command::Replay { .. });
    if follow && command != Command::Audit {
        return Err("--follow only applies to `audit`".into());
    }
    if verify && command != Command::Audit && !replays {
        return Err("--verify only applies to `audit` and `replay`".into());
    }
    if follow && verify {
        return Err("use --follow or --verify, not both".into());
    }
    // ---- r7.2 replay ----
    let recipe_run = matches!(command, Command::Recipe(RecipeCmd::Run(_)));
    let schedule_run = matches!(command, Command::Schedule(ScheduleCmd::Run(_)) | Command::Trigger(TriggerCmd::Run(_)));
    if dry_run && !replays && !recipe_run && !schedule_run {
        return Err("--dry-run only applies to `replay`, `recipe run`, `schedule run` and `trigger run`".into());
    }
    if schedule_dir.is_some() && !matches!(command, Command::Schedule(_) | Command::Scheduler) {
        return Err("--schedule-dir only applies to `schedule` and `scheduler`".into());
    }
    if trigger_dir.is_some() && !matches!(command, Command::Trigger(_) | Command::Scheduler) {
        return Err("--trigger-dir only applies to `trigger` and `scheduler`".into());
    }
    // an unattended run goes through a daemon, so its policy, gates and audit log apply: there is no in-process way to schedule
    if matches!(command, Command::Scheduler | Command::Schedule(ScheduleCmd::Run(_)) | Command::Trigger(TriggerCmd::Run(_))) && !(daemon || socket.is_some()) {
        return Err("`scheduler`, `schedule run` and `trigger run` run recipes through a daemon, so its policy, gates and audit log apply: pass --daemon or --socket <path>".into());
    }
    if for_secs.is_some() && command == Command::Scheduler && for_secs == Some(0) {
        return Err("--for needs at least 1 second".into());
    }
    let renders = matches!(command, Command::Leaderboard(LeaderboardCmd::Render));
    if html.is_some() && renders && !(speed.is_some() || !stop_on_diverge || live || allow_coordinates) {
        // `leaderboard render --html`: the page, not a replay
    } else if (speed.is_some() || html.is_some() || !stop_on_diverge || live || allow_coordinates) && !replays {
        return Err("--speed, --html, --live, --allow-coordinates and --no-stop-on-diverge only apply to `replay` (and --html to `leaderboard render`)".into());
    }
    // ---- end r7.2 replay ----
    if (audit_max_bytes.is_some() || audit_keep.is_some()) && command != Command::Daemon {
        return Err("--audit-max-bytes/--audit-keep only apply to `daemon`".into());
    }
    if record.is_some() && command != Command::Daemon {
        return Err("--record only applies to `daemon` (it writes one trace file per session; replay it with `deskhand replay`)".into());
    }
    // ---- taint guard and shadow policy (wave 2) ----
    let serves = command.acts() || replays;
    if (taint.mode != deskhand_core::TaintMode::Off || !shadow.is_off()) && !serves {
        return Err("--taint-guard and the --shadow-* rules only apply to `mcp`, `daemon`, `replay` and `recipe run`".into());
    }
    if (!taint.trusted.is_empty() || !taint.untrusted.is_empty()) && !(serves && (taint.mode != deskhand_core::TaintMode::Off || shadow.taint)) {
        return Err("--taint-trust and --taint-untrusted need --taint-guard warn|enforce (or --shadow-taint enforce) on `mcp`, `daemon` or `replay`: alone they change nothing".into());
    }
    if shadow_report && command != Command::Audit {
        return Err("--shadow only applies to `audit`".into());
    }
    if shadow_report && (follow || verify) {
        return Err("--shadow prints a summary: do not combine it with --follow or --verify".into());
    }
    // ---- end taint guard and shadow policy ----
    if full && !matches!(command, Command::Tree { .. }) {
        return Err("--full only applies to `tree`".into());
    }
    let from_trace = matches!(command, Command::Recipe(RecipeCmd::FromTrace(_)));
    let is_record = command == Command::Record;
    if duration_secs.is_some() && !is_record {
        return Err("--duration only applies to `record`".into());
    }
    let is_audit_export = command == Command::AuditExport;
    if (out.is_some() || include_text) && !matches!(command, Command::View { .. }) && !(out.is_some() && !include_text && (from_trace || is_record || renders || is_audit_export)) {
        return Err("--out and --include-text only apply to `view` (and --out to `leaderboard render`, `audit export`, `record` and `recipe from-trace`)".into());
    }
    if (export_format.is_some() || from_seq.is_some() || to_seq.is_some() || since.is_some() || until.is_some() || proof.is_some() || allow_broken || force) && !is_audit_export {
        return Err("--format, --from-seq, --to-seq, --since, --until, --proof, --allow-broken and --force only apply to `audit export`".into());
    }
    if clipboard != deskhand_core::ClipboardMode::Off && !command.acts() && !matches!(command, Command::Policy { .. }) {
        return Err("--clipboard only applies to `mcp`, `daemon` and `recipe run`".into());
    }
    // ---- r4.5 secrets ----
    if (secrets_file.is_some() || !secret_binds.is_empty()) && !(command.acts() || replays) {
        return Err("--secrets-file and --secret-bind only apply to `mcp`, `daemon`, `replay` and `recipe run`".into());
    }
    // ---- end r4.5 secrets ----
    // ---- r7.2 replay: an unattended replay fails closed. In-process it refuses a press on Send, Delete, Buy ...
    // unless `--risky allow` says otherwise (a daemon has its own setting, which this must not override).
    if replays && !risky_given && !(daemon || socket.is_some()) {
        risky = deskhand_core::RiskyMode::Deny;
    }
    // `--risky` means nothing to a replay through a daemon (the daemon's own setting applies): saying `allow` there
    // would look like a choice and change nothing
    if replays && risky_given && (daemon || socket.is_some()) {
        return Err("a replay through a daemon runs under the daemon's own --risky setting (default allow: no gate): start the daemon with `deskhand daemon --risky deny`; --risky has no effect here".into());
    }
    // ---- end r7.2 replay ----
    let limited = !budgets.is_unlimited();
    if (risky != deskhand_core::RiskyMode::Allow || limited) && !(command.acts() || replays) {
        return Err("--risky and the --max-* limits only apply to `mcp`, `daemon`, `replay` and `recipe run`".into());
    }
    if !params.is_empty() && !matches!(command, Command::Recipe(RecipeCmd::Run(_) | RecipeCmd::FromTrace(_))) {
        return Err("--param only applies to `recipe run` and `recipe from-trace`".into());
    }
    if keep_ids && !from_trace {
        return Err("--keep-ids only applies to `recipe from-trace`".into());
    }
    if recipe_name.is_some() && !from_trace && !is_record {
        return Err("--name only applies to `recipe from-trace` and `record`".into());
    }
    if recipe_app.is_some() && !from_trace && !is_record {
        return Err("--app only applies to `recipe from-trace` and `record`".into());
    }
    if from_trace && recipe_name.is_none() {
        return Err("recipe from-trace needs --name <recipe name>".into());
    }
    if is_record {
        if duration_secs.is_some() && for_secs.is_some() {
            return Err("use --duration or --for, not both".into());
        }
        let app = recipe_app.as_deref().ok_or("record needs --app <name>")?;
        deskhand_recipes::check_app(app).map_err(|e| e.to_string())?;
        if out.as_deref().is_none_or(|o| o.trim().is_empty()) {
            return Err("record needs --out <file>".into());
        }
    }
    if trust_project_recipes && !matches!(command, Command::Recipe(RecipeCmd::Run(_))) {
        return Err("--trust-project-recipes only applies to `recipe run`".into());
    }
    if allow_quit && !matches!(command, Command::Recipe(RecipeCmd::Run(_))) {
        return Err("--allow-quit only applies to `recipe run`".into());
    }
    if return_state && !matches!(command, Command::Recipe(RecipeCmd::Run(_))) {
        return Err("--return-state only applies to `recipe run`".into());
    }
    if allow_risky && !matches!(command, Command::Recipe(RecipeCmd::Run(_))) {
        return Err("--allow-risky only applies to `recipe run`".into());
    }
    if !recipe_dirs.is_empty() && !matches!(command, Command::Recipe(_) | Command::Schedule(_) | Command::Trigger(_) | Command::Scheduler) {
        return Err("--recipe-dir only applies to `recipe`, `schedule`, `trigger` and `scheduler`".into());
    }
    // ---- r4.2 approvals ----
    if yes && !matches!(command, Command::Approvals { op: ApprovalsOp::Approve(_) }) {
        return Err("--yes only applies to `approvals approve`".into());
    }
    if watch_flag && !matches!(command, Command::Approvals { .. }) {
        return Err("--watch only applies to `approvals`".into());
    }
    if matches!(command, Command::Approvals { .. }) && !(daemon || socket.is_some()) {
        return Err("`approvals` talks to a running daemon (the person's side of `ask`): pass --daemon or --socket <path>".into());
    }
    if matches!(command, Command::Leases { .. }) && !(daemon || socket.is_some()) {
        return Err("`leases` talks to a running daemon (who holds which app or window, and the person taking one back): pass --daemon or --socket <path>".into());
    }
    if for_secs.is_some() && matches!(command, Command::Leases { ref op } if !matches!(op, LeasesOp::TakeBack { .. })) {
        return Err("--for only applies to `leases take-back` (how long the hold lasts)".into());
    }
    if count.is_some() && matches!(command, Command::Leases { .. }) {
        return Err("--count does not apply to `leases`".into());
    }
    if (count.is_some() || for_secs.is_some()) && matches!(command, Command::Approvals { ref op } if *op != ApprovalsOp::Watch) {
        return Err("--count and --for only apply to `approvals --watch`".into());
    }
    if elicit_approvals && command != Command::Mcp {
        return Err("--elicit-approvals only applies to `mcp`".into());
    }
    if elicit_approvals && !(daemon || socket.is_some()) && audit.is_none() {
        return Err("--elicit-approvals in an in-process `deskhand mcp` needs --audit <path>: every decision the MCP client makes is written there first (with `--daemon`, the daemon's log has them)".into());
    }
    if (approver_prompt || approver_notify) && command != Command::Daemon {
        return Err("--approver notify, --approver prompt and --approver auth only apply to `daemon`".into());
    }
    if foreground.is_some() && !matches!(command, Command::Mcp | Command::Daemon | Command::Policy { .. }) {
        return Err("--foreground only applies to `mcp` and `daemon`".into());
    }
    // a client of a daemon acts under the daemon's rule: a flag here would be ignored, and the person would believe it was on
    if foreground.is_some() && (daemon || socket.is_some()) && command != Command::Daemon {
        return Err("--foreground is set by the daemon: pass it to `deskhand daemon`, not to a client of it".into());
    }
    if (!ask.is_empty() || policy_file.is_some()) && !matches!(command, Command::Mcp | Command::Daemon | Command::Policy { .. }) {
        return Err("--ask, --ask-sites, --ask-actions and --policy-file only apply to `mcp`, `daemon` and `policy`".into());
    }
    if approval_ttl_ms.is_some() && !matches!(command, Command::Mcp | Command::Daemon) {
        return Err("--approval-ttl only applies to `mcp` and `daemon`".into());
    }
    if no_policy_reload && !(policy_file.is_some() && matches!(command, Command::Mcp | Command::Daemon)) {
        return Err("--no-policy-reload only applies to `mcp` and `daemon` with --policy-file".into());
    }
    if matches!(command, Command::Policy { op: PolicyOp::Check }) && policy_file.is_none() {
        return Err("`policy check` checks a policy file: give --policy-file <path>".into());
    }
    // the policy file is read now, so a file that cannot be understood stops the command before anything starts
    // (fail closed: never "no rules"). The merge is the core's, the one every reload of the file goes through too (R4.1).
    // an --allow or --deny entry that can match no app (`App#0412`) is refused, as it is in a policy file
    if let Some(a) = &allow { deskhand_core::check_app_entries("--allow", a)?; }
    deskhand_core::check_app_entries("--deny", &deny)?;
    let policy_flags = deskhand_core::PolicyFlags { allow: allow.clone(), deny: deny.clone(), ask: ask.clone(), risky, foreground };
    let (mut capabilities, mut policy_version, mut policy_hash) = (deskhand_core::CapRules::default(), 0, None);
    if let Some(path) = &policy_file {
        // --no-policy-reload reads it exactly as before hot reload; a watched file must also be the user's alone (R4.1), and
        // why it is refused is said on its own, without the usage text
        let (hash, eff) = if no_policy_reload {
            deskhand_core::read_policy_once(std::path::Path::new(path), &policy_flags)?
        } else {
            let (reloader, eff) = deskhand_core::PolicyReloader::start(path, policy_flags.clone()).map_err(|e| format!("{POLICY_FILE_REFUSED}{e}"))?;
            (reloader.hash().to_string(), eff)
        };
        policy_hash = Some(hash);
        (allow, deny, ask, risky, capabilities, policy_version) = (eff.allow, eff.deny, eff.ask, eff.risky, eff.caps, eff.version);
        foreground = Some(eff.foreground);
    }
    ask = ask.validated().map_err(|e| format!("--ask-actions / ask: {e}"))?;
    // ---- end r4.2 approvals ----
    if command == Command::Resume && !(daemon || socket.is_some() || fake) {
        return Err("`resume` lifts a stop held by a running daemon: pass --daemon or --socket <path>".into());
    }
    if (plugins.is_some() || !grants.is_empty()) && !matches!(command, Command::Daemon | Command::Plugin { .. }) {
        return Err("--plugins/--grant only apply to `daemon` and `plugin`".into());
    }
    if (allow_sites.is_some() || allow_all_sites || allow_private_network || !deny_sites.is_empty()) && !browser_bridge {
        return Err("--allow-sites/--allow-all-sites/--deny-sites/--allow-private-network only apply with `daemon --browser-bridge`".into());
    }
    if !upload_dirs.is_empty() && !browser_bridge {
        return Err("--upload-dirs only applies with `daemon --browser-bridge`".into());
    }
    if !bridge_hosts.is_empty() && !browser_bridge {
        return Err("--bridge-host only applies with `daemon --browser-bridge`".into());
    }
    if browser_bridge && command != Command::Daemon {
        return Err("--browser-bridge is a `daemon` option".into());
    }
    if allow_sites.is_some() && allow_all_sites {
        return Err("use --allow-sites or --allow-all-sites, not both".into());
    }
    if (otel_endpoint.is_some() || otel_insecure_remote || otel_interval_secs.is_some()) && command != Command::Daemon {
        return Err("--otel-endpoint, --otel-insecure-remote and --otel-interval only apply to `daemon`".into());
    }
    if (once || interval_secs.is_some()) && command != Command::Top {
        return Err("--once and --interval only apply to `top`".into());
    }
    if fake && command == Command::Top {
        return Err("`top` connects to a running daemon: pass `--fake` to `deskhand daemon`, not to `top`".into());
    }
    let eval_like = matches!(command, Command::Eval);
    if (evalopts.llm || evalopts.model.is_some() || evalopts.base_url.is_some() || evalopts.max_turns.is_some() || !evalopts.tasks.is_empty() || evalopts.out_dir.is_some() || evalopts.real_apps || evalopts.allow_foreground || evalopts.commit.is_some() || evalopts.run_id.is_some()) && !eval_like {
        return Err("--llm, --model, --base-url, --max-turns, --tasks, --out-dir, --real-apps, --allow-foreground, --commit and --run-id only apply to `eval`".into());
    }
    if evalopts.history.is_some() && !matches!(command, Command::Leaderboard(_)) {
        return Err("--history only applies to `leaderboard`".into());
    }
    if (evalopts.model.is_some() || evalopts.base_url.is_some() || evalopts.max_turns.is_some()) && !(evalopts.llm || evalopts.real_apps) {
        return Err("--model, --base-url and --max-turns configure the model agent: add --llm (fake desktop suite) or --real-apps".into());
    }
    if evalopts.allow_foreground && !evalopts.real_apps {
        return Err("--allow-foreground only applies to `eval --real-apps`".into());
    }
    if !(evalopts.tasks.is_empty() || evalopts.llm || evalopts.real_apps) {
        return Err("--tasks picks tasks for the model agent: add --llm or --real-apps".into());
    }
    if evalopts.real_apps && evalopts.llm {
        return Err("--real-apps and --llm are two suites: run them one at a time".into());
    }
    let cli = Cli { command, evalopts, json, metrics, allow, deny, socket, daemon, fake, audit, audit_max_bytes, audit_keep, record, follow, verify, kinds, count, for_secs, duration_secs, schedule_dir, trigger_dir, traces, browser_bridge, browser, extension_ids, dir, bridge, bridge_hosts, host_dir, allow_sites, deny_sites, upload_dirs, allow_all_sites, allow_private_network, plugins, grants, self_heal, no_self_heal, focus_settle_ms, restore_focus, no_restore_focus, no_indicator, clipboard, risky, budgets, foreground: foreground.unwrap_or_default(), full, taint, shadow, shadow_report, secrets_file, secret_binds, ask, approval_ttl_ms, approver_prompt, approver_auth, approver_notify, elicit_approvals, export_format, from_seq, to_seq, since, until, proof, allow_broken, force, policy_file, policy_flags, capabilities, policy_version, policy_hash, no_policy_reload, yes, params, trust_project_recipes, allow_quit, allow_risky, return_state, recipe_dirs, recipe_name, recipe_app, keep_ids, out, include_text, dry_run, stop_on_diverge, speed, html, live, allow_coordinates, once, interval_secs, otel_endpoint, otel_insecure_remote, otel_interval_secs };
    if cli.remote() && (cli.allow.is_some() || !cli.deny.is_empty() || !cli.ask.is_empty() || cli.policy_file.is_some() || cli.approval_ttl_ms.is_some()) && cli.command != Command::Daemon {
        return Err("policy is set by the daemon: pass --allow/--deny/--ask/--policy-file to `deskhand daemon`".into());
    }
    // these are the daemon's own settings: a client that sent them would be ignored, and the person would
    // believe a gate was on that is not
    if cli.remote() && cli.command != Command::Daemon && (cli.risky != deskhand_core::RiskyMode::Allow || !cli.budgets.is_unlimited() || cli.clipboard != deskhand_core::ClipboardMode::Off) {
        return Err("--risky, the --max-* limits and --clipboard are set by the daemon: pass them to `deskhand daemon`, not to a client of it".into());
    }
    // ---- r4.5 secrets: the daemon loads the value. A client flag would be ignored and look like it worked.
    if cli.remote() && cli.command != Command::Daemon && (cli.secrets_file.is_some() || !cli.secret_binds.is_empty()) {
        return Err("--secrets-file and --secret-bind are set by the daemon: pass them to `deskhand daemon`, not to a client of it".into());
    }
    // ---- end r4.5 secrets ----
    if cli.remote() && matches!(cli.command, Command::Mcp | Command::Replay { .. } | Command::Recipe(_)) && (cli.taint.mode != deskhand_core::TaintMode::Off || !cli.shadow.is_off()) {
        return Err("the daemon owns the taint guard and the shadow rules: pass --taint-guard and --shadow-* to `deskhand daemon`, not to an `mcp`, `replay` or `recipe run` that attaches to it".into());
    }
    if cli.remote() && cli.fake && cli.command != Command::Daemon {
        return Err("--fake picks the daemon's backend: pass it to `deskhand daemon`".into());
    }
    Ok(cli)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn p(s: &str) -> Result<Cli, String> {
        parse(&s.split_whitespace().map(String::from).collect::<Vec<_>>())
    }

    #[test]
    fn replay_takes_its_own_flags_and_fails_closed_on_risky_presses() {
        let c = p("replay t.jsonl").unwrap();
        assert_eq!(c.command, Command::Replay { file: "t.jsonl".into() });
        assert_eq!((c.dry_run, c.verify, c.stop_on_diverge, c.speed), (false, false, true, None));
        assert_eq!(c.risky, deskhand_core::RiskyMode::Deny, "an unattended replay refuses Send, Delete, Buy ... unless told otherwise");
        let c = p("replay t.jsonl --dry-run --verify --no-stop-on-diverge --speed 4 --html r.html --risky allow --deny Mail --max-actions-per-minute 9").unwrap();
        assert_eq!((c.dry_run, c.verify, c.stop_on_diverge, c.speed, c.html.as_deref()), (true, true, false, Some(Speed(4.0)), Some("r.html")));
        assert_eq!((c.risky, c.budgets.actions_per_minute, c.deny.clone()), (deskhand_core::RiskyMode::Allow, Some(9), vec!["Mail".to_string()]));
        assert!(p("replay t.jsonl --stop-on-diverge").unwrap().stop_on_diverge);
        assert!(p("replay t.jsonl --live --allow Notes").unwrap().live && !p("replay t.jsonl").unwrap().live);
        assert!(p("tree X --live").is_err());
        assert!(p("replay t.jsonl --taint-guard enforce --secrets-file /tmp/v.json --secret-bind a=App").is_ok());
        for bad in ["--speed 0", "--speed -2", "--speed nan", "--speed fast", "--speed 5000", "--speed"] {
            assert!(p(&format!("replay t.jsonl {bad}")).is_err(), "{bad}");
        }
        // against a daemon, its gates are used: a client may not pretend to set them, and the default does not mask them
        assert!(p("replay t.jsonl --daemon").is_ok());
        assert_eq!(p("replay t.jsonl --daemon").unwrap().risky, deskhand_core::RiskyMode::Allow);
        assert!(p("replay t.jsonl --daemon --risky deny").unwrap_err().contains("daemon"));
        assert!(p("replay t.jsonl --daemon --risky allow").is_err(), "an allow here would be silently ignored");
        assert!(p("replay t.jsonl --allow-coordinates").unwrap().allow_coordinates && !p("replay t.jsonl").unwrap().allow_coordinates);
        assert!(p("tree X --allow-coordinates").is_err());
        assert!(p("replay t.jsonl --daemon --deny Mail").is_err());
        // the replay-only flags are not for other commands; --verify still belongs to audit too
        for line in ["tree X --dry-run", "tree X --speed 2", "doctor --html x", "audit --no-stop-on-diverge"] {
            assert!(p(line).is_err(), "{line}");
        }
        assert!(p("audit --verify").is_ok());
        assert!(p("tree X --verify").is_err());
    }

    #[test]
    fn the_clipboard_is_off_unless_asked_for_and_only_for_servers() {
        assert_eq!(p("mcp").unwrap().clipboard, deskhand_core::ClipboardMode::Off);
        assert_eq!(p("mcp --clipboard read").unwrap().clipboard, deskhand_core::ClipboardMode::Read);
        assert_eq!(p("daemon --clipboard both").unwrap().clipboard, deskhand_core::ClipboardMode::ReadWrite);
        assert!(p("mcp --clipboard sometimes").is_err());
        assert!(p("doctor --clipboard read").is_err());
    }

    #[test]
    fn a_client_of_the_daemon_cannot_ask_for_a_gate_the_daemon_would_not_apply() {
        // the daemon owns these: `mcp --daemon --risky deny` would silently run with no gate at all
        for line in [
            "mcp --daemon --risky deny", "mcp --socket /tmp/s --risky deny", "mcp --daemon --max-actions-per-minute 5",
            "mcp --daemon --max-read-bytes-per-minute 1000", "mcp --daemon --max-focus-steals 2", "mcp --daemon --clipboard read",
            "mcp --daemon --secrets-file /tmp/v.json", "mcp --daemon --secret-bind github=Safari",
        ] {
            let e = p(line).unwrap_err();
            assert!(e.contains("daemon"), "{line}: {e}");
        }
        // asked of the daemon itself, or of an in-process server, they are fine; and a client without them is
        assert!(p("daemon --risky deny --max-actions-per-minute 5 --clipboard both").is_ok());
        assert!(p("mcp --risky deny --clipboard read").is_ok());
        assert!(p("mcp --daemon").is_ok());
        assert!(p("daemon --socket /tmp/s --risky deny").is_ok());
    }

    #[test]
    fn secret_flags_belong_to_the_server_and_the_name_is_checked() {
        let c = p("daemon --secrets-file /tmp/v.json --secret-bind github=Safari,Chrome --secret-bind vpn=Tunnelblick").unwrap();
        assert_eq!(c.secrets_file.as_deref(), Some("/tmp/v.json"));
        assert_eq!(c.secret_binds.len(), 2);
        assert_eq!(c.secret_binds[0].1, ["Safari".to_string(), "Chrome".to_string()]);
        assert!(p("mcp --secrets-file /tmp/v.json").is_ok());
        assert!(p("doctor --secrets-file /tmp/v.json").unwrap_err().contains("mcp"));
        assert!(p("mcp --secret-bind bad name=Safari").is_err());
        assert!(p("mcp --secret-bind =Safari").is_err());
        assert!(p("mcp --secret-bind github=").is_err());
        assert!(p("mcp --secret-bind github=Safari --secret-bind github=Mail").is_err());
        assert!(p("mcp --daemon --secret-bind github=Safari").unwrap_err().contains("daemon"));
    }

    #[test]
    fn the_risky_gate_and_budgets_are_off_unless_asked_for_and_only_for_servers() {
        let c = p("mcp").unwrap();
        assert_eq!((c.risky, c.budgets), (deskhand_core::RiskyMode::Allow, deskhand_core::Budgets::default()));
        let c = p("daemon --risky deny --max-actions-per-minute 30 --max-read-bytes-per-minute 200000 --max-focus-steals 3").unwrap();
        assert_eq!(c.risky, deskhand_core::RiskyMode::Deny);
        assert_eq!(c.budgets, deskhand_core::Budgets { actions_per_minute: Some(30), read_bytes_per_minute: Some(200_000), max_focus_steals: Some(3) });
        assert_eq!(p("mcp --risky allow").unwrap().risky, deskhand_core::RiskyMode::Allow);
        assert!(p("mcp --max-actions-per-minute 5").unwrap().budgets.actions_per_minute == Some(5));
        // not for client commands: they would be ignored, which hides a mistake
        assert!(p("doctor --risky deny").is_err());
        assert!(p("tree TextEdit --max-focus-steals 1").is_err());
    }

    #[test]
    fn foreground_takes_block_ask_or_allow_on_mcp_and_daemon_and_defaults_to_block() {
        use deskhand_core::ForegroundRule as F;
        assert_eq!(p("mcp").unwrap().foreground, F::Block, "the default is today's behaviour");
        assert_eq!(p("daemon").unwrap().foreground, F::Block);
        for (v, want) in [("block", F::Block), ("ask", F::Ask), ("allow", F::Allow)] {
            assert_eq!(p(&format!("mcp --foreground {v}")).unwrap().foreground, want);
            assert_eq!(p(&format!("daemon --foreground {v}")).unwrap().foreground, want);
        }
        for bad in ["mcp --foreground", "mcp --foreground yes", "mcp --foreground Allow", "mcp --foreground on", "mcp --foreground allow --foreground block"] {
            assert!(p(bad).is_err(), "{bad}");
        }
        assert!(p("tree TextEdit --foreground allow").is_err(), "only mcp and daemon act under it");
        assert!(p("mcp --daemon --foreground allow").unwrap_err().contains("daemon"), "a client cannot set the daemon's rule");
        assert!(p("mcp --socket /tmp/x.sock --foreground ask").is_err());
        assert!(p("mcp --foreground ask").unwrap().policy_has_ask(), "an ask can park an action");
        assert!(!p("mcp --foreground allow").unwrap().policy_has_ask());
    }

    #[test]
    fn the_policy_file_sets_the_foreground_rule_and_the_stricter_of_file_and_flag_wins() {
        use deskhand_core::ForegroundRule as F;
        let allow = policy_file("fg-allow", r#"{"foreground":"allow"}"#);
        assert_eq!(p(&format!("mcp --policy-file {allow}")).unwrap().foreground, F::Allow);
        assert_eq!(p(&format!("daemon --policy-file {allow} --foreground ask")).unwrap().foreground, F::Ask);
        assert_eq!(p(&format!("daemon --policy-file {allow} --foreground block")).unwrap().foreground, F::Block);
        let ask = policy_file("fg-ask", r#"{"foreground":"ask","deny":["Mail"]}"#);
        assert_eq!(p(&format!("daemon --policy-file {ask} --foreground allow")).unwrap().foreground, F::Ask);
        let bad = policy_file("fg-bad", r#"{"foreground":"sometimes"}"#);
        assert!(p(&format!("daemon --policy-file {bad}")).is_err(), "an unknown value stops the command");
    }

    #[test]
    fn risky_takes_allow_ask_or_deny_and_bad_limits_are_errors() {
        assert_eq!(p("mcp --risky ask").unwrap().risky, deskhand_core::RiskyMode::Ask);
        assert_eq!(p("daemon --risky ask").unwrap().risky, deskhand_core::RiskyMode::Ask);
        assert!(p("mcp --daemon --risky ask").unwrap_err().contains("daemon"), "a client cannot turn the daemon's gate on");
        assert!(p("doctor --risky ask").is_err());
        assert!(p("mcp --risky sometimes").is_err());
        assert!(p("mcp --risky").is_err());
        for bad in ["--max-actions-per-minute 0", "--max-actions-per-minute -1", "--max-actions-per-minute lots", "--max-read-bytes-per-minute 0", "--max-focus-steals 0", "--max-focus-steals"] {
            assert!(p(&format!("mcp {bad}")).is_err(), "{bad}");
        }
    }

    // ---- r4.2 approvals ----
    fn policy_file(name: &str, body: &str) -> String {
        let path = std::env::temp_dir().join(format!("dh-policy-{}-{name}.json", std::process::id()));
        std::fs::write(&path, body).unwrap();
        path.to_string_lossy().into_owned()
    }

    #[test]
    fn the_ask_flags_build_the_rules_and_belong_to_the_server() {
        let c = p("daemon --ask Mail,Messages --ask-sites bank.example --ask-actions type_text,press_key --approval-ttl 30").unwrap();
        assert_eq!(c.ask.apps, ["Mail", "Messages"]);
        assert_eq!(c.ask.sites, ["bank.example"]);
        assert_eq!(c.ask.actions, ["type_text", "press_key"]);
        assert_eq!(c.approval_ttl_ms, Some(30_000));
        assert!(p("mcp --ask Mail").is_ok() && p("daemon").unwrap().ask.is_empty());
        assert!(p("daemon --ask Mail --ask Notes").unwrap().ask.apps == ["Mail", "Notes"], "repeatable");
        // a typo in a kind must not quietly ask about nothing
        assert!(p("daemon --ask-actions type_txt").unwrap_err().contains("press_key"), "the error lists the kinds");
        assert!(p("daemon --approval-ttl 0").is_err() && p("daemon --approval-ttl soon").is_err());
        // only servers have a policy; a client of a daemon cannot set it (it would be ignored and look like it worked)
        for line in ["doctor --ask Mail", "tree X --ask-sites a.com", "tree X --ask-actions press", "doctor --approval-ttl 5", "mcp --daemon --ask Mail", "mcp --socket /tmp/s --ask-actions press", "tree X --daemon --ask Mail"] {
            assert!(p(line).is_err(), "{line}");
        }
    }

    #[test]
    fn site_entries_that_could_never_match_stop_the_command_and_unicode_names_become_punycode() {
        for bad in ["https://bank.example", "bank.example:8443", ".bank.example", "bank.example/login", "bank.example."] {
            let e = p(&format!("daemon --ask-sites {bad}")).unwrap_err();
            assert!(e.contains(bad) && e.contains("bare host"), "{bad}: {e}");
            assert!(p(&format!("mcp --ask-sites {bad}")).is_err());
            let f = policy_file("badsite", &format!(r#"{{"ask":{{"sites":["{bad}"]}}}}"#));
            assert!(p(&format!("daemon --policy-file {f}")).is_err(), "{bad} in a policy file");
        }
        let c = p("daemon --ask-sites bücher.example,*.Bank.Example").unwrap();
        assert_eq!(c.ask.sites, ["xn--bcher-kva.example", "bank.example"]);
    }

    #[test]
    fn a_policy_file_is_merged_with_the_flags_and_one_that_is_not_understood_stops_the_command() {
        let good = policy_file("good", r#"{"allow":["Mail","Notes"],"deny":["Terminal"],"ask":{"apps":["Mail"],"actions":["type_text"],"risky":true}}"#);
        let c = p(&format!("daemon --policy-file {good} --deny Messages --ask Notes --allow Mail,TextEdit")).unwrap();
        assert_eq!(c.allow, Some(vec!["Mail".to_string()]), "an app must be on both allow lists");
        assert_eq!(c.deny, ["Messages", "Terminal"]);
        assert_eq!((c.ask.apps.as_slice(), c.ask.actions.as_slice()), (&["Notes".to_string(), "Mail".to_string()][..], &["type_text".to_string()][..]));
        assert_eq!(c.risky, deskhand_core::RiskyMode::Ask, "ask.risky turns --risky ask on");
        assert_eq!(c.policy_file.as_deref(), Some(good.as_str()));
        let c = p(&format!("mcp --policy-file {good} --risky deny")).unwrap();
        assert_eq!(c.risky, deskhand_core::RiskyMode::Deny, "deny beats ask");
        // only the file's allow-list, or only the flag's
        let only_file = p(&format!("mcp --policy-file {good}")).unwrap();
        assert_eq!(only_file.allow, Some(vec!["Mail".into(), "Notes".into()]));
        let plain = policy_file("plain", r#"{"deny":["Mail"]}"#);
        let c = p(&format!("mcp --policy-file {plain}")).unwrap();
        assert_eq!((c.allow, c.deny, c.ask.is_empty(), c.risky), (None, vec!["Mail".to_string()], true, deskhand_core::RiskyMode::Allow));
        // fail closed: never "no rules"
        for (name, body) in [("empty", ""), ("array", "[]"), ("typo", r#"{"deney":["Mail"]}"#), ("kind", r#"{"ask":{"actions":["type_txt"]}}"#), ("shape", r#"{"ask":["Mail"]}"#)] {
            let f = policy_file(name, body);
            let e = p(&format!("daemon --policy-file {f}")).unwrap_err();
            assert!(e.contains(&f), "{name}: names the file: {e}");
            assert!(p(&format!("mcp --policy-file {f}")).is_err());
        }
        assert!(p("daemon --policy-file /definitely/not/here.json").unwrap_err().contains("cannot read"));
        assert!(p(&format!("daemon --policy-file {good} --policy-file {good}")).is_err());
        assert!(p(&format!("doctor --policy-file {good}")).is_err() && p(&format!("tree X --daemon --policy-file {good}")).is_err());
    }

    #[test]
    fn an_allow_or_deny_flag_that_can_match_no_app_is_refused() {
        // mutation check: drop the --allow/--deny check in `parse` and `daemon --deny App#0412` starts denying nothing
        for bad in ["daemon --deny App#0412", "mcp --allow Mail,App#0412", "daemon --deny App#4294967296", "mcp --deny App#0"] {
            let e = p(bad).unwrap_err();
            assert!(e.contains("matches no app") && (e.starts_with("--deny") || e.starts_with("--allow")), "{bad}: {e}");
        }
        assert!(p("daemon --deny App#0412").unwrap_err().contains("App#412"), "says how to write it");
        assert!(p("daemon --deny App#412").is_ok() && p("mcp --allow C#,Mail").is_ok());
    }

    #[cfg(unix)]
    #[test]
    fn a_watched_policy_file_must_be_the_users_alone_and_no_policy_reload_reads_it_as_before() {
        // mutation check: read the file with PolicyReloader::start under --no-policy-reload too, and the 0664 file fails there
        use std::os::unix::fs::PermissionsExt;
        let f = policy_file("shared", r#"{"deny":["Mail"]}"#);
        std::fs::set_permissions(&f, std::fs::Permissions::from_mode(0o664)).unwrap();
        let e = p(&format!("daemon --policy-file {f}")).unwrap_err();
        assert!(e.starts_with(POLICY_FILE_REFUSED) && e.contains("other users"), "a watched file: refused, said on its own: {e}");
        let c = p(&format!("daemon --policy-file {f} --no-policy-reload")).unwrap();
        assert_eq!(c.deny, ["Mail"], "read once: the old behaviour, no permission check");
        assert!(c.policy_hash.as_deref().is_some_and(|h| h.starts_with("sha256:")));
        // a file that does not parse is the old error either way, and is not a watched-file refusal with --no-policy-reload
        let bad = policy_file("shared-bad", r#"{"deney":["Mail"]}"#);
        let e = p(&format!("mcp --policy-file {bad} --no-policy-reload")).unwrap_err();
        assert!(e.starts_with(&bad) && !e.starts_with(POLICY_FILE_REFUSED), "{e}");
        let _ = std::fs::remove_file(&f);
    }

    #[test]
    fn help_says_plainly_that_approving_is_not_a_boundary_against_an_agent_with_a_shell() {
        assert!(USAGE.contains("NOT a boundary") && USAGE.contains("shell"), "{USAGE}");
        assert!(p("approvals approve ap-1-abcdef --yes --daemon").unwrap().yes);
        assert!(p("approvals deny ap-1-abcdef --yes --daemon").is_err());
        assert!(p("doctor --yes").is_err() && p("approvals list --yes --daemon").is_err(), "--yes belongs to `approvals approve`");
    }

    #[test]
    fn the_approvals_command_has_four_shapes_and_needs_a_daemon() {
        let a = |s: &str| p(s).map(|c| c.command);
        assert_eq!(a("approvals list --daemon").unwrap(), Command::Approvals { op: ApprovalsOp::List });
        assert_eq!(a("approvals approve ap-3-ab12cd --socket /tmp/s").unwrap(), Command::Approvals { op: ApprovalsOp::Approve("ap-3-ab12cd".into()) });
        assert_eq!(a("approvals deny ap-3-ab12cd --daemon").unwrap(), Command::Approvals { op: ApprovalsOp::Deny("ap-3-ab12cd".into()) });
        assert_eq!(a("approvals --watch --daemon").unwrap(), Command::Approvals { op: ApprovalsOp::Watch });
        assert_eq!(a("approvals list --watch --daemon").unwrap(), Command::Approvals { op: ApprovalsOp::Watch });
        let c = p("approvals --watch --daemon --count 2 --for 5 --json").unwrap();
        assert_eq!((c.count, c.for_secs, c.json), (Some(2), Some(5), true));
        for bad in ["approvals", "approvals list", "approvals --watch", "approvals approve --daemon", "approvals approve a b --daemon", "approvals nope --daemon", "approvals list extra --daemon", "approvals approve x --watch --daemon", "approvals list --count 2 --daemon", "tree X --watch --daemon"] {
            assert!(p(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn the_leases_command_has_three_shapes_and_needs_a_daemon() {
        let a = |s: &str| p(s).map(|c| c.command);
        assert_eq!(a("leases list --daemon").unwrap(), Command::Leases { op: LeasesOp::List });
        assert_eq!(a("leases take-back TextEdit --daemon").unwrap(), Command::Leases { op: LeasesOp::TakeBack { app: "TextEdit".into(), window: None } });
        assert_eq!(a("leases take-back TextEdit 0.2 --socket /tmp/s").unwrap(), Command::Leases { op: LeasesOp::TakeBack { app: "TextEdit".into(), window: Some("0.2".into()) } });
        assert_eq!(a("leases give-back TextEdit 0.2 --daemon").unwrap(), Command::Leases { op: LeasesOp::GiveBack { app: "TextEdit".into(), window: Some("0.2".into()) } });
        assert_eq!(p("leases take-back TextEdit --for 90 --daemon").unwrap().for_secs, Some(90));
        for bad in ["leases", "leases list", "leases list --daemon extra", "leases take-back --daemon", "leases take-back A B C --daemon", "leases nope --daemon", "leases list --for 5 --daemon", "leases give-back A --for 5 --daemon", "leases list --count 2 --daemon"] {
            assert!(p(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn trigger_commands_parse_and_their_flags_belong_to_them() {
        let a = |v: &[&str]| parse(&v.iter().map(|s| s.to_string()).collect::<Vec<_>>());
        assert!(matches!(a(&["trigger", "list"]).unwrap().command, Command::Trigger(TriggerCmd::List)));
        assert!(matches!(a(&["trigger", "validate", "f.toml", "--trigger-dir", "d"]).unwrap().command, Command::Trigger(TriggerCmd::Validate(_))));
        assert!(matches!(a(&["trigger", "resume", "n"]).unwrap().command, Command::Trigger(TriggerCmd::Resume(_))));
        assert!(a(&["trigger"]).is_err() && a(&["trigger", "run"]).is_err() && a(&["trigger", "frob"]).is_err());
        assert!(a(&["trigger", "run", "n"]).unwrap_err().contains("daemon"));
        assert!(a(&["trigger", "run", "n", "--daemon", "--dry-run"]).unwrap().dry_run);
        assert!(a(&["trigger", "list", "--dry-run"]).is_err());
        let c = a(&["scheduler", "--daemon", "--trigger-dir", "t", "--schedule-dir", "s"]).unwrap();
        assert_eq!((c.trigger_dir.as_deref(), c.schedule_dir.as_deref()), (Some("t"), Some("s")));
        assert!(a(&["schedule", "list", "--trigger-dir", "t"]).is_err() && a(&["trigger", "list", "--schedule-dir", "s"]).is_err());
        assert!(a(&["trigger", "list", "--recipe-dir", "r"]).is_ok());
        assert!(a(&["recipe", "list", "--trigger-dir", "t"]).is_err());
    }

    #[test]
    fn schedule_commands_parse_and_their_flags_belong_to_them() {
        let a = |v: &[&str]| parse(&v.iter().map(|s| s.to_string()).collect::<Vec<_>>());
        assert!(matches!(a(&["schedule", "list"]).unwrap().command, Command::Schedule(ScheduleCmd::List)));
        assert!(matches!(a(&["schedule", "validate", "f.toml"]).unwrap().command, Command::Schedule(ScheduleCmd::Validate(_))));
        assert!(matches!(a(&["schedule", "resume", "n", "--schedule-dir", "d"]).unwrap().command, Command::Schedule(ScheduleCmd::Resume(_))));
        assert!(a(&["schedule"]).is_err() && a(&["schedule", "frobnicate"]).is_err() && a(&["schedule", "run"]).is_err());
        // an unattended run goes through a daemon
        assert!(a(&["schedule", "run", "n"]).unwrap_err().contains("daemon"));
        assert!(a(&["scheduler"]).unwrap_err().contains("daemon"));
        let c = a(&["scheduler", "--daemon", "--for", "5", "--recipe-dir", "r"]).unwrap();
        assert_eq!((c.command, c.for_secs), (Command::Scheduler, Some(5)));
        assert!(a(&["scheduler", "--daemon", "--for", "0"]).is_err());
        assert!(a(&["schedule", "run", "n", "--daemon", "--dry-run"]).unwrap().dry_run);
        assert!(a(&["schedule", "list", "--dry-run"]).is_err(), "--dry-run is for run");
        // no gate flags on a client, and the schedule directory belongs to these commands
        assert!(a(&["scheduler", "--daemon", "--allow", "TextEdit"]).is_err());
        assert!(a(&["recipe", "list", "--schedule-dir", "d"]).is_err());
        assert!(a(&["scheduler", "--daemon", "--trust-project-recipes"]).is_err(), "a schedule never runs a project recipe");
    }

    #[test]
    fn recipe_commands_parse_and_their_flags_belong_to_them() {
        assert_eq!(p("recipe list").unwrap().command, Command::Recipe(RecipeCmd::List));
        assert_eq!(p("recipe show textedit-append-text").unwrap().command, Command::Recipe(RecipeCmd::Show("textedit-append-text".into())));
        assert_eq!(p("recipe validate ./x.toml").unwrap().command, Command::Recipe(RecipeCmd::Validate("./x.toml".into())));
        let c = p("recipe run x --param text=hello=world --param n=1 --dry-run --recipe-dir /r --recipe-dir /s").unwrap();
        assert_eq!(c.command, Command::Recipe(RecipeCmd::Run("x".into())));
        assert_eq!(c.params, [("text".to_string(), "hello=world".to_string()), ("n".to_string(), "1".to_string())]);
        assert!(c.dry_run);
        assert_eq!(c.recipe_dirs, ["/r", "/s"]);
        for bad in ["recipe", "recipe list x", "recipe show", "recipe run", "recipe run a b", "recipe frob x", "recipe run x --param nope", "recipe run x --param a=1 --param a=2", "recipe run x --param"] {
            assert!(p(bad).is_err(), "{bad}");
        }
        assert!(p("recipe list --param a=1").unwrap_err().contains("recipe run"));
        assert!(p("recipe show x --dry-run").unwrap_err().contains("recipe run"));
        assert!(p("tree TextEdit --dry-run").is_err() && p("tree TextEdit --param a=1").is_err() && p("tree TextEdit --recipe-dir /r").is_err());
    }

    #[test]
    fn trusting_project_recipes_is_a_recipe_run_flag_and_off_by_default() {
        assert!(!p("recipe run x").unwrap().trust_project_recipes);
        assert!(p("recipe run x --trust-project-recipes").unwrap().trust_project_recipes);
        for bad in ["recipe list --trust-project-recipes", "recipe show x --trust-project-recipes", "tree TextEdit --trust-project-recipes", "mcp --trust-project-recipes"] {
            assert!(p(bad).unwrap_err().contains("recipe run"), "{bad}");
        }
    }

    #[test]
    fn quitting_an_app_from_a_recipe_is_a_recipe_run_flag_and_off_by_default() {
        assert!(!p("recipe run x").unwrap().allow_quit);
        assert!(p("recipe run x --allow-quit").unwrap().allow_quit);
        assert!(!p("recipe run x").unwrap().return_state);
        assert!(p("recipe run x --return-state").unwrap().return_state);
        assert!(!p("recipe run x").unwrap().allow_risky);
        assert!(p("recipe run x --allow-risky").unwrap().allow_risky);
        for bad in ["recipe list --allow-quit", "recipe show x --allow-quit", "mcp --allow-quit", "replay t.jsonl --allow-quit", "recipe list --return-state", "tree TextEdit --return-state", "recipe show x --allow-risky", "mcp --allow-risky", "recipe validate f.toml --allow-risky"] {
            assert!(p(bad).unwrap_err().contains("recipe run"), "{bad}");
        }
    }

    #[test]
    fn a_recipe_run_takes_the_engines_gates_and_a_client_of_the_daemon_cannot_ask_for_one() {
        let c = p("recipe run x --risky deny --max-actions-per-minute 3 --taint-guard enforce --allow TextEdit --deny Mail --clipboard read").unwrap();
        assert_eq!(c.risky, deskhand_core::RiskyMode::Deny);
        assert_eq!(c.budgets.actions_per_minute, Some(3));
        assert_eq!(c.taint.mode, deskhand_core::TaintMode::Enforce);
        // list, show and validate act on nothing, so a gate flag there would be ignored: refused
        for line in ["recipe list --risky deny", "recipe show x --max-focus-steals 1", "recipe validate f --taint-guard warn"] {
            assert!(p(line).is_err(), "{line}");
        }
        // the daemon owns its gates
        for line in ["recipe run x --daemon --risky deny", "recipe run x --daemon --max-actions-per-minute 1", "recipe run x --socket /tmp/s --taint-guard enforce", "recipe run x --daemon --allow TextEdit", "recipe run x --daemon --secrets-file /tmp/v.json", "recipe run x --daemon --fake"] {
            assert!(p(line).is_err(), "{line}");
        }
        assert!(p("recipe run x --daemon --param a=1 --dry-run").is_ok());
    }

    #[test]
    fn resume_needs_a_daemon_to_talk_to() {
        assert_eq!(p("resume --daemon").unwrap().command, Command::Resume);
        assert_eq!(p("resume --socket /tmp/x.sock").unwrap().command, Command::Resume);
        assert!(p("resume").is_err(), "a stop lives in a running server, not in a fresh process");
        assert!(p("resume now --daemon").is_err());
    }

    #[test]
    fn parses_each_command() {
        assert_eq!(p("doctor").unwrap().command, Command::Doctor { fix: false });
        assert_eq!(p("doctor --fix").unwrap().command, Command::Doctor { fix: true });
        assert!(p("tree TextEdit --fix").is_err(), "--fix belongs to doctor");
        assert_eq!(p("tree TextEdit").unwrap().command, Command::Tree { app: "TextEdit".into() });
        assert_eq!(
            p("press TextEdit 0.0").unwrap().command,
            Command::Press { app: "TextEdit".into(), id: "0.0".into() }
        );
        assert_eq!(
            p("append TextEdit 0.1 hi").unwrap().command,
            Command::Append { app: "TextEdit".into(), target: Target::Id("0.1".into()), text: "hi".into() }
        );
    }

    #[test]
    fn append_by_role() {
        let c = p("append TextEdit --role AXTextArea hi").unwrap();
        assert_eq!(
            c.command,
            Command::Append { app: "TextEdit".into(), target: Target::Role("AXTextArea".into()), text: "hi".into() }
        );
    }

    #[test]
    fn options_parse_anywhere() {
        let c = p("--json --metrics --allow TextEdit,Notes --deny Mail tree TextEdit").unwrap();
        assert!(c.json && c.metrics);
        assert_eq!(c.allow, Some(vec!["TextEdit".into(), "Notes".into()]));
        assert_eq!(c.deny, vec!["Mail".to_string()]);
    }

    #[test]
    fn bad_input_is_an_error_not_a_default() {
        assert!(p("tree").is_err());
        assert!(p("append TextEdit hi").is_err());
        assert!(p("frobnicate").is_err());
        assert!(p("tree X --bogus").is_err());
        assert!(p("tree X --allow").is_err());
    }

    #[test]
    fn daemon_and_remote_flags() {
        let c = p("daemon --socket /tmp/x.sock --allow TextEdit --fake").unwrap();
        assert_eq!(c.command, Command::Daemon);
        assert_eq!(c.socket.as_deref(), Some("/tmp/x.sock"));
        assert!(c.fake && c.allow.is_some());
        assert!(!c.remote() || c.socket.is_some());
        let c = p("tree TextEdit --daemon").unwrap();
        assert!(c.remote());
        assert_eq!(p("audit --audit /tmp/a.jsonl").unwrap().audit.as_deref(), Some("/tmp/a.jsonl"));
        assert_eq!(p("daemon --audit /tmp/a.jsonl").unwrap().command, Command::Daemon);
        let c = p("daemon --audit-max-bytes 1000 --audit-keep 3").unwrap();
        assert_eq!((c.audit_max_bytes, c.audit_keep), (Some(1000), Some(3)));
        assert!(p("audit --follow").unwrap().follow && p("audit --verify").unwrap().verify);
        assert!(p("audit --follow --verify").is_err());
        assert!(p("doctor --follow").is_err() && p("tree TextEdit --verify").is_err());
        let c = p("recipe from-trace t.jsonl --name my-flow --param who=Ada --keep-ids --out r.toml --app TextEdit").unwrap();
        assert_eq!(c.command, Command::Recipe(RecipeCmd::FromTrace("t.jsonl".into())));
        assert_eq!((c.recipe_name.as_deref(), c.recipe_app.as_deref(), c.keep_ids, c.out.as_deref()), (Some("my-flow"), Some("TextEdit"), true, Some("r.toml")));
        assert_eq!(c.params, vec![("who".to_string(), "Ada".to_string())]);
        assert!(p("recipe from-trace t.jsonl").is_err(), "the name is required");
        assert!(p("recipe list --name x").is_err() && p("view t.jsonl --keep-ids").is_err() && p("recipe run x --app A").is_err());
        let c = p("daemon --record /tmp/rec").unwrap();
        assert_eq!(c.record.as_deref(), Some("/tmp/rec"));
        assert!(p("mcp --record /tmp/rec").is_err() && p("daemon --record").is_err());
        assert!(p("audit --audit-max-bytes 5").is_err() && p("daemon --audit-max-bytes lots").is_err());
    }

    #[test]
    fn clients_cannot_set_policy_on_the_daemon() {
        assert!(p("tree TextEdit --daemon --deny Mail").is_err());
        assert!(p("tree TextEdit --socket /tmp/x --allow TextEdit").is_err());
        assert!(p("tree TextEdit --daemon --fake").is_err());
    }

    #[test]
    fn watch_options() {
        let c = p("watch TextEdit --kinds value_changed,title_changed --count 3 --for 10 --json").unwrap();
        assert_eq!(c.command, Command::Watch { app: "TextEdit".into() });
        assert_eq!(c.kinds, Some(vec!["value_changed".to_string(), "title_changed".to_string()]));
        assert_eq!((c.count, c.for_secs, c.json), (Some(3), Some(10), true));
        assert!(p("watch").is_err());
        assert!(p("watch X --count many").is_err());
    }

    #[test]
    fn full_flag_is_for_tree_only() {
        assert!(p("tree X --full").unwrap().full);
        assert!(!p("tree X").unwrap().full);
        assert!(p("doctor --full").is_err());
    }

    #[test]
    fn mcp_compat_and_legacy_names_flags_no_longer_exist() {
        assert!(p("mcp --compat").is_err());
        assert!(p("mcp --legacy-names").is_err());
        assert!(p("mcp --daemon --compat").is_err());
        assert!(p("mcp").is_ok());
    }

    #[test]
    fn self_heal_is_on_for_mcp_and_daemon_unless_turned_off() {
        assert!(p("mcp").unwrap().heals());
        assert!(p("daemon").unwrap().heals());
        assert!(!p("mcp --no-self-heal").unwrap().heals());
        assert!(!p("tree X").unwrap().heals(), "a one-shot read has no earlier read to heal against");
        assert!(p("tree X --self-heal").unwrap().heals());
    }

    #[test]
    fn the_overlay_is_off_with_no_indicator() {
        // the agent's pointer is drawn by the pill's helper from the same activity hook: no hook, no pointer either
        assert!(!p("mcp --no-indicator").unwrap().shows_indicator());
        assert!(!p("daemon --no-indicator").unwrap().shows_indicator());
        assert_eq!(p("mcp").unwrap().shows_indicator(), cfg!(target_os = "macos") && std::env::var_os("DESKHAND_NO_INDICATOR").is_none());
    }

    #[test]
    fn focus_is_handed_back_by_default_only_for_the_long_lived_servers() {
        assert!(p("mcp").unwrap().restores());
        assert!(p("daemon").unwrap().restores());
        assert!(!p("mcp --no-restore-focus").unwrap().restores());
        assert!(p("mcp --no-indicator").unwrap().no_indicator);
        assert!(!p("mcp --fake").unwrap().shows_indicator(), "a fake backend drives no app");
        assert!(!p("mcp --no-indicator").unwrap().shows_indicator());
        assert!(!p("tree TextEdit").unwrap().shows_indicator(), "one-shot commands are over before it could be read");
        assert!(!p("tree X").unwrap().restores());
        assert!(p("press X 0 --restore-focus").unwrap().restores());
    }

    #[test]
    fn focus_settle_flag_takes_milliseconds() {
        assert_eq!(p("mcp --focus-settle-ms 150").unwrap().focus_settle_ms, 150);
        assert_eq!(p("mcp").unwrap().focus_settle_ms, 0);
        assert!(p("mcp --focus-settle-ms soon").is_err());
        assert!(p("mcp --focus-settle-ms").is_err());
    }

    #[test]
    fn self_heal_flag() {
        assert!(p("tree X --self-heal").unwrap().self_heal);
        assert!(p("daemon --self-heal").unwrap().self_heal);
        assert!(!p("tree X").unwrap().self_heal);
        assert!(p("mcp --self-heal").unwrap().self_heal);
    }

    #[test]
    fn plugin_commands_and_grants() {
        let d = p("daemon --plugins /tmp/pl --grant wc=read_tree,act --grant other=act").unwrap();
        assert_eq!(d.plugins.as_deref(), Some("/tmp/pl"));
        assert_eq!(d.grants, vec![("wc".to_string(), vec!["read_tree".to_string(), "act".to_string()]), ("other".to_string(), vec!["act".to_string()])]);
        assert_eq!(p("plugin list").unwrap().command, Command::Plugin { call: None });
        assert_eq!(
            p("plugin call wc count_words {\"app\":\"X\"} --daemon").unwrap().command,
            Command::Plugin { call: Some(("wc".into(), "count_words".into(), "{\"app\":\"X\"}".into())) }
        );
        assert_eq!(p("plugin call wc t --daemon").unwrap().command, Command::Plugin { call: Some(("wc".into(), "t".into(), "{}".into())) });
        assert!(p("plugin").is_err() && p("plugin call wc").is_err() && p("plugin list extra").is_err());
        assert!(p("tree X --plugins /tmp").is_err(), "plugin flags are not for other commands");
        assert!(p("daemon --grant noequals").is_err());
    }

    #[test]
    fn browser_commands() {
        let c = p("browser install --browser chrome --extension-id abc --dir /tmp/x").unwrap();
        assert_eq!(c.command, Command::Browser { install: true });
        assert_eq!((c.browser.as_deref(), c.extension_ids.clone(), c.dir.as_deref()), (Some("chrome"), vec!["abc".to_string()], Some("/tmp/x")));
        assert_eq!(p("browser uninstall --browser zen").unwrap().command, Command::Browser { install: false });
        assert!(p("browser").is_err());
        assert!(p("browser frobnicate").is_err());
        let d = p("daemon --browser-bridge --allow-sites example.com,docs.rs --deny-sites bank.example.com --bridge /tmp/b.sock").unwrap();
        assert!(d.browser_bridge);
        assert_eq!(d.bridge.as_deref(), Some("/tmp/b.sock"));
        assert_eq!(d.allow_sites, Some(vec!["example.com".to_string(), "docs.rs".to_string()]));
        assert_eq!(d.deny_sites, vec!["bank.example.com".to_string()]);
        assert!(p("daemon --browser-bridge --allow-all-sites").unwrap().allow_all_sites);
        let d = p("daemon --browser-bridge --allow-all-sites --bridge-host /a/host --bridge-host /b/host").unwrap();
        assert_eq!(d.bridge_hosts, vec!["/a/host", "/b/host"]);
        assert!(p("daemon --bridge-host /a/host").is_err(), "it only means something with the bridge");
    }

    #[test]
    fn the_private_network_is_blocked_unless_the_flag_says_otherwise() {
        let policy = |args: &str| p(args).unwrap().site_policy();
        let all = policy("daemon --browser-bridge --allow-all-sites").unwrap();
        assert!(!all.allows_private_network() && !all.allows_url("http://localhost:3000/") && !all.allows_url("http://169.254.169.254/") && all.allows_url("https://example.com/"));
        let open = policy("daemon --browser-bridge --allow-all-sites --allow-private-network").unwrap();
        assert!(open.allows_private_network() && open.allows_url("http://localhost:3000/") && open.allows_url("http://10.0.0.1/"));
        // an allow entry for it needs the flag, and the daemon says so instead of starting with a rule that never matches
        let err = policy("daemon --browser-bridge --allow-sites 127.0.0.1").unwrap_err();
        assert!(err.contains("--allow-private-network"), "{err}");
        let ok = policy("daemon --browser-bridge --allow-sites 127.0.0.1 --allow-private-network").unwrap();
        assert!(ok.allows_url("http://127.0.0.1:8080/") && !ok.allows_url("http://localhost/") && !ok.allows_url("https://example.com/"));
        assert!(p("daemon --allow-private-network").is_err(), "the flag needs the bridge");
        assert!(p("tree X --browser-bridge --allow-sites a.com --allow-private-network").is_err());
    }

    #[test]
    fn a_deny_list_is_kept_under_allow_all_sites() {
        let all = p("daemon --browser-bridge --allow-all-sites --deny-sites bank.example,localhost --allow-private-network").unwrap().site_policy().unwrap();
        assert!(!all.allows_url("https://bank.example/") && !all.allows_url("https://www.bank.example/login") && all.allows_url("https://example.com/"));
        assert!(!all.allows_url("http://127.0.0.1/") && !all.allows_url("http://[::1]/") && !all.allows_url("http://0.0.0.0/"), "denying localhost denies every name for this machine");
        assert!(all.allows_url("http://10.0.0.1/"), "and nothing else on the private network");
    }

    #[test]
    fn the_browser_bridge_site_policy_is_a_blocklist_unless_sites_are_named() {
        let d = p("daemon --browser-bridge --deny-sites x.com").unwrap();
        assert!(d.allow_sites.is_none() && !d.allow_all_sites && d.deny_sites == vec!["x.com".to_string()]);
        assert!(p("daemon --browser-bridge").unwrap().allow_sites.is_none(), "no flags: every site but none denied");
        assert!(p("daemon --browser-bridge --allow-sites a.com --allow-all-sites").is_err());
        assert!(p("daemon --allow-sites a.com").is_err(), "site flags need the bridge");
        let u = p("daemon --browser-bridge --allow-sites a.com --upload-dirs /srv/a,/srv/b").unwrap();
        assert_eq!(u.upload_dirs, vec!["/srv/a".to_string(), "/srv/b".to_string()]);
        assert!(p("daemon --upload-dirs /srv/a").is_err(), "upload folders need the bridge");
        assert!(p("daemon --browser-bridge --allow-sites a.com").unwrap().upload_dirs.is_empty(), "no uploads by default");
        assert!(p("tree X --browser-bridge --allow-all-sites").is_err());
    }

    #[test]
    fn mcp_command_and_policy_rules() {
        assert_eq!(p("mcp").unwrap().command, Command::Mcp);
        assert_eq!(p("mcp --allow TextEdit --deny Mail").unwrap().allow, Some(vec!["TextEdit".to_string()]));
        assert!(p("mcp --daemon").unwrap().remote());
        // like any client, an MCP server attached to a daemon cannot set policy
        assert!(p("mcp --daemon --allow TextEdit").is_err());
        assert!(p("mcp stray").is_err());
    }

    #[test]
    fn eval_and_replay_commands() {
        let c = p("eval --json --traces /tmp/t").unwrap();
        assert_eq!(c.command, Command::Eval);
        assert!(c.json);
        assert_eq!(c.traces.as_deref(), Some("/tmp/t"));
        assert_eq!(p("replay run.jsonl").unwrap().command, Command::Replay { file: "run.jsonl".into() });
        assert_eq!(p("view run.jsonl").unwrap().command, Command::View { file: "run.jsonl".into() });
        assert!(p("view run.jsonl --out x.html --include-text").unwrap().include_text);
        assert_eq!(p("view run.jsonl --out x.html").unwrap().out.as_deref(), Some("x.html"));
        assert!(p("replay").is_err());
    }

    #[test]
    fn no_args_is_help() {
        assert_eq!(p("").unwrap().command, Command::Help);
    }

    // ---- taint guard and shadow policy (wave 2) ----
    #[test]
    fn the_taint_guard_and_the_shadow_rules_are_off_unless_asked_for() {
        for line in ["mcp", "daemon"] {
            let c = p(line).unwrap();
            assert_eq!(c.taint, deskhand_core::TaintConfig::default());
            assert_eq!(c.taint.mode, deskhand_core::TaintMode::Off);
            assert!(c.shadow.is_off() && !c.shadow_report);
        }
    }

    #[test]
    fn the_taint_guard_flags_parse_for_servers() {
        let c = p("mcp --taint-guard enforce --taint-trust Safari,Mail --taint-untrusted Jira").unwrap();
        assert_eq!(c.taint.mode, deskhand_core::TaintMode::Enforce);
        assert_eq!((c.taint.trusted, c.taint.untrusted), (vec!["Safari".to_string(), "Mail".to_string()], vec!["Jira".to_string()]));
        assert_eq!(p("daemon --taint-guard warn").unwrap().taint.mode, deskhand_core::TaintMode::Warn);
        assert_eq!(p("daemon --taint-guard off").unwrap().taint.mode, deskhand_core::TaintMode::Off);
    }

    #[test]
    fn bad_taint_flags_are_errors_with_a_reason() {
        for bad in ["mcp --taint-guard", "mcp --taint-guard on", "mcp --taint-guard Enforce", "mcp --taint-trust", "mcp --taint-guard enforce --taint-untrusted"] {
            assert!(p(bad).is_err(), "{bad}");
        }
        assert!(p("mcp --taint-trust Safari").unwrap_err().contains("need --taint-guard"), "a list with no guard changes nothing");
        assert!(p("mcp --taint-guard off --taint-untrusted Jira").is_err());
        assert!(p("doctor --taint-guard enforce").is_err(), "client commands do not take server flags");
        assert!(p("tree X --shadow-risky deny").is_err());
        assert!(p("mcp --daemon --taint-guard enforce").unwrap_err().contains("daemon owns"), "the daemon's setting is the daemon's");
        assert!(p("mcp --daemon --shadow-risky deny").is_err());
    }

    #[test]
    fn the_eval_v2_flags_parse_and_only_where_they_mean_something() {
        let c = p("eval --llm --model claude-sonnet-5-5 --base-url http://127.0.0.1:9 --max-turns 7 --tasks a@normal,b@shifted --out-dir out --commit abc --run-id r1").unwrap();
        let e = &c.evalopts;
        assert!(e.llm && !e.real_apps);
        assert_eq!((e.model.as_deref(), e.base_url.as_deref(), e.max_turns, e.out_dir.as_deref(), e.commit.as_deref(), e.run_id.as_deref()), (Some("claude-sonnet-5-5"), Some("http://127.0.0.1:9"), Some(7), Some("out"), Some("abc"), Some("r1")));
        assert_eq!(e.tasks, ["a@normal", "b@shifted"]);
        let c = p("eval --real-apps --daemon --allow-foreground").unwrap();
        assert!(c.evalopts.real_apps && c.evalopts.allow_foreground && c.remote());
        assert_eq!(p("leaderboard add r.json --history h.jsonl").unwrap().command, Command::Leaderboard(LeaderboardCmd::Add("r.json".into())));
        let r = p("leaderboard render --out page.md --html page.html").unwrap();
        assert_eq!((r.command.clone(), r.out.as_deref(), r.html.as_deref()), (Command::Leaderboard(LeaderboardCmd::Render), Some("page.md"), Some("page.html")));
        for bad in ["eval --model x", "eval --base-url http://127.0.0.1", "eval --max-turns 3", "eval --tasks a", "eval --allow-foreground", "eval --llm --real-apps", "eval --history h", "tree X --llm", "mcp --real-apps", "leaderboard", "leaderboard add", "leaderboard render extra", "leaderboard add a b", "eval --max-turns x", "replay t.jsonl --out x", "eval --html x"] {
            assert!(p(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn the_shadow_flags_parse_and_say_why_when_they_would_preview_nothing() {
        let c = p("daemon --shadow-risky deny --shadow-taint enforce --shadow-allow TextEdit,Notes --shadow-deny Mail").unwrap();
        assert_eq!(c.shadow, deskhand_core::ShadowConfig { risky: true, taint: true, allow: Some(vec!["TextEdit".into(), "Notes".into()]), deny: vec!["Mail".into()] });
        assert!(p("mcp --shadow-risky allow --shadow-taint off").unwrap().shadow.is_off());
        assert!(p("mcp --shadow-taint warn").unwrap_err().contains("preview nothing"));
        for bad in ["mcp --shadow-risky ask", "mcp --shadow-risky", "mcp --shadow-taint maybe", "mcp --shadow-allow", "mcp --shadow-deny"] {
            assert!(p(bad).is_err(), "{bad}");
        }
        // trust lists are used by the shadow taint rule too
        assert!(p("mcp --shadow-taint enforce --taint-trust Safari").is_ok());
    }

    #[test]
    fn the_shadow_report_is_an_audit_view() {
        for line in ["shadow-report", "audit --shadow"] {
            let c = p(line).unwrap();
            assert_eq!((c.command, c.shadow_report), (Command::Audit, true), "{line}");
        }
        assert_eq!(p("shadow-report --audit /tmp/a.jsonl").unwrap().audit.as_deref(), Some("/tmp/a.jsonl"));
        assert!(!p("audit").unwrap().shadow_report);
        assert!(p("doctor --shadow").is_err());
        assert!(p("audit --shadow --verify").is_err() && p("shadow-report --follow").is_err());
        assert!(p("shadow-report extra").is_err());
    }

    #[test]
    fn record_command_requires_app_and_out_and_rejects_bad_flags() {
        let c = p("record --app TextEdit --out draft.yaml --duration 5").unwrap();
        assert_eq!(c.command, Command::Record);
        assert_eq!(c.recipe_app.as_deref(), Some("TextEdit"));
        assert_eq!(c.out.as_deref(), Some("draft.yaml"));
        assert_eq!(c.duration_secs, Some(5));

        for bad in [
            "record",
            "record --app TextEdit",
            "record --out draft.yaml",
            "record --app TextEdit --out draft.yaml --duration 0",
            "record --app -bad --out draft.yaml",
            "record --app TextEdit --out draft.yaml --duration 2 --for 2",
            "record --app TextEdit --out draft.yaml --keep-ids",
            "watch TextEdit --duration 5",
        ] {
            assert!(p(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn observability_top_and_otel_flags_parse_and_validate() {
        let t = p("top --once --interval 2 --socket /tmp/d.sock").unwrap();
        assert_eq!(t.command, Command::Top);
        assert!(t.once);
        assert_eq!(t.interval_secs, Some(2));
        assert_eq!(t.socket.as_deref(), Some("/tmp/d.sock"));
        assert!(p("top").unwrap().command == Command::Top);
        assert!(p("top --fake").is_err());
        assert!(p("top --interval 0").is_err());
        assert!(p("tree TextEdit --once").is_err());
        assert!(p("tree TextEdit --interval 1").is_err());

        let d = p("daemon --otel-endpoint http://127.0.0.1:4318 --otel-interval 5 --otel-insecure-remote").unwrap();
        assert_eq!(d.command, Command::Daemon);
        assert_eq!(d.otel_endpoint.as_deref(), Some("http://127.0.0.1:4318"));
        assert!(d.otel_insecure_remote);
        assert_eq!(d.otel_interval_secs, Some(5));
        assert!(p("daemon --otel-interval 0").is_err());
        assert!(p("mcp --otel-endpoint http://127.0.0.1:4318").is_err());
        assert!(p("tree TextEdit --otel-insecure-remote").is_err());
    }

    #[test]
    fn approver_notify_and_audit_export_flags_parse_and_validate() {
        let d = p("daemon --ask Mail --approver notify").unwrap();
        assert!(d.approver_notify && !d.approver_prompt && !d.approver_auth);
        assert!(p("mcp --approver notify").is_err());

        // elicitation is opt-in, for `mcp` only, and in-process it needs an audit log
        assert!(!p("mcp --fake").unwrap().elicit_approvals);
        assert!(p("mcp --fake --elicit-approvals --audit /tmp/a.jsonl").unwrap().elicit_approvals);
        assert!(p("mcp --daemon --elicit-approvals").unwrap().elicit_approvals);
        let e = p("mcp --fake --elicit-approvals").unwrap_err();
        assert!(e.contains("--audit"), "{e}");
        assert!(p("daemon --elicit-approvals").is_err());

        let e = p("audit export --audit /tmp/a.jsonl --format csv --from-seq 2 --to-seq 9 --since 1000 --until 2026-12-23T00:00:00Z --out /tmp/out.csv --proof /tmp/p.json --allow-broken --force --json").unwrap();
        assert_eq!(e.command, Command::AuditExport);
        assert_eq!(e.export_format.as_deref(), Some("csv"));
        assert_eq!((e.from_seq, e.to_seq), (Some(2), Some(9)));
        assert_eq!((e.since.as_deref(), e.until.as_deref()), (Some("1000"), Some("2026-12-23T00:00:00Z")));
        assert_eq!(e.out.as_deref(), Some("/tmp/out.csv"));
        assert_eq!(e.proof.as_deref(), Some("/tmp/p.json"));
        assert!(e.allow_broken && e.force && e.json);
        assert!(!p("audit export --out /tmp/o.jsonl").unwrap().force, "replacing a file is asked for, never the default");
        for bad in [
            "audit --format csv",
            "audit export --from-seq 0",
            "audit export extra",
            "tree TextEdit --allow-broken",
            "tree TextEdit --proof /tmp/p.json",
            "tree TextEdit --force",
        ] {
            assert!(p(bad).is_err(), "{bad}");
        }
    }
}
