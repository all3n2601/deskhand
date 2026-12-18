//! Where recipes live: a search path of directories, then the ones built into the binary.
use crate::builtin::builtin_recipes;
use crate::recipe::{valid_recipe_name, Recipe, RecipeError, MAX_FILE_BYTES};
use std::fmt;
use std::path::{Path, PathBuf};

/// Where a recipe came from, in the order they are searched.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Source {
    /// A directory given with `--recipe-dir`.
    Given,
    /// `./recipes`.
    Project,
    /// `~/.config/deskhand/recipes`.
    User,
    /// Built into the binary.
    BuiltIn,
}

impl fmt::Display for Source {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::Given => "--recipe-dir",
            Self::Project => "project",
            Self::User => "user",
            Self::BuiltIn => "built-in",
        })
    }
}

/// A recipe that was found, and where.
#[derive(Debug, Clone)]
pub struct Found {
    pub recipe: Recipe,
    pub source: Source,
    /// The file (none for a built-in).
    pub path: Option<PathBuf>,
}

/// One row of `recipe list`: a recipe, or a file that should have been one.
#[derive(Debug, Clone)]
pub struct Entry {
    pub name: String,
    pub source: Source,
    pub path: Option<PathBuf>,
    pub description: String,
    pub app: String,
    /// Why the file is not a usable recipe.
    pub problem: Option<String>,
    /// Hidden by a recipe of the same name earlier in the search path.
    pub shadowed: bool,
}

/// The directories searched, in order, and whether the built-ins come last.
#[derive(Debug, Clone)]
pub struct SearchPath {
    dirs: Vec<(Source, PathBuf)>,
    builtin: bool,
}

impl SearchPath {
    pub fn new(
        given: Vec<PathBuf>,
        project: Option<PathBuf>,
        user: Option<PathBuf>,
        builtin: bool,
    ) -> Self {
        let mut dirs: Vec<(Source, PathBuf)> =
            given.into_iter().map(|d| (Source::Given, d)).collect();
        dirs.extend(project.map(|d| (Source::Project, d)));
        dirs.extend(user.map(|d| (Source::User, d)));
        Self { dirs, builtin }
    }

    /// The path `deskhand recipe` uses: any `--recipe-dir`s, then `./recipes`, then
    /// `<home>/.config/deskhand/recipes` (when there is a home), then the built-ins.
    pub fn standard(given: Vec<PathBuf>, home: Option<&Path>) -> Self {
        Self::new(
            given,
            Some(PathBuf::from("recipes")),
            home.map(|h| h.join(".config").join("deskhand").join("recipes")),
            true,
        )
    }

    pub fn dirs(&self) -> &[(Source, PathBuf)] {
        &self.dirs
    }

    /// Find a recipe by name: the first directory that has `<name>.toml`, else a built-in. A file that is there
    /// but broken is an error, not a reason to use a later one: you would not be running what you can see.
    pub fn find(&self, name: &str) -> Result<Found, RecipeError> {
        if !valid_recipe_name(name) {
            return Err(RecipeError::new(format!("{name:?} is not a recipe name: use lowercase letters, digits, `-` or `_` (a recipe name is never a path; use `recipe validate <file>` for a file)")));
        }
        for (source, dir) in &self.dirs {
            let path = dir.join(format!("{name}.toml"));
            if path.is_file() {
                let recipe = load_file(&path)?;
                if recipe.name != name {
                    return Err(RecipeError::new(format!("{}: the file is named {name}.toml but the recipe inside is called {:?}: rename one so they match", path.display(), recipe.name)));
                }
                return Ok(Found {
                    recipe,
                    source: *source,
                    path: Some(path),
                });
            }
        }
        if self.builtin {
            if let Some((_, text)) = builtin_recipes().iter().find(|(n, _)| *n == name) {
                let recipe = Recipe::parse(text)
                    .map_err(|e| RecipeError::new(format!("built-in recipe {name}: {e}")))?;
                return Ok(Found {
                    recipe,
                    source: Source::BuiltIn,
                    path: None,
                });
            }
        }
        let where_ = self
            .dirs
            .iter()
            .map(|(_, d)| d.display().to_string())
            .chain(self.builtin.then(|| "the built-ins".to_string()))
            .collect::<Vec<_>>()
            .join(", ");
        Err(RecipeError::new(format!("no recipe named {name:?} (looked in: {where_}); `deskhand recipe list` shows what there is")))
    }

    /// Every recipe on the path, best-precedence first; a file that does not load is listed with its problem.
    pub fn list(&self) -> Vec<Entry> {
        let mut out: Vec<Entry> = vec![];
        let mut seen = std::collections::BTreeSet::new();
        let mut push = |mut e: Entry| {
            e.shadowed = !seen.insert(e.name.clone());
            out.push(e);
        };
        for (source, dir) in &self.dirs {
            let Ok(rd) = std::fs::read_dir(dir) else {
                continue;
            };
            let mut files: Vec<PathBuf> = rd
                .filter_map(|e| e.ok().map(|e| e.path()))
                .filter(|p| p.extension().is_some_and(|x| x == "toml") && p.is_file())
                .collect();
            files.sort();
            for path in files {
                let name = path
                    .file_stem()
                    .map(|s| s.to_string_lossy().into_owned())
                    .unwrap_or_default();
                let loaded = if valid_recipe_name(&name) {
                    load_file(&path).and_then(|r| {
                        if r.name == name {
                            Ok(r)
                        } else {
                            Err(RecipeError::new(format!(
                                "the recipe inside is called {:?}",
                                r.name
                            )))
                        }
                    })
                } else {
                    Err(RecipeError::new("the file name is not a recipe name"))
                };
                push(match loaded {
                    Ok(r) => Entry {
                        name,
                        source: *source,
                        path: Some(path),
                        description: r.description,
                        app: r.app,
                        problem: None,
                        shadowed: false,
                    },
                    Err(e) => Entry {
                        name,
                        source: *source,
                        path: Some(path),
                        description: String::new(),
                        app: String::new(),
                        problem: Some(e.to_string()),
                        shadowed: false,
                    },
                });
            }
        }
        if self.builtin {
            for (name, text) in builtin_recipes() {
                push(match Recipe::parse(text) {
                    Ok(r) => Entry {
                        name: name.to_string(),
                        source: Source::BuiltIn,
                        path: None,
                        description: r.description,
                        app: r.app,
                        problem: None,
                        shadowed: false,
                    },
                    Err(e) => Entry {
                        name: name.to_string(),
                        source: Source::BuiltIn,
                        path: None,
                        description: String::new(),
                        app: String::new(),
                        problem: Some(e.to_string()),
                        shadowed: false,
                    },
                });
            }
        }
        out
    }
}

/// Read and check one recipe file. A file over the size cap is refused without being read.
pub fn load_file(path: &Path) -> Result<Recipe, RecipeError> {
    let meta = std::fs::metadata(path)
        .map_err(|e| RecipeError::new(format!("{}: {e}", path.display())))?;
    if meta.len() > MAX_FILE_BYTES as u64 {
        return Err(RecipeError::new(format!(
            "{}: recipe is too large ({} bytes; the limit is {MAX_FILE_BYTES})",
            path.display(),
            meta.len()
        )));
    }
    let text = std::fs::read_to_string(path)
        .map_err(|e| RecipeError::new(format!("{}: {e}", path.display())))?;
    Recipe::parse(&text).map_err(|e| RecipeError::new(format!("{}: {e}", path.display())))
}
