//! `$XDG_RUNTIME_DIR` that is a symlink, however it is spelled, is refused by the daemon's bind, by `Stream::connect`
//! and by `Client::connect`, and the refusal names the variable. One test function: it sets a process-wide variable.
#![cfg(unix)]
use deskhand_core::ErrorCode;
use deskhand_rpc::{bind, default_socket_path, unreachable_message, Client, Stream};
use std::os::unix::fs::{symlink, DirBuilderExt, PermissionsExt};
use std::path::PathBuf;

#[test]
fn a_symlinked_xdg_runtime_dir_is_refused_with_or_without_a_trailing_slash() {
    let base = std::env::temp_dir().join(format!("dh-bxdg-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&base);
    std::fs::DirBuilder::new().mode(0o700).create(&base).unwrap();
    let real = base.join("real");
    std::fs::DirBuilder::new().mode(0o700).create(&real).unwrap();
    std::fs::set_permissions(&real, std::fs::Permissions::from_mode(0o700)).unwrap();
    let link = base.join("link");
    symlink(&real, &link).unwrap();

    let saved = std::env::var_os("XDG_RUNTIME_DIR");
    for spelling in ["", "/", "/.", "//", "/./"] {
        let xdg = format!("{}{spelling}", link.display());
        std::env::set_var("XDG_RUNTIME_DIR", &xdg);
        let sock: PathBuf = default_socket_path();
        let e = bind(&sock).err().unwrap_or_else(|| panic!("bind went through XDG_RUNTIME_DIR={xdg}"));
        assert!(e.to_string().contains("symbolic link") && e.to_string().contains("XDG_RUNTIME_DIR"), "{xdg}: {e}");
        let e = Stream::connect(&sock).err().unwrap_or_else(|| panic!("connect went through XDG_RUNTIME_DIR={xdg}"));
        assert!(e.to_string().contains("XDG_RUNTIME_DIR"), "{xdg}: {e}");
        // the client keeps the reason: the message names the variable, it is not a bare "unavailable"
        let code = Client::connect(&sock).err().expect("client connected");
        assert_eq!(code, ErrorCode::Unavailable);
        let msg = unreachable_message(code, &sock);
        assert!(msg.contains("XDG_RUNTIME_DIR") && msg.starts_with("unavailable"), "{xdg}: {msg}");
        assert!(std::fs::read_dir(&real).unwrap().next().is_none(), "{xdg}: something was created in the link's target");
    }
    // a plain "nobody is listening" still points at the daemon
    std::env::set_var("XDG_RUNTIME_DIR", &real);
    let sock = default_socket_path();
    let code = Client::connect(&sock).err().expect("nothing listens");
    let msg = unreachable_message(code, &sock);
    assert!(msg.contains("is `deskhand daemon` running"), "{msg}");
    match saved {
        Some(v) => std::env::set_var("XDG_RUNTIME_DIR", v),
        None => std::env::remove_var("XDG_RUNTIME_DIR"),
    }
    let _ = std::fs::remove_dir_all(&base);
}
