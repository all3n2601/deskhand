//! What the kernel says about the other end of a socket (B1): who connected, and which program they run.
#![cfg(unix)]
use deskhand_rpc::{bind, current_uid, process_exe, Stream};

#[test]
fn a_connected_peer_is_named_by_the_kernel_as_this_user_and_this_process() {
    let path = std::env::temp_dir().join(format!("dh-cred-{}.sock", std::process::id()));
    let _ = std::fs::remove_file(&path);
    let listener = bind(&path).unwrap();
    let client = Stream::connect(&path).unwrap();
    let server = listener.accept().unwrap();
    for (name, end) in [("accepted end", &server), ("connecting end", &client)] {
        let c = end.peer_cred();
        assert_eq!(c.uid, current_uid(), "{name}: the uid is the kernel's, which is ours");
        if cfg!(any(target_os = "macos", target_os = "linux")) {
            assert_eq!(c.pid, Some(std::process::id()), "{name}: the pid is the kernel's, which is ours");
        }
    }
    let _ = std::fs::remove_file(&path);
}

#[test]
fn a_process_is_named_by_its_executable_file() {
    let exe = process_exe(std::process::id()).expect("this platform names a process's program");
    let mine = std::env::current_exe().unwrap();
    assert_eq!(std::fs::canonicalize(&exe.path).unwrap(), std::fs::canonicalize(&mine).unwrap());
    use std::os::unix::fs::MetadataExt;
    let md = std::fs::metadata(&mine).unwrap();
    assert_eq!((exe.dev, exe.ino), (md.dev(), md.ino()), "the file is identified by device and inode");
    assert!(!exe.deleted);
    assert!(process_exe(u32::MAX - 1).is_none(), "a process that does not exist has no program");
}
