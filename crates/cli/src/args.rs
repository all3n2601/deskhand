//! Hand-rolled argument parsing: four commands do not need a framework.

#[derive(Debug, PartialEq, Eq)]
pub enum Target {
    Id(String),
    Role(String),
}

#[derive(Debug, PartialEq, Eq)]
pub enum Command {
    Daemon,
    Audit,
    Eval,
    Mcp,
    Replay { file: String },
    Doctor,
    Watch { app: String },
    Tree { app: String },
    Press { app: String, id: String },
    Append { app: String, target: Target, text: String },
    Help,
}

#[derive(Debug, PartialEq, Eq)]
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
    /// `watch`: only these event kinds (snake_case names).
    pub kinds: Option<Vec<String>>,
    /// `watch`: stop after this many events.
    pub count: Option<u64>,
    /// `watch`: stop after this many seconds.
    pub for_secs: Option<u64>,
    /// `eval`: write each run's trace into this directory.
    pub traces: Option<String>,
}

impl Cli {
    pub fn remote(&self) -> bool { self.socket.is_some() || self.daemon }
}

pub const USAGE: &str = "\
deskhand: computer-use engine (M1.5)

USAGE:
  deskhand daemon [--socket <path>] [--audit <path>]
  deskhand audit [--audit <path>]
  deskhand mcp [--daemon | --socket <path>] [--allow a,b] [--deny a,b]
  deskhand eval [--json] [--traces <dir>]
  deskhand replay <trace.jsonl>
  deskhand doctor
  deskhand tree <app> [--json]
  deskhand watch <app> [--kinds k1,k2] [--count N] [--for SECONDS] [--json]
  deskhand press <app> <element-id>
  deskhand append <app> (<element-id> | --role <AXRole>) <text>

OPTIONS:
  --json           machine-readable output
  --kinds a,b      watch: value_changed, title_changed, focus_changed, window_created, element_destroyed
  --count N        watch: exit after N events
  --for SECONDS    watch: exit after this long
  --metrics        print counters (reads, bytes, focus steals ...) to stderr
  --allow a,b      only these apps may be touched
  --deny a,b       never touch these apps (wins over --allow)
  --daemon         send the command to the running daemon (default socket)
  --socket <path>  same, at this socket (also where `daemon` listens)
  --audit <path>   audit log file (default: per-user state dir or $DESKHAND_AUDIT)
  --traces <dir>   eval: save every run's trace here
  --fake           in-memory fake backend; touches no real apps (tests, demos)

The daemon owns the policy: pass --allow/--deny to `deskhand daemon`, not to
client commands (a client that tries is refused). Default socket:
$DESKHAND_SOCKET, else $XDG_RUNTIME_DIR/deskhand.sock, else <tmpdir>/deskhand.sock.

Element ids come from `deskhand tree`. `--role AXTextArea` picks the first
element with that role instead of an id.";

fn list(v: &str) -> Vec<String> {
    v.split(',').map(str::trim).filter(|s| !s.is_empty()).map(String::from).collect()
}

pub fn parse(args: &[String]) -> Result<Cli, String> {
    let mut json = false;
    let mut metrics = false;
    let mut allow = None;
    let mut deny = vec![];
    let mut role = None;
    let mut socket = None;
    let mut daemon = false;
    let mut fake = false;
    let mut audit = None;
    let mut kinds = None;
    let mut count = None;
    let mut for_secs = None;
    let mut traces = None;
    let mut pos: Vec<String> = vec![];

    let mut it = args.iter();
    while let Some(a) = it.next() {
        match a.as_str() {
            "--json" => json = true,
            "--metrics" => metrics = true,
            "-h" | "--help" => pos.insert(0, "help".into()),
            "--allow" => allow = Some(list(it.next().ok_or("--allow needs a value")?)),
            "--deny" => deny = list(it.next().ok_or("--deny needs a value")?),
            "--kinds" => kinds = Some(list(it.next().ok_or("--kinds needs a value")?)),
            "--count" => count = Some(it.next().ok_or("--count needs a value")?.parse().map_err(|_| "--count needs a number")?),
            "--for" => for_secs = Some(it.next().ok_or("--for needs a value")?.parse().map_err(|_| "--for needs a number of seconds")?),
            "--traces" => traces = Some(it.next().ok_or("--traces needs a value")?.clone()),
            "--audit" => audit = Some(it.next().ok_or("--audit needs a value")?.clone()),
            "--daemon" => daemon = true,
            "--fake" => fake = true,
            "--socket" => socket = Some(it.next().ok_or("--socket needs a value")?.clone()),
            "--role" => role = Some(it.next().ok_or("--role needs a value")?.clone()),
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
        Some("mcp") => { need(1, "deskhand mcp [--daemon | --socket <path>]")?; Command::Mcp }
        Some("eval") => { need(1, "deskhand eval [--json] [--traces <dir>]")?; Command::Eval }
        Some("replay") => { need(2, "deskhand replay <trace.jsonl>")?; Command::Replay { file: pos[1].clone() } }
        Some("audit") => { need(1, "deskhand audit [--audit <path>]")?; Command::Audit }
        Some("doctor") => { need(1, "deskhand doctor")?; Command::Doctor }
        Some("watch") => { need(2, "deskhand watch <app> [--kinds ..] [--count N] [--for SECONDS]")?; Command::Watch { app: pos[1].clone() } }
        Some("tree") => { need(2, "deskhand tree <app> [--json]")?; Command::Tree { app: pos[1].clone() } }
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
    let cli = Cli { command, json, metrics, allow, deny, socket, daemon, fake, audit, kinds, count, for_secs, traces };
    if cli.remote() && (cli.allow.is_some() || !cli.deny.is_empty()) && cli.command != Command::Daemon {
        return Err("policy is set by the daemon: pass --allow/--deny to `deskhand daemon`".into());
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
    fn parses_each_command() {
        assert_eq!(p("doctor").unwrap().command, Command::Doctor);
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
        assert!(p("replay").is_err());
    }

    #[test]
    fn no_args_is_help() {
        assert_eq!(p("").unwrap().command, Command::Help);
    }
}
