use crate::manifest::{discover, Manifest, Permission, PROTOCOL_MAJOR};
use deskhand_core::{Action, ErrorCode, Event, EventKind, EventQueue, EventSink, Hub, Item, Platform, Policy, Subscription, SystemClock, Clock};
use deskhand_rpc::{protocol::WireAction, Extension};
use serde::Serialize;
use serde_json::{json, Value};
use std::collections::HashMap;
use std::io::{BufRead, BufReader, Write};
use std::path::Path;
use std::process::{Child, ChildStdin, Command, Stdio};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::mpsc::{channel, Sender};
use std::sync::{Arc, Mutex};
use std::time::Duration;

/// Plugin name -> permissions the user granted it. Anything not listed gets nothing.
pub type Grants = HashMap<String, Vec<Permission>>;

const HELLO_TIMEOUT: Duration = Duration::from_secs(10);
const CALL_TIMEOUT: Duration = Duration::from_secs(30);

#[derive(Debug, Clone, Serialize)]
pub struct PluginStatus {
    pub name: String,
    pub version: String,
    pub running: bool,
    pub requested: Vec<String>,
    pub granted: Vec<String>,
    pub tools: Vec<String>,
}

type Reply = Result<Value, (String, String)>; // (code, message)

fn lock<T>(m: &Mutex<T>) -> std::sync::MutexGuard<'_, T> { m.lock().unwrap_or_else(|p| p.into_inner()) }

struct Running<P: Platform + Send + 'static> {
    manifest: Manifest,
    granted: Vec<Permission>,
    session: String,
    hub: Arc<Mutex<Hub<P>>>,
    child: Mutex<Child>,
    stdin: Mutex<ChildStdin>,
    pending: Mutex<HashMap<u64, Sender<Reply>>>,
    next: AtomicU64,
    /// One tool call at a time per plugin, so a plugin can read its pipe without interleaving.
    call_lock: Mutex<()>,
    alive: AtomicBool,
    /// Events for every subscription this plugin holds; one forwarder thread writes them out.
    events: Arc<EventQueue<(String, Event, u64)>>,
    subs: Mutex<HashMap<String, Subscription>>,
    next_sub: AtomicU64,
}

/// A plugin may hold this many subscriptions.
const MAX_SUBSCRIPTIONS: usize = 16;

impl<P: Platform + Send + 'static> Running<P> {
    fn write(&self, v: &Value) -> bool {
        let mut line = v.to_string();
        line.push('\n');
        let mut w = lock(&self.stdin); // one guard: locking twice in one expression would deadlock
        w.write_all(line.as_bytes()).and_then(|()| w.flush()).is_ok()
    }

    fn request(&self, method: &str, params: Value, timeout: Duration) -> Result<Value, (ErrorCode, String)> {
        if !self.alive.load(Ordering::SeqCst) {
            return Err((ErrorCode::Unavailable, format!("plugin {} is not running", self.manifest.name)));
        }
        let id = self.next.fetch_add(1, Ordering::SeqCst);
        let (tx, rx) = channel();
        lock(&self.pending).insert(id, tx);
        if !self.write(&json!({"jsonrpc": "2.0", "id": id, "method": method, "params": params})) {
            lock(&self.pending).remove(&id);
            return Err((ErrorCode::Unavailable, "could not write to the plugin".into()));
        }
        let r = rx.recv_timeout(timeout);
        lock(&self.pending).remove(&id);
        match r {
            Ok(Ok(v)) => Ok(v),
            Ok(Err((code, msg))) => Err((ErrorCode::from_code(&code).unwrap_or(ErrorCode::Unsupported), format!("{code}: {msg}"))),
            Err(_) => Err((ErrorCode::Unavailable, format!("plugin {} did not answer in time", self.manifest.name))),
        }
    }

    fn need(&self, p: Permission) -> Result<(), (ErrorCode, String)> {
        if self.granted.contains(&p) {
            return Ok(());
        }
        lock(&self.hub).record(&self.session, "plugin.denied", None, Some(format!("{} wanted {}", self.manifest.name, p.as_str())), "permission_denied");
        Err((ErrorCode::PermissionDenied, format!("plugin {:?} has not been granted {:?}", self.manifest.name, p.as_str())))
    }

    /// A request from the plugin to the kernel.
    fn kernel(&self, method: &str, params: Value) -> Result<Value, (ErrorCode, String)> {
        let app = |p: &Value| p.get("app").and_then(Value::as_str).map(String::from).ok_or((ErrorCode::InvalidInput, "missing app".to_string()));
        match method {
            "kernel.tree" => {
                self.need(Permission::ReadTree)?;
                let app = app(&params)?;
                // the daemon's own read path: the platform call is made without the hub lock, so an app that hangs holds up nobody else
                let read = deskhand_core::read_shared(&self.hub, &self.session, &app, true, deskhand_core::ReadMode::View, |_| {}, |_, r| r);
                let node = match read.map_err(|c| (c, c.as_str().to_string()))? {
                    deskhand_core::ReadAnswer::View(n) | deskhand_core::ReadAnswer::Versioned(deskhand_core::TreeRead::Full { tree: n, .. }) => n,
                    deskhand_core::ReadAnswer::Versioned(_) => return Err((ErrorCode::Unsupported, "unsupported".into())), // a bare read is never numbered
                };
                Ok(serde_json::to_value(node).unwrap_or(Value::Null))
            }
            "kernel.act" => {
                self.need(Permission::Act)?;
                let app = app(&params)?;
                let wire: WireAction = serde_json::from_value(params.get("action").cloned().unwrap_or(Value::Null))
                    .map_err(|e| (ErrorCode::InvalidInput, e.to_string()))?;
                let action = Action::try_from(wire).map_err(|e| (ErrorCode::InvalidInput, e))?;
                {
                    let mut hub = lock(&self.hub);
                    if hub.lease_holder(&app).as_deref() != Some(self.session.as_str()) {
                        hub.lease(&self.session, &app, None).map_err(|c| (c, c.as_str().to_string()))?;
                    }
                }
                // the daemon's own path: the app's turn is waited for without the hub lock, so a plugin's action cannot run in an app
                // another connection's action is in, and an app that hangs holds up nobody else's
                let o = deskhand_core::act_shared(&self.hub, &self.session, &app, &action, |_| {}, |_, r| r).map_err(|c| (c, c.as_str().to_string()))?;
                Ok(serde_json::to_value(o).unwrap_or(Value::Null))
            }
            "kernel.subscribe" => {
                self.need(Permission::SubscribeEvents)?;
                let app = app(&params)?;
                let kinds: Option<Vec<EventKind>> = match params.get("kinds") {
                    None | Some(Value::Null) => None,
                    Some(k) => Some(serde_json::from_value(k.clone()).map_err(|e| (ErrorCode::InvalidInput, format!("kinds: {e}")))?),
                };
                if lock(&self.subs).len() >= MAX_SUBSCRIPTIONS {
                    return Err((ErrorCode::Unavailable, "too many subscriptions".into()));
                }
                let id = format!("s{}", self.next_sub.fetch_add(1, Ordering::SeqCst));
                let (q, tag) = (Arc::clone(&self.events), id.clone());
                let sink: EventSink = Arc::new(move |e: Event| {
                    if kinds.as_ref().is_none_or(|k| k.contains(&e.kind)) {
                        q.push((tag.clone(), e, SystemClock.now_ms()));
                    }
                });
                let guard = deskhand_core::subscribe_shared(&self.hub, &self.session, &app, sink, |_| {}, |_, r| r).map_err(|c| (c, c.as_str().to_string()))?;
                lock(&self.subs).insert(id.clone(), guard);
                Ok(json!({"subscription": id}))
            }
            "kernel.unsubscribe" => {
                let id = params.get("subscription").and_then(Value::as_str).unwrap_or("");
                match lock(&self.subs).remove(id) {
                    Some(_guard) => Ok(json!({})),
                    None => Err((ErrorCode::NotFound, "no such subscription".into())),
                }
            }
            other => Err((ErrorCode::Unsupported, format!("unknown kernel method {other}"))),
        }
    }

    /// Write this plugin's events to it as `event` notifications, in order, from one thread so a
    /// slow plugin can never block the backend that produced the event.
    fn forward_events(self: Arc<Self>) {
        while !self.events.is_closed() {
            let msg = match self.events.pop(Duration::from_millis(100)) {
                Some(Item::Event((sub, event, ts))) => json!({"jsonrpc": "2.0", "method": "event", "params": {"subscription": sub, "ts_ms": ts, "event": event}}),
                Some(Item::Overflow(n)) => json!({"jsonrpc": "2.0", "method": "event", "params": {"subscription": "", "ts_ms": SystemClock.now_ms(), "event": {"app": "", "kind": "overflow", "dropped": n}}}),
                None => continue,
            };
            if !self.write(&msg) { break; }
        }
    }

    fn stop(&self) {
        self.alive.store(false, Ordering::SeqCst);
        self.events.close();
        lock(&self.subs).clear();
        let mut child = lock(&self.child);
        let _ = child.kill();
        let _ = child.wait();
    }

    fn reader(self: Arc<Self>, stdout: std::process::ChildStdout) {
        for line in BufReader::new(stdout).lines() {
            let Ok(line) = line else { break };
            let Ok(v) = serde_json::from_str::<Value>(&line) else { continue };
            if let Some(method) = v.get("method").and_then(Value::as_str) {
                // the plugin is asking the kernel for something
                let id = v.get("id").cloned();
                let r = self.kernel(method, v.get("params").cloned().unwrap_or(Value::Null));
                if let Some(id) = id {
                    let msg = match r {
                        Ok(res) => json!({"jsonrpc": "2.0", "id": id, "result": res}),
                        Err((code, m)) => json!({"jsonrpc": "2.0", "id": id, "error": {"code": -32000, "message": m, "data": {"code": code.as_str()}}}),
                    };
                    self.write(&msg);
                }
            } else if let Some(id) = v.get("id").and_then(Value::as_u64) {
                if let Some(tx) = lock(&self.pending).remove(&id) {
                    let r = match v.get("error") {
                        Some(e) => Err((e["data"]["code"].as_str().unwrap_or("unsupported").to_string(), e["message"].as_str().unwrap_or("").to_string())),
                        None => Ok(v.get("result").cloned().unwrap_or(Value::Null)),
                    };
                    let _ = tx.send(r);
                }
            }
        }
        // the plugin exited: free everything it held
        self.alive.store(false, Ordering::SeqCst);
        self.events.close();
        lock(&self.subs).clear();
        lock(&self.pending).clear();
        lock(&self.hub).close_session(&self.session);
    }
}

impl<P: Platform + Send + 'static> Drop for Running<P> {
    fn drop(&mut self) {
        let _ = lock(&self.child).kill();
        let _ = lock(&self.child).wait();
    }
}

/// The plugin sees `DESKHAND_PLUGIN` and `PATH`, and nothing else from our environment.
/// Windows cannot spawn a process at all without `SystemRoot` (and `PATHEXT` to resolve
/// `python.exe`), so those, plus the temp dir the runtime expects, are copied too.
fn scrub_env(cmd: &mut Command, name: &str) {
    cmd.env_clear().env("DESKHAND_PLUGIN", name);
    if let Some(v) = std::env::var_os("PATH") {
        cmd.env("PATH", v);
    }
    #[cfg(windows)]
    for key in ["SystemRoot", "WINDIR", "PATHEXT", "COMSPEC", "SystemDrive", "TEMP", "TMP"] {
        if let Some(v) = std::env::var_os(key) {
            cmd.env(key, v);
        }
    }
}

/// Starts plugins and answers `plugin.list` / `plugin.call` for the daemon.
pub struct PluginHost<P: Platform + Send + 'static> {
    hub: Arc<Mutex<Hub<P>>>,
    running: Mutex<HashMap<String, Arc<Running<P>>>>,
    skipped: Mutex<Vec<String>>,
}

/// The allow-list for a plugin's session. A manifest that names no apps gets none (a plugin only
/// touches what it declared); `["*"]` is the explicit way to say "whatever the daemon's policy allows".
fn plugin_allow(apps: &Option<Vec<String>>) -> Option<Vec<String>> {
    match apps {
        None => Some(vec![]),
        Some(v) if v.iter().any(|a| a == "*") => None,
        Some(v) => Some(v.clone()),
    }
}

impl<P: Platform + Send + 'static> PluginHost<P> {
    pub fn new(hub: Arc<Mutex<Hub<P>>>) -> Self {
        Self { hub, running: Mutex::new(HashMap::new()), skipped: Mutex::new(vec![]) }
    }

    /// Start every valid plugin under `root`. A plugin that is invalid, cannot start, or answers
    /// the handshake wrongly is skipped with a warning; it never stops the daemon.
    pub fn start_all(&self, root: &Path, grants: &Grants) -> Vec<String> {
        let mut warnings = vec![];
        for (path, m) in discover(root) {
            match m.and_then(|m| self.start(m, grants)) {
                Ok(()) => {}
                Err(e) => warnings.push(format!("plugin at {}: {e}", path.display())),
            }
        }
        *lock(&self.skipped) = warnings.clone();
        warnings
    }

    fn start(&self, m: Manifest, grants: &Grants) -> Result<(), String> {
        if lock(&self.running).contains_key(&m.name) {
            return Err(format!("duplicate plugin name {:?}", m.name));
        }
        // granted = requested AND allowed by the user; asking for more than the user gave gets nothing extra
        let granted: Vec<Permission> = grants.get(&m.name).map(|g| g.iter().copied().filter(|p| m.permissions.contains(p)).collect()).unwrap_or_default();

        let mut cmd = Command::new(&m.command[0]);
        cmd.args(&m.command[1..]).current_dir(&m.dir).stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::inherit());
        scrub_env(&mut cmd, &m.name);
        // "Text file busy" (ETXTBSY, errno 26) is Linux-specific: the binary is still open for
        // writing somewhere, e.g. an installer or a test that has just copied it. That clears in
        // milliseconds, so wait for it. Windows has no equivalent here.
        let mut child = {
            let mut tries = 0;
            loop {
                match cmd.spawn() {
                    Ok(c) => break c,
                    Err(e) if e.raw_os_error() == Some(26) && tries < 40 => {
                        tries += 1;
                        std::thread::sleep(Duration::from_millis(50));
                    }
                    Err(e) => return Err(format!("cannot start {:?}: {e}", m.command[0])),
                }
            }
        };
        let (stdin, stdout) = (child.stdin.take().ok_or("no stdin")?, child.stdout.take().ok_or("no stdout")?);

        // A plugin is limited to its declared apps, and can never exceed the daemon's own policy.
        let policy = Policy::new(plugin_allow(&m.apps), vec![]);
        let session = lock(&self.hub).open_session(&format!("plugin:{}", m.name), policy).map_err(|c| format!("no session: {c}"))?;
        let run = Arc::new(Running {
            manifest: m, granted, session, hub: Arc::clone(&self.hub), child: Mutex::new(child), stdin: Mutex::new(stdin),
            pending: Mutex::new(HashMap::new()), next: AtomicU64::new(1), call_lock: Mutex::new(()), alive: AtomicBool::new(true),
            events: EventQueue::new(1024), subs: Mutex::new(HashMap::new()), next_sub: AtomicU64::new(1),
        });
        let r = Arc::clone(&run);
        std::thread::spawn(move || r.reader(stdout));
        let f = Arc::clone(&run);
        std::thread::spawn(move || f.forward_events());

        let hello = run.request("hello", json!({
            "protocol_version": format!("{PROTOCOL_MAJOR}.0.0"),
            "kernel_version": env!("CARGO_PKG_VERSION"),
            "granted": run.granted.iter().map(|p| p.as_str()).collect::<Vec<_>>(),
        }), HELLO_TIMEOUT);
        let hello = match hello {
            Ok(h) => h,
            Err((_, e)) => { run.stop(); return Err(format!("handshake failed: {e}")); }
        };
        if hello["name"].as_str() != Some(run.manifest.name.as_str()) {
            run.stop();
            return Err(format!("handshake: plugin called itself {:?}, expected {:?}", hello["name"], run.manifest.name));
        }
        lock(&self.running).insert(run.manifest.name.clone(), run);
        Ok(())
    }

    pub fn status(&self) -> Vec<PluginStatus> {
        let mut v: Vec<_> = lock(&self.running).values().map(|r| PluginStatus {
            name: r.manifest.name.clone(),
            version: r.manifest.version.clone(),
            running: r.alive.load(Ordering::SeqCst),
            requested: r.manifest.permissions.iter().map(|p| p.as_str().to_string()).collect(),
            granted: r.granted.iter().map(|p| p.as_str().to_string()).collect(),
            tools: r.manifest.tools.iter().map(|t| t.name.clone()).collect(),
        }).collect();
        v.sort_by(|a, b| a.name.cmp(&b.name));
        v
    }

    /// Stop every plugin. The kill is explicit: each plugin's reader thread holds its own
    /// reference, so dropping ours would leave the process running.
    pub fn shutdown(&self) {
        let all: Vec<_> = lock(&self.running).drain().map(|(_, r)| r).collect();
        for r in all {
            r.stop();
        }
    }
}

impl<P: Platform + Send + 'static> Extension for PluginHost<P> {
    fn handles(&self, method: &str) -> bool { method == "plugin.call" || method == "plugin.list" }

    fn call(&self, session: &str, method: &str, params: Value) -> Result<Value, (ErrorCode, String)> {
        if method == "plugin.list" {
            return Ok(serde_json::to_value(self.status()).unwrap_or(Value::Null));
        }
        let get = |k: &str| params.get(k).and_then(Value::as_str).map(String::from).ok_or((ErrorCode::InvalidInput, format!("missing {k}")));
        let (name, tool) = (get("plugin")?, get("tool")?);
        let run = lock(&self.running).get(&name).cloned().ok_or((ErrorCode::NotFound, format!("no plugin {name:?}")))?;
        if !run.manifest.tools.iter().any(|t| t.name == tool) {
            return Err((ErrorCode::NotFound, format!("plugin {name:?} has no tool {tool:?}")));
        }
        let _one_at_a_time = lock(&run.call_lock);
        let r = run.request("tool.call", json!({"tool": tool, "args": params.get("args").cloned().unwrap_or(Value::Null)}), CALL_TIMEOUT);
        // the caller's session gets the record; arguments are never logged (they may be text the user typed)
        lock(&self.hub).record(session, "plugin.call", None, Some(format!("{name}/{tool}")), match &r { Ok(_) => "ok", Err((c, _)) => c.as_str() });
        r
    }
}
