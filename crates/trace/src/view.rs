//! Single-file HTML viewer for traces and audit logs (R7.3).
use crate::{Op, Res, Step, Trace, TraceAction};
use deskhand_core::{AuditRecord, Node};
use serde::Serialize;

pub const TREE_LINE_CAP: usize = 400;

/// Result of `verify_audit_chain`, embedded in audit HTML.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct AuditChainBadge {
    pub intact: bool,
    pub records: u64,
    pub files: usize,
    pub last_seq: u64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub broken: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ViewInput {
    Trace(Trace),
    Audit { records: Vec<AuditRecord>, chain: AuditChainBadge },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct ViewOptions {
    /// When false, typed text and element values are redacted before embed (default for sharing).
    pub include_text: bool,
}

/// One line in a line-oriented tree diff.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case", tag = "op")]
pub enum DiffLine {
    Same { line: String },
    Added { line: String },
    Removed { line: String },
    Changed { before: String, after: String },
}

/// Line-based diff of two `render_view` strings (order matters).
pub fn diff_lines(before: &str, after: &str) -> Vec<DiffLine> {
    let a: Vec<&str> = before.lines().collect();
    let b: Vec<&str> = after.lines().collect();
    let n = a.len();
    let m = b.len();
    let mut dp = vec![vec![0usize; m + 1]; n + 1];
    for i in 1..=n {
        for j in 1..=m {
            dp[i][j] = if a[i - 1] == b[j - 1] { dp[i - 1][j - 1] + 1 } else { dp[i - 1][j].max(dp[i][j - 1]) };
        }
    }
    let mut i = n;
    let mut j = m;
    let mut rev = vec![];
    while i > 0 || j > 0 {
        if i > 0 && j > 0 && a[i - 1] == b[j - 1] {
            rev.push(DiffLine::Same { line: a[i - 1].to_string() });
            i -= 1;
            j -= 1;
        } else if j > 0 && (i == 0 || dp[i][j - 1] >= dp[i - 1][j]) {
            rev.push(DiffLine::Added { line: b[j - 1].to_string() });
            j -= 1;
        } else {
            rev.push(DiffLine::Removed { line: a[i - 1].to_string() });
            i -= 1;
        }
    }
    rev.reverse();
    merge_removed_added(&mut rev);
    rev
}

/// Pair a removed line immediately followed by an added line into `Changed`.
fn merge_removed_added(ops: &mut Vec<DiffLine>) {
    let mut i = 0;
    while i + 1 < ops.len() {
        if let (DiffLine::Removed { line: b }, DiffLine::Added { line: a }) = (&ops[i], &ops[i + 1]) {
            if b != a {
                ops[i] = DiffLine::Changed { before: b.clone(), after: a.clone() };
                ops.remove(i + 1);
                continue;
            }
        }
        i += 1;
    }
}

/// Whether a trace already looks redacted (do not double-redact).
pub fn trace_looks_redacted(trace: &Trace) -> bool {
    trace.to_jsonl().contains("<redacted:")
}

/// Build viewer input from file text: a trace (header line) or an audit log (records).
pub fn load_view_input(text: &str) -> Result<ViewInput, String> {
    let first = text.lines().find(|l| !l.trim().is_empty()).ok_or("empty file")?;
    if let Ok(h) = serde_json::from_str::<crate::Header>(first) {
        if h.format == crate::FORMAT {
            return Ok(ViewInput::Trace(Trace::from_jsonl(text)?));
        }
    }
    if let Ok(r) = serde_json::from_str::<AuditRecord>(first) {
        if r.seq >= 1 {
            let mut records: Vec<AuditRecord> = vec![];
            for (n, line) in text.lines().filter(|l| !l.trim().is_empty()).enumerate() {
                records.push(serde_json::from_str(line).map_err(|e| format!("line {}: {e}", n + 1))?);
            }
            let n = records.len() as u64;
            let last_seq = records.last().map(|r| r.seq).unwrap_or(0);
            return Ok(ViewInput::Audit { records, chain: AuditChainBadge { intact: true, records: n, files: 1, last_seq, broken: None } });
        }
    }
    Err("not a deskhand trace (deskhand-trace v1) or audit log (seq, event, result ...)".into())
}

pub fn render_html(input: &ViewInput, options: ViewOptions) -> String {
    let payload = match input {
        ViewInput::Trace(t) => build_trace_payload(t, options),
        ViewInput::Audit { records, chain } => build_audit_payload(records, chain),
    };
    render_page(payload)
}

/// The trace page with a replay of it laid over each step: what the replay did, found again, refused or
/// found different, next to what was recorded. The report holds no typed text, so this adds none.
pub fn render_html_with_replay(trace: &Trace, report: &crate::ReplayReport, options: ViewOptions) -> String {
    let mut payload = build_trace_payload(trace, options);
    payload.title = format!("{} · replay: {}", payload.title, serde_json::to_value(report.verdict).ok().and_then(|v| v.as_str().map(String::from)).unwrap_or_default());
    for row in &mut payload.timeline {
        if let Some(sr) = report.steps.iter().find(|r| r.i == row.i) {
            let status = serde_json::to_value(sr.status).ok().and_then(|v| v.as_str().map(String::from)).unwrap_or_default();
            row.search.push(' ');
            row.search.push_str(&status);
            row.replay = Some(RowReplay {
                status,
                code: sr.code.clone(),
                reason: sr.reason.clone(),
                found: sr.resolved.iter().map(|r| format!("{} -> {} ({} {})", r.from, r.to, r.role, r.title)).collect(),
                kind: sr.divergence.as_ref().map(|d| d.kind.clone()),
            });
        } else {
            row.replay = Some(RowReplay { status: "not_run".into(), code: None, reason: Some("the replay stopped before this step".into()), found: vec![], kind: None });
        }
    }
    payload.replay = Some(ReplayBlock {
        verdict: serde_json::to_value(report.verdict).ok().and_then(|v| v.as_str().map(String::from)).unwrap_or_default(),
        exit_code: report.exit_code,
        dry_run: report.mode.dry_run,
        verify: report.mode.verify,
        error: report.error.clone(),
        stopped_at: report.stopped_at,
    });
    render_page(payload)
}

fn render_page(payload: PagePayload) -> String {
    let json = embed_json(&payload);
    format!(
        r#"<!DOCTYPE html>
<html lang="en">
<head>
<meta charset="utf-8">
<meta name="viewport" content="width=device-width, initial-scale=1">
<meta http-equiv="Content-Security-Policy" content="default-src 'none'; script-src 'unsafe-inline'; style-src 'unsafe-inline'">
<title>{title}</title>
<style>
:root {{ color-scheme: light dark; --bg:#f6f6f8; --fg:#1a1a1e; --muted:#5c5c66; --line:#d8d8e0; --acc:#2563eb; --ok:#15803d; --err:#b91c1c; --add:#dcfce7; --rem:#fee2e2; --chg:#fef9c3; }}
@media (prefers-color-scheme: dark) {{
  :root {{ --bg:#121216; --fg:#ececf0; --muted:#a0a0ac; --line:#2e2e38; --acc:#60a5fa; --ok:#4ade80; --err:#f87171; --add:#14532d; --rem:#7f1d1d; --chg:#713f12; }}
}}
* {{ box-sizing: border-box; }}
body {{ margin:0; font:14px/1.45 system-ui,sans-serif; background:var(--bg); color:var(--fg); }}
header {{ padding:12px 16px; border-bottom:1px solid var(--line); display:flex; flex-wrap:wrap; gap:12px; align-items:center; }}
h1 {{ font-size:1.1rem; margin:0; font-weight:600; }}
.badge {{ padding:2px 8px; border-radius:4px; font-size:12px; border:1px solid var(--line); }}
.badge.ok {{ color:var(--ok); border-color:var(--ok); }}
.badge.bad {{ color:var(--err); border-color:var(--err); }}
.layout {{ display:grid; grid-template-columns:minmax(280px,36%) 1fr; min-height:calc(100vh - 56px); }}
@media (max-width:800px) {{ .layout {{ grid-template-columns:1fr; }} }}
.panel {{ border-right:1px solid var(--line); display:flex; flex-direction:column; min-height:0; }}
.panel:last-child {{ border-right:none; }}
.toolbar {{ padding:8px; display:flex; flex-wrap:wrap; gap:6px; border-bottom:1px solid var(--line); }}
.toolbar input, .toolbar select {{ font:inherit; padding:4px 6px; border:1px solid var(--line); border-radius:4px; background:var(--bg); color:var(--fg); }}
#steps {{ flex:1; overflow:auto; margin:0; padding:0; list-style:none; }}
#steps li {{ padding:8px 10px; border-bottom:1px solid var(--line); cursor:pointer; }}
#steps li:hover {{ background:color-mix(in srgb, var(--acc) 8%, transparent); }}
#steps li.sel {{ background:color-mix(in srgb, var(--acc) 16%, transparent); }}
#steps li.hide {{ display:none; }}
.meta {{ font-size:12px; color:var(--muted); }}
.res-ok {{ color:var(--ok); }}
.res-err {{ color:var(--err); }}
.detail {{ padding:12px 16px; overflow:auto; }}
pre.tree {{ margin:0; white-space:pre-wrap; word-break:break-word; font:12px/1.4 ui-monospace,monospace; }}
.diff-line {{ font:12px/1.35 ui-monospace,monospace; padding:1px 4px; }}
.diff-line.add {{ background:var(--add); }}
.diff-line.rem {{ background:var(--rem); text-decoration:line-through; }}
.diff-line.chg {{ background:var(--chg); }}
.note {{ font-size:12px; color:var(--muted); margin:8px 0; }}
.rp {{ display:inline-block; margin-left:6px; padding:0 6px; border-radius:4px; font-size:11px; border:1px solid var(--line); }}
.rp.ok, .rp.planned {{ color:var(--ok); border-color:var(--ok); }}
.rp.diverged, .rp.refused, .rp.error {{ color:var(--err); border-color:var(--err); }}
.rp.skipped, .rp.skipped_after_divergence, .rp.not_run {{ color:var(--muted); }}
.replay-box {{ border:1px solid var(--line); border-radius:6px; padding:8px 12px; margin:10px 0; }}
.ba {{ display:grid; grid-template-columns:1fr 1fr; gap:8px; margin:8px 0; }}
.ba pre {{ margin:0; font:12px/1.35 ui-monospace,monospace; white-space:pre-wrap; }}
</style>
</head>
<body>
<header>
  <h1 id="hdr">deskhand viewer</h1>
  <span id="chainBadge" class="badge" hidden></span>
</header>
<div class="layout">
  <div class="panel">
    <div class="toolbar">
      <input type="search" id="q" placeholder="Search" aria-label="Search">
      <select id="fApp"><option value="">All apps</option></select>
      <select id="fRes"><option value="">All results</option></select>
      <select id="fEvt"><option value="">All events</option></select>
    </div>
    <ul id="steps"></ul>
  </div>
  <div class="panel detail" id="detail"><p class="meta">Select a step</p></div>
</div>
<script type="application/json" id="data">{json}</script>
<script>
(function() {{
  const D = JSON.parse(document.getElementById('data').textContent);
  document.getElementById('hdr').textContent = D.title;
  if (D.audit_chain) {{
    const b = document.getElementById('chainBadge');
    b.hidden = false;
    const c = D.audit_chain;
    b.textContent = c.intact ? 'hash chain intact' : ('chain broken: ' + (c.broken || '?'));
    b.className = 'badge ' + (c.intact ? 'ok' : 'bad');
  }}
  if (D.replay) {{
    const b = document.getElementById('chainBadge');
    b.hidden = false;
    b.textContent = 'replay: ' + D.replay.verdict + ' (exit ' + D.replay.exit_code + ')' + (D.replay.dry_run ? ' · dry run' : '') + (D.replay.verify ? ' · verify' : '');
    b.className = 'badge ' + (D.replay.verdict === 'ok' ? 'ok' : 'bad');
  }}
  const steps = document.getElementById('steps');
  const detail = document.getElementById('detail');
  const apps = new Set(), res = new Set(), evts = new Set();
  D.timeline.forEach(r => {{ if (r.app) apps.add(r.app); if (r.result) res.add(r.result); if (r.event) evts.add(r.event); }});
  const fill = (id, vals) => {{
    const s = document.getElementById(id);
    [...vals].sort().forEach(v => {{ const o = document.createElement('option'); o.value = v; o.textContent = v; s.appendChild(o); }});
  }};
  fill('fApp', apps); fill('fRes', res); fill('fEvt', evts);
  let sel = -1;
  const renderList = () => {{
    const q = document.getElementById('q').value.toLowerCase();
    const fa = document.getElementById('fApp').value;
    const fr = document.getElementById('fRes').value;
    const fe = document.getElementById('fEvt').value;
    steps.innerHTML = '';
    D.timeline.forEach((r, idx) => {{
      const hide = (q && !r.search.includes(q)) || (fa && r.app !== fa) || (fr && r.result !== fr) || (fe && r.event !== fe);
      const li = document.createElement('li');
      if (hide) li.className = 'hide';
      if (idx === sel) li.classList.add('sel');
      const head = '#' + r.i + (D.kind === 'trace' ? ' +' + r.t_ms + 'ms' : ' seq ' + r.i);
      const kind = r.event || r.kind || '';
      const act = r.action ? ' — ' + esc(r.action) : '';
      const rs = r.result === 'ok' ? '<span class="res-ok">ok</span>' : '<span class="res-err">' + esc(r.result) + '</span>';
      li.innerHTML = '<div><strong>' + esc(head) + '</strong> ' + esc(kind) + (r.app ? ' · ' + esc(r.app) : '') + act + '</div><div class="meta">' + rs + (r.replay ? '<span class="rp ' + esc(r.replay.status) + '">replay: ' + esc(r.replay.status) + '</span>' : '') + '</div>';
      li.onclick = () => {{ sel = idx; renderList(); showDetail(r); }};
      steps.appendChild(li);
    }});
  }};
  function esc(s) {{
    return String(s).replace(/&/g,'&amp;').replace(/</g,'&lt;').replace(/>/g,'&gt;').replace(/"/g,'&quot;');
  }}
  function showDetail(r) {{
    let html = '<h2>Step ' + esc(String(r.i)) + '</h2>';
    if (r.session) html += '<p class="meta">session: ' + esc(r.session) + '</p>';
    if (r.replay) {{
      const p = r.replay;
      html += '<div class="replay-box"><strong>Replay: ' + esc(p.status) + '</strong>' + (p.code ? ' (' + esc(p.code) + ')' : '') + (p.kind ? ' · ' + esc(p.kind) : '');
      if (p.reason) html += '<p>' + esc(p.reason) + '</p>';
      (p.found || []).forEach(f => {{ html += '<p class="meta">found again: ' + esc(f) + '</p>'; }});
      html += '</div>';
    }}
    if (r.detail_full) html += '<p>' + esc(r.detail_full) + '</p>';
    if (r.before != null || r.after != null) {{
      html += '<div class="ba"><div><div class="meta">before</div><pre>' + esc(r.before || '') + '</pre></div><div><div class="meta">after</div><pre>' + esc(r.after || '') + '</pre></div></div>';
    }}
    if (r.tree_idx != null && D.trees[r.tree_idx]) {{
      const t = D.trees[r.tree_idx];
      html += '<h3>Tree</h3><pre class="tree">' + t.lines.map(esc).join('\\n') + '</pre>';
      if (t.truncated) html += '<p class="note">… ' + t.omitted + ' more lines not shown (cap ' + t.cap + ')</p>';
      if (r.diff_idx != null && D.diffs[r.diff_idx]) {{
        html += '<h3>Diff vs previous read (same app)</h3>';
        D.diffs[r.diff_idx].forEach(d => {{
          const cls = d.op === 'added' ? 'add' : d.op === 'removed' ? 'rem' : d.op === 'changed' ? 'chg' : '';
          let txt = d.line != null ? d.line : (d.before + ' → ' + d.after);
          html += '<div class="diff-line ' + cls + '">' + esc(txt) + '</div>';
        }});
      }}
    }} else if (D.kind === 'trace') {{
      html += '<p class="meta">No tree for this step</p>';
    }}
    detail.innerHTML = html;
  }}
  ['q','fApp','fRes','fEvt'].forEach(id => document.getElementById(id).oninput = renderList);
  renderList();
  if (D.timeline.length) {{ sel = 0; renderList(); showDetail(D.timeline[0]); }}
}})();
</script>
</body>
</html>"#,
        title = html_escape_text(&payload.title),
        json = json,
    )
}

#[derive(Serialize)]
struct PagePayload {
    kind: &'static str,
    title: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    audit_chain: Option<AuditChainBadge>,
    timeline: Vec<Row>,
    trees: Vec<TreeBlock>,
    diffs: Vec<Vec<DiffLine>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    replay: Option<ReplayBlock>,
}

#[derive(Serialize)]
struct ReplayBlock {
    verdict: String,
    exit_code: u8,
    dry_run: bool,
    verify: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    error: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    stopped_at: Option<u64>,
}

#[derive(Serialize)]
struct RowReplay {
    status: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    code: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    reason: Option<String>,
    found: Vec<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    kind: Option<String>,
}

#[derive(Serialize)]
struct Row {
    i: u64,
    t_ms: u64,
    kind: String,
    event: String,
    app: String,
    action: String,
    result: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    session: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    detail_full: Option<String>,
    before: Option<String>,
    after: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    tree_idx: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    diff_idx: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    replay: Option<RowReplay>,
    search: String,
}

#[derive(Serialize)]
struct TreeBlock {
    lines: Vec<String>,
    truncated: bool,
    omitted: usize,
    cap: usize,
}

fn build_trace_payload(trace: &Trace, options: ViewOptions) -> PagePayload {
    let trace = if options.include_text || trace_looks_redacted(trace) {
        trace.clone()
    } else {
        trace.redacted()
    };
    // a batch segment (`run_steps`) is shown as its calls in order, each marked with its place in the batch; the rows are
    // numbered the way a replay numbers them
    let flat = trace.flat();
    let title = format!("trace · {} · {} steps", trace.header.backend, flat.len());
    let mut trees: Vec<TreeBlock> = vec![];
    let mut diffs: Vec<Vec<DiffLine>> = vec![];
    let mut last_tree: std::collections::HashMap<String, String> = std::collections::HashMap::new();
    let mut last_tree_idx: std::collections::HashMap<String, u32> = std::collections::HashMap::new();
    let mut timeline = vec![];

    for (s, seat) in &flat {
        let (kind, app, mut action) = step_labels(s);
        if let Some(b) = seat {
            action = format!("[batch {}: call {} of {}] {action}", b.batch, b.at, b.of);
            if b.at == 1 { action.push_str(&format!(" ({})", b.outcome)); }
        }
        let (result, before, after, tree_text) = step_detail(s);
        let mut tree_idx = None;
        let mut diff_idx = None;

        if matches!(s.op, Op::Tree { .. }) {
            if let Some(txt) = tree_text {
                let prev = last_tree.get(&app).cloned().unwrap_or_default();
                if !prev.is_empty() && prev != txt {
                    diff_idx = Some(diffs.len() as u32);
                    diffs.push(diff_lines(&prev, &txt));
                }
                tree_idx = Some(trees.len() as u32);
                trees.push(cap_tree(&txt));
                last_tree.insert(app.clone(), txt);
                last_tree_idx.insert(app.clone(), tree_idx.unwrap());
            }
        } else {
            tree_idx = last_tree_idx.get(&app).copied();
        }

        let search = format!("{} {} {} {} {}", kind, app, action, result, before.as_deref().unwrap_or("")).to_lowercase();
        timeline.push(Row {
            i: s.i,
            t_ms: s.t_ms,
            kind,
            event: String::new(),
            app,
            action,
            result,
            session: None,
            detail_full: None,
            before,
            after,
            tree_idx,
            diff_idx,
            replay: None,
            search,
        });
    }

    PagePayload { kind: "trace", title, audit_chain: None, timeline, trees, diffs, replay: None }
}

fn build_audit_payload(records: &[AuditRecord], chain: &AuditChainBadge) -> PagePayload {
    let t0 = records.first().map(|r| r.ts_ms).unwrap_or(0);
    let title = format!("audit · {} records", records.len());
    let timeline = records
        .iter()
        .map(|r| {
            let app = r.app.clone().unwrap_or_default();
            let detail = r.detail.clone().unwrap_or_default();
            let search = format!("{} {} {} {} {}", r.seq, r.event, app, r.result, detail).to_lowercase();
            Row {
                i: r.seq,
                t_ms: r.ts_ms.saturating_sub(t0),
                kind: r.event.clone(),
                event: r.event.clone(),
                app: app.clone(),
                action: detail.clone(),
                result: r.result.clone(),
                session: Some(r.session.clone()),
                detail_full: r.detail.clone(),
                before: None,
                after: None,
                tree_idx: None,
                diff_idx: None,
                replay: None,
                search,
            }
        })
        .collect();
    PagePayload { kind: "audit", title, audit_chain: Some(chain.clone()), timeline, trees: vec![], diffs: vec![], replay: None }
}

fn step_labels(s: &Step) -> (String, String, String) {
    match &s.op {
        Op::Tree { app } => ("tree".into(), app.clone(), String::new()),
        Op::Act { app, action } => ("act".into(), app.clone(), action_summary(action)),
        // the audit log's wording: kind, tab and, for an address, only scheme and host
        Op::Browser { app, request } => ("browser".into(), app.clone(), request.describe()),
        Op::Batch(b) => ("batch".into(), String::new(), b.describe()),
    }
}

fn step_detail(s: &Step) -> (String, Option<String>, Option<String>, Option<String>) {
    match &s.result {
        Res::Ok(v) => {
            let result = "ok".to_string();
            if let Ok(n) = serde_json::from_value::<Node>(v.clone()) {
                return (result, None, None, Some(n.render_view()));
            }
            if let Ok(o) = serde_json::from_value::<deskhand_core::Outcome>(v.clone()) {
                return (result, o.before, o.after, None);
            }
            (result, None, None, None)
        }
        Res::Err(e) => (e.clone(), None, None, None),
    }
}

fn cap_tree(full: &str) -> TreeBlock {
    let lines: Vec<String> = full.lines().map(String::from).collect();
    if lines.len() <= TREE_LINE_CAP {
        return TreeBlock { lines, truncated: false, omitted: 0, cap: TREE_LINE_CAP };
    }
    let omitted = lines.len() - TREE_LINE_CAP;
    TreeBlock { lines: lines.into_iter().take(TREE_LINE_CAP).collect(), truncated: true, omitted, cap: TREE_LINE_CAP }
}

pub fn action_summary(action: &TraceAction) -> String {
    match action {
        TraceAction::Click { id } => format!("click {id}"),
        TraceAction::AppendText { id, text } => format!("append {id} ({})", text.chars().count()),
        TraceAction::SetValue { id, text } => format!("set_value {id} ({})", text.chars().count()),
        TraceAction::Perform { id, verb } => format!("perform {verb} {id}"),
        TraceAction::TypeText { text } => format!("type_text ({} chars)", text.chars().count()),
        TraceAction::TypeSecret { name } => format!("type_secret {name}"), // r4.5 secrets: the name only
        TraceAction::Key { key } => format!("key {key}"),
        TraceAction::Launch { activate } => format!("launch activate={activate}"),
        TraceAction::Activate => "activate".into(),
        TraceAction::Quit => "quit".into(),
        TraceAction::Menu { path } => format!("menu {}", path.join(" > ")),
        TraceAction::Undo => "undo".into(),
        TraceAction::Pointer(a) => format!("pointer {}", a.kind),
        TraceAction::Window { id, op } => format!("window {} {:?}", id, op),
    }
}

/// JSON for embedding in HTML: neutralises script-breaking sequences.
pub fn embed_json<T: Serialize>(v: &T) -> String {
    let mut s = serde_json::to_string(v).unwrap_or_else(|_| "{}".into());
    s = s.replace("</script", r#"\u003c/script"#);
    s = s.replace("<!--", r#"\u003c!--"#);
    s
}

fn html_escape_text(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for c in s.chars() {
        match c {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&#39;"),
            _ => out.push(c),
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Header, Op, Recorder, Res, Step};
    use deskhand_core::{Action, Api, ElementId, Engine, FakePlatform, Policy};

    #[test]
    fn embed_json_survives_huge_strings() {
        let big = "A".repeat(50_000);
        let j = embed_json(&serde_json::json!({ "x": big }));
        assert!(j.len() > 50_000);
        assert!(!j.contains("</script"));
    }

    #[test]
    fn embed_json_blocks_script_and_comment_breakouts() {
        let hostile = "</script><img src=x onerror=alert(1)><!--\u{2028}\u{2029}";
        let j = embed_json(&serde_json::json!({ "t": hostile }));
        assert!(!j.contains("</script"), "{j}");
        assert!(!j.contains("<!--"), "{j}");
        assert!(j.contains(r"\u003c/script") || j.contains("\\u003c"), "{j}");
    }

    #[test]
    fn render_html_has_csp_and_no_remote_urls() {
        let mut r = Recorder::new(Engine::new(FakePlatform::new("TextEdit"), Policy::deny(vec![])));
        r.tree("TextEdit").unwrap();
        let t = r.into_trace(Header::new("fake", Some("default"), 0));
        let html = render_html(&ViewInput::Trace(t), ViewOptions::default());
        assert!(html.contains("Content-Security-Policy"), "{html}");
        assert!(html.contains("default-src 'none'"), "{html}");
        assert!(!html.contains("http://"), "{html}");
        assert!(!html.contains("https://"), "{html}");
    }

    #[test]
    fn hostile_title_in_trace_is_not_executable() {
        let step = Step {
            i: 0,
            t_ms: 0,
            op: Op::Tree { app: "</script><img src=x onerror=alert(1)>".into() },
            result: Res::Ok(serde_json::json!({"id":"","role":"AXApplication","title":"<!--"})),
        };
        let t = Trace { header: Header::new("fake", None, 0), steps: vec![step] };
        let html = render_html(&ViewInput::Trace(t), ViewOptions { include_text: true });
        assert!(!html.contains("</script><img"), "{html}");
        assert!(html.contains(r"\u003c/script") || html.contains("\\u003c/script"), "{html}");
    }

    #[test]
    fn step_count_in_embedded_data() {
        let mut r = Recorder::new(Engine::new(FakePlatform::new("TextEdit"), Policy::deny(vec![])));
        r.tree("TextEdit").unwrap();
        r.act("TextEdit", &Action::AppendText(ElementId("0.1".into()), "x".into())).unwrap();
        r.tree("TextEdit").unwrap();
        let t = r.into_trace(Header::new("fake", Some("default"), 0));
        let html = render_html(&ViewInput::Trace(t), ViewOptions::default());
        let n = html.matches("\"i\":").count();
        assert_eq!(n, 3, "three timeline rows embedded");
    }

    #[test]
    fn a_batch_is_shown_as_its_calls_in_place_marked_with_its_batch_and_how_it_ended_and_stays_redacted() {
        use deskhand_core::BatchSummary;
        let mut r = Recorder::new(Engine::new(FakePlatform::new("TextEdit"), Policy::deny(vec![])));
        r.tree("TextEdit").unwrap();
        r.batch_begin(2, true).unwrap();
        r.act("TextEdit", &Action::AppendText(ElementId("0.1".into()), "batched-secret".into())).unwrap();
        let _ = r.act("TextEdit", &Action::Click(ElementId("9.9".into())));
        r.batch_end(&BatchSummary { planned: 2, rollback: true, ran: 2, failed_at: Some(2), not_rolled_back: vec![1], ..Default::default() }).unwrap();
        let t = r.into_trace(Header::new("fake", None, 0));
        let html = render_html(&ViewInput::Trace(t.clone()), ViewOptions::default());
        assert!(html.contains("[batch 1: call 1 of 2]") && html.contains("[batch 1: call 2 of 2]"), "{html}");
        assert!(html.contains("failed at step 2") && html.contains("not rolled back: 1"), "the first call says how the batch ended: {html}");
        assert!(!html.contains("batched-secret"), "typed text inside a batch is redacted by default: {html}");
        assert_eq!(html.matches("\"i\":").count(), 3, "a read and the batch's two calls, numbered as a replay numbers them");
        assert!(render_html(&ViewInput::Trace(t), ViewOptions { include_text: true }).contains("batched-secret"));
    }

    #[test]
    fn redaction_is_default_in_html_output() {
        let mut r = Recorder::new(Engine::new(FakePlatform::new("TextEdit"), Policy::deny(vec![])));
        r.tree("TextEdit").unwrap();
        r.act("TextEdit", &Action::AppendText(ElementId("0.1".into()), "secret".into())).unwrap();
        let t = r.into_trace(Header::new("fake", None, 0));
        let html = render_html(&ViewInput::Trace(t.clone()), ViewOptions::default());
        assert!(!html.contains("secret"), "{html}");
        assert!(html.contains("<redacted:"), "{html}");
        let html2 = render_html(&ViewInput::Trace(t), ViewOptions { include_text: true });
        assert!(html2.contains("secret"), "{html2}");
    }

    #[test]
    fn diff_add_remove_change() {
        let d = diff_lines("a\nb", "a\nc");
        assert!(d.iter().any(|x| matches!(x, DiffLine::Same { line } if line == "a")));
        assert!(d.iter().any(|x| matches!(x, DiffLine::Changed { before, after } if before == "b" && after == "c")));
        let d2 = diff_lines("x", "x\ny");
        assert!(d2.iter().any(|x| matches!(x, DiffLine::Added { line } if line == "y")));
        let d3 = diff_lines("only", "");
        assert!(d3.iter().any(|x| matches!(x, DiffLine::Removed { line } if line == "only")));
    }

    #[test]
    fn golden_small_trace_html_skeleton() {
        let mut r = Recorder::new(Engine::new(FakePlatform::new("TextEdit"), Policy::deny(vec![])));
        r.tree("TextEdit").unwrap();
        let t = r.into_trace(Header::new("fake", None, 0));
        let html = render_html(&ViewInput::Trace(t), ViewOptions::default());
        for needle in [
            "<script type=\"application/json\" id=\"data\">",
            "\"kind\":\"trace\"",
            "<ul id=\"steps\">",
            "Diff vs previous read",
            "application/json",
        ] {
            assert!(html.contains(needle), "missing {needle}");
        }
    }

    #[test]
    fn a_replay_report_is_laid_over_the_original_steps_and_adds_no_typed_text() {
        use crate::{replay_trace, ReplayOptions};
        let mut r = Recorder::new(Engine::new(FakePlatform::new("TextEdit"), Policy::deny(vec![])));
        r.tree("TextEdit").unwrap();
        r.act("TextEdit", &Action::AppendText(ElementId("0.1".into()), "secret-words".into())).unwrap();
        let t = r.into_trace(Header::new("fake", Some("default"), 0));
        // replayed where the app is gone: the run is refused at the first read, so the second step never runs
        let mut strict = Engine::new(FakePlatform::new("TextEdit"), Policy::deny(vec!["TextEdit".into()]));
        let report = replay_trace(&t, &mut strict, &ReplayOptions { speed: crate::MAX_SPEED, ..ReplayOptions::default() });
        let html = render_html_with_replay(&t, &report, ViewOptions::default());
        assert!(html.contains("\"replay\":{\"verdict\":\"refused\""), "the verdict is in the page");
        assert!(html.contains("\"status\":\"refused\"") && html.contains("\"status\":\"not_run\""), "each step has its replay status");
        assert!(!html.contains("secret-words"), "the page is redacted as usual");
        assert!(!html.contains("src=\"http"), "still offline");
        // a plain page is unchanged by the feature
        assert!(!render_html(&ViewInput::Trace(t), ViewOptions::default()).contains("\"replay\""));
    }
}