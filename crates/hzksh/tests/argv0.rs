//! How the shell reads the name it was started as.

#![allow(clippy::unwrap_used)]

use std::ffi::OsStr;
use std::os::unix::ffi::OsStrExt;
use std::os::unix::process::CommandExt;
use std::process::Command;

#[test]
fn a_name_that_is_not_utf8_does_not_break_startup() {
    let out = Command::new(env!("CARGO_BIN_EXE_hzksh"))
        .arg0(OsStr::from_bytes(b"/bin/\xffsh"))
        .args(["--norc", "-c", "echo ok"])
        .env_clear()
        .output()
        .unwrap();
    assert_eq!(out.stdout, b"ok\n", "{out:?}");
    assert!(out.status.success(), "{out:?}");
}
