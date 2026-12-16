//! The `workflows` plugin: record once, replay with parameters.
use deskhand_plugin_sdk::{run, PluginError};
use deskhand_plugin_workflows::{from_trace, run as run_workflow, store, KernelApi};
use deskhand_trace::Trace;
use serde_json::{json, Value};
use std::collections::BTreeMap;
use std::path::PathBuf;

fn dir() -> PathBuf {
    std::env::var_os("DESKHAND_WORKFLOWS_DIR").map(PathBuf::from).unwrap_or_else(|| PathBuf::from("workflows"))
}

fn str_arg<'a>(args: &'a Value, k: &str) -> Result<&'a str, PluginError> {
    args.get(k).and_then(Value::as_str).ok_or_else(|| PluginError::invalid(format!("missing {k}")))
}

fn string_map(v: Option<&Value>) -> Result<BTreeMap<String, String>, PluginError> {
    let Some(v) = v.filter(|v| !v.is_null()) else { return Ok(BTreeMap::new()) };
    let obj = v.as_object().ok_or_else(|| PluginError::invalid("params must be an object of strings"))?;
    obj.iter().map(|(k, v)| Ok((k.clone(), v.as_str().ok_or_else(|| PluginError::invalid("params must be strings"))?.to_string()))).collect()
}

fn main() -> std::io::Result<()> {
    run("workflows", env!("CARGO_PKG_VERSION"), |kernel, tool, args| match tool {
        "from_trace" => {
            let name = str_arg(&args, "name")?;
            let trace = Trace::from_jsonl(str_arg(&args, "trace")?).map_err(|e| PluginError::invalid(format!("bad trace: {e}")))?;
            let w = from_trace(name, &trace, &string_map(args.get("params"))?).map_err(|e| PluginError::new("invalid_input", e))?;
            store::save(&dir(), &w).map_err(|e| PluginError::new("unavailable", e))?;
            Ok(json!({"saved": w.name, "steps": w.steps.len(), "params": w.params}))
        }
        "list" => Ok(json!(store::list(&dir()))),
        "get" => store::load(&dir(), str_arg(&args, "name")?).map(|w| json!(w)).map_err(|e| PluginError::new("not_found", e)),
        "delete" => store::delete(&dir(), str_arg(&args, "name")?).map(|d| json!({"deleted": d})).map_err(PluginError::invalid),
        "run" => {
            let w = store::load(&dir(), str_arg(&args, "name")?).map_err(|e| PluginError::new("not_found", e))?;
            let report = run_workflow(&w, &string_map(args.get("params"))?, &mut KernelApi(kernel)).map_err(|(code, m)| PluginError::new(code.as_str(), m))?;
            Ok(json!(report))
        }
        other => Err(PluginError::new("not_found", format!("no tool {other:?}"))),
    })
}
