//! Hand-rolled argument parsing: four commands do not need a framework.

#[derive(Debug, PartialEq, Eq)]
pub enum Target {
    Id(String),
    Role(String),
}

#[derive(Debug, PartialEq, Eq)]
pub enum Command {
    Doctor,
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
}

pub const USAGE: &str = "\
deskhand: computer-use engine (M1.5)

USAGE:
  deskhand doctor
  deskhand tree <app> [--json]
  deskhand press <app> <element-id>
  deskhand append <app> (<element-id> | --role <AXRole>) <text>

OPTIONS:
  --json           machine-readable output
  --metrics        print counters (reads, bytes, focus steals ...) to stderr
  --allow a,b      only these apps may be touched
  --deny a,b       never touch these apps (wins over --allow)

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
    let mut pos: Vec<String> = vec![];

    let mut it = args.iter();
    while let Some(a) = it.next() {
        match a.as_str() {
            "--json" => json = true,
            "--metrics" => metrics = true,
            "-h" | "--help" => pos.insert(0, "help".into()),
            "--allow" => allow = Some(list(it.next().ok_or("--allow needs a value")?)),
            "--deny" => deny = list(it.next().ok_or("--deny needs a value")?),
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
        Some("doctor") => { need(1, "deskhand doctor")?; Command::Doctor }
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
    Ok(Cli { command, json, metrics, allow, deny })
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
    fn no_args_is_help() {
        assert_eq!(p("").unwrap().command, Command::Help);
    }
}
