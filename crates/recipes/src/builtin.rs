//! The recipes that ship with deskhand, built into the binary from `recipes/` at the repository root.
//! A test keeps these and the files identical.

/// `(name, text)` of each built-in recipe.
pub fn builtin_recipes() -> &'static [(&'static str, &'static str)] {
    &[
        (
            "calculator-compute",
            include_str!("../../../recipes/calculator-compute.toml"),
        ),
        (
            "finder-open-folder",
            include_str!("../../../recipes/finder-open-folder.toml"),
        ),
        (
            "textedit-append-text",
            include_str!("../../../recipes/textedit-append-text.toml"),
        ),
        (
            "textedit-new-document",
            include_str!("../../../recipes/textedit-new-document.toml"),
        ),
        (
            "textedit-replace-text",
            include_str!("../../../recipes/textedit-replace-text.toml"),
        ),
    ]
}
