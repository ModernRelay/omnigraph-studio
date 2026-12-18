//! One supervisor per agent's process tree (review of PR #232, finding 5, and round 2, finding
//! 5). The agent's program starts programs of its own (commands, tool servers), so ending the
//! program is not enough: its whole tree is ended, and nothing of it outlives the session,
//! Studio's quit, or Studio's death.
//!
//! A supervisor is a thread that owns the child and nothing else does: no lock holds it, so no
//! thread waits on a child under a lock, and the main thread never waits at all. The thread
//! finds the program and starts it (finding the PATH may take a login shell seconds), then
//! watches it. It ends the tree when told to stop (the session dropped or shut down, or its
//! output ended) and when the program exits by itself, and it reaps the program last.
//!
//! Every supervisor is registered from its start until its tree is reaped, retired ones too (a
//! session replaced or dropped a moment ago), so Studio's quit reaches every tree still alive
//! ([`shutdown_all`]) and shortens any grace it was given to its own. A stop asked before the
//! program is found or started means it is never started; one asked as it starts ends it at
//! once.
//!
//! What contains the tree, by platform, so it ends even when Studio dies:
//!
//! - **Unix.** The program is started by a reaper: a process forked from Studio's that starts
//!   the agent in a process group of its own and outlives Studio. The supervisor speaks to it
//!   over a pipe: a byte asks it to TERM the tree, the pipe's end (the supervisor ending it, or
//!   Studio dying, which closes every one of Studio's files) makes it KILL the tree, reap it and
//!   exit. When the agent exits by itself, the reaper ends what the agent left and exits with
//!   the agent's status.
//! - **Linux.** The reaper is a child subreaper (`PR_SET_CHILD_SUBREAPER`): a descendant that
//!   leaves the agent's group (`setsid`) and is orphaned becomes the reaper's child, and the
//!   reaper kills its children until none is left, so the whole tree ends.
//! - **macOS.** No subreaper: the contract is the agent's process group. Everything in it ends
//!   with the session, Studio's quit and Studio's death; a descendant that starts a group or
//!   session of its own leaves the contract, as it leaves a terminal's.
//! - **Windows.** The program is created inside a job object that kills every process in it
//!   when its last handle closes (when the supervisor ends it, and when Studio dies), so nothing
//!   it starts is ever outside the job: Studio's own `CreateProcessW` ([`crate::create_process`])
//!   names the job at creation (`PROC_THREAD_ATTRIBUTE_JOB_LIST`), and there is no moment, not
//!   even a suspended one, in which the program exists outside it. The same call passes it its
//!   three standard handles and no other (`PROC_THREAD_ATTRIBUTE_HANDLE_LIST`). The job is made
//!   first; if anything fails the program was never created, and the job, which holds nothing,
//!   is closed. A Windows that cannot create a program inside a job (before Windows 10) runs no
//!   local agent ([`live_supported`]). Every wait for a killed program is bounded.

use std::collections::{BTreeMap, HashMap};
use std::ffi::OsString;
use std::io::Write as _;
use std::path::PathBuf;
use std::process::{ChildStderr, ChildStdout};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, LazyLock, Mutex, mpsc};
use std::time::Duration;
#[cfg(unix)]
use std::time::Instant;

use crate::StartError;

/// How often the supervisor looks whether the program has exited.
const POLL: Duration = Duration::from_millis(10);
/// How long a program is given to end after TERM, when a session ends.
pub(crate) const GRACE: Duration = Duration::from_secs(2);
/// How long the reaper is given to end the tree once told to KILL it, before it is killed too:
/// longer than its own bound ([`reaper::KILL_ROUNDS`] rounds 5 ms apart), so the cleanup's owner
/// is never ended in the middle of it.
#[cfg(unix)]
const CLEANUP: Duration = Duration::from_secs(7);

/// Whether this system can contain an agent's tree as [`supervise`] promises, or why not:
/// local agents are refused where it cannot. What the platform relies on is looked at on this
/// system, once, rather than assumed (third review of PR #232, finding 6): on Linux a kernel
/// without child subreapers, or without the list of a process's children in `/proc`, could not
/// end what leaves the agent's group; a Windows before 10 cannot create a program inside its
/// job.
pub fn live_supported() -> Result<(), &'static str> {
    static CONTAINED: std::sync::OnceLock<Result<(), &'static str>> = std::sync::OnceLock::new();
    *CONTAINED.get_or_init(contained)
}

/// [`live_supported`], looked at.
fn contained() -> Result<(), &'static str> {
    #[cfg(target_os = "linux")]
    {
        reaper::contained()
    }
    #[cfg(windows)]
    {
        crate::create_process::supported()
    }
    #[cfg(target_os = "macos")]
    {
        Ok(())
    }
    #[cfg(not(any(target_os = "linux", target_os = "macos", windows)))]
    {
        Err(
            "Local agents run on macOS, Linux and Windows only: Studio cannot end what an agent \
             starts on this system.",
        )
    }
}

/// What a supervisor starts: a program, its arguments, the folder it starts in (Studio's own
/// when `None`), and its whole environment. Nothing of Studio's environment reaches the program
/// unless it is here, on every platform (finding 1 of PR #232's review).
#[derive(Clone, Debug)]
pub(crate) struct Invocation {
    pub program: OsString,
    pub args: Vec<OsString>,
    pub cwd: Option<PathBuf>,
    pub env: BTreeMap<OsString, OsString>,
}

impl Invocation {
    /// The command std starts it with, its standard handles not yet set.
    #[cfg(unix)]
    pub(crate) fn command(&self) -> std::process::Command {
        let mut command = std::process::Command::new(&self.program);
        command.args(&self.args).env_clear().envs(&self.env);
        if let Some(cwd) = &self.cwd {
            command.current_dir(cwd);
        }
        command
    }
}

/// How a program ended, as the session tells it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum Exit {
    /// It could not start: why, in the panel's words.
    NotStarted(String),
    /// It ran and ended, well or not.
    Ended { success: bool },
}

/// What tells a supervisor to stop. Each one dropped stops it with [`GRACE`], if nothing
/// stopped it sooner; a later word with a shorter grace shortens it.
#[derive(Clone)]
pub(crate) struct Stop {
    stop: mpsc::Sender<Duration>,
}

impl Stop {
    /// Ends the tree, giving it `grace` after TERM.
    pub fn now(&self, grace: Duration) {
        self.stop.send(grace).ok();
    }
}

impl Drop for Stop {
    fn drop(&mut self) {
        self.now(GRACE);
    }
}

/// What a session holds of its program's tree: how to stop it, and a channel that closes once
/// the tree is ended and reaped.
pub(crate) struct Tree {
    pub stop: Stop,
    pub done: smol::channel::Receiver<()>,
}

/// The pipes of a program once it has started.
pub(crate) struct Started {
    pub stdout: ChildStdout,
    pub stderr: ChildStderr,
}

/// A supervisor's ends: its tree, its program's pipes once started, and its exit once the tree
/// is ended and reaped.
pub(crate) struct Supervised {
    pub tree: Tree,
    pub started: mpsc::Receiver<Started>,
    pub exit: mpsc::Receiver<Exit>,
    #[cfg(all(test, unix))]
    pub id: u64,
}

/// A supervisor as Studio's quit sees it: how to stop it, and when it is done.
struct Registered {
    stop: mpsc::Sender<Duration>,
    done: smol::channel::Receiver<()>,
}

static NEXT: AtomicU64 = AtomicU64::new(1);
static REGISTRY: LazyLock<Mutex<HashMap<u64, Registered>>> = LazyLock::new(Default::default);

/// Takes a supervisor out of the registry once its tree is reaped.
struct Unregister(u64);

impl Drop for Unregister {
    fn drop(&mut self) {
        if let Ok(mut registry) = REGISTRY.lock() {
            registry.remove(&self.0);
        }
    }
}

/// Ends every agent's tree still alive, the session's and retired ones, giving each at most
/// `grace` after TERM; resolves once all are reaped. Studio's quit awaits it.
pub fn shutdown_all(grace: Duration) -> impl std::future::Future<Output = ()> + use<> {
    shutdown(grace, |_| true)
}

/// [`shutdown_all`] for the supervisors `which` picks.
fn shutdown<F: Fn(u64) -> bool>(
    grace: Duration,
    which: F,
) -> impl std::future::Future<Output = ()> + use<F> {
    let done: Vec<smol::channel::Receiver<()>> = REGISTRY
        .lock()
        .map(|registry| {
            registry
                .iter()
                .filter(|(id, _)| which(**id))
                .map(|(_, registered)| {
                    registered.stop.send(grace).ok();
                    registered.done.clone()
                })
                .collect()
        })
        .unwrap_or_default();
    async move {
        for done in done {
            done.recv().await.ok();
        }
    }
}

/// Whether supervisor `id` still has a tree not yet reaped (for tests).
#[cfg(all(test, unix))]
fn registered(id: u64) -> bool {
    REGISTRY
        .lock()
        .map(|registry| registry.contains_key(&id))
        .unwrap_or(false)
}

/// Whether a stop has been asked.
fn stopped(stop: &mpsc::Receiver<Duration>) -> bool {
    !matches!(stop.try_recv(), Err(mpsc::TryRecvError::Empty))
}

/// What a session says of a program stopped before it started.
pub(crate) const STOPPED_BEFORE_START: &str = "The agent was stopped before it started.";

/// Starts a supervisor that makes the invocation on its own thread (an `Err` from `make` is a
/// program that cannot be found, or a stop while it was looked for, with why) and starts and
/// watches it. `make` is given whether a stop has been asked, so a slow search (the login
/// shell's PATH) ends with the stop (third review of PR #232, finding 5). `lines` are written to the
/// program's input, in order, once it has started. A supervisor that cannot start fails the
/// start.
pub(crate) fn supervise<L: AsRef<str> + Send + 'static>(
    make: impl FnOnce(&dyn Fn() -> bool) -> Result<Invocation, String> + Send + 'static,
    lines: mpsc::Receiver<L>,
) -> Result<Supervised, StartError> {
    let (stop, stop_rx) = mpsc::channel();
    let (started_tx, started) = mpsc::channel();
    let (exit_tx, exit) = mpsc::channel();
    let (done_tx, done) = smol::channel::bounded::<()>(1);
    let stop_self = stop.clone();
    let id = NEXT.fetch_add(1, Ordering::Relaxed);
    if let Ok(mut registry) = REGISTRY.lock() {
        registry.insert(
            id,
            Registered {
                stop: stop.clone(),
                done: done.clone(),
            },
        );
    }
    let spawned = std::thread::Builder::new()
        .name("agent-supervisor".into())
        .spawn(move || {
            // Dropped last, once the tree is reaped: out of the registry, then done.
            let _done = done_tx;
            let _unregister = Unregister(id);
            let not_started = |why: &str| {
                exit_tx.send(Exit::NotStarted(why.to_owned())).ok();
            };
            // A stop, once seen, stays seen: each look takes it from the channel.
            let seen = std::cell::Cell::new(false);
            let is_stopped = || {
                if !seen.get() && stopped(&stop_rx) {
                    seen.set(true);
                }
                seen.get()
            };
            if is_stopped() {
                return not_started(STOPPED_BEFORE_START);
            }
            let invocation = match make(&is_stopped) {
                Ok(invocation) => invocation,
                Err(why) => return not_started(&why),
            };
            if is_stopped() {
                return not_started(STOPPED_BEFORE_START);
            }
            let program = &invocation.program;
            let mut child = match tree::spawn(&invocation, &is_stopped) {
                Ok(child) => child,
                Err(error) => {
                    return not_started(&format!(
                        "Could not start `{}`: {error}",
                        program.to_string_lossy()
                    ));
                }
            };
            let pipes = (child.stdin.take(), child.stdout.take(), child.stderr.take());
            let (Some(stdin), Some(stdout), Some(stderr)) = pipes else {
                tree::end(&mut child, Duration::ZERO, &stop_rx);
                return not_started(&format!("`{}` gave no pipes", program.to_string_lossy()));
            };
            let ending = Arc::new(AtomicBool::new(false));
            if let Err(error) = write_lines(stdin, lines, stop_self, ending.clone()) {
                // A program nothing can write to cannot be given a message: it is ended
                // before anything is read of it (third review of PR #232, finding 6).
                tree::end(&mut child, Duration::ZERO, &stop_rx);
                return not_started(&format!("Studio could not start the agent: {error}"));
            }
            started_tx.send(Started { stdout, stderr }).ok();
            let success = watch(&mut child, &stop_rx, &ending);
            exit_tx.send(Exit::Ended { success }).ok();
        });
    match spawned {
        Ok(_) => Ok(Supervised {
            tree: Tree {
                stop: Stop { stop },
                done,
            },
            started,
            exit,
            #[cfg(all(test, unix))]
            id,
        }),
        Err(error) => {
            drop(Unregister(id));
            Err(StartError(format!(
                "Studio could not start the agent: {error}"
            )))
        }
    }
}

/// Writes `lines` to the program's input on a thread of its own, so a program that stops
/// reading blocks only that thread. It ends when the lines' sender is dropped. A program that
/// closes its input is a broken transport, whether Studio is writing to it then (the write
/// fails) or not (on Unix the pipe is looked at while idle): its tree is ended, so its output
/// ends and the session with it, and nothing is written again. Once the supervisor begins to
/// end the tree (`ending`), nothing more is written: a message dispatched after a stop is never
/// given to the program it stops. A writer that cannot start is `Err`.
fn write_lines<L: AsRef<str> + Send + 'static>(
    mut stdin: std::process::ChildStdin,
    lines: mpsc::Receiver<L>,
    stop: mpsc::Sender<Duration>,
    ending: Arc<AtomicBool>,
) -> std::io::Result<()> {
    std::thread::Builder::new()
        .name("agent-input-pipe".into())
        .spawn(move || {
            loop {
                let line = match lines.recv_timeout(POLL * 8) {
                    Ok(line) => line,
                    Err(mpsc::RecvTimeoutError::Timeout) => {
                        if reader_gone(&stdin) {
                            break;
                        }
                        continue;
                    }
                    Err(mpsc::RecvTimeoutError::Disconnected) => return,
                };
                if ending.load(Ordering::SeqCst) {
                    return;
                }
                let written = stdin
                    .write_all(line.as_ref().as_bytes())
                    .and_then(|()| stdin.write_all(b"\n"))
                    .and_then(|()| stdin.flush());
                if written.is_err() {
                    break;
                }
            }
            log::debug!("agent program closed its input");
            stop.send(Duration::ZERO).ok();
        })
        .map(|_| ())
}

/// Whether the program has closed its end of its input pipe.
#[cfg(unix)]
fn reader_gone(stdin: &std::process::ChildStdin) -> bool {
    use std::os::fd::AsRawFd as _;
    let mut poll = libc::pollfd {
        fd: stdin.as_raw_fd(),
        events: libc::POLLOUT,
        revents: 0,
    };
    // SAFETY: one valid pollfd, no wait.
    let ready = unsafe { libc::poll(&mut poll, 1, 0) };
    ready > 0 && poll.revents & (libc::POLLERR | libc::POLLHUP) != 0
}

/// Windows cannot look at an anonymous pipe's other end: the next write finds it closed.
#[cfg(windows)]
fn reader_gone(_stdin: &std::process::ChildStdin) -> bool {
    false
}

/// Watches the child until it exits or a stop comes, then ends its tree and reaps it; whether
/// it ended well.
fn watch(child: &mut tree::Child, stop: &mpsc::Receiver<Duration>, ending: &AtomicBool) -> bool {
    let grace = loop {
        match stop.recv_timeout(POLL) {
            Ok(grace) => break grace,
            Err(mpsc::RecvTimeoutError::Disconnected) => break GRACE,
            Err(mpsc::RecvTimeoutError::Timeout) => {
                if tree::exited(child) {
                    // What it started is ended with it.
                    break Duration::ZERO;
                }
            }
        }
    };
    // From here nothing more is written to it.
    ending.store(true, Ordering::SeqCst);
    tree::end(child, grace, stop)
}

#[cfg(unix)]
/// Waits up to `grace` for the child to exit; a later stop with a shorter grace (Studio's quit)
/// shortens the wait. Whether it exited.
fn wait_exit(child: &mut tree::Child, grace: Duration, stop: &mpsc::Receiver<Duration>) -> bool {
    let mut deadline = Instant::now() + grace;
    loop {
        if tree::exited(child) {
            return true;
        }
        if Instant::now() >= deadline {
            return false;
        }
        if let Ok(shorter) = stop.recv_timeout(POLL) {
            deadline = deadline.min(Instant::now() + shorter);
        }
    }
}

#[cfg(unix)]
mod tree {
    use std::fs::File;
    use std::io::Write as _;
    use std::os::fd::{AsRawFd as _, FromRawFd as _, OwnedFd};
    use std::os::unix::process::CommandExt as _;
    use std::sync::mpsc;
    use std::time::Duration;

    use std::process::Stdio;

    use super::{CLEANUP, Invocation, reaper};

    /// The reaper (Studio's own child), and the pipe that speaks to it.
    pub(in crate::supervise) struct Child {
        child: std::process::Child,
        control: Option<File>,
    }

    impl std::ops::Deref for Child {
        type Target = std::process::Child;
        fn deref(&self) -> &Self::Target {
            &self.child
        }
    }

    impl std::ops::DerefMut for Child {
        fn deref_mut(&mut self) -> &mut Self::Target {
            &mut self.child
        }
    }

    /// A pipe whose two ends close on exec.
    fn control_pipe() -> std::io::Result<(OwnedFd, OwnedFd)> {
        let mut fds = [0; 2];
        #[cfg(target_os = "linux")]
        // SAFETY: fds is a valid two-element array.
        let made = unsafe { libc::pipe2(fds.as_mut_ptr(), libc::O_CLOEXEC) };
        #[cfg(not(target_os = "linux"))]
        // SAFETY: fds is a valid two-element array; each end is marked close-on-exec at once.
        let made = unsafe {
            let made = libc::pipe(fds.as_mut_ptr());
            if made == 0 {
                libc::fcntl(fds[0], libc::F_SETFD, libc::FD_CLOEXEC);
                libc::fcntl(fds[1], libc::F_SETFD, libc::FD_CLOEXEC);
            }
            made
        };
        if made != 0 {
            return Err(std::io::Error::last_os_error());
        }
        // SAFETY: both were just made and are owned by no one else.
        Ok(unsafe { (OwnedFd::from_raw_fd(fds[0]), OwnedFd::from_raw_fd(fds[1])) })
    }

    /// Starts the reaper, which starts the agent. Unix cannot hold a process back from running
    /// once forked: a stop asked meanwhile ends it at once.
    pub(in crate::supervise) fn spawn(
        invocation: &Invocation,
        stopped: &dyn Fn() -> bool,
    ) -> std::io::Result<Child> {
        let (read, write) = control_pipe()?;
        let control = read.as_raw_fd();
        let mut command = invocation.command();
        command
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .process_group(0);
        // SAFETY: `split` makes only async-signal-safe calls (see `reaper`).
        unsafe {
            command.pre_exec(move || reaper::split(control));
        }
        let spawned = command.spawn();
        drop(read);
        let mut child = Child {
            child: spawned?,
            control: Some(File::from(write)),
        };
        if stopped() {
            let (_, stop) = mpsc::channel();
            end(&mut child, Duration::ZERO, &stop);
            return Err(std::io::Error::other("stopped as it started"));
        }
        Ok(child)
    }

    /// The pipe to the reaper, taken (tests simulate Studio's death by closing it).
    #[cfg(test)]
    pub(in crate::supervise) fn take_control(child: &mut Child) -> Option<File> {
        child.control.take()
    }

    /// Whether the reaper has exited (after the agent did and its tree was ended), without
    /// reaping it.
    pub(in crate::supervise) fn exited(child: &mut Child) -> bool {
        // SAFETY: a zeroed siginfo_t is a valid out value for waitid.
        let mut info: libc::siginfo_t = unsafe { std::mem::zeroed() };
        let found = unsafe {
            libc::waitid(
                libc::P_PID,
                child.id() as libc::id_t,
                &mut info,
                libc::WEXITED | libc::WNOHANG | libc::WNOWAIT,
            )
        };
        if found != 0 {
            // ECHILD: already reaped, which only `end` does.
            return std::io::Error::last_os_error().raw_os_error() == Some(libc::ECHILD);
        }
        // SAFETY: waitid filled it in.
        unsafe { info.si_pid() != 0 }
    }

    /// Ends the tree: the reaper TERMs it and it has `grace` to exit, then the pipe is closed
    /// and the reaper KILLs it, reaps it and exits; a reaper that does not is killed. The
    /// reaper is reaped last. Whether the agent ended well.
    pub(in crate::supervise) fn end(
        child: &mut Child,
        grace: Duration,
        stop: &mpsc::Receiver<Duration>,
    ) -> bool {
        if !grace.is_zero() && !exited(child) {
            if let Some(control) = &mut child.control {
                control.write_all(reaper::TERM).ok();
            }
            super::wait_exit(child, grace, stop);
        }
        child.control = None;
        // The reaper owns the cleanup now and bounds it itself ([`reaper::KILL_ROUNDS`]): it is
        // waited out, never cut short by Studio's quit (a quit that cannot wait leaves it
        // running, and it finishes on its own), and ended only if it overruns its own bound
        // (third review of PR #232, finding 6).
        let (_, never) = mpsc::channel();
        if !super::wait_exit(child, CLEANUP, &never) {
            // SAFETY: the reaper's group is its own, named by its unreaped id.
            unsafe { libc::killpg(child.id() as libc::pid_t, libc::SIGKILL) };
        }
        child.wait().is_ok_and(|status| status.success())
    }
}

/// The reaper: what runs in the process forked to start the agent, between `fork` and `exec`
/// of std's `Command`, so it may make only async-signal-safe calls (no allocation, no locks):
/// raw system calls, stack buffers.
#[cfg(unix)]
mod reaper {
    use libc::{c_int, pid_t};

    /// What the supervisor writes to ask the tree to end gracefully.
    pub(super) const TERM: &[u8] = b"T";

    fn errno() -> c_int {
        std::io::Error::last_os_error().raw_os_error().unwrap_or(0)
    }

    /// Splits the forked child in two: the agent, in a process group of its own, returns to
    /// be exec'd; the reaper never returns.
    ///
    /// # Safety
    /// Only between `fork` and `exec`, with `control` the read end of the supervisor's pipe.
    pub(super) unsafe fn split(control: c_int) -> std::io::Result<()> {
        // SAFETY: plain system calls.
        unsafe {
            #[cfg(target_os = "linux")]
            if libc::prctl(libc::PR_SET_CHILD_SUBREAPER, 1, 0, 0, 0) != 0 {
                return Err(std::io::Error::last_os_error());
            }
            let agent = libc::fork();
            if agent < 0 {
                return Err(std::io::Error::last_os_error());
            }
            if agent == 0 {
                if libc::setpgid(0, 0) != 0 {
                    return Err(std::io::Error::last_os_error());
                }
                return Ok(());
            }
            // Both sides set the group, so neither depends on the other going first.
            libc::setpgid(agent, agent);
            run(agent, control)
        }
    }

    /// Whether this kernel gives the reaper what it relies on: to be a child subreaper, and to
    /// list its children in `/proc` (`CONFIG_PROC_CHILDREN`). Without either, a descendant that
    /// leaves the agent's group could outlive the session, so local agents are refused.
    #[cfg(target_os = "linux")]
    pub(super) fn contained() -> Result<(), &'static str> {
        let mut subreaper: c_int = 0;
        // SAFETY: PR_GET_CHILD_SUBREAPER writes one int, and changes nothing.
        let asked = unsafe {
            libc::prctl(
                libc::PR_GET_CHILD_SUBREAPER,
                &raw mut subreaper as libc::c_ulong,
                0,
                0,
                0,
            )
        };
        if asked != 0 {
            return Err(
                "Local agents need a Linux kernel with child subreapers (3.4 or later): without \
                 them Studio cannot end what an agent starts.",
            );
        }
        // SAFETY: a plain system call.
        let thread = unsafe { libc::gettid() };
        if std::fs::read(format!("/proc/self/task/{thread}/children")).is_err() {
            return Err(
                "Local agents need a Linux kernel that lists a process's children in /proc \
                 (CONFIG_PROC_CHILDREN): without it Studio cannot end what an agent starts.",
            );
        }
        Ok(())
    }

    /// Exits as a status says: the agent's exit code, or 128 and the signal that ended it.
    fn code(status: c_int) -> c_int {
        if libc::WIFEXITED(status) {
            libc::WEXITSTATUS(status)
        } else if libc::WIFSIGNALED(status) {
            128 + libc::WTERMSIG(status)
        } else {
            1
        }
    }

    unsafe fn run(agent: pid_t, control: c_int) -> ! {
        // SAFETY: plain system calls on this process's own descriptors and children.
        unsafe {
            for signal in [libc::SIGTERM, libc::SIGINT, libc::SIGHUP, libc::SIGPIPE] {
                libc::signal(signal, libc::SIG_IGN);
            }
            close_all_but(control);
            loop {
                reap_orphans(agent);
                if exited(agent) {
                    // What it started is ended with it.
                    finish(agent);
                }
                let mut poll = libc::pollfd {
                    fd: control,
                    events: libc::POLLIN,
                    revents: 0,
                };
                if libc::poll(&mut poll, 1, 10) <= 0 {
                    continue;
                }
                let mut byte = 0u8;
                let read = libc::read(control, (&raw mut byte).cast(), 1);
                if read == 1 && byte == TERM[0] {
                    signal_tree(agent, libc::SIGTERM);
                } else if read == 0 || (read < 0 && errno() != libc::EINTR) {
                    // The supervisor ended it, or Studio died: KILL it all.
                    finish(agent);
                }
            }
        }
    }

    /// Whether `pid` is this reaper's own child, not yet reaped, as the kernel says (a
    /// `waitid` that leaves it as it is): `Some(exited)` for a child of the reaper, `None` for
    /// any other id. Such an id cannot name another process until this reaper reaps it, which
    /// only this thread does, so a signal sent to it after this check reaches that child and no
    /// one else (third review of PR #232, finding 1).
    pub(super) fn mine(pid: pid_t) -> Option<bool> {
        if pid <= 0 {
            return None;
        }
        // SAFETY: a zeroed siginfo_t is a valid out value for waitid; a plain system call.
        unsafe {
            let mut info: libc::siginfo_t = std::mem::zeroed();
            let found = libc::waitid(
                libc::P_PID,
                pid as libc::id_t,
                &mut info,
                libc::WEXITED | libc::WNOHANG | libc::WNOWAIT,
            );
            (found == 0).then(|| info.si_pid() != 0)
        }
    }

    /// Whether the agent has exited, without reaping it: until it is reaped its id, which is
    /// also its group's, cannot be reused, so the group is still named by it.
    fn exited(agent: pid_t) -> bool {
        mine(agent) != Some(false)
    }

    /// Ends the tree, reaps the agent last, and exits as the agent did.
    unsafe fn finish(agent: pid_t) -> ! {
        // SAFETY: plain system calls.
        unsafe {
            kill_tree(agent);
            let mut status = 0;
            let reaped = libc::waitpid(agent, &mut status, 0) == agent;
            libc::_exit(if reaped {
                code(status)
            } else {
                128 + libc::SIGKILL
            });
        }
    }

    /// Reaps every child of the reaper that has exited but the agent, whose id names its group
    /// until the tree is ended. Only Linux adopts orphans (a subreaper); elsewhere the agent is
    /// the reaper's one child.
    unsafe fn reap_orphans(agent: pid_t) {
        #[cfg(target_os = "linux")]
        // SAFETY: plain system calls on the reaper's own children.
        unsafe {
            children(&mut |pid| {
                if pid != agent && mine(pid) == Some(true) {
                    let mut status = 0;
                    libc::waitpid(pid, &mut status, libc::WNOHANG);
                }
            });
        }
        #[cfg(not(target_os = "linux"))]
        let _ = agent;
    }

    /// Sends `signal` to the agent's group (named by the agent's unreaped id) and, on Linux, to
    /// every child of the reaper the kernel says is its own; how many such children there were,
    /// the agent aside.
    unsafe fn signal_tree(agent: pid_t, signal: c_int) -> usize {
        #[cfg_attr(not(target_os = "linux"), allow(unused_mut))]
        let mut others = 0;
        // SAFETY: plain system calls; every id signalled is the reaper's own unreaped child.
        unsafe {
            libc::kill(-agent, signal);
            #[cfg(target_os = "linux")]
            children(&mut |pid| {
                if pid != agent && mine(pid).is_some() {
                    libc::kill(pid, signal);
                    others += 1;
                }
            });
        }
        others
    }

    /// How many rounds [`kill_tree`] takes at most, 5 ms apart: the reaper's own bound, which
    /// the supervisor waits out before it would end the reaper ([`super::CLEANUP`]).
    pub(super) const KILL_ROUNDS: u32 = 1000;

    /// KILLs the tree until nothing of it is left: the agent has exited and the reaper has had
    /// no other child for two rounds running (on Linux a descendant whose parent dies is
    /// orphaned to the reaper and found the next round). Bounded by [`KILL_ROUNDS`].
    unsafe fn kill_tree(agent: pid_t) {
        // SAFETY: plain system calls.
        unsafe {
            let mut quiet = 0;
            for _ in 0..KILL_ROUNDS {
                let others = signal_tree(agent, libc::SIGKILL);
                reap_orphans(agent);
                quiet = if others == 0 { quiet + 1 } else { 0 };
                if quiet >= 2 && exited(agent) {
                    return;
                }
                libc::poll(std::ptr::null_mut(), 0, 5);
            }
        }
    }

    /// Closes every descriptor but `keep`.
    unsafe fn close_all_but(keep: c_int) {
        // SAFETY: plain system calls on this process's own descriptors.
        unsafe {
            #[cfg(target_os = "linux")]
            {
                let below = keep == 0
                    || libc::syscall(libc::SYS_close_range, 0u32, (keep - 1) as u32, 0u32) == 0;
                let above =
                    libc::syscall(libc::SYS_close_range, (keep + 1) as u32, u32::MAX, 0u32) == 0;
                if below && above {
                    return;
                }
            }
            // macOS lists the open descriptors themselves, whatever their numbers: a
            // descriptor of Studio's past any fixed bound (another reaper's control pipe, say)
            // held here would keep that reaper from seeing Studio die (third review of PR
            // #232, finding 6). The list is taken again until only `keep` is left.
            #[cfg(target_vendor = "apple")]
            {
                const SIZE: usize = std::mem::size_of::<libc::proc_fdinfo>();
                let mut open: [libc::proc_fdinfo; 512] = std::mem::zeroed();
                for _ in 0..4096 {
                    let bytes = libc::proc_pidinfo(
                        libc::getpid(),
                        libc::PROC_PIDLISTFDS,
                        0,
                        open.as_mut_ptr().cast(),
                        (open.len() * SIZE) as c_int,
                    );
                    if bytes <= 0 {
                        break;
                    }
                    let mut closed = 0;
                    for info in &open[..bytes as usize / SIZE] {
                        if info.proc_fd != keep {
                            libc::close(info.proc_fd);
                            closed += 1;
                        }
                    }
                    if closed == 0 {
                        return;
                    }
                }
            }
            let mut limit: libc::rlimit = std::mem::zeroed();
            let most = if libc::getrlimit(libc::RLIMIT_NOFILE, &mut limit) == 0
                && limit.rlim_cur != libc::RLIM_INFINITY
            {
                (limit.rlim_cur as u64).min(1 << 20) as c_int
            } else {
                1 << 20
            };
            for fd in 0..most {
                if fd != keep {
                    libc::close(fd);
                }
            }
        }
    }

    /// The ids in a stream of decimal numbers split by anything else, read a piece at a time:
    /// a number cut between two pieces is carried to the next, and only a number that ends
    /// (at a separator, or at the stream's end) is given out. One cut by a failed read, or
    /// too large to be an id, is never given (third review of PR #232, finding 1: a reaper
    /// with many children read a full buffer and signalled the cut start of an id).
    #[cfg(any(target_os = "linux", test))]
    #[derive(Default)]
    pub(super) struct Ids {
        number: i64,
        digits: bool,
        invalid: bool,
    }

    #[cfg(any(target_os = "linux", test))]
    impl Ids {
        pub(super) fn feed(&mut self, piece: &[u8], each: &mut dyn FnMut(pid_t)) {
            for &byte in piece {
                if byte.is_ascii_digit() {
                    self.number = self.number * 10 + i64::from(byte - b'0');
                    self.digits = true;
                    if self.number > i64::from(pid_t::MAX) {
                        self.invalid = true;
                        self.number = 0;
                    }
                } else {
                    self.end(each);
                }
            }
        }

        /// The stream ended: a number left is whole.
        pub(super) fn end(&mut self, each: &mut dyn FnMut(pid_t)) {
            if self.digits && !self.invalid {
                each(self.number as pid_t);
            }
            *self = Self::default();
        }
    }

    /// Calls `each` with every child of the reaper `/proc` lists, read whole, a piece at a
    /// time. A failed read gives out nothing more, a number cut by it included. Each id is
    /// still checked ([`mine`]) before anything is done to it.
    #[cfg(target_os = "linux")]
    unsafe fn children(each: &mut dyn FnMut(pid_t)) {
        // SAFETY: plain system calls; the path and the contents live in stack buffers.
        unsafe {
            let me = libc::getpid();
            let mut path = [0u8; 64];
            let mut at = 0;
            let mut put = |part: &[u8], at: &mut usize| {
                path[*at..*at + part.len()].copy_from_slice(part);
                *at += part.len();
            };
            let mut number = [0u8; 12];
            let digits = write_number(&mut number, me);
            put(b"/proc/", &mut at);
            put(&number[..digits], &mut at);
            put(b"/task/", &mut at);
            put(&number[..digits], &mut at);
            put(b"/children\0", &mut at);
            let fd = libc::open(path.as_ptr().cast(), libc::O_RDONLY | libc::O_CLOEXEC);
            if fd < 0 {
                return;
            }
            let mut ids = Ids::default();
            let mut buffer = [0u8; 4096];
            loop {
                let read = libc::read(fd, buffer.as_mut_ptr().cast(), buffer.len());
                if read < 0 && errno() == libc::EINTR {
                    continue;
                }
                if read < 0 {
                    break;
                }
                if read == 0 {
                    ids.end(each);
                    break;
                }
                ids.feed(&buffer[..read as usize], each);
            }
            libc::close(fd);
        }
    }

    /// Writes `number` in decimal at the start of `into`; how many bytes it took.
    #[cfg(target_os = "linux")]
    fn write_number(into: &mut [u8], number: pid_t) -> usize {
        let mut digits = [0u8; 12];
        let mut count = 0;
        let mut left = number.max(0);
        loop {
            digits[count] = b'0' + (left % 10) as u8;
            count += 1;
            left /= 10;
            if left == 0 {
                break;
            }
        }
        for at in 0..count {
            into[at] = digits[count - 1 - at];
        }
        count
    }
}

#[cfg(windows)]
mod tree {
    use std::os::windows::io::{AsRawHandle as _, FromRawHandle as _, OwnedHandle};
    use std::process::{ChildStderr, ChildStdin, ChildStdout};
    use std::sync::mpsc;
    use std::time::Duration;

    use windows_sys::Win32::Foundation::{WAIT_OBJECT_0, WAIT_TIMEOUT};
    use windows_sys::Win32::System::JobObjects::{
        CreateJobObjectW, JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE, JOBOBJECT_EXTENDED_LIMIT_INFORMATION,
        JobObjectExtendedLimitInformation, SetInformationJobObject, TerminateJobObject,
    };
    use windows_sys::Win32::System::Threading::{
        GetExitCodeProcess, TerminateProcess, WaitForSingleObject,
    };

    use super::Invocation;
    use crate::create_process;

    /// The program, the job that holds its tree, and the pipes not yet taken. The job is
    /// dropped after the process, and closing it kills what is left in it.
    pub(in crate::supervise) struct Child {
        process: OwnedHandle,
        job: OwnedHandle,
        pub stdin: Option<ChildStdin>,
        pub stdout: Option<ChildStdout>,
        pub stderr: Option<ChildStderr>,
    }

    /// The job every process of the tree is in, killed when its last handle closes.
    pub(in crate::supervise) fn job() -> std::io::Result<OwnedHandle> {
        // SAFETY: no name, no security attributes.
        let job = unsafe { CreateJobObjectW(std::ptr::null(), std::ptr::null()) };
        if job.is_null() {
            return Err(std::io::Error::last_os_error());
        }
        // SAFETY: just made, ours alone.
        let job = unsafe { OwnedHandle::from_raw_handle(job) };
        // SAFETY: zeroed is a valid value; the flag set is.
        let mut limits: JOBOBJECT_EXTENDED_LIMIT_INFORMATION = unsafe { std::mem::zeroed() };
        limits.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
        // SAFETY: a live job; the limits live on the stack for the call.
        let set = unsafe {
            SetInformationJobObject(
                job.as_raw_handle(),
                JobObjectExtendedLimitInformation,
                (&raw const limits).cast(),
                std::mem::size_of::<JOBOBJECT_EXTENDED_LIMIT_INFORMATION>() as u32,
            )
        };
        if set == 0 {
            return Err(std::io::Error::last_os_error());
        }
        Ok(job)
    }

    /// How long a process that was killed is waited for before the supervisor goes on: a
    /// process that cannot end (stuck in a driver) does not hold the supervisor for good.
    const REAP_WITHIN: Duration = Duration::from_secs(5);

    /// The program's exit code, once it has exited; `Err` when Windows cannot say.
    fn exit_code(child: &Child, within: Duration) -> std::io::Result<Option<u32>> {
        let within = u32::try_from(within.as_millis()).unwrap_or(u32::MAX);
        // SAFETY: a live process handle of ours.
        match unsafe { WaitForSingleObject(child.process.as_raw_handle(), within) } {
            WAIT_OBJECT_0 => {
                let mut code = 0;
                // SAFETY: a live process handle; `code` is a valid out value.
                if unsafe { GetExitCodeProcess(child.process.as_raw_handle(), &mut code) } == 0 {
                    return Err(std::io::Error::last_os_error());
                }
                Ok(Some(code))
            }
            WAIT_TIMEOUT => Ok(None),
            _ => Err(std::io::Error::last_os_error()),
        }
    }

    /// Creates the program inside a new job, running; a stop asked meanwhile ends it at once.
    /// The job is made first, so the program is in it from the moment it exists; should
    /// anything fail, nothing was created, and the job, empty, is closed.
    pub(in crate::supervise) fn spawn(
        invocation: &Invocation,
        stopped: &dyn Fn() -> bool,
    ) -> std::io::Result<Child> {
        let job = job()?;
        let created = create_process::create(invocation, &job)?;
        let mut child = Child {
            process: created.process,
            job,
            stdin: Some(created.stdin),
            stdout: Some(created.stdout),
            stderr: Some(created.stderr),
        };
        if stopped() {
            end(&mut child, Duration::ZERO, &mpsc::channel().1);
            return Err(std::io::Error::other("stopped as it started"));
        }
        Ok(child)
    }

    /// The job that holds the program's tree (for tests).
    #[cfg(test)]
    pub(in crate::supervise) fn job_of(child: &Child) -> &OwnedHandle {
        &child.job
    }

    /// The program's process (for tests).
    #[cfg(test)]
    pub(in crate::supervise) fn process_of(child: &Child) -> &OwnedHandle {
        &child.process
    }

    pub(in crate::supervise) fn exited(child: &mut Child) -> bool {
        exit_code(child, Duration::ZERO).map_or(true, |code| code.is_some())
    }

    /// Ends the tree: every process of the job, at once. Windows has no TERM to send a program
    /// without a console, so there is no grace to give. Should the job refuse, the program is
    /// killed, and the rest of the job ends when its last handle closes, as `child` is dropped
    /// (`JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE`). The wait for the program is bounded.
    pub(in crate::supervise) fn end(
        child: &mut Child,
        _grace: Duration,
        _stop: &mpsc::Receiver<Duration>,
    ) -> bool {
        let exited = exit_code(child, Duration::ZERO).ok().flatten();
        // SAFETY: the job is ours.
        if unsafe { TerminateJobObject(child.job.as_raw_handle(), 1) } == 0 {
            log::warn!(
                "agent: the job would not end: {}",
                std::io::Error::last_os_error()
            );
        }
        if let Some(code) = exited {
            // It exited by itself: its status is its own, not the job's ending.
            return code == 0;
        }
        // SAFETY: the process is ours; killing one already ended fails harmlessly.
        unsafe { TerminateProcess(child.process.as_raw_handle(), 1) };
        match exit_code(child, REAP_WITHIN) {
            Ok(Some(code)) => code == 0,
            _ => {
                log::warn!("agent: a killed program had not ended within its bound");
                false
            }
        }
    }
}

#[cfg(all(test, unix))]
pub(crate) mod tests {
    use std::io::{BufRead as _, BufReader};
    use std::time::Instant;

    use super::*;

    /// The ids in `pieces`, read as the reaper reads `/proc`, with the stream ending `whole` or
    /// cut by a failed read.
    fn ids(pieces: &[&[u8]], whole: bool) -> Vec<libc::pid_t> {
        let mut found = Vec::new();
        let mut ids = reaper::Ids::default();
        for piece in pieces {
            ids.feed(piece, &mut |pid| found.push(pid));
        }
        if whole {
            ids.end(&mut |pid| found.push(pid));
        }
        found
    }

    /// Third review of PR #232, finding 1: the reaper read its children into a full buffer and
    /// gave out the cut start of an id (`1234` of `123456`), which it then signalled. An id cut
    /// between two reads is carried whole to the next; one cut by a failed read, or too large to
    /// be an id, is never given out.
    #[test]
    fn a_child_id_is_given_out_only_whole() {
        assert_eq!(
            ids(&[b"12", b"3 45", b"67 8", b"9 "], true),
            [123, 4567, 89]
        );
        assert_eq!(ids(&[b"123 45"], false), [123], "cut by a failed read");
        assert_eq!(
            ids(&[b"123 45"], true),
            [123, 45],
            "the stream's end ends it"
        );
        assert_eq!(
            ids(&[b"99999999999999 7"], true),
            [7],
            "too large to be an id"
        );
        // The old reader: a full buffer ending in the middle of `123456` gave out `1234`.
        let mut buffer = b"1 2 3 ".to_vec();
        buffer.extend_from_slice(b"1234");
        assert_eq!(ids(&[&buffer], false), [1, 2, 3]);
    }

    /// Only the reaper's own unreaped children are signalled: the kernel says which ids are
    /// (`waitid` that leaves them as they are), so an id that names anyone else, Studio's own
    /// parent for one, is never acted on.
    /// Local agents run on Linux only where the kernel gives the reaper what it relies on, as
    /// looked at on this system; CI's kernels do, so this one must.
    #[cfg(target_os = "linux")]
    #[test]
    fn this_kernel_can_contain_an_agent() {
        assert_eq!(reaper::contained(), Ok(()));
        assert_eq!(live_supported(), Ok(()));
    }

    #[test]
    fn only_a_child_of_ours_is_ours_to_signal() {
        let mut child = std::process::Command::new("/bin/sh")
            .args(["-c", "sleep 30"])
            .spawn()
            .unwrap();
        let pid = child.id() as libc::pid_t;
        assert_eq!(reaper::mine(pid), Some(false), "ours, running");
        // SAFETY: getppid takes nothing.
        let parent = unsafe { libc::getppid() };
        assert_eq!(reaper::mine(parent), None, "not ours");
        assert_eq!(reaper::mine(0), None);
        child.kill().unwrap();
        let deadline = Instant::now() + Duration::from_secs(5);
        while reaper::mine(pid) != Some(true) {
            assert!(Instant::now() < deadline);
            std::thread::sleep(Duration::from_millis(5));
        }
        assert_eq!(
            reaper::mine(pid),
            Some(true),
            "ours, exited and not yet reaped"
        );
        child.wait().unwrap();
        assert_eq!(reaper::mine(pid), None, "reaped: no longer ours");
    }

    /// `/bin/sh -c script`, with the tests' own environment.
    fn sh_invocation(script: &str) -> Invocation {
        Invocation {
            program: "/bin/sh".into(),
            args: vec!["-c".into(), script.into()],
            cwd: None,
            env: std::env::vars_os().collect(),
        }
    }

    fn sh(script: &str) -> Supervised {
        let script = script.to_owned();
        let (_lines, lines) = mpsc::channel::<String>();
        supervise(move |_| Ok(sh_invocation(&script)), lines).unwrap()
    }

    /// The first line the program writes: here, the id of a process it started.
    fn first_line(supervised: &Supervised) -> (i32, BufReader<ChildStdout>) {
        let started = supervised.started.recv().unwrap();
        let mut stdout = BufReader::new(started.stdout);
        let mut line = String::new();
        stdout.read_line(&mut line).unwrap();
        (line.trim().parse().unwrap(), stdout)
    }

    /// Whether process `pid` runs: a zombie no one has reaped yet (a container's first process
    /// may never reap) has ended.
    pub(crate) fn alive(pid: i32) -> bool {
        // SAFETY: signal 0 only asks whether the process exists.
        if unsafe { libc::kill(pid, 0) } != 0 {
            return false;
        }
        match std::fs::read_to_string(format!("/proc/{pid}/stat")) {
            Ok(stat) => !stat
                .rsplit(')')
                .next()
                .is_some_and(|rest| rest.trim_start().starts_with('Z')),
            Err(_) => !cfg!(target_os = "linux"),
        }
    }

    pub(crate) fn ended_within(pid: i32, within: Duration) -> bool {
        let deadline = Instant::now() + within;
        while alive(pid) {
            if Instant::now() > deadline {
                return false;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        true
    }

    /// Finding 5 of PR #232's review: ending a session ended the program but not what it had
    /// started. Dropping the session's tree ends the whole group, and the supervisor reaps it.
    #[test]
    fn dropping_a_session_ends_its_whole_tree() {
        let supervised = sh("sleep 300 & echo $!; sleep 300");
        let (grandchild, _stdout) = first_line(&supervised);
        assert!(alive(grandchild));
        let Supervised { tree, exit, .. } = supervised;
        let Tree { stop, done } = tree;
        let dropped = Instant::now();
        drop(stop);
        assert!(
            dropped.elapsed() < Duration::from_millis(50),
            "dropping waits for nothing"
        );
        smol::block_on(done.recv()).ok();
        assert!(ended_within(grandchild, Duration::from_secs(5)));
        assert_eq!(exit.recv().unwrap(), Exit::Ended { success: false });
    }

    /// A program that ignores TERM is killed once its grace is over; the caller never waits.
    #[test]
    fn a_program_that_ignores_term_is_killed_after_its_grace() {
        let supervised = sh("trap '' TERM; echo $$; while :; do sleep 1; done");
        let (leader, _stdout) = first_line(&supervised);
        let asked = Instant::now();
        supervised.tree.stop.now(Duration::from_millis(300));
        assert!(asked.elapsed() < Duration::from_millis(50));
        smol::block_on(supervised.tree.done.recv()).ok();
        assert!(
            asked.elapsed() >= Duration::from_millis(300),
            "TERM was ignored"
        );
        assert!(!alive(leader));
    }

    /// A program that exits by itself leaves nothing behind: what it started is ended with it.
    #[test]
    fn a_program_that_exits_takes_its_tree_with_it() {
        let supervised = sh("sleep 300 & echo $!");
        let (grandchild, _stdout) = first_line(&supervised);
        assert_eq!(
            supervised.exit.recv_timeout(Duration::from_secs(5)),
            Ok(Exit::Ended { success: true })
        );
        assert!(ended_within(grandchild, Duration::from_secs(5)));
    }

    /// A program that cannot be found or started says why, and no tree is left to end.
    #[test]
    fn a_program_that_cannot_start_says_why() {
        let (_lines, lines) = mpsc::channel::<String>();
        let missing =
            supervise(|_| Err("Studio could not find `nope`.".to_owned()), lines).unwrap();
        assert_eq!(
            missing.exit.recv().unwrap(),
            Exit::NotStarted("Studio could not find `nope`.".to_owned())
        );
        assert!(missing.started.recv().is_err());

        let (_lines, lines) = mpsc::channel::<String>();
        let unstartable = supervise(
            |_| {
                Ok(Invocation {
                    program: "/nonexistent/agent".into(),
                    ..sh_invocation("")
                })
            },
            lines,
        )
        .unwrap();
        assert!(matches!(
            unstartable.exit.recv().unwrap(),
            Exit::NotStarted(why) if why.starts_with("Could not start `/nonexistent/agent`")
        ));
    }

    /// Lines written before the program has started reach it once it has, in order.
    #[test]
    fn lines_written_before_the_start_arrive_in_order() {
        let (lines, lines_rx) = mpsc::channel();
        lines.send("one".to_owned()).unwrap();
        lines.send("two".to_owned()).unwrap();
        let supervised = supervise(
            |_| Ok(sh_invocation("read a; read b; echo \"$a $b\"")),
            lines_rx,
        )
        .unwrap();
        let started = supervised.started.recv().unwrap();
        let mut line = String::new();
        BufReader::new(started.stdout).read_line(&mut line).unwrap();
        assert_eq!(line.trim(), "one two");
    }

    /// Round 2, finding 5: a session closed while its program was still being found (a slow
    /// login shell) started the program anyway, afterwards. A stop asked before the start means
    /// the program never starts.
    #[test]
    fn a_stop_before_the_start_means_no_start() {
        let dir = tempfile::tempdir().unwrap();
        let marker = dir.path().join("started");
        let script = format!("echo > {}", marker.display());
        let (_lines, lines) = mpsc::channel::<String>();
        let supervised = supervise(
            move |_| {
                // Finding the program takes a while.
                std::thread::sleep(Duration::from_millis(300));
                Ok(sh_invocation(&script))
            },
            lines,
        )
        .unwrap();
        let Supervised { tree, exit, id, .. } = supervised;
        drop(tree.stop);
        assert!(matches!(exit.recv().unwrap(), Exit::NotStarted(_)));
        smol::block_on(tree.done.recv()).ok();
        assert!(!registered(id));
        std::thread::sleep(Duration::from_millis(200));
        assert!(
            !marker.exists(),
            "the program started after its session closed"
        );
    }

    /// Round 2, finding 5: Studio's quit reached only the sessions it still held, so a
    /// generation retired a moment ago (dropped, in its two-second grace) could outlive the
    /// quit's 200 ms. Every tree stays registered until reaped, and the quit shortens a retired
    /// tree's grace to its own.
    #[test]
    fn quit_ends_every_tree_within_its_deadline_retired_ones_too() {
        let ignoring = "trap '' TERM; echo $$; while :; do sleep 1; done";
        let retired = sh(ignoring);
        let running = sh(ignoring);
        let (first, _a) = first_line(&retired);
        let (second, _b) = first_line(&running);
        let ids = [retired.id, running.id];
        // Retired: its session dropped it, with the usual grace.
        let Supervised {
            tree: Tree { stop, done },
            ..
        } = retired;
        drop(stop);
        std::thread::sleep(Duration::from_millis(50));
        let quit = Instant::now();
        smol::block_on(shutdown(Duration::from_millis(50), |id| ids.contains(&id)));
        assert!(
            quit.elapsed() < Duration::from_millis(200),
            "the quit took {:?}, GPUI gives it 200 ms",
            quit.elapsed()
        );
        assert!(!alive(first) && !alive(second));
        assert!(ids.iter().all(|id| !registered(*id)));
        drop(done);
        drop(running);
    }

    /// Round 2, finding 5: when Studio dies its files close; the reaper, which outlives it,
    /// reads the end of its pipe and kills the tree. Simulated by closing the pipe and nothing
    /// else, which is what Studio's death does to it.
    #[test]
    fn studios_death_ends_the_tree() {
        let script = if cfg!(target_os = "linux") {
            // On Linux, a descendant that left the agent's group ends too.
            "sleep 300 & echo $!; setsid sleep 300 & echo $!; sleep 300"
        } else {
            "sleep 300 & echo $!; sleep 300 & echo $!; sleep 300"
        };
        let mut child = tree::spawn(&sh_invocation(script), &|| false).unwrap();
        let mut stdout = BufReader::new(child.stdout.take().unwrap());
        let mut pids = Vec::new();
        for _ in 0..2 {
            let mut line = String::new();
            stdout.read_line(&mut line).unwrap();
            pids.push(line.trim().parse::<i32>().unwrap());
        }
        assert!(pids.iter().all(|pid| alive(*pid)));
        // Studio dies: its end of the pipe closes, and nothing else is done.
        let (_, stop) = mpsc::channel();
        let ended = {
            let mut child = child;
            drop(child_control(&mut child));
            let reaped = super::wait_exit(&mut child, Duration::from_secs(5), &stop);
            child.wait().ok();
            reaped
        };
        assert!(ended, "the reaper did not end");
        for pid in pids {
            assert!(
                ended_within(pid, Duration::from_secs(5)),
                "{pid} outlived Studio"
            );
        }
    }

    /// Round 2, finding 5: on Linux, ending a session ends a descendant that left the agent's
    /// process group too (it is orphaned to the reaper, a child subreaper).
    #[cfg(target_os = "linux")]
    #[test]
    fn a_descendant_that_left_the_group_ends_with_the_session() {
        let supervised = sh("setsid sleep 300 & echo $!; sleep 300");
        let (escaped, _stdout) = first_line(&supervised);
        assert!(alive(escaped));
        drop(supervised);
        assert!(ended_within(escaped, Duration::from_secs(8)));
    }

    fn child_control(child: &mut tree::Child) -> Option<std::fs::File> {
        tree::take_control(child)
    }
}

/// Windows only, run by the Windows CI job: the program is created inside its job, its pipes
/// carry its input and output, and it inherits its three standard handles and no other.
#[cfg(all(test, windows))]
mod windows_tests {
    use std::ffi::OsString;
    use std::io::Read as _;
    use std::os::windows::io::AsRawHandle as _;

    use windows_sys::Win32::Foundation::{HANDLE_FLAG_INHERIT, SetHandleInformation};
    use windows_sys::Win32::System::JobObjects::IsProcessInJob;

    use super::*;

    /// The variable that tells [`inherited_handle_probe`] which handle to write to.
    const PROBE: &str = "AGENT_PROVIDER_INHERITED_HANDLE";

    /// `program` with `args`, with the tests' own environment and `extra`.
    fn invocation(program: &str, args: &[&str], extra: &[(&str, &str)]) -> Invocation {
        let mut env: BTreeMap<OsString, OsString> = std::env::vars_os().collect();
        env.extend(
            extra
                .iter()
                .map(|(name, value)| (name.into(), value.into())),
        );
        Invocation {
            program: program.into(),
            args: args.iter().map(OsString::from).collect(),
            cwd: None,
            env,
        }
    }

    /// Runs `invocation` under a supervisor with `lines` for its input: how it ended and all
    /// it wrote.
    fn run(invocation: Invocation, lines: &[&str]) -> (Exit, String) {
        let (to_program, from_test) = mpsc::channel::<String>();
        for line in lines {
            to_program.send((*line).to_owned()).unwrap();
        }
        let supervised = supervise(move |_| Ok(invocation), from_test).unwrap();
        let started = supervised.started.recv().unwrap();
        let mut output = String::new();
        let mut stdout = started.stdout;
        stdout.read_to_string(&mut output).unwrap();
        drop(to_program);
        (supervised.exit.recv().unwrap(), output)
    }

    /// Third review of PR #232: the program was created suspended and put in its job after,
    /// and Studio dying between the two left it suspended. It is in its job as it is created.
    #[test]
    fn a_program_is_in_its_job_from_the_start() {
        // Waits for a line it is never given.
        let program = invocation("cmd.exe", &["/d", "/c", "set /p line="], &[]);
        let mut child = tree::spawn(&program, &|| false).unwrap();
        let mut in_job = 0;
        // SAFETY: two live handles; `in_job` is a valid out value.
        let asked = unsafe {
            IsProcessInJob(
                tree::process_of(&child).as_raw_handle(),
                tree::job_of(&child).as_raw_handle(),
                &mut in_job,
            )
        };
        assert_ne!(asked, 0, "{}", std::io::Error::last_os_error());
        assert_ne!(in_job, 0, "the program is outside its job");
        assert!(!tree::exited(&mut child));
        tree::end(&mut child, Duration::ZERO, &mpsc::channel().1);
        assert!(tree::exited(&mut child));
    }

    /// What is written to the program reaches it, what it writes reaches Studio, and how it
    /// exits is its own.
    #[test]
    fn a_program_reads_its_input_and_writes_its_output() {
        let echo = invocation(
            "cmd.exe",
            &["/d", "/v:on", "/c", "set /p line=& echo got !line!"],
            &[],
        );
        let (exit, output) = run(echo, &["hello"]);
        assert!(output.contains("got hello"), "{output}");
        assert_eq!(exit, Exit::Ended { success: true });
        let (exit, _) = run(invocation("cmd.exe", &["/d", "/c", "exit 3"], &[]), &[]);
        assert_eq!(exit, Exit::Ended { success: false });
    }

    /// A batch file (an agent installed by npm is one) runs under `cmd.exe`, its arguments
    /// whole.
    #[test]
    fn a_batch_file_runs_with_its_arguments() {
        let dir = tempfile::tempdir().unwrap();
        let script = dir.path().join("agent.cmd");
        std::fs::write(&script, "@echo off\r\necho batch %~1\r\n").unwrap();
        let program = script.to_str().unwrap();
        let (exit, output) = run(invocation(program, &["two words"], &[]), &[]);
        assert!(output.contains("batch two words"), "{output}");
        assert_eq!(exit, Exit::Ended { success: true });
    }

    /// The program's environment is the one built for it, nothing else of Studio's.
    #[test]
    fn a_program_is_given_only_its_environment() {
        let mut program = invocation("cmd.exe", &["/d", "/c", "set"], &[]);
        program.env.retain(|name, _| {
            name.to_str()
                .is_some_and(|name| name.eq_ignore_ascii_case("SystemRoot"))
        });
        program.env.insert("STUDIO_GIVEN".into(), "yes".into());
        let (_, output) = run(program, &[]);
        assert!(output.contains("STUDIO_GIVEN=yes"), "{output}");
        assert!(
            !output.to_ascii_uppercase().contains("USERPROFILE="),
            "{output}"
        );
    }

    /// The Diri evaluation (2026-12-16): a child inherited every inheritable handle Studio
    /// held. An inheritable file of the test's is written by a child std starts (which passes
    /// no list, the control) and not by one Studio starts, which inherits only its pipes.
    #[test]
    fn a_program_inherits_no_handle_but_its_own() {
        let dir = tempfile::tempdir().unwrap();
        let leak = |name: &str| {
            let path = dir.path().join(name);
            let file = std::fs::File::create(&path).unwrap();
            // SAFETY: a live handle of ours.
            let set = unsafe {
                SetHandleInformation(
                    file.as_raw_handle(),
                    HANDLE_FLAG_INHERIT,
                    HANDLE_FLAG_INHERIT,
                )
            };
            assert_ne!(set, 0, "{}", std::io::Error::last_os_error());
            let value = (file.as_raw_handle() as usize).to_string();
            (path, file, value)
        };
        let test = std::env::current_exe().unwrap();
        let probe = [
            "--exact",
            "supervise::windows_tests::inherited_handle_probe",
            "--include-ignored",
            "--test-threads=1",
        ];

        let (control, _control_file, value) = leak("control");
        let output = std::process::Command::new(&test)
            .args(probe)
            .env(PROBE, &value)
            .output()
            .unwrap();
        assert!(output.status.success(), "{output:?}");
        assert!(
            !std::fs::read(&control).unwrap().is_empty(),
            "the probe could not write to a handle it inherited: it proves nothing"
        );

        let (kept, _kept_file, value) = leak("kept");
        let (exit, output) = run(
            invocation(test.to_str().unwrap(), &probe, &[(PROBE, &value)]),
            &[],
        );
        assert!(
            output.contains("1 passed"),
            "the probe did not run: {output}"
        );
        assert_eq!(exit, Exit::Ended { success: true });
        assert!(
            std::fs::read(&kept).unwrap().is_empty(),
            "the program inherited a handle that was not its own"
        );
    }

    /// The child half of the test above: writes to the handle it is named, if it has it.
    #[ignore = "run by a_program_inherits_no_handle_but_its_own in a child process"]
    #[test]
    fn inherited_handle_probe() {
        use std::io::Write as _;
        use std::os::windows::io::FromRawHandle as _;
        let Some(value) = std::env::var_os(PROBE) else {
            return;
        };
        let handle: usize = value.to_str().unwrap().parse().unwrap();
        // SAFETY: a handle this process may or may not hold: a write to one it does not hold
        // fails. Never closed, as it is not known to be ours.
        let file = std::mem::ManuallyDrop::new(unsafe {
            std::fs::File::from_raw_handle(handle as std::os::windows::io::RawHandle)
        });
        (&*file).write_all(b"inherited").ok();
    }
}
