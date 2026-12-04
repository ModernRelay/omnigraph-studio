//! The agent's Omnigraph CLI, as the agent panel finds, checks and runs it (spec 013). It is the
//! agent's alone: Studio's own graph list runs no CLI (spec 053).
//!
//! The panel looks for the CLI where [`candidates`] says: first the one Studio's settings name
//! (`omnigraph_cli`, [`configured`]), then on `PATH` and in the install folders. A program is the
//! agent's CLI when what `version --json` reports is Studio's HTTP contract
//! ([`graph_client::CONTRACT`]); what a program was found to be is remembered across launches
//! until its file changes ([`probe`]). It runs off the main thread with a timeout, one look at a
//! time ([`take_turn`]), its standard input empty, and none of Omnigraph's variables
//! ([`omnigraph_variables`]). The conversation's home and its wrapper are `cli_home`'s.

use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, SystemTime};

use futures::channel::oneshot;
use futures::{AsyncReadExt as _, FutureExt as _};
use serde::{Deserialize, Serialize};
use serde_json::Value;

/// The program's name.
const CLI_NAME: &str = if cfg!(windows) {
    "omnigraph.exe"
} else {
    "omnigraph"
};

/// What the name of every Omnigraph variable starts with, in any ASCII case
/// ([`is_omnigraph_variable`]).
pub const VARIABLE_PREFIX: &str = "OMNIGRAPH_";

/// How to install the newest Omnigraph release, as its install guide gives it: what the agent's
/// CLI and the Open dialog show for a missing or old CLI (spec 029).
pub const INSTALL: &str = if cfg!(windows) {
    "powershell -NoProfile -ExecutionPolicy Bypass -Command \"iwr -UseBasicParsing \
     https://raw.githubusercontent.com/ModernRelay/omnigraph/main/scripts/install.ps1 | iex\""
} else {
    "curl -fsSL https://raw.githubusercontent.com/ModernRelay/omnigraph/main/scripts/install.sh \
     | bash"
};

/// How much of the answer to `version --json` is read.
const MAX_ANSWER_BYTES: usize = 4 * 1024 * 1024;

/// How long a CLI may take to answer `version --json`. In this crate's tests, an hour: a
/// stand-in is a shell script written by the test, whose first run macOS scans before it starts
/// (seconds while builds run, spec 013) and which waits for its turn behind every other test's,
/// so no bound is reached by the machine being busy. Only a test that sets a short timeout of
/// its own, on a stand-in that never answers, reaches one.
const READ_TIMEOUT: Duration = if cfg!(test) {
    Duration::from_secs(3600)
} else {
    Duration::from_secs(10)
};

/// The agent's CLI: a program that speaks Studio's HTTP contract.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FoundCli {
    pub path: PathBuf,
    /// Its release, as `version --json` reports it.
    pub version: String,
}

/// The CLI Studio's settings name (`omnigraph_cli`), kept in step with them by the panel's
/// `init`: where the agent's CLI is looked for first.
static CONFIGURED: Mutex<Option<PathBuf>> = Mutex::new(None);

/// The CLI Studio's settings name (`omnigraph_cli`), its `~` taken as the home folder; `None`
/// when the setting is empty.
pub fn configured() -> Option<PathBuf> {
    CONFIGURED
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .clone()
}

/// Takes `setting`, the value of `omnigraph_cli`, as the first place the agent's CLI is looked
/// for.
pub(crate) fn set_configured(setting: Option<&str>) {
    let path = setting.filter(|path| !path.is_empty()).map(expand_home);
    *CONFIGURED.lock().unwrap_or_else(PoisonError::into_inner) = path;
}

/// `path` with a leading `~/` (or `~\` on Windows) as the person's home folder: how a path the
/// person wrote in the settings is read.
fn expand_home(path: &str) -> PathBuf {
    let rest = path
        .strip_prefix("~/")
        .or_else(|| path.strip_prefix("~\\").filter(|_| cfg!(windows)));
    match (rest, std::env::home_dir()) {
        (Some(rest), Some(home)) => home.join(rest),
        _ => PathBuf::from(path),
    }
}

/// Where the agent's CLI is looked for, in order: the one Studio's settings name
/// ([`configured`]), each directory on `PATH`, then `~/.local/bin`, `/opt/homebrew/bin` and
/// `/usr/local/bin`, where its installers put it. Every place is listed whether or not a program
/// is there; [`installed`] takes the programs there.
pub fn candidates() -> Vec<PathBuf> {
    let mut places: Vec<PathBuf> = Vec::new();
    let mut push = |path: PathBuf| {
        if !places.contains(&path) {
            places.push(path);
        }
    };
    if let Some(path) = configured() {
        push(path);
    }
    if let Some(path) = std::env::var_os("PATH") {
        // An empty or relative entry (`.`) names Studio's own working directory, which no one
        // chose to hold the CLI, and a program found there runs again by its relative path:
        // only absolute directories are looked in, as the Windows launcher does.
        for dir in std::env::split_paths(&path).filter(|dir| dir.is_absolute()) {
            push(dir.join(CLI_NAME));
        }
    }
    if let Some(home) = std::env::home_dir() {
        push(home.join(".local/bin").join(CLI_NAME));
    }
    if cfg!(unix) {
        for dir in ["/opt/homebrew/bin", "/usr/local/bin"] {
            push(Path::new(dir).join(CLI_NAME));
        }
    }
    places
}

/// The programs among `places` that can be run, in their order, each file once: a place that
/// links to a program listed before it is that program.
pub fn installed(places: &[PathBuf]) -> Vec<PathBuf> {
    let mut seen: Vec<PathBuf> = Vec::new();
    let mut programs = Vec::new();
    for program in places {
        if !is_executable(program) {
            continue;
        }
        let canonical = std::fs::canonicalize(program).unwrap_or_else(|_| program.clone());
        if seen.contains(&canonical) {
            continue;
        }
        seen.push(canonical);
        programs.push(program.clone());
    }
    programs
}

/// What a file's stamp holds: when it was last written, its size, and its permissions.
type FileStamp = (SystemTime, u64, u32);

/// The stamp of the file at `path`, `None` when it is not there: a program rewritten
/// (upgraded), or its permissions changed, has another.
fn stamp(path: &Path) -> Option<FileStamp> {
    let metadata = std::fs::metadata(path).ok()?;
    Some((
        metadata.modified().ok()?,
        metadata.len(),
        permission_bits(&metadata.permissions()),
    ))
}

/// A file's permissions as a number: its mode on Unix, else whether it is read-only.
fn permission_bits(permissions: &std::fs::Permissions) -> u32 {
    #[cfg(unix)]
    {
        std::os::unix::fs::PermissionsExt::mode(permissions)
    }
    #[cfg(not(unix))]
    {
        u32::from(permissions.readonly())
    }
}

/// What a program the panel looked at was found to be, its file's stamp then, and what was asked
/// of a CLI then ([`requirements`]).
#[derive(Debug, Clone, Serialize, Deserialize)]
struct Probed {
    path: PathBuf,
    stamp: FileStamp,
    /// [`requirements`] when it was probed; an entry kept under other ones, or none (an earlier
    /// Studio's), is probed again.
    #[serde(default)]
    requires: String,
    found: Result<FoundCli, String>,
}

/// What is asked of a CLI, in words: a program judged under other words is judged again, so a
/// Studio that asks more or less than the one that probed it does not take its verdict.
fn requirements() -> String {
    format!("HTTP contract {}", graph_client::CONTRACT)
}

/// What each program the panel looked at was found to be, kept in Studio's data directory
/// (`cli_probes.json`) as well as in memory, so a launch asks a program nothing it asked before:
/// a program is probed again only when its file changes (its modification time, size or
/// permissions). A probe is one command, `version --json`.
struct Probes {
    /// The file was read: at the first look of a run.
    read: bool,
    held: Vec<Probed>,
}

/// How many programs are remembered: the places the CLI is looked for, a few times over.
const PROBES_KEPT: usize = 32;

static PROBED: Mutex<Probes> = Mutex::new(Probes {
    read: false,
    held: Vec::new(),
});

fn probes_path() -> PathBuf {
    studio_settings::data_dir().join("cli_probes.json")
}

impl Probes {
    /// The programs remembered, read from the data directory at the first look; a file that
    /// is not there or cannot be read remembers none, and the next probe replaces it.
    fn lock() -> MutexGuard<'static, Probes> {
        let mut probes = PROBED.lock().unwrap_or_else(PoisonError::into_inner);
        if !std::mem::replace(&mut probes.read, true) {
            probes.held = std::fs::read(probes_path())
                .ok()
                .and_then(|bytes| serde_json::from_slice(&bytes).ok())
                .unwrap_or_default();
        }
        probes
    }

    /// What `program` was found to be while its file had `stamp`.
    fn find(&self, program: &Path, stamp: FileStamp) -> Option<Result<FoundCli, String>> {
        self.held
            .iter()
            .find(|probed| {
                probed.path == program && probed.stamp == stamp && probed.requires == requirements()
            })
            .map(|probed| probed.found.clone())
    }

    /// Remembers what `program` was found to be while its file had `stamp`, in place of what
    /// it was before, and writes the list on the write thread.
    fn keep(&mut self, program: &Path, stamp: FileStamp, found: Result<FoundCli, String>) {
        self.held.retain(|probed| probed.path != program);
        self.held.push(Probed {
            path: program.to_owned(),
            stamp,
            requires: requirements(),
            found,
        });
        let excess = self.held.len().saturating_sub(PROBES_KEPT);
        self.held.drain(..excess);
        if let Ok(text) = serde_json::to_vec_pretty(&self.held) {
            studio_settings::write_atomic_in_turn(
                probes_path(),
                text,
                studio_settings::Access::Private,
            );
        }
    }
}

/// Why a program is not the agent's CLI: its own answer, which stands while its file does not
/// change (`lasting`), or a run that did not end (a timeout, a program that could not start),
/// which is asked again next time.
struct Unfit {
    why: String,
    lasting: bool,
}

impl Unfit {
    fn lasting(why: impl Into<String>) -> Self {
        Self {
            why: why.into(),
            lasting: true,
        }
    }
}

/// `program` as the agent's CLI: one whose `version --json` reports Studio's HTTP contract.
/// Otherwise why not, in words that follow its path ("is 0.15.0, which speaks HTTP contract
/// 0.15, not Studio's 0.14"). What it was found to be is remembered while its file is unchanged
/// ([`Probes`]); otherwise it is probed in the turn held.
pub async fn probe(program: &Path, turn: &Held) -> Result<FoundCli, String> {
    let stamp = stamp(program);
    if let Some(found) = stamp.and_then(|stamp| Probes::lock().find(program, stamp)) {
        return found;
    }
    let probed = probe_now(program, turn).await;
    let lasting = probed.as_ref().err().is_none_or(|unfit| unfit.lasting);
    if lasting && let Some(stamp) = stamp {
        let kept = match &probed {
            Ok(found) => Ok(found.clone()),
            Err(unfit) => Err(unfit.why.clone()),
        };
        Probes::lock().keep(program, stamp, kept);
    }
    probed.map_err(|unfit| unfit.why)
}

/// [`probe`], run now, in the turn held.
async fn probe_now(program: &Path, turn: &Held) -> Result<FoundCli, Unfit> {
    let transient = |unrun: Unrun| Unfit {
        why: match unrun {
            Unrun::Timeout => {
                "did not answer `version --json` in time, and is asked again".to_owned()
            }
            Unrun::Failed(error) => format!("could not be run ({error}), and is asked again"),
        },
        lasting: false,
    };
    let ran = run(
        turn,
        command(program, &["version", "--json"]),
        READ_TIMEOUT,
        MAX_ANSWER_BYTES,
    )
    .await
    .map_err(transient)?;
    let json = Some(ran)
        .filter(|ran| ran.status.success())
        .and_then(|ran| serde_json::from_slice::<Value>(&ran.stdout).ok())
        .ok_or_else(|| {
            Unfit::lasting(
                "answers no `version --json` (older than Omnigraph 0.14, or not its CLI)",
            )
        })?;
    let version = json
        .get("version")
        .and_then(Value::as_str)
        .unwrap_or("a build that names no version")
        .to_owned();
    match json.get("http_contract").and_then(Value::as_str) {
        Some(contract) if contract == graph_client::CONTRACT => Ok(FoundCli {
            path: program.to_owned(),
            version,
        }),
        Some(contract) => Err(Unfit::lasting(format!(
            "is {version}, which speaks HTTP contract {contract}, not Studio's {}",
            graph_client::CONTRACT
        ))),
        None => Err(Unfit::lasting(format!(
            "is {version}, which reports no HTTP contract"
        ))),
    }
}

/// `program` with `args`, as the panel starts it ([`scrubbed`]).
fn command(program: &Path, args: &[&str]) -> std::process::Command {
    let mut command = scrubbed(program, std::env::vars_os().map(|(name, _)| name));
    command.args(args);
    command
}

/// `program` as the panel starts it: with no Omnigraph variable from Studio's environment
/// (whose names are `names`), and with no colours in what it says.
fn scrubbed(
    program: &Path,
    names: impl IntoIterator<Item = std::ffi::OsString>,
) -> std::process::Command {
    let mut command = std::process::Command::new(program);
    for name in omnigraph_variables(names, &[]) {
        command.env_remove(name);
    }
    command.env("NO_COLOR", "1");
    command
}

/// Whether `name` is one of Omnigraph's variables: it starts with [`VARIABLE_PREFIX`], in any
/// ASCII case. That takes in the CLI's tokens and addressing, tokens kept for other servers
/// (`OMNIGRAPH_MR_BEARER_TOKEN`) and a local server's token list alike, and a variable Omnigraph
/// adds later without a list to keep. Windows reads a name in any case (there
/// `omnigraph_profile` is the profile); elsewhere such a name is taken in too, which removes
/// nothing a program needs.
fn is_omnigraph_variable(name: &str) -> bool {
    name.get(..VARIABLE_PREFIX.len())
        .is_some_and(|start| start.eq_ignore_ascii_case(VARIABLE_PREFIX))
}

/// The Omnigraph variables among `names` that a process the panel starts must not inherit,
/// sorted and each once ([`is_omnigraph_variable`]): every one but those `kept`, matched in any
/// ASCII case too, as Windows reads names. The probe keeps none; the agent keeps those its
/// settings set. A name that is not Unicode is left: it cannot be named on a command line here,
/// and no program reads it by an Omnigraph name, which is.
pub fn omnigraph_variables(
    names: impl IntoIterator<Item = std::ffi::OsString>,
    kept: &[&str],
) -> Vec<String> {
    let mut found: Vec<String> = names
        .into_iter()
        .filter_map(|name| name.into_string().ok())
        .filter(|name| is_omnigraph_variable(name))
        .filter(|name| !kept.iter().any(|kept| kept.eq_ignore_ascii_case(name)))
        .collect();
    found.sort();
    found.dedup();
    found
}

/// What a finished run printed ([`run`]).
struct Ran {
    status: std::process::ExitStatus,
    stdout: Vec<u8>,
}

/// Why a run gave no output ([`run`]).
enum Unrun {
    /// It did not end within its timeout, and was stopped.
    Timeout,
    /// It could not be started, or its output read.
    Failed(String),
}

/// The panel's turn at the CLI: one look for a conversation's CLI at a time, held for the whole
/// look. Two conversations opened together would otherwise probe the same programs twice; in
/// turn, the second finds what the first found remembered ([`Probes`]). The looks waiting take
/// the turn in the order they asked, but one a person waits on (its `hurry` raised) goes first.
static TURN: Turn = Turn::new();

/// The queue for [`TURN`].
struct Turn {
    queue: Mutex<Queue>,
}

struct Queue {
    /// A look holds the turn.
    held: bool,
    /// Numbers the looks that waited.
    asked: u64,
    /// The looks waiting, in the order they asked.
    waiting: Vec<Waiter>,
}

/// A look waiting for the turn: given it through `give`.
struct Waiter {
    id: u64,
    hurry: Arc<AtomicBool>,
    give: oneshot::Sender<()>,
}

/// The panel's turn at the CLI, held by one look: [`probe`] runs a command only in it, and
/// dropped it passes to the next look waiting.
pub struct Held(&'static Turn);

impl Drop for Held {
    fn drop(&mut self) {
        self.0.pass();
    }
}

/// A look waiting for the turn. Dropped before it took the turn (its caller stopped waiting), it
/// leaves the queue, or, given the turn meanwhile, passes it on: a turn given to a caller gone
/// would otherwise be held by nobody, and every later look wait for it.
struct Asking {
    turn: &'static Turn,
    id: u64,
    /// Dropped after `drop` has run, so a turn given while it runs reaches this receiver.
    given: oneshot::Receiver<()>,
    taken: bool,
}

impl Drop for Asking {
    fn drop(&mut self) {
        if self.taken {
            return;
        }
        let mut queue = self.turn.queue();
        match queue.waiting.iter().position(|waiter| waiter.id == self.id) {
            Some(at) => {
                queue.waiting.remove(at);
            }
            // Out of the queue unasked: given the turn.
            None => {
                drop(queue);
                self.turn.pass();
            }
        }
    }
}

impl Turn {
    const fn new() -> Self {
        Self {
            queue: Mutex::new(Queue {
                held: false,
                asked: 0,
                waiting: Vec::new(),
            }),
        }
    }

    fn queue(&self) -> MutexGuard<'_, Queue> {
        self.queue.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// The turn, once the looks before this one are done, or `None` past `bound`.
    async fn take(&'static self, hurry: &Arc<AtomicBool>, bound: Duration) -> Option<Held> {
        let mut asking = {
            let mut queue = self.queue();
            if !queue.held {
                queue.held = true;
                return Some(Held(self));
            }
            queue.asked += 1;
            let id = queue.asked;
            let (give, given) = oneshot::channel();
            queue.waiting.push(Waiter {
                id,
                hurry: hurry.clone(),
                give,
            });
            Asking {
                turn: self,
                id,
                given,
                taken: false,
            }
        };
        let given = {
            let given = (&mut asking.given).fuse();
            let waited = smol::Timer::after(bound).fuse();
            futures::pin_mut!(given, waited);
            futures::select! {
                _ = given => true,
                // Given the turn as the bound passed, it is taken all the same.
                _ = waited => !self.queue().waiting.iter().any(|waiter| waiter.id == asking.id),
            }
        };
        if !given {
            return None;
        }
        asking.taken = true;
        Some(Held(self))
    }

    /// Gives the turn to the next look waiting, a hurried one first; with none, frees it.
    fn pass(&self) {
        let mut queue = self.queue();
        loop {
            let next = queue
                .waiting
                .iter()
                .position(|waiter| waiter.hurry.load(Ordering::SeqCst))
                .or((!queue.waiting.is_empty()).then_some(0));
            let Some(next) = next else {
                queue.held = false;
                return;
            };
            let waiter = queue.waiting.remove(next);
            if waiter.give.send(()).is_ok() {
                return;
            }
        }
    }

    /// Whether the look asked with `hurry` waits for the turn.
    #[cfg(all(test, unix))]
    fn waits_for(&self, hurry: &Arc<AtomicBool>) -> bool {
        self.queue()
            .waiting
            .iter()
            .any(|waiter| Arc::ptr_eq(&waiter.hurry, hurry))
    }
}

/// Forgets the programs probed, as a new launch starts: the next look reads the data
/// directory's file again.
#[cfg(all(test, unix))]
fn forget_probes() {
    let mut probes = PROBED.lock().unwrap_or_else(PoisonError::into_inner);
    probes.read = false;
    probes.held.clear();
}

/// The panel's turn at the CLI for one look, waited for `bound` at most: one held back past it
/// by another look is not run, and says so, naming what it would have run (`asked`). While
/// `hurry` is raised the look goes before those waiting that nobody hurries.
pub async fn take_turn(
    hurry: &Arc<AtomicBool>,
    bound: Duration,
    asked: &str,
) -> Result<Held, String> {
    TURN.take(hurry, bound).await.ok_or_else(|| {
        format!(
            "the Omnigraph CLI was busy with another of Studio's looks for {} s, so {asked} was \
             not run",
            bound.as_secs()
        )
    })
}

/// Runs `command`, in the turn its look holds at the CLI ([`TURN`]), with its standard input
/// empty, what it writes to standard error dropped, and at most `limit` bytes of its standard
/// output read from a pipe. Past `timeout` the process is stopped. Every command the panel runs
/// to find and check the agent's CLI runs here; the agent's own commands (`omnigraph_run`) do
/// not.
async fn run(
    _turn: &Held,
    command: std::process::Command,
    timeout: Duration,
    limit: usize,
) -> Result<Ran, Unrun> {
    let mut child = smol::process::Command::from(command)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .kill_on_drop(true)
        .spawn()
        .map_err(|error| Unrun::Failed(error.to_string()))?;
    let Some(stdout) = child.stdout.take() else {
        return Err(Unrun::Failed("its output could not be read".to_owned()));
    };
    let work = async move {
        let mut out = Vec::new();
        let exited = {
            let read = read_into(stdout, limit, &mut out).fuse();
            let exit = child.status().fuse();
            futures::pin_mut!(read, exit);
            futures::select! {
                read = read => {
                    read.map_err(|error| error.to_string())?;
                    None
                }
                // Ended: what it wrote is in its pipe, which a program it started may hold open
                // after it. It is read a moment more, not until that program ends, which would
                // hold the turn to the timeout.
                status = exit => {
                    let grace = smol::Timer::after(PIPES_AFTER_EXIT).fuse();
                    futures::pin_mut!(grace);
                    futures::select! {
                        read = read => read.map_err(|error| error.to_string())?,
                        _ = grace => {}
                    };
                    Some(status)
                }
            }
        };
        let status = match exited {
            Some(status) => status,
            None => child.status().await,
        }
        .map_err(|error| error.to_string())?;
        Ok::<_, String>(Ran {
            status,
            stdout: out,
        })
    }
    .fuse();
    let timer = smol::Timer::after(timeout).fuse();
    futures::pin_mut!(work, timer);
    futures::select! {
        ran = work => ran.map_err(Unrun::Failed),
        _ = timer => Err(Unrun::Timeout),
    }
}

/// Reads `pipe` into `into` up to `bound` bytes, then closes it with the read: a program that
/// writes more then stops (its next write fails) rather than waiting on a full pipe that stays
/// open. What was read stays in `into` should the read be given up first.
async fn read_into(
    pipe: impl futures::AsyncRead + Unpin,
    bound: usize,
    into: &mut Vec<u8>,
) -> std::io::Result<()> {
    pipe.take(bound as u64).read_to_end(into).await.map(|_| ())
}

/// How long a command's output is read after it ends: what it wrote is in its pipe by then, and
/// a program it started that holds the pipe open is not waited for.
const PIPES_AFTER_EXIT: Duration = Duration::from_millis(250);

#[cfg(unix)]
fn is_executable(path: &Path) -> bool {
    use std::os::unix::fs::PermissionsExt as _;
    std::fs::metadata(path)
        .is_ok_and(|meta| meta.is_file() && meta.permissions().mode() & 0o111 != 0)
}

#[cfg(not(unix))]
fn is_executable(path: &Path) -> bool {
    std::fs::metadata(path).is_ok_and(|meta| meta.is_file())
}

#[cfg(all(test, unix))]
pub(crate) mod tests {
    use std::os::unix::fs::PermissionsExt as _;
    use std::sync::{RwLock, RwLockReadGuard, RwLockWriteGuard};

    use super::*;

    /// What `version --json` reports in the Omnigraph 0.14.0 release.
    const VERSION: &str = r#"{"version":"0.14.0","channel":"stable","commit":"60bfd19db780fdff3a5178f959c1204143420114","http_contract":"0.14","protocols":{"target":2,"credential":2,"access":2},"internal_schema":{"writes":16,"serves":[14,16]}}"#;

    /// A stand-in for the Omnigraph CLI: a shell script that answers `version --json` from a
    /// file in its directory, and records each call.
    struct StandIn {
        dir: PathBuf,
        program: PathBuf,
    }

    impl StandIn {
        /// A stand-in named `name`, made under the test's hold on the probe cache: its probes
        /// write the cache's file.
        fn new(_held: &CacheHold, name: &str) -> Self {
            let dir = std::env::temp_dir()
                .join(format!("studio-cli-stand-in-{name}-{}", std::process::id()));
            std::fs::remove_dir_all(&dir).ok();
            std::fs::create_dir_all(&dir).unwrap();
            let program = dir.join("omnigraph");
            let script = format!(
                r#"#!/bin/sh
dir='{dir}'
echo "$*" >> "$dir/calls"
case "$*" in
  "version --json") cat "$dir/version.json"; exit 0 ;;
esac
echo "error: unrecognized subcommand '$1'" >&2
exit 64
"#,
                dir = dir.display()
            );
            std::fs::write(&program, script).unwrap();
            std::fs::set_permissions(&program, std::fs::Permissions::from_mode(0o755)).unwrap();
            let stand_in = Self { dir, program };
            stand_in.write("version.json", VERSION);
            stand_in
        }

        fn write(&self, file: &str, contents: &str) {
            std::fs::write(self.dir.join(file), contents).unwrap();
        }

        fn calls(&self) -> Vec<String> {
            let calls = std::fs::read_to_string(self.dir.join("calls")).unwrap_or_default();
            std::fs::remove_file(self.dir.join("calls")).ok();
            calls.lines().map(str::to_owned).collect()
        }

        fn programs(&self) -> Vec<PathBuf> {
            vec![self.program.clone()]
        }
    }

    impl Drop for StandIn {
        fn drop(&mut self) {
            std::fs::remove_dir_all(&self.dir).ok();
        }
    }

    /// The probe cache is the process's, and the tests run at once. Every probe rewrites the
    /// cache's one file with each program the process remembers, so a probe in one test could
    /// replace what another wrote there, or bring back what it forgot ([`forget_probes`]). A
    /// test that probes therefore holds the cache: shared ([`probing`], `cli_home`'s tests too),
    /// or whole ([`probe_cache`]) for a test whose assertions need the cache to itself.
    static PROBE_CACHE: RwLock<()> = RwLock::new(());

    /// A test's hold on the probe cache, taken once at its start: a thread that asked for a
    /// second share would wait behind a test waiting for the whole, which waits on the first.
    pub(crate) enum CacheHold {
        Shared(#[expect(dead_code)] RwLockReadGuard<'static, ()>),
        Whole(#[expect(dead_code)] RwLockWriteGuard<'static, ()>),
    }

    pub(crate) fn probing() -> CacheHold {
        CacheHold::Shared(PROBE_CACHE.read().unwrap_or_else(PoisonError::into_inner))
    }

    fn probe_cache() -> CacheHold {
        CacheHold::Whole(PROBE_CACHE.write().unwrap_or_else(PoisonError::into_inner))
    }

    /// The first of `programs` that is the agent's CLI, as `cli_home` chooses it, in a turn of
    /// its own; otherwise each program found, with why it is not.
    fn found(programs: &[PathBuf]) -> Result<FoundCli, String> {
        smol::block_on(async {
            let turn = take_turn(&Arc::default(), READ_TIMEOUT, "a look for the CLI").await?;
            let mut unfit = Vec::new();
            for program in installed(programs) {
                match probe(&program, &turn).await {
                    Ok(found) => return Ok(found),
                    Err(why) => unfit.push(format!("{} {why}", program.display())),
                }
            }
            Err(unfit.join("; "))
        })
    }

    /// A CLI is chosen when its `version --json` reports Studio's HTTP contract, whatever
    /// protocols it reports; one that answers no `version --json`, speaks another contract or
    /// reports none is passed over, and each one passed over is named with why.
    #[test]
    fn a_cli_is_chosen_by_its_contract() {
        let cache = probe_cache();
        let old = StandIn::new(&cache, "old");
        old.write("version.json", "not json");
        let other_contract = StandIn::new(&cache, "other-contract");
        other_contract.write(
            "version.json",
            r#"{"version":"0.15.0","http_contract":"0.15","protocols":{"target":2,"credential":2,"access":1}}"#,
        );
        let no_contract = StandIn::new(&cache, "no-contract");
        no_contract.write(
            "version.json",
            r#"{"version":"0.14.0-dev","protocols":{"target":1,"credential":1,"access":1}}"#,
        );
        // Protocols the CLI's targets once needed do not decide.
        let edge = StandIn::new(&cache, "edge");
        edge.write(
            "version.json",
            r#"{"version":"0.14.0-edge+7fff9df","channel":"edge","http_contract":"0.14","protocols":{"target":1,"credential":1,"access":1}}"#,
        );
        let current = StandIn::new(&cache, "current");
        let missing = old.dir.join("not-there");
        let not_executable = old.dir.join("plain");
        std::fs::write(&not_executable, "#!/bin/sh\n").unwrap();

        let unfit = [&old, &other_contract, &no_contract];
        let mut programs: Vec<PathBuf> = vec![missing, not_executable];
        programs.extend(unfit.iter().map(|stand_in| stand_in.program.clone()));
        // A place that links to a program listed before it is that program, probed once.
        let linked = old.dir.join("linked");
        std::os::unix::fs::symlink(&other_contract.program, &linked).unwrap();
        programs.push(linked);
        let why = found(&programs).unwrap_err();
        for said in [
            "answers no `version --json`",
            "is 0.15.0, which speaks HTTP contract 0.15, not Studio's 0.14",
            "is 0.14.0-dev, which reports no HTTP contract",
        ] {
            assert!(why.contains(said), "{said}: {why}");
        }
        assert!(
            !why.contains("not-there") && !why.contains("plain") && !why.contains("linked"),
            "{why}"
        );
        assert_eq!(why.matches("speaks HTTP contract 0.15").count(), 1);
        assert!(!why.contains("protocol "), "{why}");

        programs.push(edge.program.clone());
        programs.push(current.program.clone());
        let chosen = found(&programs).unwrap();
        assert_eq!(chosen.path, edge.program);
        assert_eq!(chosen.version, "0.14.0-edge+7fff9df");
        // Found again with no probe while the program is unchanged.
        let again = StandIn::new(&cache, "again");
        assert_eq!(found(&again.programs()).unwrap().version, "0.14.0");
        again.calls();
        found(&again.programs()).unwrap();
        assert!(again.calls().is_empty());
    }

    /// A program that could not be run, or did not answer in time, is asked again at the next
    /// look; only its own answer is kept while its file does not change.
    #[test]
    fn a_program_that_did_not_answer_is_asked_again() {
        let cache = probing();
        let cli = StandIn::new(&cache, "transient");
        // Runs through an interpreter that is not there yet, so it cannot start.
        let shell = cli.dir.join("shell");
        let program = cli.dir.join("late");
        let script = std::fs::read_to_string(&cli.program).unwrap().replacen(
            "#!/bin/sh",
            &format!("#!{}", shell.display()),
            1,
        );
        std::fs::write(&program, script).unwrap();
        std::fs::set_permissions(&program, std::fs::Permissions::from_mode(0o755)).unwrap();
        let programs = vec![program.clone()];
        let first = found(&programs).unwrap_err();
        assert!(first.contains("could not be run"), "{first}");
        std::os::unix::fs::symlink("/bin/sh", &shell).unwrap();
        assert_eq!(found(&programs).unwrap().path, program);
    }

    /// What a program was found to be is remembered in Studio's data directory, so the next
    /// launch asks it nothing while its file is unchanged; a program rewritten (upgraded) is
    /// asked again, and so is one an earlier Studio judged under other requirements.
    #[test]
    fn a_probe_is_remembered_across_launches() {
        let cache = probe_cache();
        let cli = StandIn::new(&cache, "remembered");
        assert!(found(&cli.programs()).is_ok());
        assert_eq!(cli.calls(), ["version --json"]);
        // The next launch: nothing in memory, the data directory's file read again.
        studio_settings::writes_done();
        let kept = std::fs::read_to_string(probes_path()).unwrap();
        assert!(kept.contains(r#""0.14.0""#), "{kept}");
        forget_probes();
        assert!(found(&cli.programs()).is_ok());
        assert!(cli.calls().is_empty(), "asked nothing");

        // Upgraded in place: its stamp changed, so it is asked again.
        let script = std::fs::read_to_string(&cli.program).unwrap();
        std::fs::write(&cli.program, format!("{script}\n# upgraded\n")).unwrap();
        assert!(found(&cli.programs()).is_ok());
        assert_eq!(cli.calls(), ["version --json"]);

        // Kept by a Studio that asked protocols of a CLI too: probed again, under these.
        studio_settings::writes_done();
        let requires = format!("\"{}\"", requirements());
        let upgraded = std::fs::read_to_string(probes_path()).unwrap();
        let earlier = upgraded.replace(
            &requires,
            "\"HTTP contract 0.14, protocols target 2, credential 2, access 2\"",
        );
        assert_ne!(earlier, upgraded, "the requirements are in the file");
        std::fs::write(probes_path(), &earlier).unwrap();
        forget_probes();
        assert!(found(&cli.programs()).is_ok());
        assert_eq!(cli.calls(), ["version --json"], "judged again");
        studio_settings::writes_done();
        assert!(
            std::fs::read_to_string(probes_path())
                .unwrap()
                .contains(&requires)
        );
    }

    /// A command ends at its timeout when it does not answer, when it ends though a program it
    /// started holds its output open, and at its bound when it writes past it.
    #[test]
    fn a_command_ends_at_its_timeout_its_exit_or_its_bound() {
        let dir = std::env::temp_dir().join(format!("studio-cli-run-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let script = |name: &str, text: &str| {
            let program = dir.join(name);
            std::fs::write(&program, text).unwrap();
            std::fs::set_permissions(&program, std::fs::Permissions::from_mode(0o755)).unwrap();
            program
        };
        let run_alone = |program: &Path, timeout: Duration, limit: usize| {
            smol::block_on(async {
                let turn = take_turn(&Arc::default(), READ_TIMEOUT, "a run")
                    .await
                    .unwrap();
                run(&turn, std::process::Command::new(program), timeout, limit).await
            })
        };

        let deaf = script("deaf", "#!/bin/sh\nsleep 30\n");
        let ran = run_alone(&deaf, Duration::from_millis(500), 1024);
        assert!(matches!(ran, Err(Unrun::Timeout)));

        // One that leaves a program holding its output open is done when it ends, with what it
        // wrote, rather than when that program ends.
        let leaving = script("leaving", "#!/bin/sh\n(sleep 60) &\necho answer\n");
        let started = std::time::Instant::now();
        let ran = run_alone(&leaving, Duration::from_secs(90), 1024)
            .unwrap_or_else(|_| panic!("the command's own answer"));
        // Far under the background program's minute, with room for a first run's scan.
        assert!(
            started.elapsed() < Duration::from_secs(30),
            "{:?}",
            started.elapsed()
        );
        assert!(ran.status.success());
        assert_eq!(String::from_utf8_lossy(&ran.stdout), "answer\n");

        // One that writes past its bound is stopped by the pipe closing at it, not left
        // blocked on a full pipe until the timeout.
        let flooding = script(
            "flooding",
            "#!/bin/sh\nhead -c 4000000 /dev/zero\necho done >&2\n",
        );
        let started = std::time::Instant::now();
        let ran = match run_alone(&flooding, Duration::from_secs(60), 1024) {
            Ok(ran) => ran,
            Err(Unrun::Timeout) => panic!("stopped at its bound, not at the timeout"),
            Err(Unrun::Failed(error)) => panic!("its own answer, not: {error}"),
        };
        assert!(
            started.elapsed() < Duration::from_secs(30),
            "{:?}",
            started.elapsed()
        );
        assert_eq!(ran.stdout.len(), 1024, "read to its bound");
        std::fs::remove_dir_all(&dir).ok();
    }

    /// The looks waiting for the CLI take it in the order they asked, but one a person waits on
    /// (`hurry` raised) goes before them, even raised after it started waiting.
    #[test]
    fn the_look_a_person_waits_on_goes_first() {
        let held = smol::block_on(TURN.take(&Arc::default(), READ_TIMEOUT)).unwrap();
        let order = Arc::new(Mutex::new(Vec::new()));
        let shown = Arc::new(AtomicBool::new(false));
        let mut threads = Vec::new();
        for (name, hurry) in [
            ("early", Arc::<AtomicBool>::default()),
            ("late", Arc::default()),
            ("shown", shown.clone()),
        ] {
            let asking = hurry.clone();
            let order = order.clone();
            threads.push(std::thread::spawn(move || {
                let turn = smol::block_on(take_turn(&hurry, READ_TIMEOUT, name)).unwrap();
                order.lock().unwrap().push(name);
                drop(turn);
            }));
            // Queued before the next asks, so the order they asked in is known.
            while !TURN.waits_for(&asking) {
                std::thread::yield_now();
            }
        }
        shown.store(true, Ordering::SeqCst);
        drop(held);
        for thread in threads {
            thread.join().unwrap();
        }
        assert_eq!(*order.lock().unwrap(), ["shown", "early", "late"]);
    }

    /// A look waits for its turn at the CLI as long as its bound: one another look holds back
    /// past it is not run, and says so.
    #[test]
    fn a_command_held_back_past_its_timeout_is_not_run() {
        let cache = probing();
        let cli = StandIn::new(&cache, "busy");
        let held = smol::block_on(TURN.take(&Arc::default(), READ_TIMEOUT)).unwrap();
        let program = cli.program.clone();
        let waiting = std::thread::spawn(move || {
            smol::block_on(async {
                let turn = take_turn(
                    &Arc::default(),
                    Duration::from_millis(200),
                    "`omnigraph version --json`",
                )
                .await?;
                probe(&program, &turn).await
            })
        });
        let answer = waiting.join().unwrap();
        drop(held);
        let said = answer.unwrap_err();
        assert!(
            said.contains("busy with another of Studio's looks"),
            "{said}"
        );
        assert!(
            said.contains("`omnigraph version --json` was not run"),
            "{said}"
        );
        assert!(cli.calls().is_empty(), "nothing was run");
    }

    /// A probe runs with no Omnigraph variable from Studio's environment, and no colours.
    #[test]
    fn a_probe_keeps_no_omnigraph_variable() {
        let names = [
            "PATH",
            "OMNIGRAPH_HOME",
            "OMNIGRAPH_BEARER_TOKEN",
            "OMNIGRAPH_MR_BEARER_TOKEN",
            "omnigraph_profile",
        ]
        .map(std::ffi::OsString::from);
        let command = scrubbed(Path::new("/bin/omnigraph"), names);
        let mut removed: Vec<String> = command
            .get_envs()
            .filter(|(_, value)| value.is_none())
            .map(|(name, _)| name.to_string_lossy().into_owned())
            .collect();
        removed.sort();
        assert_eq!(
            removed,
            [
                "OMNIGRAPH_BEARER_TOKEN",
                "OMNIGRAPH_HOME",
                "OMNIGRAPH_MR_BEARER_TOKEN",
                "omnigraph_profile"
            ]
        );
        assert!(
            command
                .get_envs()
                .any(|(name, value)| name == "NO_COLOR" && value.is_some())
        );
    }
}

#[cfg(test)]
mod variable_tests {
    use super::*;

    /// The prefix alone decides, whole and at the start of the name, in any ASCII case.
    #[test]
    fn every_name_with_omnigraphs_prefix_is_omnigraphs() {
        for name in [
            "OMNIGRAPH_TOKEN_PERSONAL",
            "OMNIGRAPH_BEARER_TOKEN",
            "OMNIGRAPH_CONTROL_TOKEN",
            "OMNIGRAPH_A_VARIABLE_ADDED_LATER",
            "OMNIGRAPH_",
            "omnigraph_profile",
            "Omnigraph_Token_Work",
        ] {
            assert!(is_omnigraph_variable(name), "{name}");
        }
        for name in [
            "OMNIGRAPH",
            "OMNIGRAPHX",
            "XOMNIGRAPH_TOKEN",
            "MY_OMNIGRAPH_TOKEN",
            "OMNIGRAPHé_",
            "",
            "PATH",
        ] {
            assert!(!is_omnigraph_variable(name), "{name}");
        }
    }

    /// Every Omnigraph variable is removed but those kept, which are matched in any ASCII case
    /// too; each once, sorted.
    #[test]
    fn what_is_removed_is_every_omnigraph_variable_but_those_kept() {
        let names = [
            "PATH",
            "OMNIGRAPH_TOKEN_PERSONAL",
            "OMNIGRAPH_HOME",
            "AWS_PROFILE",
            "OMNIGRAPH_PROFILE",
            "OMNIGRAPH_PROFILE",
        ]
        .map(std::ffi::OsString::from);
        assert_eq!(
            omnigraph_variables(names.clone(), &["OMNIGRAPH_HOME"]),
            ["OMNIGRAPH_PROFILE", "OMNIGRAPH_TOKEN_PERSONAL"]
        );
        assert_eq!(
            omnigraph_variables(names, &[]),
            [
                "OMNIGRAPH_HOME",
                "OMNIGRAPH_PROFILE",
                "OMNIGRAPH_TOKEN_PERSONAL"
            ]
        );
        let names = ["omnigraph_home", "Omnigraph_Token_Work"].map(std::ffi::OsString::from);
        assert_eq!(
            omnigraph_variables(names, &["OMNIGRAPH_HOME"]),
            ["Omnigraph_Token_Work"]
        );
    }
}

/// What holds on every system, Windows included, where the stand-in CLI (a shell script) cannot
/// run.
#[cfg(test)]
mod every_system_tests {
    use super::*;

    /// The CLI is looked for in the same places on every system: on `PATH` and in
    /// `~/.local/bin`, by the program's own name there, and the setting's `~` is the home
    /// folder.
    #[test]
    fn the_places_looked_in() {
        let places = candidates();
        assert!(
            places.iter().all(|place| place.ends_with(CLI_NAME)),
            "{places:?}"
        );
        if let Some(home) = std::env::home_dir() {
            assert!(places.contains(&home.join(".local/bin").join(CLI_NAME)));
            assert_eq!(
                expand_home("~/bin/omnigraph"),
                home.join("bin").join("omnigraph")
            );
        }
        assert_eq!(
            expand_home("/opt/omnigraph"),
            PathBuf::from("/opt/omnigraph")
        );
    }
}
