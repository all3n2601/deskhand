//! The real binary with a `$XDG_RUNTIME_DIR` that is a symlink (however it is spelled): the daemon will not start in it,
//! and a client names the variable instead of saying only "unavailable".
#![cfg(unix)]
use std::os::unix::fs::{symlink, DirBuilderExt, PermissionsExt};
use std::process::{Command, Stdio};

fn bin() -> Command {
    let mut c = Command::new(env!("CARGO_BIN_EXE_deskhand"));
    c.env_remove("DESKHAND_SOCKET").env_remove("DESKHAND_BRIDGE");
    c
}

#[test]
fn a_symlinked_xdg_runtime_dir_is_refused_in_every_spelling_and_the_client_names_it() {
    let base = std::env::temp_dir().join(format!("dh-sde-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&base);
    std::fs::DirBuilder::new().mode(0o700).create(&base).unwrap();
    let real = base.join("real");
    std::fs::DirBuilder::new().mode(0o700).create(&real).unwrap();
    std::fs::set_permissions(&real, std::fs::Permissions::from_mode(0o700)).unwrap();
    let link = base.join("link");
    symlink(&real, &link).unwrap();

    for tail in ["", "/", "/.", "//"] {
        let xdg = format!("{}{tail}", link.display());
        let d = bin().args(["daemon", "--fake"]).env("XDG_RUNTIME_DIR", &xdg).stdin(Stdio::null()).output().unwrap();
        let said = String::from_utf8_lossy(&d.stderr).to_string();
        assert!(!d.status.success(), "daemon started with XDG_RUNTIME_DIR={xdg}: {said}");
        assert!(said.contains("symbolic link"), "{xdg}: {said}");
        assert!(std::fs::read_dir(&real).unwrap().next().is_none(), "{xdg}: a socket was bound in the link's target");

        for args in [&["resume", "--daemon"][..], &["tree", "TextEdit", "--daemon"][..], &["approvals", "list", "--daemon"][..]] {
            let o = bin().args(args).env("XDG_RUNTIME_DIR", &xdg).stdin(Stdio::null()).output().unwrap();
            let said = String::from_utf8_lossy(&o.stderr).to_string();
            assert_eq!(o.status.code(), Some(1), "{xdg} {args:?}: {said}");
            assert!(said.contains("XDG_RUNTIME_DIR"), "{xdg} {args:?}: the error must name the variable: {said}");
        }
    }
    let _ = std::fs::remove_dir_all(&base);
}
