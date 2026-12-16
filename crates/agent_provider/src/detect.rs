//! Which agents are on this computer, as the agent menu shows them before one is picked: found
//! (with its version and path), too old, not signed in, or not installed. What to look for is
//! each provider's row ([`crate::ProviderInfo::detect`]); nothing here names a provider.
//!
//! One look finds the program the way a launch does: on the PATH a launch runs with
//! ([`crate::path::agent_path`], the login shell's, read once and shared), with the environment
//! a launch builds for that provider ([`crate::env::built`]), so "found" is the program a launch
//! starts and "signed in" is what that program sees. The look runs the program twice at most,
//! briefly and read-only: its version command, and its sign-in check where it has a cheap one.
//! Each runs under a supervisor of its own, contained as an agent is, and is ended after
//! [`PROBE_WITHIN`]. A look runs off the main thread, and only while local agents are on: it is
//! given what says they were turned off (`stopped`), which ends the probe under way and starts
//! no other (fourth review of PR #232, finding 4).

use std::collections::BTreeMap;
use std::ffi::{OsStr, OsString};
use std::io::Read as _;
use std::path::{Path, PathBuf};
use std::sync::mpsc;
use std::time::{Duration, Instant};

use crate::{ProviderId, ProviderInfo, path, supervise};

/// How long a version command or a sign-in check may take before it is ended and the look goes
/// on without it.
pub(crate) const PROBE_WITHIN: Duration = Duration::from_secs(10);

/// The most of a probe's output that is read: a version is in its first line.
const PROBE_OUTPUT: u64 = 64 * 1024;

/// What to look for to know whether a provider's program is here and usable: data in its row.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Detect {
    /// The arguments that make the program print its version, which the first `x.y.z` in its
    /// output is read from.
    pub version: &'static [&'static str],
    /// The oldest release Studio's protocol for it was checked against: an older one is not
    /// started.
    pub minimum: Version,
    /// The arguments of a cheap check that ends well when the program is signed in and not when
    /// it is not, where the program has one.
    pub signed_in: Option<&'static [&'static str]>,
    /// What the person runs in a terminal to sign in.
    pub sign_in: &'static str,
    /// Where to get the program.
    pub install: &'static str,
}

/// A release, as `major.minor.patch`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Version(pub u64, pub u64, pub u64);

impl std::fmt::Display for Version {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}.{}.{}", self.0, self.1, self.2)
    }
}

impl Version {
    /// The first `x.y.z` in `text`.
    pub fn first_in(text: &str) -> Option<Self> {
        text.split(|c: char| !(c.is_ascii_digit() || c == '.'))
            .find_map(|word| {
                let mut parts = word.split('.').filter(|part| !part.is_empty());
                let major = parts.next()?.parse().ok()?;
                let minor = parts.next()?.parse().ok()?;
                let patch = parts.next()?.parse().ok()?;
                Some(Self(major, minor, patch))
            })
    }
}

/// What a look found of one provider's program.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Found {
    /// It is here and usable: where, and its version when it printed one.
    Ready {
        path: PathBuf,
        version: Option<Version>,
    },
    /// It is here, older than the oldest release Studio checked.
    TooOld { path: PathBuf, version: Version },
    /// It is here and says it is not signed in.
    SignedOut {
        path: PathBuf,
        version: Option<Version>,
    },
    /// It is here, and did not answer its version command or its sign-in check: it could not
    /// be run, or did not end within [`PROBE_WITHIN`]. Whether it works is unknown.
    Unanswered { path: PathBuf },
    /// It is on no folder of the PATH a launch runs with.
    Missing,
}

impl Found {
    /// Whether a launch of it can go ahead.
    pub fn usable(&self) -> bool {
        matches!(self, Found::Ready { .. })
    }

    /// Why `provider`'s program cannot be started, in the panel's words, or `None` when it can.
    pub fn why_not(&self, provider: &ProviderInfo) -> Option<String> {
        let detect = &provider.detect;
        match self {
            Found::Ready { .. } => None,
            Found::TooOld { version, .. } => Some(format!(
                "{} {version} is older than {}, the oldest release Studio works with. Update it, \
                 then look again from the agent menu.",
                provider.label, detect.minimum
            )),
            Found::SignedOut { .. } => Some(format!(
                "{} is not signed in. Run `{}` in a terminal, then look again from the agent menu.",
                provider.label, detect.sign_in
            )),
            Found::Unanswered { .. } => Some(format!(
                "{} did not answer Studio's checks within {} seconds, so Studio cannot tell \
                 whether it works. Run `{} {}` in a terminal to see what it says, then look \
                 again from the agent menu.",
                provider.label,
                PROBE_WITHIN.as_secs(),
                provider.program,
                detect.version.join(" "),
            )),
            Found::Missing => Some(format!(
                "Studio did not find {} on this computer. Install it from {}, then look again from \
                 the agent menu.",
                provider.label, detect.install
            )),
        }
    }
}

/// Looks for `id`'s program now, blocking: run it off the main thread. `fresh` reads the login
/// shell's PATH again first, which every later launch then uses too. `None` once `stopped` says
/// so: the search for the PATH and any probe under way end at once, and no other starts.
pub fn detect(id: ProviderId, fresh: bool, stopped: &dyn Fn() -> bool) -> Option<Found> {
    if stopped() {
        return None;
    }
    if fresh {
        path::forget_agent_path();
    }
    let Some(search) = path::agent_path(stopped) else {
        return (!stopped()).then_some(Found::Missing);
    };
    let provider = id.info();
    let mut env = crate::env::built(provider.env, std::env::vars_os());
    env.insert(OsString::from("PATH"), search.clone());
    detect_on(provider, &search, &env, stopped)
}

/// What `provider`'s program is on `search`, run with `env`; `None` once `stopped` says so.
pub(crate) fn detect_on(
    provider: &ProviderInfo,
    search: &OsStr,
    env: &BTreeMap<OsString, OsString>,
    stopped: &dyn Fn() -> bool,
) -> Option<Found> {
    let Some(found) = path::locate(provider.program, search) else {
        return Some(Found::Missing);
    };
    let detect = &provider.detect;
    // A check it did not answer is no evidence either way: what it found is unknown, never
    // ready (fourth review of PR #232, finding 8).
    let unanswered = |path: PathBuf| Found::Unanswered { path };
    let version = match probe(&found, detect.version, env, stopped)? {
        Probed::Answered { output, .. } => Version::first_in(&output),
        Probed::Unanswered => return Some(unanswered(found)),
    };
    if let Some(version) = version
        && version < detect.minimum
    {
        return Some(Found::TooOld {
            path: found,
            version,
        });
    }
    let signed_out = match detect.signed_in {
        Some(args) => match probe(&found, args, env, stopped)? {
            Probed::Answered { success, .. } => !success,
            Probed::Unanswered => return Some(unanswered(found)),
        },
        None => false,
    };
    Some(if signed_out {
        Found::SignedOut {
            path: found,
            version,
        }
    } else {
        Found::Ready {
            path: found,
            version,
        }
    })
}

/// Why a probe's wait ended without what it waited for.
#[derive(Debug, PartialEq, Eq)]
pub(crate) enum Unwaited {
    /// Its time was up.
    Late,
    /// `stopped` said so.
    Stopped,
    /// What it waited on has gone.
    Gone,
}

/// Waits for `from` until `deadline`, looking every [`path::LOOK`] whether `stopped` says to
/// stop: what a probe waits on is never waited for past a Stop.
pub(crate) fn wait_for<T>(
    from: &mpsc::Receiver<T>,
    deadline: Instant,
    stopped: &dyn Fn() -> bool,
) -> Result<T, Unwaited> {
    loop {
        if stopped() {
            return Err(Unwaited::Stopped);
        }
        let left = deadline.saturating_duration_since(Instant::now());
        if left.is_zero() {
            return Err(Unwaited::Late);
        }
        match from.recv_timeout(left.min(path::LOOK)) {
            Ok(value) => return Ok(value),
            Err(mpsc::RecvTimeoutError::Timeout) => {}
            Err(mpsc::RecvTimeoutError::Disconnected) => return Err(Unwaited::Gone),
        }
    }
}

/// What a probe learned of a program.
#[derive(Debug, PartialEq, Eq)]
enum Probed {
    /// It ended within its time: whether it ended well, and the start of its output.
    Answered { success: bool, output: String },
    /// It did not answer: it could not be run, or did not end within [`PROBE_WITHIN`]. What
    /// it would have said is unknown, so nothing is taken from it (fourth review of PR #232,
    /// finding 8).
    Unanswered,
}

/// Reads a probe's error stream to its end and keeps none of it, so the program never waits to
/// write there while Studio waits for it to end (fourth review of PR #232, finding 8). Every
/// probe's is let go this way: the version and sign-in checks', and the question of models'.
pub(crate) fn let_go(stream: impl std::io::Read + Send + 'static) -> std::io::Result<()> {
    std::thread::Builder::new()
        .name("agent-probe-stderr".into())
        .spawn(move || {
            let mut stream = stream;
            std::io::copy(&mut stream, &mut std::io::sink()).ok();
        })
        .map(drop)
}

/// Runs `program` with `args` and `env` under a supervisor, its input closed, for at most
/// [`PROBE_WITHIN`]: what it answered, if it did; `None` once `stopped` says so. Either way it
/// is ended. Both its output streams are read to their end, the first [`PROBE_OUTPUT`] bytes of
/// its output kept, so a program that writes much never waits on Studio.
fn probe(
    program: &Path,
    args: &[&str],
    env: &BTreeMap<OsString, OsString>,
    stopped: &dyn Fn() -> bool,
) -> Option<Probed> {
    let deadline = Instant::now() + PROBE_WITHIN;
    let (program, args, env) = (
        program.to_owned(),
        args.iter().map(|arg| (*arg).to_owned()).collect::<Vec<_>>(),
        env.clone(),
    );
    // No line is ever written: the program's input closes as it starts.
    let (_, lines) = mpsc::channel::<String>();
    let Ok(supervised) = supervise::supervise(
        move |_| {
            Ok(supervise::Invocation {
                program: program.into(),
                args: args.into_iter().map(OsString::from).collect(),
                cwd: Some(std::env::temp_dir()),
                env,
            })
        },
        lines,
    ) else {
        return Some(Probed::Unanswered);
    };
    let stop = supervised.tree.stop.clone();
    let ended = |why: Unwaited| {
        stop.now(Duration::ZERO);
        (why != Unwaited::Stopped).then_some(Probed::Unanswered)
    };
    let started = match wait_for(&supervised.started, deadline, stopped) {
        Ok(started) => started,
        Err(why) => return ended(why),
    };
    let (output_tx, output) = mpsc::channel();
    let mut stdout = started.stdout;
    let read = std::thread::Builder::new()
        .name("agent-probe-output".into())
        .spawn(move || {
            let mut kept = Vec::new();
            (&mut stdout).take(PROBE_OUTPUT).read_to_end(&mut kept).ok();
            output_tx
                .send(String::from_utf8_lossy(&kept).into_owned())
                .ok();
            std::io::copy(&mut stdout, &mut std::io::sink()).ok();
        });
    if read.is_err() || let_go(started.stderr).is_err() {
        return ended(Unwaited::Gone);
    }
    match wait_for(&supervised.exit, deadline, stopped) {
        Ok(supervise::Exit::Ended { success }) => match wait_for(&output, deadline, stopped) {
            Ok(output) => Some(Probed::Answered { success, output }),
            Err(why) => ended(why),
        },
        Ok(supervise::Exit::NotStarted(_)) => Some(Probed::Unanswered),
        Err(why) => ended(why),
    }
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use crate::PROVIDERS;

    /// A folder holding a stand-in for `program` that prints `version` and ends its sign-in
    /// check with `signed_in`.
    fn fixture(program: &str, version: &str, signed_in: bool) -> tempfile::TempDir {
        use std::os::unix::fs::PermissionsExt as _;
        let dir = tempfile::tempdir().unwrap();
        let script = dir.path().join(program);
        std::fs::write(
            &script,
            format!(
                "#!/bin/sh\ncase \"$1\" in\n  --version) echo \"{version} ({program})\" ;;\n  *) exit {} ;;\nesac\n",
                if signed_in { 0 } else { 1 }
            ),
        )
        .unwrap();
        std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o755)).unwrap();
        dir
    }

    fn look(provider: &ProviderInfo, dir: &Path) -> Found {
        let search = std::env::join_paths([dir, Path::new("/bin"), Path::new("/usr/bin")]).unwrap();
        let env = BTreeMap::from([(OsString::from("PATH"), search.clone())]);
        detect_on(provider, &search, &env, &|| false).unwrap()
    }

    /// Each provider's program, as its row says to find it: found and usable, too old, not
    /// signed in, and not installed, each from a PATH of stand-ins.
    #[test]
    fn each_agent_is_found_too_old_signed_out_or_missing() {
        for provider in PROVIDERS {
            let minimum = provider.detect.minimum;
            let newer = Version(minimum.0, minimum.1, minimum.2 + 1).to_string();

            let ready = fixture(provider.program, &newer, true);
            let Found::Ready { path, version } = look(provider, ready.path()) else {
                panic!("{} is found", provider.label)
            };
            assert_eq!(path, ready.path().join(provider.program));
            assert_eq!(version.map(|v| v.to_string()), Some(newer.clone()));

            let old = fixture(provider.program, "0.0.1", true);
            assert!(matches!(
                look(provider, old.path()),
                Found::TooOld {
                    version: Version(0, 0, 1),
                    ..
                }
            ));

            if provider.detect.signed_in.is_some() {
                let out = fixture(provider.program, &newer, false);
                let found = look(provider, out.path());
                assert!(matches!(found, Found::SignedOut { .. }), "{found:?}");
                assert!(
                    found
                        .why_not(provider)
                        .unwrap()
                        .contains(provider.detect.sign_in)
                );
            }

            let empty = tempfile::tempdir().unwrap();
            let search = std::env::join_paths([empty.path()]).unwrap();
            let missing = detect_on(provider, &search, &BTreeMap::new(), &|| false).unwrap();
            assert_eq!(missing, Found::Missing);
            assert!(
                missing
                    .why_not(provider)
                    .unwrap()
                    .contains(provider.detect.install)
            );
        }
    }

    /// A stand-in for `program` whose probes run `version` and `signed_in` as shell commands.
    fn scripted(program: &str, version: &str, signed_in: &str) -> tempfile::TempDir {
        use std::os::unix::fs::PermissionsExt as _;
        let dir = tempfile::tempdir().unwrap();
        let script = dir.path().join(program);
        std::fs::write(
            &script,
            format!(
                "#!/bin/sh\ncase \"$1\" in\n  --version) {version} ;;\n  *) {signed_in} ;;\nesac\n"
            ),
        )
        .unwrap();
        std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o755)).unwrap();
        dir
    }

    /// Fourth review of PR #232, finding 4: turning local agents off during a slow look still
    /// ran the rest of it, sign-in check and all. A look told to stop ends the probe under way
    /// at once and starts no other.
    #[test]
    fn a_stopped_look_ends_its_probe_and_starts_no_other() {
        let provider = ProviderId::ClaudeCode.info();
        let marker = tempfile::tempdir().unwrap();
        let signed_in = marker.path().join("asked");
        let dir = scripted(
            provider.program,
            "sleep 300",
            &format!("touch {}", signed_in.display()),
        );
        let search =
            std::env::join_paths([dir.path(), Path::new("/bin"), Path::new("/usr/bin")]).unwrap();
        let env = BTreeMap::from([(OsString::from("PATH"), search.clone())]);
        let began = Instant::now();
        let stopped = move || began.elapsed() > Duration::from_millis(300);
        assert_eq!(detect_on(provider, &search, &env, &stopped), None);
        assert!(
            began.elapsed() < PROBE_WITHIN / 2,
            "ended with the Stop, not its time: {:?}",
            began.elapsed()
        );
        std::thread::sleep(Duration::from_millis(300));
        assert!(!signed_in.exists(), "the sign-in check never ran");
        assert_eq!(detect(provider.id, false, &|| true), None, "nothing starts");
    }

    /// Fourth review of PR #232, finding 8: a probe read its output's first bytes and never its
    /// error stream, so a program that wrote more than a pipe holds waited until its time was
    /// up, and a check that did not answer was taken as no evidence against it: Ready. Both
    /// streams are read to their end now, and a check that does not answer leaves the agent
    /// unknown, never ready.
    #[test]
    fn a_probe_reads_all_a_program_writes_and_an_unanswered_check_is_unknown() {
        let provider = ProviderId::ClaudeCode.info();
        let minimum = provider.detect.minimum;
        let newer = Version(minimum.0, minimum.1, minimum.2 + 1);
        let look_in = |dir: &Path| {
            let search =
                std::env::join_paths([dir, Path::new("/bin"), Path::new("/usr/bin")]).unwrap();
            let env = BTreeMap::from([(OsString::from("PATH"), search.clone())]);
            detect_on(provider, &search, &env, &|| false).unwrap()
        };
        let loud = scripted(
            provider.program,
            &format!(
                "echo {newer}; head -c 1048576 /dev/zero >&2; head -c 1048576 /dev/zero; exit 0"
            ),
            "head -c 1048576 /dev/zero >&2; exit 0",
        );
        let began = Instant::now();
        assert_eq!(
            look_in(loud.path()),
            Found::Ready {
                path: loud.path().join(provider.program),
                version: Some(newer),
            }
        );
        assert!(
            began.elapsed() < PROBE_WITHIN / 2,
            "nothing waited on a full pipe: {:?}",
            began.elapsed()
        );

        let hangs = scripted(provider.program, &format!("echo {newer}"), "sleep 300");
        let found = look_in(hangs.path());
        assert_eq!(
            found,
            Found::Unanswered {
                path: hangs.path().join(provider.program)
            }
        );
        assert!(!found.usable());
        assert!(found.why_not(provider).unwrap().contains("did not answer"));
    }

    #[test]
    fn a_version_is_the_first_three_numbers_in_its_output() {
        assert_eq!(
            Version::first_in("2.1.328 (Claude Code)"),
            Some(Version(2, 1, 328))
        );
        assert_eq!(
            Version::first_in("codex-cli 0.170.0"),
            Some(Version(0, 170, 0))
        );
        assert_eq!(Version::first_in("no version here 1.2"), None);
        assert!(Version(0, 170, 0) < Version(2, 1, 328));
    }
}
