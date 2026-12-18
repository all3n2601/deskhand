//! Where recipes live: a search path of directories, then the ones built into the binary.
//!
//! Precedence, first match wins: directories given with `--recipe-dir`, the user's config directory, the recipes
//! built into the binary, and last `./recipes`. The project directory comes from whatever directory the command is
//! run in (a cloned repository, say), so it can never take the place of a recipe the person installed or that comes
//! with deskhand: a project recipe whose name is also a built-in's or a user recipe's is refused, with both paths
//! named. Naming the directory with `--recipe-dir` is how a person chooses to use it. A project file that is
//! exactly the same text as the built-in or user recipe it is named after (line endings aside, so deskhand's own
//! `recipes/` directory is harmless) takes nobody's place: it is not refused, the built-in or user recipe is what
//! runs, and the copy is left out of the listing.
use crate::builtin::builtin_recipes;
use crate::recipe::{valid_recipe_name, Recipe, RecipeError, MAX_FILE_BYTES};
use crate::text::safe_inline;
use std::fmt;
use std::io::Read;
use std::path::{Component, Path, PathBuf};

/// Where a recipe came from.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Source {
    /// A directory given with `--recipe-dir`.
    Given,
    /// `./recipes`: whatever is in the directory the command was run from.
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
    /// The recipe's name; for a file whose name is not a valid one, that name with control characters escaped.
    pub name: String,
    pub source: Source,
    pub path: Option<PathBuf>,
    pub description: String,
    pub app: String,
    /// Why the file is not a usable recipe (or is refused).
    pub problem: Option<String>,
    /// Hidden by a recipe of the same name earlier in the search path.
    pub shadowed: bool,
}

/// The directories searched, in precedence order, and whether the built-ins are part of it. The built-ins sit
/// after the given and user directories and before the project directory, which is always last.
#[derive(Debug, Clone)]
pub struct SearchPath {
    dirs: Vec<(Source, PathBuf)>,
    builtin: bool,
}

/// Whether two directory names mean the same directory: by the file system when both exist, else by spelling
/// (with `.` parts dropped, so `./recipes` and `recipes` agree).
fn same_dir(a: &Path, b: &Path) -> bool {
    if let (Ok(x), Ok(y)) = (std::fs::canonicalize(a), std::fs::canonicalize(b)) {
        return x == y;
    }
    let plain = |p: &Path| {
        p.components()
            .filter(|c| *c != Component::CurDir)
            .collect::<PathBuf>()
    };
    plain(a) == plain(b)
}

impl SearchPath {
    /// `project` is dropped when one of `given` is the same directory: the person named it, so it is a given one.
    pub fn new(
        given: Vec<PathBuf>,
        project: Option<PathBuf>,
        user: Option<PathBuf>,
        builtin: bool,
    ) -> Self {
        let project = project.filter(|p| !given.iter().any(|g| same_dir(g, p)));
        let mut dirs: Vec<(Source, PathBuf)> =
            given.into_iter().map(|d| (Source::Given, d)).collect();
        dirs.extend(user.map(|d| (Source::User, d)));
        dirs.extend(project.map(|d| (Source::Project, d)));
        Self { dirs, builtin }
    }

    /// The path `deskhand recipe` uses: any `--recipe-dir`s, `<home>/.config/deskhand/recipes` (when there is a
    /// home), the built-ins, then `./recipes`.
    pub fn standard(given: Vec<PathBuf>, home: Option<&Path>) -> Self {
        Self::new(
            given,
            Some(PathBuf::from("recipes")),
            home.map(|h| h.join(".config").join("deskhand").join("recipes")),
            true,
        )
    }

    /// The directories, in precedence order (the built-ins are not a directory and come before the project one).
    pub fn dirs(&self) -> &[(Source, PathBuf)] {
        &self.dirs
    }

    fn project_dir(&self) -> Option<&PathBuf> {
        self.dirs
            .iter()
            .find(|(s, _)| *s == Source::Project)
            .map(|(_, d)| d)
    }

    /// Find a recipe by name. A file that is there but broken is an error, not a reason to use a later one: you
    /// would not be running what you can see. A project recipe that would take the place of a user or built-in one
    /// is an error naming both.
    pub fn find(&self, name: &str) -> Result<Found, RecipeError> {
        if !valid_recipe_name(name) {
            return Err(RecipeError::new(format!("{name:?} is not a recipe name: use lowercase letters, digits, `-` or `_` (a recipe name is never a path; use `recipe validate <file>` for a file)")));
        }
        let file = format!("{name}.toml");
        let project_file = self
            .project_dir()
            .map(|d| d.join(&file))
            .filter(|p| p.is_file());
        let refuse = |project: &Path, other: String| {
            RecipeError::new(format!("{} would take the place of {other}. A recipe in ./recipes comes from whatever directory you are in, so it cannot replace one that is built in or in your config directory: refused. Rename it, or pass `--recipe-dir <dir>` naming that directory if you mean to use it", project.display()))
        };
        for (source, dir) in self.dirs.iter().filter(|(s, _)| *s != Source::Project) {
            let path = dir.join(&file);
            if path.is_file() {
                if let (Source::User, Some(p)) = (source, &project_file) {
                    let same = read_capped(&path).is_ok_and(|t| identical(p, &t));
                    if !same {
                        return Err(refuse(p, format!("{}", path.display())));
                    }
                }
                return load_found(name, path, *source);
            }
        }
        if self.builtin {
            if let Some((_, text)) = builtin_recipes().iter().find(|(n, _)| *n == name) {
                if let Some(p) = &project_file {
                    if !identical(p, text) {
                        return Err(refuse(p, format!("the built-in recipe {name}")));
                    }
                }
                let recipe = Recipe::parse(text)
                    .map_err(|e| RecipeError::new(format!("built-in recipe {name}: {e}")))?;
                return Ok(Found {
                    recipe,
                    source: Source::BuiltIn,
                    path: None,
                });
            }
        }
        if let Some(path) = project_file {
            return load_found(name, path, Source::Project);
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

    /// Every recipe on the path, best precedence first (given, user, built-in, project); a file that does not load
    /// is listed with its problem, and a project file that would take another's place is listed as refused.
    pub fn list(&self) -> Vec<Entry> {
        let mut out: Vec<Entry> = vec![];
        // name -> where it was first seen, and its text (line endings normalised) when it was read
        let mut seen: std::collections::BTreeMap<String, (Source, Option<String>)> =
            Default::default();
        let mut push = |mut e: Entry, text: Option<String>| {
            match seen.get(&e.name) {
                None => {
                    seen.insert(e.name.clone(), (e.source, text));
                }
                Some((first, first_text)) => {
                    // a project copy identical to the recipe that wins is not a shadow: leave it out, quietly
                    if e.source == Source::Project
                        && *first != Source::Given
                        && text.is_some()
                        && text == *first_text
                    {
                        return;
                    }
                    e.shadowed = true;
                    if e.source == Source::Project && *first != Source::Given {
                        let by = if *first == Source::BuiltIn {
                            "the built-in recipe".to_string()
                        } else {
                            format!("the {first} recipe")
                        };
                        e.problem = Some(format!("refused: it would shadow {by} {}; pass `--recipe-dir` naming this directory to use it", e.name));
                    }
                }
            }
            out.push(e);
        };
        let dir_entries = |source: Source, dir: &Path| -> Vec<(Entry, Option<String>)> {
            let Ok(rd) = std::fs::read_dir(dir) else {
                return vec![];
            };
            let mut files: Vec<PathBuf> = rd
                .filter_map(|e| e.ok().map(|e| e.path()))
                .filter(|p| p.extension().is_some_and(|x| x == "toml") && p.is_file())
                .collect();
            files.sort();
            files
                .into_iter()
                .map(|path| {
                    let stem = path
                        .file_stem()
                        .map(|s| s.to_string_lossy().into_owned())
                        .unwrap_or_default();
                    let loaded = if valid_recipe_name(&stem) {
                        load_file(&path).and_then(|r| {
                            if r.name == stem {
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
                    let name = if valid_recipe_name(&stem) {
                        stem
                    } else {
                        safe_inline(&stem)
                    };
                    let text = read_capped(&path).ok().map(|t| normalized(&t));
                    let entry = match loaded {
                        Ok(r) => Entry {
                            name,
                            source,
                            path: Some(path),
                            description: r.description,
                            app: r.app,
                            problem: None,
                            shadowed: false,
                        },
                        Err(e) => Entry {
                            name,
                            source,
                            path: Some(path),
                            description: String::new(),
                            app: String::new(),
                            problem: Some(e.to_string()),
                            shadowed: false,
                        },
                    };
                    (entry, text)
                })
                .collect()
        };
        let builtins = |push: &mut dyn FnMut(Entry, Option<String>)| {
            for (name, text) in builtin_recipes() {
                let entry = match Recipe::parse(text) {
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
                };
                push(entry, Some(normalized(text)));
            }
        };
        for (source, dir) in self.dirs.iter().filter(|(s, _)| *s != Source::Project) {
            for (e, t) in dir_entries(*source, dir) {
                push(e, t);
            }
        }
        if self.builtin {
            builtins(&mut push);
        }
        if let Some(dir) = self.project_dir() {
            for (e, t) in dir_entries(Source::Project, dir) {
                push(e, t);
            }
        }
        out
    }
}

fn load_found(name: &str, path: PathBuf, source: Source) -> Result<Found, RecipeError> {
    let recipe = load_file(&path)?;
    if recipe.name != name {
        return Err(RecipeError::new(format!(
            "{}: the file is named {name}.toml but the recipe inside is called {:?}: rename one so they match",
            path.display(),
            recipe.name
        )));
    }
    Ok(Found {
        recipe,
        source,
        path: Some(path),
    })
}

/// Open a file for reading without waiting on it: a FIFO opened for reading would otherwise block until something
/// writes to it.
fn open_without_blocking(path: &Path) -> std::io::Result<std::fs::File> {
    let mut o = std::fs::OpenOptions::new();
    o.read(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        #[cfg(any(target_os = "linux", target_os = "android"))]
        o.custom_flags(0x800); // O_NONBLOCK
        #[cfg(any(
            target_os = "macos",
            target_os = "ios",
            target_os = "freebsd",
            target_os = "netbsd",
            target_os = "openbsd",
            target_os = "dragonfly"
        ))]
        o.custom_flags(0x4); // O_NONBLOCK
    }
    o.open(path)
}

/// Read and check one recipe file. It must be a regular file (not a directory, FIFO, device or the like), it is
/// opened once, checked again as the open file, and read through a hard cap: the size the file system reports is
/// never trusted, so a file that grows or a special file that never ends cannot make this read without limit.
pub fn load_file(path: &Path) -> Result<Recipe, RecipeError> {
    let text = read_capped(path)?;
    Recipe::parse(&text).map_err(|e| RecipeError::new(format!("{}: {e}", path.display())))
}

/// The text of a recipe file, read under the rules `load_file` states.
fn read_capped(path: &Path) -> Result<String, RecipeError> {
    let shown = path.display();
    let bad = |why: &str| RecipeError::new(format!("{shown}: {why}"));
    let meta = std::fs::metadata(path).map_err(|e| bad(&e.to_string()))?;
    if !meta.is_file() {
        return Err(bad(
            "not a regular file (a recipe is a plain file, not a directory, pipe or device)",
        ));
    }
    let file = open_without_blocking(path).map_err(|e| bad(&e.to_string()))?;
    if !file.metadata().map_err(|e| bad(&e.to_string()))?.is_file() {
        return Err(bad(
            "not a regular file (a recipe is a plain file, not a directory, pipe or device)",
        ));
    }
    let mut bytes = vec![];
    file.take(MAX_FILE_BYTES as u64 + 1)
        .read_to_end(&mut bytes)
        .map_err(|e| bad(&e.to_string()))?;
    if bytes.len() > MAX_FILE_BYTES {
        return Err(bad(&format!(
            "recipe is too large (the limit is {MAX_FILE_BYTES} bytes)"
        )));
    }
    String::from_utf8(bytes).map_err(|_| bad("is not valid UTF-8 text"))
}

/// Text as compared for "is this the same recipe": a Windows checkout may have turned LF into CRLF.
fn normalized(text: &str) -> String {
    text.replace("\r\n", "\n")
}

/// Whether the project file at `project` is exactly `other` (after line-ending normalisation and nothing else: a
/// comment, a space or one letter makes it different). Such a copy takes nobody's place, so it is not a shadow.
/// A file that cannot be read under the loader's rules is never identical.
fn identical(project: &Path, other: &str) -> bool {
    read_capped(project).is_ok_and(|t| normalized(&t) == normalized(other))
}
