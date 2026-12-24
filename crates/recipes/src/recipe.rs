//! The recipe model: parse, validate, fill in.
use crate::template::{self, Piece};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use std::collections::{BTreeMap, BTreeSet};
use std::fmt;

/// The biggest recipe file read (bytes).
pub const MAX_FILE_BYTES: usize = 64 * 1024;
/// Steps in a recipe: the same cap as `run_steps`.
pub const MAX_STEPS: usize = deskhand_mcp::MAX_STEPS;
/// Parameters a recipe may declare.
pub const MAX_PARAMS: usize = 16;
/// The most characters one parameter value may have, whatever the recipe allows.
pub const MAX_VALUE_CHARS: usize = 2000;
/// The most characters one filled-in field may have (a template with several placeholders adds them up).
pub const MAX_FIELD_CHARS: usize = 8000;
const MAX_DESCRIPTION_CHARS: usize = 500;

/// Why a recipe, or a value for one, was refused. The text says which part and why.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RecipeError(String);

impl RecipeError {
    /// Every message is made safe to print here, once: a recipe controls much of what an error quotes (a tool
    /// name, a line of the file, a path), and a terminal obeys escape sequences.
    pub(crate) fn new(s: impl Into<String>) -> Self {
        Self(crate::text::safe_block(&s.into()))
    }
}

impl fmt::Display for RecipeError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for RecipeError {}

type Res<T> = Result<T, RecipeError>;

fn fail<T>(s: impl Into<String>) -> Res<T> {
    Err(RecipeError::new(s))
}

/// A recipe or file name: lowercase letters, digits, `-` and `_`, starting with a letter or digit. It is never
/// a path, so a name given on a command line cannot reach outside a recipe directory.
pub fn valid_recipe_name(s: &str) -> bool {
    let mut c = s.chars();
    matches!(c.next(), Some('a'..='z' | '0'..='9'))
        && s.len() <= 64
        && c.all(|c| matches!(c, 'a'..='z' | '0'..='9' | '-' | '_'))
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum ParamKind {
    String,
    Int,
    Bool,
}

impl ParamKind {
    fn name(self) -> &'static str {
        match self {
            Self::String => "string",
            Self::Int => "int",
            Self::Bool => "bool",
        }
    }
}

/// One declared parameter and the rules its values must meet.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Param {
    pub name: String,
    pub kind: ParamKind,
    pub description: String,
    /// Whether a value must be given (true unless there is a default, or the parameter is optional).
    pub required: bool,
    pub default: Option<String>,
    /// For a string: the only values allowed.
    pub choices: Vec<String>,
    /// For a string: the most characters (never above `MAX_VALUE_CHARS`).
    pub max_len: Option<usize>,
    /// For a string: every character must be one of these.
    pub allowed_chars: Option<String>,
    /// For a string: whether a value may hold newlines and tabs. Off unless the recipe says so, because a
    /// newline in text a step types presses Return and a tab moves to the next field.
    pub multiline: bool,
    /// For an int: the bounds, inclusive.
    pub min: Option<i64>,
    pub max: Option<i64>,
}

impl Param {
    /// Check one value against this parameter's rules and return the text to put in. Whether a newline is
    /// acceptable depends on the field it goes into, which is checked where it is used.
    pub fn check(&self, value: &str) -> Result<String, String> {
        let cap = self.max_len.unwrap_or(MAX_VALUE_CHARS).min(MAX_VALUE_CHARS);
        let n = value.chars().count();
        if n > cap {
            return Err(format!(
                "`{}` is {n} characters; the limit is {cap}",
                self.name
            ));
        }
        if self.kind == ParamKind::String && !self.multiline && value.contains(['\n', '\t']) {
            return Err(format!(
                "`{}` must be one line (no newline or tab); the recipe can allow several lines with `multiline = true` on the parameter",
                self.name
            ));
        }
        if value
            .chars()
            .any(|c| c.is_control() && c != '\n' && c != '\t')
        {
            return Err(format!(
                "`{}` contains a control character (only a newline and a tab are allowed)",
                self.name
            ));
        }
        match self.kind {
            ParamKind::String => {
                if !self.choices.is_empty() && !self.choices.iter().any(|c| c == value) {
                    return Err(format!(
                        "`{}` must be one of: {}",
                        self.name,
                        self.choices.join(", ")
                    ));
                }
                if let Some(ok) = &self.allowed_chars {
                    if let Some(bad) = value.chars().find(|c| !ok.contains(*c)) {
                        return Err(format!(
                            "`{}` may only use the characters {ok:?}; {bad:?} is not one",
                            self.name
                        ));
                    }
                }
                Ok(value.to_string())
            }
            ParamKind::Int => {
                let v: i64 = value.parse().map_err(|_| {
                    format!(
                        "`{}` must be a whole number (got {})",
                        self.name,
                        shown(value)
                    )
                })?;
                if self.min.is_some_and(|m| v < m) || self.max.is_some_and(|m| v > m) {
                    return Err(format!(
                        "`{}` must be between {} and {} (got {v})",
                        self.name,
                        self.min.map_or("-inf".into(), |m| m.to_string()),
                        self.max.map_or("inf".into(), |m| m.to_string())
                    ));
                }
                Ok(v.to_string())
            }
            ParamKind::Bool => match value {
                "true" | "false" => Ok(value.to_string()),
                _ => Err(format!(
                    "`{}` must be true or false (got {})",
                    self.name,
                    shown(value)
                )),
            },
        }
    }

    /// A value that passes `check`, for trying a recipe out at load time.
    fn sample(&self) -> String {
        if let Some(d) = &self.default {
            return d.clone();
        }
        match self.kind {
            ParamKind::Bool => "true".into(),
            ParamKind::Int => 0i64
                .clamp(self.min.unwrap_or(i64::MIN), self.max.unwrap_or(i64::MAX))
                .to_string(),
            ParamKind::String => self
                .choices
                .first()
                .cloned()
                .or_else(|| {
                    self.allowed_chars
                        .as_ref()
                        .and_then(|a| a.chars().next())
                        .map(String::from)
                })
                .unwrap_or_else(|| "x".into()),
        }
    }
}

/// A short, safe way to show a rejected value in a message.
fn shown(v: &str) -> String {
    let s = crate::text::safe_inline(&v.chars().take(40).collect::<String>());
    if v.chars().count() > 40 {
        format!("\"{s}...\"")
    } else {
        format!("\"{s}\"")
    }
}

fn is_false(b: &bool) -> bool {
    !*b
}

/// One step as written in the file: the tool, optional `when` bool parameter guard, optional `risky` flag,
/// and its arguments with placeholders still in them.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Step {
    pub tool: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub when: Option<String>,
    #[serde(default, skip_serializing_if = "is_false")]
    pub risky: bool,
    pub fields: Map<String, Value>,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Recipe {
    pub name: String,
    pub description: String,
    pub app: String,
    pub params: Vec<Param>,
    pub steps: Vec<Step>,
}

/// The steps with every placeholder filled in, ready for `run_steps`.
#[derive(Debug, Clone, PartialEq)]
pub struct Expanded {
    pub app: String,
    pub steps: Vec<Value>,
}

impl Expanded {
    /// The (1-based) steps that will run marked `risky`: a step that saves, sends or removes something. `recipe run` needs
    /// `--allow-risky` for them, an unattended run refuses them, and `run_steps` judges each against the risky gate.
    pub fn risky_steps(&self) -> Vec<usize> {
        self.steps
            .iter()
            .enumerate()
            .filter(|(_, s)| s.get("risky").and_then(Value::as_bool) == Some(true))
            .map(|(i, _)| i + 1)
            .collect()
    }

    /// The arguments for a `run_steps` call. `dry_run` asks `run_steps` itself for the plan.
    pub fn run_steps_arguments(&self, dry_run: bool) -> Value {
        self.run_steps_arguments_with(dry_run, false)
    }

    /// Like [`Expanded::run_steps_arguments`], optionally asking `run_steps` for the app's state afterwards.
    pub fn run_steps_arguments_with(&self, dry_run: bool, return_state: bool) -> Value {
        let mut v = serde_json::json!({"app": self.app, "steps": self.steps});
        if dry_run {
            v["dry_run"] = Value::Bool(true);
        }
        if return_state {
            v["return_state"] = Value::Bool(true);
        }
        v
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RawRecipe {
    name: String,
    description: String,
    app: String,
    #[serde(default)]
    params: BTreeMap<String, RawParam>,
    #[serde(default)]
    steps: Vec<Map<String, Value>>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RawParam {
    #[serde(rename = "type")]
    kind: Option<String>,
    description: Option<String>,
    required: Option<bool>,
    default: Option<Value>,
    choices: Option<Vec<String>>,
    max_len: Option<usize>,
    allowed_chars: Option<String>,
    multiline: Option<bool>,
    min: Option<i64>,
    max: Option<i64>,
}

/// Tools that are not recipe steps because they would make a recipe run more than the steps it lists.
const RECURSIVE: [&str; 5] = ["run_steps", "recipe", "run_recipe", "include", "call"];
/// Fields a batch owns, so a step may not set them: the person asks for a dry run, not the recipe.
const BATCH_FIELDS: [&str; 3] = ["dry_run", "return_state", "state_mode"];

/// The arguments each tool takes in a recipe (besides `tool` and `app`). Everything run_steps accepts for the
/// tool, and nothing it ignores.
fn tool_fields(tool: &str) -> &'static [&'static str] {
    match tool {
        "press" => &["id", "role", "title", "expect", "settle_ms"],
        "append_text" | "set_value" => &["id", "role", "title", "text", "expect", "settle_ms"],
        "type_text" => &["text", "expect", "settle_ms"],
        "type_secret" => &["name", "expect", "settle_ms"],
        "press_key" => &["key", "expect", "settle_ms"],
        "perform" => &["id", "role", "title", "verb", "start", "length", "expect", "settle_ms"],
        "menu_action" => &["path"],
        "launch_app" => &["activate"],
        "undo" | "activate_app" => &[],
        "click_at" | "hover" | "drag" | "scroll" => &[
            "x",
            "y",
            "id",
            "to_x",
            "to_y",
            "to_id",
            "button",
            "count",
            "dx",
            "dy",
            "unit",
            "rx",
            "ry",
            "margin",
            "to_rx",
            "to_ry",
            "to_margin",
        ],
        "manage_window" => &["id", "op", "x", "y", "w", "h"],
        _ => &[],
    }
}

/// Whether a placeholder may stand at this place in a step: the step's `text` or `title`, a menu `path` title,
/// and the `text` or `title` an `expect` looks for. Nowhere else, so a value never decides which tool, key,
/// verb, element id, role, window operation or secret a step uses.
fn is_data_field(path: &[String]) -> bool {
    match path {
        [k] => k == "text" || k == "title",
        [k, i] => k == "path" && i == "[]",
        [e, _, k] => e == "expect" && (k == "text" || k == "title"),
        _ => false,
    }
}

fn describe_path(path: &[String]) -> String {
    path.join(".").replace(".[]", "[]")
}

impl Recipe {
    /// Read and check a recipe. Nothing here touches an app.
    pub fn parse(text: &str) -> Res<Recipe> {
        if text.len() > MAX_FILE_BYTES {
            return fail(format!(
                "recipe is too large ({} bytes; the limit is {MAX_FILE_BYTES})",
                text.len()
            ));
        }
        let raw: RawRecipe = toml::from_str(text)
            .map_err(|e| RecipeError::new(format!("not a valid recipe (TOML): {e}")))?;
        if !valid_recipe_name(&raw.name) {
            return fail(format!("recipe name {:?} is not a name: use 1 to 64 lowercase letters, digits, `-` or `_`, starting with a letter or digit", raw.name));
        }
        if raw.description.trim().is_empty()
            || raw.description.chars().count() > MAX_DESCRIPTION_CHARS
            || !crate::text::is_plain(&raw.description)
        {
            return fail(format!(
                "`description` is 1 to {MAX_DESCRIPTION_CHARS} characters of plain text on one line (no control or invisible characters)"
            ));
        }
        check_app(&raw.app)?;
        if raw.params.len() > MAX_PARAMS {
            return fail(format!(
                "a recipe has at most {MAX_PARAMS} parameters (got {})",
                raw.params.len()
            ));
        }
        let params = raw
            .params
            .into_iter()
            .map(|(name, p)| build_param(name, p))
            .collect::<Res<Vec<_>>>()?;
        if raw.steps.is_empty() || raw.steps.len() > MAX_STEPS {
            return fail(format!(
                "a recipe has between 1 and {MAX_STEPS} steps (got {})",
                raw.steps.len()
            ));
        }
        let declared: BTreeSet<&str> = params.iter().map(|p| p.name.as_str()).collect();
        let mut used = Usage::default();
        let mut steps = vec![];
        for (i, s) in raw.steps.into_iter().enumerate() {
            steps.push(check_step(i + 1, s, &raw.app, &declared, &mut used)?);
        }
        for (name, place) in &used.selectors {
            if params
                .iter()
                .any(|p| &p.name == name && p.choices.is_empty())
            {
                return fail(format!("parameter `{name}` is used in {place}, which picks what is acted on, so it must declare `choices` (the fixed list of values it may take)"));
            }
        }
        for name in &used.whens {
            if params
                .iter()
                .any(|p| &p.name == name && p.kind != ParamKind::Bool)
            {
                return fail(format!("parameter `{name}` is used in `when`, so its type must be `bool`"));
            }
        }
        if let Some(p) = params
            .iter()
            .find(|p| !used.names.contains(p.name.as_str()))
        {
            return fail(format!("parameter `{}` is declared but no step uses it (write `{{{{{}}}}}` where it goes, or remove it)", p.name, p.name));
        }
        let recipe = Recipe {
            name: raw.name,
            description: raw.description,
            app: raw.app,
            params,
            steps,
        };
        // fill it in with sample values and let run_steps' own checker judge each step: "valid here" means "valid there"
        let sample: BTreeMap<String, String> = recipe
            .params
            .iter()
            .map(|p| (p.name.clone(), p.sample()))
            .collect();
        recipe
            .expand(&sample)
            .map_err(|e| RecipeError::new(format!("the recipe is not valid as written: {e}")))?;
        if !used.whens.is_empty() {
            for val in ["false", "true"] {
                let mut branch = sample.clone();
                for w in &used.whens {
                    branch.insert(w.clone(), val.to_string());
                }
                recipe
                    .expand(&branch)
                    .map_err(|e| RecipeError::new(format!("the recipe is not valid when `{}`: {e}", val)))?;
            }
        }
        Ok(recipe)
    }

    /// Fill in the parameters. Every value is checked against its parameter's rules, a missing required value or an
    /// unknown name is an error, and the result must pass `run_steps`' own check. Nothing is run.
    pub fn expand(&self, given: &BTreeMap<String, String>) -> Res<Expanded> {
        if let Some(k) = given
            .keys()
            .find(|k| !self.params.iter().any(|p| &p.name == *k))
        {
            let known = if self.params.is_empty() {
                "it takes none".to_string()
            } else {
                format!(
                    "it takes: {}",
                    self.params
                        .iter()
                        .map(|p| p.name.as_str())
                        .collect::<Vec<_>>()
                        .join(", ")
                )
            };
            return fail(format!(
                "`{}` has no parameter named `{k}` ({known})",
                self.name
            ));
        }
        let mut values = BTreeMap::new();
        for p in &self.params {
            let v = match given.get(&p.name).or(p.default.as_ref()) {
                Some(v) => v.clone(),
                None if p.required => {
                    return fail(format!(
                        "missing required parameter `{}`{}",
                        p.name,
                        if p.description.is_empty() {
                            String::new()
                        } else {
                            format!(" ({})", p.description)
                        }
                    ))
                }
                None => String::new(),
            };
            values.insert(p.name.as_str(), p.check(&v).map_err(RecipeError::new)?);
        }
        let mut steps = vec![];
        for (i, s) in self.steps.iter().enumerate() {
            if s.when
                .as_ref()
                .is_some_and(|w| values.get(w.as_str()).is_some_and(|v| v == "false"))
            {
                continue;
            }
            let mut fields = Map::new();
            fields.insert("tool".into(), Value::String(s.tool.clone()));
            for (k, v) in &s.fields {
                fields.insert(
                    k.clone(),
                    fill(v, &mut vec![k.clone()], &values).map_err(|e| {
                        RecipeError::new(format!("step {} ({}): {e}", i + 1, s.tool))
                    })?,
                );
            }
            let mut expanded = Value::Object(fields);
            let template = Value::Object(
                std::iter::once(("tool".to_string(), Value::String(s.tool.clone())))
                    .chain(s.fields.clone())
                    .collect(),
            );
            if !same_shape(&template, &expanded, &mut vec![]) {
                return fail(format!(
                    "step {} ({}) changed shape when filled in; refusing to run (this is a bug)",
                    i + 1,
                    s.tool
                ));
            }
            if s.risky {
                if let Some(obj) = expanded.as_object_mut() {
                    obj.insert("risky".into(), Value::Bool(true));
                }
            }
            steps.push(expanded);
        }
        deskhand_mcp::check_steps(Some(&self.app), &steps).map_err(|e| {
            RecipeError::new(format!(
                "{e} (after filling in the parameters). Nothing was run."
            ))
        })?;
        Ok(Expanded {
            app: self.app.clone(),
            steps,
        })
    }

    /// The recipe as text for a person: what it is, its parameters, and its steps with placeholders as written.
    pub fn render(&self) -> String {
        let mut s = format!(
            "{}  (app: {})\n{}\n",
            self.name,
            self.app,
            self.description.trim()
        );
        if self.params.is_empty() {
            s.push_str("\nparameters: none\n");
        } else {
            s.push_str("\nparameters:\n");
            for p in &self.params {
                let mut rules = vec![
                    p.kind.name().to_string(),
                    if p.required {
                        "required".into()
                    } else {
                        format!("default {}", shown(p.default.as_deref().unwrap_or("")))
                    },
                ];
                if !p.choices.is_empty() {
                    rules.push(format!("one of {}", p.choices.join("|")));
                }
                if let Some(n) = p.max_len {
                    rules.push(format!("at most {n} characters"));
                }
                if let Some(a) = &p.allowed_chars {
                    rules.push(format!("characters {a:?}"));
                }
                if p.multiline {
                    rules.push("several lines allowed".into());
                }
                if let (Some(a), Some(b)) = (p.min, p.max) {
                    rules.push(format!("{a} to {b}"));
                } else if let Some(a) = p.min {
                    rules.push(format!("at least {a}"));
                } else if let Some(b) = p.max {
                    rules.push(format!("at most {b}"));
                }
                s.push_str(&format!(
                    "  {} ({}){}\n",
                    p.name,
                    rules.join(", "),
                    if p.description.is_empty() {
                        String::new()
                    } else {
                        format!(": {}", p.description)
                    }
                ));
            }
        }
        s.push_str("\nsteps:\n");
        for (i, st) in self.steps.iter().enumerate() {
            let args: Vec<String> = st.fields.iter().map(|(k, v)| format!("{k}={v}")).collect();
            let mut tags = String::new();
            if let Some(w) = &st.when {
                tags.push_str(&format!(" [when {w}]"));
            }
            if st.risky {
                tags.push_str(" [risky]");
            }
            s.push_str(&format!(
                "  {}. {}{}{}{tags}\n",
                i + 1,
                st.tool,
                if args.is_empty() { "" } else { " " },
                args.join(" ")
            ));
        }
        // a last pass over everything: nothing a recipe controls reaches the terminal unescaped
        crate::text::safe_block(&s)
    }
}

pub fn check_app(app: &str) -> Res<()> {
    if app.contains("{{") || app.contains("}}") {
        return fail(
            "`app` cannot contain `{{`: the app is fixed in the recipe and is never a parameter",
        );
    }
    if app.trim().is_empty()
        || app.chars().count() > 100
        || !crate::text::is_plain(app)
        || app.starts_with('-')
        || app.contains('/')
        || app.contains('\\')
    {
        return fail(format!("`app` {app:?} is not an app name (1 to 100 characters, no path separators, not starting with `-`)"));
    }
    Ok(())
}

fn build_param(name: String, p: RawParam) -> Res<Param> {
    if !template::valid_param_name(&name) {
        return fail(format!("parameter name {name:?} is not a name (a lowercase letter, then lowercase letters, digits or `_`, at most 32)"));
    }
    let kind = match p.kind.as_deref().unwrap_or("string") {
        "string" => ParamKind::String,
        "int" => ParamKind::Int,
        "bool" => ParamKind::Bool,
        other => {
            return fail(format!(
                "parameter `{name}`: unknown type {other:?} (string, int or bool)"
            ))
        }
    };
    let on = |what: &str, ok: bool, only: &str| {
        if ok {
            Ok(())
        } else {
            fail(format!(
                "parameter `{name}`: `{what}` only applies to {only}"
            ))
        }
    };
    on(
        "choices",
        p.choices.is_none() || kind == ParamKind::String,
        "a string",
    )?;
    on(
        "max_len",
        p.max_len.is_none() || kind == ParamKind::String,
        "a string",
    )?;
    on(
        "allowed_chars",
        p.allowed_chars.is_none() || kind == ParamKind::String,
        "a string",
    )?;
    on(
        "multiline",
        p.multiline.is_none() || kind == ParamKind::String,
        "a string",
    )?;
    on("min", p.min.is_none() || kind == ParamKind::Int, "an int")?;
    on("max", p.max.is_none() || kind == ParamKind::Int, "an int")?;
    if let Some(n) = p.max_len {
        if n == 0 || n > MAX_VALUE_CHARS {
            return fail(format!(
                "parameter `{name}`: `max_len` is 1 to {MAX_VALUE_CHARS} (got {n})"
            ));
        }
    }
    if let (Some(a), Some(b)) = (p.min, p.max) {
        if a > b {
            return fail(format!(
                "parameter `{name}`: `min` {a} is greater than `max` {b}"
            ));
        }
    }
    // everything a person will be shown (`show`, `list`, an error) is plain text: no control or invisible characters
    let description = p.description.unwrap_or_default();
    if !crate::text::is_plain(&description) || description.chars().count() > MAX_DESCRIPTION_CHARS {
        return fail(format!("parameter `{name}`: `description` is up to {MAX_DESCRIPTION_CHARS} characters of plain text on one line (no control or invisible characters)"));
    }
    if p.choices
        .iter()
        .flatten()
        .any(|c| !crate::text::is_plain(c) || c.chars().count() > MAX_VALUE_CHARS)
    {
        return fail(format!(
            "parameter `{name}`: `choices` are plain text without control or invisible characters"
        ));
    }
    if p.allowed_chars
        .as_deref()
        .is_some_and(|a| !crate::text::is_plain(a))
    {
        return fail(format!("parameter `{name}`: `allowed_chars` is plain text without control or invisible characters"));
    }
    let choices_given = p.choices.is_some();
    let choices = p.choices.unwrap_or_default();
    if choices_given && choices.is_empty() {
        return fail(format!("parameter `{name}`: `choices` is empty"));
    }
    let default = match p.default {
        None => None,
        Some(Value::String(s)) => Some(s),
        Some(Value::Number(n)) => Some(n.to_string()),
        Some(Value::Bool(b)) => Some(b.to_string()),
        Some(_) => {
            return fail(format!(
                "parameter `{name}`: `default` is a string, a number or true/false"
            ))
        }
    };
    if p.required == Some(true) && default.is_some() {
        return fail(format!(
            "parameter `{name}` is `required` and has a `default`: pick one"
        ));
    }
    if default.is_none()
        && p.required == Some(false)
        && (kind != ParamKind::String || !choices.is_empty())
    {
        return fail(format!(
            "parameter `{name}` is optional, so it needs a `default`"
        ));
    }
    let param = Param {
        required: default.is_none() && p.required != Some(false),
        name,
        kind,
        description,
        default,
        choices,
        max_len: p.max_len,
        allowed_chars: p.allowed_chars,
        multiline: p.multiline.unwrap_or(false),
        min: p.min,
        max: p.max,
    };
    if param.default.as_deref().is_some_and(|d| {
        d.chars()
            .any(|c| crate::text::is_hidden(c) && c != '\n' && c != '\t')
    }) {
        return fail(format!(
            "default of `{}` has a control or invisible character",
            param.name
        ));
    }
    if let Some(d) = &param.default {
        param
            .check(d)
            .map_err(|e| RecipeError::new(format!("default of {e}")))?;
    }
    Ok(param)
}

/// Which parameters the steps use, and which of them pick what is acted on.
#[derive(Default)]
struct Usage {
    names: BTreeSet<String>,
    /// parameter name -> where it picks something (a menu path, a title)
    selectors: BTreeMap<String, String>,
    /// bool parameter names used in `when`
    whens: BTreeSet<String>,
}

impl Usage {
    fn mark(&mut self, name: String, path: &[String]) {
        if is_selector_field(path) {
            self.selectors
                .entry(name.clone())
                .or_insert_with(|| format!("`{}`", describe_path(path)));
        }
        self.names.insert(name);
    }
}

/// Fields that choose which element or menu item is acted on (as opposed to text that is typed or looked for).
fn is_selector_field(path: &[String]) -> bool {
    match path {
        [k] => k == "title",
        [k, i] => k == "path" && i == "[]",
        [e, _, k] => e == "expect" && k == "title",
        _ => false,
    }
}

/// Check one step's shape and its placeholders (never its meaning: `run_steps`' checker does that).
fn check_step(
    n: usize,
    mut s: Map<String, Value>,
    recipe_app: &str,
    declared: &BTreeSet<&str>,
    used: &mut Usage,
) -> Res<Step> {
    let tool = match s.remove("tool") {
        Some(Value::String(t)) => t,
        Some(_) => return fail(format!("step {n}: `tool` must be text")),
        None => return fail(format!("step {n} has no `tool`")),
    };
    if tool.contains("{{") || tool.contains("}}") {
        return fail(format!("step {n}: `tool` cannot contain `{{{{`: the tool is fixed in the recipe and is never a parameter"));
    }
    if RECURSIVE.contains(&tool.as_str()) {
        return fail(format!("step {n}: `{tool}` cannot be used in a recipe: a recipe runs through run_steps and cannot call it or another recipe (no recursion)"));
    }
    if !deskhand_mcp::STEP_TOOLS.contains(&tool.as_str()) {
        return fail(format!(
            "step {n}: `{tool}` cannot be used in a recipe (allowed: {})",
            deskhand_mcp::STEP_TOOLS.join(", ")
        ));
    }
    if let Some(v) = s.remove("app") {
        match v.as_str() {
            Some(a) if a == recipe_app => {}
            Some(a) if a.contains("{{") || a.contains("}}") => return fail(format!("step {n}: `app` cannot contain `{{{{`: the app is fixed in the recipe and is never a parameter")),
            Some(a) => return fail(format!("step {n}: `app` is {a:?} but this recipe is for {recipe_app:?}: a recipe works on one app")),
            None => return fail(format!("step {n}: `app` must be text")),
        }
    }
    let when = match s.remove("when") {
        None => None,
        Some(Value::String(w)) => {
            if w.contains("{{") || w.contains("}}") {
                return fail(format!("step {n} ({tool}): `when` is a parameter name, not a `{{{{...}}}}` placeholder"));
            }
            if !declared.contains(w.as_str()) {
                return fail(format!("step {n} ({tool}): `when` names `{w}` but the recipe declares no parameter `{w}`"));
            }
            used.whens.insert(w.clone());
            used.names.insert(w.clone());
            Some(w)
        }
        Some(_) => return fail(format!("step {n} ({tool}): `when` must be a bool parameter name")),
    };
    let risky = match s.remove("risky") {
        None => false,
        Some(Value::Bool(b)) => b,
        Some(_) => return fail(format!("step {n} ({tool}): `risky` must be true or false")),
    };
    let allowed = tool_fields(&tool);
    for k in s.keys() {
        if BATCH_FIELDS.contains(&k.as_str()) {
            return fail(format!("step {n} ({tool}): `{k}` is not allowed in a recipe step: the person asks for a dry run (`recipe run --dry-run`), a recipe cannot"));
        }
        if !allowed.contains(&k.as_str()) {
            return fail(format!(
                "step {n} ({tool}): unknown field `{k}` (this tool takes: {})",
                if allowed.is_empty() {
                    "no arguments".to_string()
                } else {
                    allowed.join(", ")
                }
            ));
        }
    }
    for (k, v) in &s {
        scan(n, &tool, v, &mut vec![k.clone()], declared, used)?;
    }
    Ok(Step {
        tool,
        when,
        risky,
        fields: s,
    })
}

/// Walk a step's values: a placeholder must stand in a data field and name a declared parameter.
fn scan(
    n: usize,
    tool: &str,
    v: &Value,
    path: &mut Vec<String>,
    declared: &BTreeSet<&str>,
    used: &mut Usage,
) -> Res<()> {
    match v {
        Value::String(s) => {
            if !s.contains("{{") && !s.contains("}}") {
                return Ok(());
            }
            if !is_data_field(path) {
                return fail(format!("step {n} ({tool}): `{}` cannot contain a parameter: placeholders are only for a step's `text` or `title`, a menu `path` title, and an `expect`'s `text` or `title`; everything that decides what happens is written out in the recipe", describe_path(path)));
            }
            for piece in template::parse(s).map_err(|e| {
                RecipeError::new(format!("step {n} ({tool}): `{}`: {e}", describe_path(path)))
            })? {
                if let Piece::Param(p) = piece {
                    if !declared.contains(p.as_str()) {
                        return fail(format!("step {n} ({tool}): `{}` uses `{{{{{p}}}}}` but the recipe declares no parameter `{p}`", describe_path(path)));
                    }
                    used.mark(p, path);
                }
            }
            Ok(())
        }
        Value::Array(a) => {
            for x in a {
                path.push("[]".into());
                scan(n, tool, x, path, declared, used)?;
                path.pop();
            }
            Ok(())
        }
        Value::Object(m) => {
            for (k, x) in m {
                path.push(k.clone());
                scan(n, tool, x, path, declared, used)?;
                path.pop();
            }
            Ok(())
        }
        _ => Ok(()),
    }
}

/// A step value with its placeholders replaced. Only data fields are touched, and each value is put in once and
/// never read again, so a value that looks like a placeholder stays text.
fn fill(
    v: &Value,
    path: &mut Vec<String>,
    values: &BTreeMap<&str, String>,
) -> Result<Value, String> {
    match v {
        Value::String(s) if is_data_field(path) && s.contains("{{") => {
            let mut out = String::new();
            for piece in template::parse(s)? {
                match piece {
                    Piece::Lit(t) => out.push_str(&t),
                    Piece::Param(name) => {
                        let value = values
                            .get(name.as_str())
                            .ok_or_else(|| format!("no value for `{name}`"))?;
                        if value.contains('\n') && path.last().map(String::as_str) != Some("text") {
                            return Err(format!("the value of `{name}` has a newline, which `{}` cannot hold (only `text` can)", describe_path(path)));
                        }
                        out.push_str(value);
                    }
                }
            }
            if out.chars().count() > MAX_FIELD_CHARS {
                return Err(format!("`{}` is too long once filled in ({} characters; the limit is {MAX_FIELD_CHARS})", describe_path(path), out.chars().count()));
            }
            Ok(Value::String(out))
        }
        Value::Array(a) => a
            .iter()
            .map(|x| {
                path.push("[]".into());
                let r = fill(x, path, values);
                path.pop();
                r
            })
            .collect::<Result<Vec<_>, _>>()
            .map(Value::Array),
        Value::Object(m) => m
            .iter()
            .map(|(k, x)| {
                path.push(k.clone());
                let r = fill(x, path, values).map(|y| (k.clone(), y));
                path.pop();
                r
            })
            .collect::<Result<Map<_, _>, _>>()
            .map(Value::Object),
        other => Ok(other.clone()),
    }
}

/// Whether `e` is `t` with only data fields' text changed: the same keys, lengths, tool and kinds of value
/// everywhere. A last line of defence: `fill` cannot change a shape, and this fails the run if it ever does.
fn same_shape(t: &Value, e: &Value, path: &mut Vec<String>) -> bool {
    match (t, e) {
        (Value::String(a), Value::String(b)) => a == b || is_data_field(path),
        (Value::Array(a), Value::Array(b)) => {
            a.len() == b.len()
                && a.iter().zip(b).all(|(x, y)| {
                    path.push("[]".into());
                    let r = same_shape(x, y, path);
                    path.pop();
                    r
                })
        }
        (Value::Object(a), Value::Object(b)) => {
            a.len() == b.len()
                && a.iter().all(|(k, x)| {
                    b.get(k).is_some_and(|y| {
                        path.push(k.clone());
                        let r = same_shape(x, y, path);
                        path.pop();
                        r
                    })
                })
        }
        (a, b) => a == b,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn the_shape_check_fails_when_a_tool_a_key_or_a_fixed_field_changes() {
        let t = json!({"tool": "type_text", "text": "{{a}}", "expect": {"value_contains": {"role": "AXTextArea", "text": "{{a}}"}}});
        let mut e = json!({"tool": "type_text", "text": "hi", "expect": {"value_contains": {"role": "AXTextArea", "text": "hi"}}});
        assert!(same_shape(&t, &e, &mut vec![]));
        for tamper in [
            |v: &mut Value| v["tool"] = json!("press"),
            |v: &mut Value| v["id"] = json!("0.1"),
            |v: &mut Value| v["expect"]["value_contains"]["role"] = json!("AXButton"),
            |v: &mut Value| {
                v.as_object_mut().unwrap().remove("text");
            },
            |v: &mut Value| v["text"] = json!(5),
        ] {
            let mut bad = e.clone();
            tamper(&mut bad);
            assert!(!same_shape(&t, &bad, &mut vec![]), "{bad}");
        }
        e["text"] = json!("{{a}}"); // a placeholder left in is still the same shape (and is caught by the tests that look for it)
        assert!(same_shape(&t, &e, &mut vec![]));
    }

    #[test]
    fn data_fields_are_exactly_the_documented_ones() {
        let p = |s: &[&str]| s.iter().map(|x| x.to_string()).collect::<Vec<_>>();
        assert!(
            is_data_field(&p(&["text"]))
                && is_data_field(&p(&["title"]))
                && is_data_field(&p(&["path", "[]"]))
        );
        assert!(
            is_data_field(&p(&["expect", "value_contains", "text"]))
                && is_data_field(&p(&["expect", "element_exists", "title"]))
        );
        for no in [
            &["key"][..],
            &["verb"],
            &["id"],
            &["role"],
            &["op"],
            &["name"],
            &["tool"],
            &["app"],
            &["expect", "value_contains", "role"],
            &["expect", "value_contains", "id"],
            &["path"],
            &["text", "x"],
        ] {
            assert!(!is_data_field(&p(no)), "{no:?}");
        }
    }
}
