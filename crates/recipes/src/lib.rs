//! Recipes: named, parameterised, reusable step sequences stored as TOML files.
//!
//! A recipe is a list of up to 20 steps in the vocabulary `run_steps` already has, for one app, with `{{name}}`
//! placeholders that are filled from typed parameters. It is not a language: it has no conditions, no loops and
//! no way to call anything, including another recipe.
//!
//! Safety rests on five rules, each with tests:
//!
//! 1. **Everything is checked before anything runs.** [`Recipe::parse`] refuses an unknown tool, an unknown field,
//!    an unknown or unused parameter, a placeholder in a place that is not data, a step for another app,
//!    recursion and more than 20 steps. It then fills the recipe in with sample values and asks `run_steps`' own
//!    checker ([`deskhand_mcp::check_steps`]) to approve the result.
//! 2. **A value is data, in a few fields only.** Placeholders are allowed in a step's `text`, `title`, menu `path`
//!    and in the `text` or `title` of an `expect`, never in `tool`, `app`, `key`, `verb`, `id`, `role`, `op`, `name`
//!    or anything else that decides what happens. The steps are filled in as a structure, never by building text
//!    and parsing it again, and a value is inserted once and never read for placeholders, so no value can add
//!    a step, change a tool or reach another app. Values are length-capped and may not carry control characters.
//! 3. **A recipe runs through `run_steps`.** [`run`] sends the filled-in steps to the backend's `run_steps` and
//!    nothing else, so whatever gates the backend has (policy, the risky gate, budgets, the taint guard, the
//!    user's stop, and a daemon's audit log) apply to each step as they do to a single call. A recipe has no way
//!    to grant itself anything or to switch a gate off. It adds no gate of its own, and a backend with none allows it.
//! 4. **A recipe names one app**, and the loader checks that no step names another. That is a check on the file, not
//!    something the engine enforces while the steps run.
//! 5. **What is printed is escaped, and project recipes are last.** Anything a recipe controls is escaped
//!    ([`safe_inline`]) before it is shown. A recipe from `./recipes` never takes the place of a built-in or
//!    user recipe (see [`SearchPath`]).
mod builtin;
mod from_trace;
mod localtime;
mod recipe;
mod record;
mod run;
mod schedule;
mod search;
mod template;
mod text;
mod trigger;

pub use builtin::builtin_recipes;
pub use from_trace::{recipe_from_trace, Converted, FromTrace};
pub use recipe::{
    check_app, Expanded, Param, ParamKind, Recipe, RecipeError, Step, MAX_FIELD_CHARS,
    MAX_FILE_BYTES, MAX_PARAMS, MAX_STEPS, MAX_VALUE_CHARS,
};
pub use localtime::{local_offset_secs, local_time_supported, At};
pub use record::{derive_recipe_name, draft_from_events, DraftRecorder, RecordedDraft};
pub use run::{run, run_with_options, RunResult};
pub use schedule::{
    check_unattended, classify, parse_duration, valid_schedule_name, Next, OnFailure, Outcome, Persisted, Schedule, State,
    MAX_SCHEDULE_BYTES,
};
pub use search::{load_file, Entry, Found, SearchPath, Source};
pub use text::{is_hidden, is_plain, safe_block, safe_inline};
pub use trigger::{Decision, TState, Trigger};
