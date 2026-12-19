//! Records the commit Studio is built from and that commit's time, which orders the builds of
//! one version (spec 057): `STUDIO_COMMIT` and `STUDIO_COMMIT_TIME`, read by `Build::this`.
//! Neither is set where the source is not a Git checkout, and the build is then known by its
//! version alone.

use std::process::Command;

fn git(args: &[&str]) -> Option<String> {
    let output = Command::new("git").args(args).output().ok()?;
    output
        .status
        .success()
        .then(|| String::from_utf8(output.stdout).ok())
        .flatten()
        .map(|text| text.trim().to_owned())
        .filter(|text| !text.is_empty())
}

fn main() {
    println!("cargo:rerun-if-changed=build.rs");
    // A commit, a checkout or a pull moves HEAD and writes its log; this script runs again then,
    // and not at every build.
    for file in ["HEAD", "logs/HEAD"] {
        if let Some(path) = git(&["rev-parse", "--path-format=absolute", "--git-path", file]) {
            println!("cargo:rerun-if-changed={path}");
        }
    }
    let Some(head) = git(&["log", "-1", "--format=%H %ct"]) else {
        return;
    };
    if let Some((commit, time)) = head.split_once(' ')
        && commit.len() == 40
        && commit.bytes().all(|byte| byte.is_ascii_hexdigit())
        && time.parse::<u64>().is_ok()
    {
        println!("cargo:rustc-env=STUDIO_COMMIT={commit}");
        println!("cargo:rustc-env=STUDIO_COMMIT_TIME={time}");
    }
}
