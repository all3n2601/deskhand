use serde::Deserialize;
use std::path::{Component, Path, PathBuf};

/// What a plugin may ask the kernel to do. A closed set: an unknown permission makes the manifest
/// invalid rather than being ignored. These gate the *deskhand API*; they are not an OS sandbox
/// (a plugin is a program you chose to run, with your user's rights).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Permission {
    /// `kernel.tree`: read an app's element tree.
    ReadTree,
    /// `kernel.act`: click and type (the kernel takes the lease, the audit log records it).
    Act,
    /// `kernel.subscribe`: receive change events for an app as `event` notifications.
    SubscribeEvents,
}

impl Permission {
    pub fn as_str(self) -> &'static str {
        match self { Self::ReadTree => "read_tree", Self::Act => "act", Self::SubscribeEvents => "subscribe_events" }
    }

    pub fn parse(s: &str) -> Option<Self> {
        match s { "read_tree" => Some(Self::ReadTree), "act" => Some(Self::Act), "subscribe_events" => Some(Self::SubscribeEvents), _ => None }
    }
}

#[derive(Debug, Clone, Deserialize)]
pub struct ToolDecl {
    pub name: String,
    #[serde(default)]
    pub description: String,
}

#[derive(Debug, Clone, Deserialize)]
struct Raw {
    name: String,
    version: String,
    /// Plugin protocol major version this plugin speaks.
    protocol: u64,
    command: Vec<String>,
    #[serde(default)]
    permissions: Vec<Permission>,
    /// Narrow the plugin to these apps (it can never exceed the daemon's own policy).
    #[serde(default)]
    apps: Option<Vec<String>>,
    #[serde(default)]
    tools: Vec<ToolDecl>,
}

#[derive(Debug, Clone)]
pub struct Manifest {
    pub name: String,
    pub version: String,
    pub dir: PathBuf,
    /// Program and arguments, with a relative program resolved inside `dir`.
    pub command: Vec<String>,
    pub permissions: Vec<Permission>,
    pub apps: Option<Vec<String>>,
    pub tools: Vec<ToolDecl>,
}

/// The plugin protocol major version this daemon speaks.
pub const PROTOCOL_MAJOR: u64 = 1;

fn valid_name(s: &str, max: usize) -> bool {
    !s.is_empty() && s.len() <= max && s.bytes().all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-' || b == b'_')
        && !s.starts_with(['-', '_'])
}

impl Manifest {
    /// Parse and validate `dir/plugin.json`. Everything doubtful is an error.
    pub fn load(dir: &Path) -> Result<Self, String> {
        let file = dir.join("plugin.json");
        let text = std::fs::read_to_string(&file).map_err(|e| format!("cannot read {}: {e}", file.display()))?;
        let raw: Raw = serde_json::from_str(&text).map_err(|e| format!("{}: {e}", file.display()))?;
        Self::from_raw(raw, dir)
    }

    fn from_raw(raw: Raw, dir: &Path) -> Result<Self, String> {
        if !valid_name(&raw.name, 32) {
            return Err(format!("invalid plugin name {:?} (lower-case letters, digits, - and _; at most 32)", raw.name));
        }
        if dir.file_name().and_then(|n| n.to_str()) != Some(raw.name.as_str()) {
            return Err(format!("plugin {:?} must live in a directory of the same name", raw.name));
        }
        if raw.protocol != PROTOCOL_MAJOR {
            return Err(format!("plugin speaks protocol {}, this daemon speaks {PROTOCOL_MAJOR}", raw.protocol));
        }
        if raw.version.trim().is_empty() || raw.version.len() > 32 {
            return Err("invalid version".into());
        }
        let program = raw.command.first().ok_or("command is empty")?;
        if program.is_empty() {
            return Err("command[0] is empty".into());
        }
        // A program with a path separator is a file inside the plugin directory and must stay there.
        // On Windows a leading `\`, a drive prefix, or `..` would otherwise leave that directory.
        let mut command = raw.command.clone();
        let has_sep = program.contains('/') || (cfg!(windows) && program.contains('\\'));
        if has_sep {
            let p = Path::new(program);
            let escapes = p.components().any(|c| {
                matches!(c, Component::ParentDir | Component::RootDir) || is_prefix(&c)
            });
            if escapes {
                return Err(format!("command {program:?} must be inside the plugin directory"));
            }
            command[0] = dir.join(p).to_string_lossy().into_owned();
        }
        let mut seen = std::collections::HashSet::new();
        for t in &raw.tools {
            if !valid_name(&t.name, 48) || !seen.insert(t.name.clone()) {
                return Err(format!("invalid or duplicate tool name {:?}", t.name));
            }
        }
        let mut perms = raw.permissions.clone();
        perms.dedup();
        Ok(Self { name: raw.name, version: raw.version, dir: dir.to_path_buf(), command, permissions: perms, apps: raw.apps, tools: raw.tools })
    }
}

#[cfg(windows)]
fn is_prefix(c: &Component) -> bool {
    matches!(c, Component::Prefix(_))
}
#[cfg(not(windows))]
fn is_prefix(_c: &Component) -> bool {
    false
}

/// Every subdirectory of `root` that holds a `plugin.json`, each either loaded or explained.
pub fn discover(root: &Path) -> Vec<(PathBuf, Result<Manifest, String>)> {
    let Ok(entries) = std::fs::read_dir(root) else { return vec![] };
    let mut out: Vec<_> = entries
        .filter_map(|e| e.ok())
        .filter(|e| e.path().join("plugin.json").is_file())
        .map(|e| (e.path(), Manifest::load(&e.path())))
        .collect();
    out.sort_by(|a, b| a.0.cmp(&b.0));
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tmp(name: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("dh-plug-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        d
    }

    fn write(root: &Path, dir: &str, json: &str) -> PathBuf {
        let d = root.join(dir);
        std::fs::create_dir_all(&d).unwrap();
        std::fs::write(d.join("plugin.json"), json).unwrap();
        d
    }

    const GOOD: &str = r#"{"name":"wc","version":"0.1.0","protocol":1,"command":["python3","main.py"],"permissions":["read_tree"],"tools":[{"name":"count"}]}"#;

    #[test]
    fn a_good_manifest_loads() {
        let root = tmp("good");
        let m = Manifest::load(&write(&root, "wc", GOOD)).unwrap();
        assert_eq!((m.name.as_str(), m.permissions.clone()), ("wc", vec![Permission::ReadTree]));
        assert_eq!(m.command, ["python3", "main.py"]);
        assert_eq!(m.tools[0].name, "count");
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn relative_programs_resolve_inside_the_plugin_dir_and_cannot_escape() {
        let root = tmp("paths");
        let m = Manifest::load(&write(&root, "wc", &GOOD.replace("\"python3\"", "\"bin/run\""))).unwrap();
        let program = m.command[0].replace('\\', "/");
        assert!(program.ends_with("/wc/bin/run"), "{program}");
        #[cfg_attr(not(windows), allow(unused_mut))] // only Windows adds its own forms below
        let mut bad = vec!["../x", "/bin/sh", "a/../../x"];
        #[cfg(windows)]
        bad.extend([r"..\x", r"\Windows\System32\cmd.exe"]);
        for bad in bad {
            let literal = bad.replace('\\', "\\\\");
            let e = Manifest::load(&write(&root, "wc", &GOOD.replace("\"python3\"", &format!("\"{literal}\"")))).unwrap_err();
            assert!(e.contains("inside the plugin directory"), "{bad}: {e}");
        }
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn anything_doubtful_is_rejected() {
        let root = tmp("bad");
        let cases = [
            (GOOD.replace("read_tree", "root"), "unknown variant"),                       // closed permission set
            (GOOD.replace("\"wc\"", "\"WC\""), "invalid plugin name"),
            (GOOD.replace("\"wc\"", "\"../wc\""), "invalid plugin name"),
            (GOOD.replace("\"protocol\":1", "\"protocol\":2"), "protocol 2"),
            (GOOD.replace("[\"python3\",\"main.py\"]", "[]"), "command is empty"),
            (GOOD.replace("{\"name\":\"count\"}", "{\"name\":\"a\"},{\"name\":\"a\"}"), "duplicate tool"),
            (GOOD.replace("{\"name\":\"count\"}", "{\"name\":\"Bad Name\"}"), "invalid or duplicate tool"),
            ("not json".to_string(), "expected"),
        ];
        for (json, want) in cases {
            let e = Manifest::load(&write(&root, "wc", &json)).unwrap_err();
            assert!(e.contains(want), "{want}: {e}");
        }
        // the directory name must match the declared name (no impersonating another plugin's directory)
        let e = Manifest::load(&write(&root, "other", GOOD)).unwrap_err();
        assert!(e.contains("same name"), "{e}");
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn discover_lists_good_and_bad_plugins_with_reasons() {
        let root = tmp("discover");
        write(&root, "wc", GOOD);
        write(&root, "broken", "{");
        std::fs::create_dir_all(root.join("not-a-plugin")).unwrap();
        let found = discover(&root);
        assert_eq!(found.len(), 2);
        assert!(found.iter().any(|(p, r)| p.ends_with("wc") && r.is_ok()));
        assert!(found.iter().any(|(p, r)| p.ends_with("broken") && r.is_err()));
        assert!(discover(&root.join("missing")).is_empty());
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn permission_names_round_trip() {
        for p in [Permission::ReadTree, Permission::Act, Permission::SubscribeEvents] {
            assert_eq!(Permission::parse(p.as_str()), Some(p));
        }
        assert_eq!(Permission::parse("exec"), None);
    }
}
