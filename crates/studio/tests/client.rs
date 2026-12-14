//! The `omnigraph-studio` binary's client (spec 055): run as a process, a mistyped command is
//! refused with exit 2 and Studio does not start; a subcommand that needs no running Studio
//! answers without one.

use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

fn studio(args: &[&str], data: &std::path::Path) -> (Option<i32>, String, String) {
    let mut child = Command::new(env!("CARGO_BIN_EXE_omnigraph-studio"))
        .args(args)
        .env("OMNIGRAPH_STUDIO_DATA", data)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("start the binary");
    // Studio's app would run until quit: a client command exits at once.
    let started = Instant::now();
    while child.try_wait().unwrap().is_none() {
        if started.elapsed() > Duration::from_secs(30) {
            child.kill().ok();
            panic!("`{}` started Studio instead of exiting", args.join(" "));
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    let output = child.wait_with_output().unwrap();
    (
        output.status.code(),
        String::from_utf8_lossy(&output.stdout).into_owned(),
        String::from_utf8_lossy(&output.stderr).into_owned(),
    )
}

#[test]
fn a_mistyped_command_exits_2_and_studio_does_not_start() {
    let data = tempfile::tempdir().unwrap();
    let (code, _, err) = studio(&["veiw", "--json"], data.path());
    assert_eq!(code, Some(2), "{err}");
    assert!(err.contains("Unknown command `veiw`"), "{err}");
    assert!(err.contains("Usage: omnigraph-studio"), "{err}");

    let (code, out, _) = studio(&["actions"], data.path());
    assert_eq!(code, Some(0));
    assert!(out.contains("studio::CloseTab"), "{out}");
    let (code, _, err) = studio(&["view"], data.path());
    assert_eq!(
        code,
        Some(4),
        "no Studio runs for this data directory: {err}"
    );
}

/// The forms the platforms start Studio with still start it.
#[test]
fn the_platforms_launch_forms_start_studio() {
    for arg in [
        "omnigraph-studio://graph?server=http%3A%2F%2F127.0.0.1%3A8787&graph=dev",
        "-psn_0_123",
    ] {
        assert!(studio::launches_app(arg), "{arg}");
    }
    for arg in ["veiw", "--help-me", "/some/file.gq"] {
        assert!(!studio::launches_app(arg), "{arg}");
    }
}
