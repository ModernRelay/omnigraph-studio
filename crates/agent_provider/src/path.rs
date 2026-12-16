//! Where an agent's program is found (after the agent panel of spec 011). Studio started from the Dock or Finder inherits
//! launchd's PATH, `/usr/bin:/bin:/usr/sbin:/sbin`, where neither `npx` nor `node` nor `codex`
//! is: Homebrew, mise, nvm, Volta and npm put them in folders the person's login shell adds.
//! So an agent runs with the PATH a terminal would give it: the login shell's, read once off
//! the main thread within [`SHELL_WITHIN`], then Studio's own, then the usual install folders
//! ([`usual_folders`]), each absolute folder once. The login shell is a child like the agent:
//! it starts with the environment [`crate::env`] builds, not Studio's. It is contained as the
//! agent is, under a supervisor of its own ([`crate::supervise`]): what its startup files start
//! ends with it, with Studio's quit and with Studio's death, and the agent's Stop ends the search
//! at once (third review of PR #232, finding 5).
//!
//! A program named without a folder is looked for on that PATH before the agent starts, so a
//! missing one is named ([`missing_message`]) rather than reported as the system's "No such file
//! or directory". On Unix the agent then starts by the path found; Windows keeps its launcher
//! (`launch.rs`), which finds the program the same way.

use std::collections::BTreeMap;
use std::ffi::{OsStr, OsString};
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::{Duration, Instant};

/// How long the login shell has to print its PATH. A shell whose startup files wait on the
/// network or a prompt is given up on, and the agent runs with Studio's PATH and the usual
/// folders.
const SHELL_WITHIN: Duration = Duration::from_secs(5);
/// How much of the login shell's output is kept: the PATH is in the first of it, and startup
/// files that print without end cannot fill Studio's memory (finding 9). The rest is read and
/// dropped, so the shell can finish.
const SHELL_OUTPUT: u64 = 1024 * 1024;
/// Brackets the PATH in the shell's output, which an interactive shell's startup files may
/// print to as well.
const MARK: &str = "_omnigraph_studio_path_";

/// How often a search waiting for another, or for the login shell, looks whether it was stopped.
pub(crate) const LOOK: Duration = Duration::from_millis(20);

/// The PATH an agent runs with when its settings set none. Blocks while the login shell is read,
/// at most [`SHELL_WITHIN`], until it is found once. It is asked only as part of starting an
/// agent the person allowed, on the agent's supervisor thread: the login shell runs its startup
/// files, so nothing reads it while local agents are off (second review of PR #232, finding 12).
/// `None` once `stopped` says the agent was stopped: the search ends at once, and one cut short
/// is not kept, so the next agent searches again.
pub(crate) fn agent_path(stopped: &dyn Fn() -> bool) -> Option<OsString> {
    // One search at a time; one waiting for another still sees its own Stop.
    let mut found = loop {
        if stopped() {
            return None;
        }
        match AGENT_PATH.try_lock() {
            Ok(found) => break found,
            Err(std::sync::TryLockError::Poisoned(poisoned)) => break poisoned.into_inner(),
            Err(std::sync::TryLockError::WouldBlock) => std::thread::sleep(LOOK),
        }
    };
    if let Some(path) = found.as_ref() {
        return Some(path.clone());
    }
    let shell = if cfg!(unix) {
        match login_shell() {
            Some(shell) => match shell_path(
                &shell,
                &crate::env::built(&[], std::env::vars_os()),
                SHELL_WITHIN,
                stopped,
            ) {
                Read::Path(path) => Some(path),
                Read::Nothing => None,
                Read::Stopped => return None,
            },
            None => None,
        }
    } else {
        None
    };
    let path = merged(
        shell.as_deref(),
        std::env::var_os("PATH").as_deref(),
        &usual_folders(std::env::home_dir().as_deref()),
    );
    *found = Some(path.clone());
    Some(path)
}

/// The PATH found, once: what every launch and every look for the agents uses, so the agent
/// menu's "found" is the program a launch starts.
static AGENT_PATH: Mutex<Option<OsString>> = Mutex::new(None);

/// Forgets the PATH found, so the next search reads the login shell again: when the person asks
/// Studio to look for the agents again, after installing one.
pub(crate) fn forget_agent_path() {
    let mut found = match AGENT_PATH.lock() {
        Ok(found) => found,
        Err(poisoned) => poisoned.into_inner(),
    };
    *found = None;
}

/// `program` on `path` as a launch would find it: on Unix the first absolute folder holding it
/// as an executable; on Windows the first holding it with one of `PATHEXT`'s endings, as the
/// system's own search does.
pub(crate) fn locate(program: &str, path: &OsStr) -> Option<PathBuf> {
    let dirs: Vec<PathBuf> = std::env::split_paths(path).collect();
    #[cfg(not(windows))]
    {
        find(program, &dirs, is_executable)
    }
    #[cfg(windows)]
    {
        let endings = std::env::var("PATHEXT").unwrap_or_else(|_| ".COM;.EXE;.BAT;.CMD".into());
        dirs.iter().filter(|dir| dir.is_absolute()).find_map(|dir| {
            endings
                .split(';')
                .filter(|ending| !ending.is_empty())
                .map(|ending| dir.join(format!("{program}{}", ending.to_ascii_lowercase())))
                .find(|candidate| candidate.is_file())
        })
    }
}

/// Why a program was not resolved.
#[derive(Debug, PartialEq, Eq)]
pub(crate) enum Unresolved {
    /// It is on no folder of the PATH: the program as named. Windows finds the program itself.
    #[cfg_attr(windows, allow(dead_code))]
    Missing(String),
    /// The agent was stopped while the PATH was searched.
    Stopped,
}

/// Gives the agent's environment the PATH found ([`agent_path`]), and returns the program to
/// start: on Unix the one found on that PATH, else the program as named.
pub(crate) fn resolve(
    program: &str,
    env: &mut BTreeMap<OsString, OsString>,
    stopped: &dyn Fn() -> bool,
) -> Result<String, Unresolved> {
    let path = agent_path(stopped).ok_or(Unresolved::Stopped)?;
    env.insert(OsString::from("PATH"), path.clone());
    #[cfg(windows)]
    {
        // Windows finds the program on the PATH itself when the process starts.
        Ok(program.to_owned())
    }
    #[cfg(not(windows))]
    {
        locate(program, &path)
            .map(|found| found.to_string_lossy().into_owned())
            .ok_or_else(|| Unresolved::Missing(program.to_owned()))
    }
}

/// What the agent panel says when `program` cannot be found: for Node.js's own tools, which
/// the presets run, that the agent needs Node.js (spec 029).
pub(crate) fn missing_message(program: &str) -> String {
    if runs_on_node(program) {
        return NODE_MISSING.to_owned();
    }
    format!(
        "Studio could not find `{program}`. Install it, or pick another agent or the demo in the \
         panel's header."
    )
}

/// What the agent panel says when the agent runs on Node.js and Studio finds none.
pub(crate) const NODE_MISSING: &str = "The agent runs on Node.js, which Studio could not find. \
                                       Install Node.js 18 or later from nodejs.org, then Restart.";

/// Whether `program` is one of Node.js's tools (`npx`, `npm`, `node`), which run only where
/// `node` does.
pub(crate) fn runs_on_node(program: &str) -> bool {
    let name = Path::new(program)
        .file_stem()
        .and_then(OsStr::to_str)
        .unwrap_or_default();
    ["npx", "npm", "node"]
        .iter()
        .any(|tool| name.eq_ignore_ascii_case(tool))
}

/// `program` as a shell finds it: a name with a folder as it is, when it can run; a bare name
/// in the first absolute folder of `dirs` that holds it, never in the working directory.
#[cfg(not(windows))]
fn find(program: &str, dirs: &[PathBuf], can_run: impl Fn(&Path) -> bool) -> Option<PathBuf> {
    if program.is_empty() {
        return None;
    }
    if program.contains('/') {
        let path = PathBuf::from(program);
        return can_run(&path).then_some(path);
    }
    dirs.iter()
        .filter(|dir| dir.is_absolute())
        .map(|dir| dir.join(program))
        .find(|candidate| can_run(candidate))
}

#[cfg(unix)]
fn is_executable(path: &Path) -> bool {
    use std::os::unix::fs::PermissionsExt as _;
    std::fs::metadata(path)
        .is_ok_and(|meta| meta.is_file() && meta.permissions().mode() & 0o111 != 0)
}

/// The folders installers put agents and their runtimes in, after the shell's and Studio's own
/// PATH: Studio's own install folders for the CLI, mise's shims, Volta's and Bun's, and the
/// system's. nvm's folder names a Node version, so only the login shell finds it.
fn usual_folders(home: Option<&Path>) -> Vec<PathBuf> {
    if !cfg!(unix) {
        return Vec::new();
    }
    let mut folders = Vec::new();
    if let Some(home) = home {
        for dir in [
            ".local/bin",
            ".local/share/mise/shims",
            ".volta/bin",
            ".bun/bin",
        ] {
            folders.push(home.join(dir));
        }
    }
    for dir in [
        "/opt/homebrew/bin",
        "/usr/local/bin",
        "/usr/bin",
        "/bin",
        "/usr/sbin",
        "/sbin",
    ] {
        folders.push(PathBuf::from(dir));
    }
    folders
}

/// The login shell's PATH, then `inherited`, then `usual`: each absolute folder once, in that
/// order. A relative or empty entry names a folder under the agent's working directory, where
/// the agent writes, and is dropped.
fn merged(shell: Option<&OsStr>, inherited: Option<&OsStr>, usual: &[PathBuf]) -> OsString {
    let mut folders: Vec<PathBuf> = Vec::new();
    let listed = [shell, inherited]
        .into_iter()
        .flatten()
        .flat_map(|path| std::env::split_paths(path).collect::<Vec<_>>());
    for folder in listed.chain(usual.iter().cloned()) {
        if folder.is_absolute()
            && !folders.contains(&folder)
            && std::env::join_paths([&folder]).is_ok()
        {
            folders.push(folder);
        }
    }
    std::env::join_paths(folders).unwrap_or_default()
}

/// The person's login shell: `SHELL` when it names one, else the platform's default.
fn login_shell() -> Option<PathBuf> {
    std::env::var_os("SHELL")
        .map(PathBuf::from)
        .filter(|shell| shell.is_absolute())
        .or_else(|| {
            let default = if cfg!(target_os = "macos") {
                "/bin/zsh"
            } else {
                "/bin/sh"
            };
            Some(PathBuf::from(default))
        })
}

/// What reading the login shell's PATH came to.
#[derive(Debug, PartialEq, Eq)]
enum Read {
    Path(OsString),
    /// The shell failed, printed no marks, or had not finished in time.
    Nothing,
    /// The agent was stopped meanwhile.
    Stopped,
}

/// The PATH `shell` gives a login, interactive session, as a terminal would: startup files that
/// add Homebrew, mise or nvm run, and `printenv` prints the result between marks. Nothing when
/// the shell fails, prints no marks, or has not finished within `within`; stopped as soon as
/// `stopped` says so. Either way its tree is ended before this returns. The shell runs under a
/// supervisor of its own, contained as an agent is ([`crate::supervise`]). Its input is closed,
/// so a startup file that asks a question reads its end.
fn shell_path(
    shell: &Path,
    env: &BTreeMap<OsString, OsString>,
    within: Duration,
    stopped: &dyn Fn() -> bool,
) -> Read {
    use crate::supervise::{Exit, Invocation, Supervised, supervise};
    use std::io::Read as _;

    let script = format!("printf '%s' {MARK}; printenv PATH; printf '%s' {MARK}");
    let invocation = Invocation {
        program: shell.as_os_str().to_owned(),
        args: ["-l", "-i", "-c", &script].map(OsString::from).to_vec(),
        cwd: None,
        env: env.clone(),
    };
    // No line is ever written to it: its input closes as soon as it starts.
    let (_, no_lines) = std::sync::mpsc::channel::<String>();
    let Ok(Supervised {
        tree,
        started,
        exit,
        ..
    }) = supervise(move |_| Ok(invocation), no_lines)
    else {
        return Read::Nothing;
    };
    let deadline = Instant::now() + within;
    // Ends its tree, and waits until it is reaped (bounded by the supervisor's own bounds).
    let end = |why: Read| {
        tree.stop.now(Duration::ZERO);
        exit.recv().ok();
        why
    };
    let started = loop {
        if stopped() {
            return end(Read::Stopped);
        }
        if Instant::now() >= deadline {
            return end(Read::Nothing);
        }
        match started.recv_timeout(LOOK) {
            Ok(started) => break started,
            Err(std::sync::mpsc::RecvTimeoutError::Timeout) => {}
            Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => return end(Read::Nothing),
        }
    };
    let (mut stdout, mut stderr) = (started.stdout, started.stderr);
    let (sender, read) = std::sync::mpsc::channel();
    // Read on threads so a shell that prints much cannot fill a pipe and stall.
    std::thread::spawn(move || {
        let mut output = Vec::new();
        (&mut stdout)
            .take(SHELL_OUTPUT)
            .read_to_end(&mut output)
            .ok();
        sender.send(output).ok();
        std::io::copy(&mut stdout, &mut std::io::sink()).ok();
    });
    std::thread::spawn(move || {
        std::io::copy(&mut stderr, &mut std::io::sink()).ok();
    });
    loop {
        if stopped() {
            return end(Read::Stopped);
        }
        if Instant::now() >= deadline {
            return end(Read::Nothing);
        }
        match exit.recv_timeout(LOOK) {
            Ok(Exit::Ended { .. }) => break,
            Ok(Exit::NotStarted(_)) | Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => {
                return Read::Nothing;
            }
            Err(std::sync::mpsc::RecvTimeoutError::Timeout) => {}
        }
    }
    let left = deadline.saturating_duration_since(Instant::now());
    match read.recv_timeout(left.max(Duration::from_millis(100))) {
        Ok(output) => marked_path(&output).map_or(Read::Nothing, Read::Path),
        Err(_) => Read::Nothing,
    }
}

/// The text between the first and the last [`MARK`] of `output`, trimmed; `None` when it is
/// empty or the marks are missing.
fn marked_path(output: &[u8]) -> Option<OsString> {
    let text = String::from_utf8_lossy(output);
    let start = text.find(MARK)? + MARK.len();
    let end = text.rfind(MARK)?;
    let path = text.get(start..end)?.trim();
    (!path.is_empty()).then(|| OsString::from(path))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The presets run `npx`, which needs Node.js: a missing one says so, naming Node.js rather
    /// than the tool (spec 029).
    #[test]
    fn a_missing_node_tool_names_node() {
        assert!(runs_on_node("npx"));
        assert!(runs_on_node("/opt/homebrew/bin/npx"));
        assert!(runs_on_node("npx.cmd"));
        assert!(!runs_on_node("codex"));
        assert_eq!(missing_message("npx"), NODE_MISSING);
    }
    #[cfg(unix)]
    fn joined(folders: &[&str]) -> OsString {
        std::env::join_paths(folders).unwrap()
    }

    /// The agent's PATH is the shell's, then Studio's, then the usual folders, each folder once;
    /// relative and empty entries are dropped. Started from the Dock, Studio's own PATH is
    /// launchd's, and the shell's brings Homebrew's and nvm's folders in front of it.
    #[cfg(unix)]
    #[test]
    fn the_agent_path_puts_the_shells_folders_first_and_lists_each_once() {
        let shell = joined(&[
            "/Users/a/.nvm/versions/node/v22/bin",
            "/opt/homebrew/bin",
            "bin",
            "/usr/bin",
        ]);
        let launchd = OsString::from("/usr/bin:/bin:/usr/sbin:/sbin:");
        let usual = usual_folders(Some(Path::new("/Users/a")));
        let path = merged(Some(&shell), Some(&launchd), &usual);
        let folders: Vec<PathBuf> = std::env::split_paths(&path).collect();
        assert_eq!(
            folders[..5],
            [
                "/Users/a/.nvm/versions/node/v22/bin",
                "/opt/homebrew/bin",
                "/usr/bin",
                "/bin",
                "/usr/sbin"
            ]
            .map(PathBuf::from)
        );
        assert!(folders.contains(&PathBuf::from("/Users/a/.local/bin")));
        assert!(folders.contains(&PathBuf::from("/Users/a/.local/share/mise/shims")));
        assert!(folders.iter().all(|folder| folder.is_absolute()));
        let mut unique = folders.clone();
        unique.dedup();
        unique.sort();
        unique.dedup();
        assert_eq!(unique.len(), folders.len(), "{folders:?}");

        // No shell to read (it timed out): launchd's PATH still gains the install folders.
        let path = merged(None, Some(&launchd), &usual);
        let folders: Vec<PathBuf> = std::env::split_paths(&path).collect();
        assert_eq!(folders[0], PathBuf::from("/usr/bin"));
        assert!(folders.contains(&PathBuf::from("/opt/homebrew/bin")));
        assert!(folders.contains(&PathBuf::from("/usr/local/bin")));
    }

    /// The login shell Studio reads the PATH from is a child too: a fake shell that prints its
    /// whole environment between the marks is given none of Studio's secrets (finding 1).
    #[cfg(unix)]
    #[test]
    fn the_login_shell_is_given_none_of_studios_secrets() {
        use std::os::unix::fs::PermissionsExt as _;
        let dir = tempfile::tempdir().unwrap();
        let shell = dir.path().join("fake-shell");
        std::fs::write(
            &shell,
            format!("#!/bin/sh\nprintf '%s' {MARK}; /usr/bin/env; printf '%s' {MARK}\n"),
        )
        .unwrap();
        std::fs::set_permissions(&shell, std::fs::Permissions::from_mode(0o755)).unwrap();
        let studio = [
            ("HOME", "/home/a"),
            ("OMNIGRAPH_STUDIO_TOKEN", "sentinel-studio"),
            ("OP_CONNECT_TOKEN", "sentinel-op"),
            ("ANTHROPIC_API_KEY", "sentinel-anthropic"),
        ]
        .map(|(name, value)| (OsString::from(name), OsString::from(value)));
        let env = crate::env::built(&[], studio);
        let Read::Path(given) = shell_path(&shell, &env, SHELL_WITHIN, &|| false) else {
            panic!("no PATH read");
        };
        let given = given.to_string_lossy();
        assert!(!given.contains("sentinel"), "{given}");
        assert!(given.contains("HOME=/home/a"), "{given}");
    }

    /// A shell whose startup files print without end is read up to a limit, and its PATH is
    /// still found when it comes first (finding 9).
    #[cfg(unix)]
    #[test]
    fn a_shell_that_prints_without_end_is_read_up_to_a_limit() {
        use std::os::unix::fs::PermissionsExt as _;
        let dir = tempfile::tempdir().unwrap();
        let shell = dir.path().join("chatty-shell");
        std::fs::write(
            &shell,
            format!(
                "#!/bin/sh\nprintf '%s' {MARK}/usr/bin{MARK}\nhead -c 8000000 /dev/zero | tr '\\0' x\n"
            ),
        )
        .unwrap();
        std::fs::set_permissions(&shell, std::fs::Permissions::from_mode(0o755)).unwrap();
        let found = shell_path(&shell, &BTreeMap::new(), SHELL_WITHIN, &|| false);
        assert_eq!(found, Read::Path(OsString::from("/usr/bin")));
    }

    /// A login shell whose startup files hang is given up on, and what it started goes with it
    /// (second review of PR #232, finding 12): its whole group is killed, not the shell alone.
    #[cfg(unix)]
    #[test]
    fn a_shell_that_hangs_is_ended_with_what_it_started() {
        use std::os::unix::fs::PermissionsExt as _;
        let dir = tempfile::tempdir().unwrap();
        let pidfile = dir.path().join("pid");
        let shell = dir.path().join("hanging-shell");
        std::fs::write(
            &shell,
            format!(
                "#!/bin/sh\nsleep 300 & echo $! > {}\nsleep 300\n",
                pidfile.display()
            ),
        )
        .unwrap();
        std::fs::set_permissions(&shell, std::fs::Permissions::from_mode(0o755)).unwrap();
        assert_eq!(
            shell_path(
                &shell,
                &BTreeMap::new(),
                Duration::from_millis(500),
                &|| false
            ),
            Read::Nothing
        );
        let pid: i32 = std::fs::read_to_string(&pidfile)
            .unwrap()
            .trim()
            .parse()
            .unwrap();
        assert!(crate::supervise::tests::ended_within(
            pid,
            Duration::from_secs(2)
        ));
    }

    /// Third review of PR #232, finding 5: the search for the PATH could not be stopped, so a
    /// Stop while a slow login shell ran waited it out. Stopped, the shell and what it started
    /// end at once, well before the search's own limit.
    #[cfg(unix)]
    #[test]
    fn a_stop_ends_the_search_and_the_shell_at_once() {
        use std::os::unix::fs::PermissionsExt as _;
        use std::sync::atomic::{AtomicBool, Ordering};
        let dir = tempfile::tempdir().unwrap();
        let pidfile = dir.path().join("pid");
        let shell = dir.path().join("slow-shell");
        std::fs::write(
            &shell,
            format!(
                "#!/bin/sh\nsleep 300 & echo $! > {}\nsleep 300\n",
                pidfile.display()
            ),
        )
        .unwrap();
        std::fs::set_permissions(&shell, std::fs::Permissions::from_mode(0o755)).unwrap();
        let stop = std::sync::Arc::new(AtomicBool::new(false));
        {
            let (stop, pidfile) = (stop.clone(), pidfile.clone());
            std::thread::spawn(move || {
                while !pidfile.exists() {
                    std::thread::sleep(Duration::from_millis(10));
                }
                stop.store(true, Ordering::SeqCst);
            });
        }
        let began = Instant::now();
        let read = shell_path(&shell, &BTreeMap::new(), Duration::from_secs(60), &|| {
            stop.load(Ordering::SeqCst)
        });
        assert_eq!(read, Read::Stopped);
        assert!(
            began.elapsed() < Duration::from_secs(10),
            "{:?}",
            began.elapsed()
        );
        let pid: i32 = std::fs::read_to_string(&pidfile)
            .unwrap()
            .trim()
            .parse()
            .unwrap();
        assert!(crate::supervise::tests::ended_within(
            pid,
            Duration::from_secs(2)
        ));
    }

    /// Startup files may print before and after the PATH; only what the marks bracket counts.
    #[test]
    fn the_path_is_read_between_the_marks() {
        let output = format!("Welcome!\n{MARK}/opt/homebrew/bin:/usr/bin\n{MARK}bye\n");
        assert_eq!(
            marked_path(output.as_bytes()),
            Some(OsString::from("/opt/homebrew/bin:/usr/bin"))
        );
        assert_eq!(marked_path(b"no marks here"), None);
        assert_eq!(marked_path(format!("{MARK}\n{MARK}").as_bytes()), None);
    }
}
