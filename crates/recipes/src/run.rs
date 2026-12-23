//! Running a recipe: fill it in, then hand the steps to `run_steps`.
use crate::recipe::{Recipe, RecipeError};
use deskhand_mcp::Backend;
use std::collections::BTreeMap;

/// What `run_steps` answered.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RunResult {
    pub text: String,
    pub is_error: bool,
}

/// Run `recipe` with these parameter values on `backend`, or (with `dry_run`) ask for the plan and run nothing.
///
/// The only thing sent is a single `run_steps` call, so each step meets whatever gates the backend has, exactly as
/// a call made one at a time would, and a refusal at one step stops the rest. That is all this promises: an engine
/// started with no policy and no gates, as `deskhand recipe run` does when it is given no flags, allows everything,
/// and an in-process engine has no audit log (a daemon does). A value that breaks a rule is an `Err` before
/// anything is sent.
pub fn run<B: Backend>(
    backend: &mut B,
    recipe: &Recipe,
    given: &BTreeMap<String, String>,
    dry_run: bool,
) -> Result<RunResult, RecipeError> {
    run_with_options(backend, recipe, given, dry_run, false)
}

/// Like [`run`], with `return_state` requesting the app's UI tree after the final step (ignored on `dry_run`).
pub fn run_with_options<B: Backend>(
    backend: &mut B,
    recipe: &Recipe,
    given: &BTreeMap<String, String>,
    dry_run: bool,
    return_state: bool,
) -> Result<RunResult, RecipeError> {
    let expanded = recipe.expand(given)?;
    let r = backend
        .tool_call(
            "run_steps",
            &expanded.run_steps_arguments_with(dry_run, return_state),
        )
        .ok_or_else(|| {
            RecipeError::new("this server has no run_steps, which recipes run through")
        })?;
    Ok(RunResult {
        text: r.text,
        is_error: r.is_error,
    })
}
