//! `deskhand view`: trace or audit log to a single self-contained HTML file.
use crate::args::{Cli, Command};
use deskhand_rpc::verify_audit_chain;
use deskhand_trace::{load_view_input, render_html, trace_looks_redacted, AuditChainBadge, ViewInput, ViewOptions};
use std::path::Path;

pub fn run_view(cli: &Cli) -> Result<(), String> {
    let Command::View { file } = &cli.command else { return Err("not a view command".into()) };
    let text = std::fs::read_to_string(file).map_err(|e| format!("cannot read {file}: {e}"))?;
    let mut input = load_view_input(&text)?;
    if cli.include_text {
        if let ViewInput::Trace(t) = &input {
            if !trace_looks_redacted(t) {
                eprintln!("warning: embedding typed text and element values; share only if you trust everyone who will open the HTML");
            }
        }
    }
    if let ViewInput::Audit { records: _, chain } = &mut input {
        let report = verify_audit_chain(Path::new(file))?;
        *chain = AuditChainBadge {
            intact: report.broken.is_none(),
            records: report.records,
            files: report.files.len(),
            last_seq: report.last_seq,
            broken: report.broken.as_ref().map(|b| b.to_string()),
        };
    }
    let html = render_html(&input, ViewOptions { include_text: cli.include_text });
    let default_out = Path::new(file).file_stem().and_then(|s| s.to_str()).map(|s| format!("{s}.html")).unwrap_or_else(|| "view.html".into());
    let out = cli.out.as_deref().unwrap_or(&default_out);
    std::fs::write(out, &html).map_err(|e| format!("cannot write {out}: {e}"))?;
    println!("{out}: wrote {} bytes (open as a local file; no network needed)", html.len());
    Ok(())
}