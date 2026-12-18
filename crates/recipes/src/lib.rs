//! Recipes: named, parameterised, reusable step sequences stored as TOML files.
//!
//! A recipe is a list of up to 20 steps in the vocabulary `run_steps` already has, for one app, with `{{name}}`
//! placeholders that are filled from typed parameters. It is not a language: it has no conditions, no loops and
//! no way to call anything, including another recipe.
//!
//! Safety rests on four rules, each with tests:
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
//!    nothing else, so the policy, the risky gate, budgets, the taint guard, the user's stop and the audit log
//!    apply exactly as they do to a single call. A recipe has no way to grant itself anything.
//! 4. **A recipe is for one app**, named in the file. A step may not name a different one.
mod builtin;
mod recipe;
mod run;
mod search;
mod template;

pub use builtin::builtin_recipes;
pub use recipe::{
    Expanded, Param, ParamKind, Recipe, RecipeError, Step, MAX_FIELD_CHARS, MAX_FILE_BYTES,
    MAX_PARAMS, MAX_STEPS, MAX_VALUE_CHARS,
};
pub use run::{run, RunResult};
pub use search::{load_file, Entry, Found, SearchPath, Source};
