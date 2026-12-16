//! One live program per provider conversation, across every Studio on this computer.
//!
//! Two programs that resume the same Claude Code session or Codex thread append to one
//! transcript and corrupt it. Studio's registry of running sessions keeps that from happening
//! inside one Studio; across two (two Studios open, or one started twice) only the file system
//! is shared, so a generation that runs a provider conversation holds an OS advisory lock on a
//! file named for it ([`lock_path`]) for as long as it runs: taken before a resumed
//! conversation's program starts, and as soon as a fresh one's program names its conversation
//! (`AgentEvent::Conversation`); let go when the generation's tree is reaped. The OS lets go of
//! it too when Studio dies, so no lock outlives its holder.
//!
//! A lock file is never removed: a file removed while another Studio opens it would let two
//! hold "the same" lock, each on its own file. The files are empty, one per conversation run.
//!
//! What no lock can cover: a program started outside Studio (`claude --resume <id>` or
//! `codex resume <id>` in a terminal) takes no lock, so it can still run a conversation a
//! Studio runs (spec 056, From the evaluation of Diri).

use std::fs::{File, OpenOptions, TryLockError};
use std::path::{Path, PathBuf};

use agent_provider::ProviderId;
use gpui::Global;

/// The folder of the locks, in Studio's data directory: of its own, apart from the history.
const FOLDER: &str = "agent-locks";

/// What a conversation says when another Studio runs it.
pub(crate) const HELD_ELSEWHERE: &str =
    "This conversation is open in another Studio. Close it there, or start a new session.";

/// The file whose lock a generation running `provider`'s conversation `id` holds, in the data
/// directory `data_dir`: `<data dir>/agent-locks/<provider>-<id>.lock`. The one place the path
/// is decided. The id is written so that any id makes one plain file name and two ids never
/// make the same, even where names ignore case: lower-case letters, digits, `-` and `_` as they
/// are, every other byte as `%` and two upper-case hex digits.
pub(crate) fn lock_path(data_dir: &Path, provider: ProviderId, id: &str) -> PathBuf {
    let mut name = format!("{}-", provider.info().program);
    for byte in id.bytes() {
        if byte.is_ascii_lowercase() || byte.is_ascii_digit() || matches!(byte, b'-' | b'_') {
            name.push(char::from(byte));
        } else {
            name.push_str(&format!("%{byte:02X}"));
        }
    }
    name.push_str(".lock");
    data_dir.join(FOLDER).join(name)
}

/// Where this Studio's locks are: Studio's data directory (a test's own, in tests).
pub(crate) struct ConversationLocks {
    pub data_dir: PathBuf,
}

impl Global for ConversationLocks {}

impl ConversationLocks {
    /// The lock on `provider`'s conversation `id`, held until dropped; `Err` says, in the
    /// person's words, why this Studio may not run it: another Studio runs it, or the lock
    /// could not be looked at, which refuses it too.
    pub fn hold(&self, provider: ProviderId, id: &str) -> Result<ConversationLock, String> {
        let path = lock_path(&self.data_dir, provider, id);
        let unchecked = |error: std::io::Error| {
            format!(
                "Studio could not check that no other Studio has this conversation open \
                 ({error}). Start a new session, or try again."
            )
        };
        if let Some(folder) = path.parent() {
            std::fs::create_dir_all(folder).map_err(unchecked)?;
        }
        let file = OpenOptions::new()
            .read(true)
            .write(true)
            .create(true)
            .truncate(false)
            .open(&path)
            .map_err(unchecked)?;
        match file.try_lock() {
            Ok(()) => Ok(ConversationLock {
                provider,
                id: id.to_owned(),
                _file: file,
            }),
            Err(TryLockError::WouldBlock) => Err(HELD_ELSEWHERE.to_owned()),
            Err(TryLockError::Error(error)) => Err(unchecked(error)),
        }
    }
}

/// A held lock on one provider conversation; let go when dropped (its file closes).
#[derive(Debug)]
pub(crate) struct ConversationLock {
    provider: ProviderId,
    id: String,
    _file: File,
}

impl ConversationLock {
    /// Whether it is the lock on `provider`'s conversation `id`.
    pub fn holds(&self, provider: ProviderId, id: &str) -> bool {
        self.provider == provider && self.id == id
    }
}

#[cfg(test)]
mod tests {
    use std::io::{BufRead as _, BufReader};

    use super::*;

    /// Names the data directory [`held_in_a_child`] takes its lock in.
    const CHILD_DATA_DIR: &str = "STUDIO_TEST_LOCK_DATA_DIR";
    /// What [`held_in_a_child`] writes once it holds its lock (libtest may write before it on
    /// the same line).
    const HELD_MARK: &str = "conversation-lock-held";

    #[test]
    fn the_path_is_one_plain_name_per_id() {
        let dir = Path::new("/data");
        assert_eq!(
            lock_path(dir, ProviderId::ClaudeCode, "0b9e-4c_1"),
            Path::new("/data/agent-locks/claude-0b9e-4c_1.lock")
        );
        let odd = lock_path(dir, ProviderId::Codex, "../A b%");
        assert_eq!(odd.parent(), Some(Path::new("/data/agent-locks")));
        assert_eq!(
            odd.file_name().unwrap(),
            "codex-%2E%2E%2F%41%20b%25.lock",
            "no separator, no dot run, no upper case: one name in the folder"
        );
        // Ids that differ only in case, or in what was escaped, are two files.
        let names = ["a", "A", "%41", "%2541"].map(|id| {
            lock_path(dir, ProviderId::Codex, id)
                .to_string_lossy()
                .to_lowercase()
        });
        let distinct: std::collections::HashSet<_> = names.iter().collect();
        assert_eq!(distinct.len(), names.len(), "{names:?}");
    }

    /// Two holders in one process, each with its own open file (two Studios, as far as the OS
    /// can tell): the second is refused until the first lets go.
    #[test]
    fn a_held_conversation_is_refused_until_let_go() {
        let dir = tempfile::tempdir().unwrap();
        let locks = ConversationLocks {
            data_dir: dir.path().to_owned(),
        };
        let first = locks.hold(ProviderId::ClaudeCode, "s1").unwrap();
        assert!(first.holds(ProviderId::ClaudeCode, "s1"));
        assert_eq!(
            locks.hold(ProviderId::ClaudeCode, "s1").unwrap_err(),
            HELD_ELSEWHERE
        );
        // Another conversation, or the same id of another provider, is its own.
        let other = locks.hold(ProviderId::ClaudeCode, "s2").unwrap();
        let codex = locks.hold(ProviderId::Codex, "s1").unwrap();
        drop(first);
        // A process another test starts at this moment holds a copy of the lock's file from
        // its fork until it execs (the file is close-on-exec), so it is let go within that.
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
        let again = loop {
            match locks.hold(ProviderId::ClaudeCode, "s1") {
                Ok(again) => break again,
                Err(why) if why == HELD_ELSEWHERE && std::time::Instant::now() < deadline => {
                    std::thread::sleep(std::time::Duration::from_millis(5));
                }
                Err(why) => panic!("not let go: {why}"),
            }
        };
        drop((other, codex, again));
    }

    /// A lock that cannot be looked at refuses the conversation, saying why.
    #[test]
    fn a_lock_that_cannot_be_looked_at_refuses() {
        let dir = tempfile::tempdir().unwrap();
        // The data directory is a file: no folder of locks can be made in it.
        let file = dir.path().join("not-a-folder");
        std::fs::write(&file, "").unwrap();
        let locks = ConversationLocks { data_dir: file };
        let why = locks.hold(ProviderId::Codex, "th").unwrap_err();
        assert_ne!(why, HELD_ELSEWHERE);
        assert!(why.starts_with("Studio could not check"), "{why}");
    }

    /// Across processes: a lock a child process of this test binary holds refuses this one,
    /// and is let go when the child ends.
    #[test]
    fn a_conversation_another_process_holds_is_refused() {
        let dir = tempfile::tempdir().unwrap();
        let mut child = std::process::Command::new(std::env::current_exe().unwrap())
            .args([
                "--exact",
                "conversation_lock::tests::held_in_a_child",
                "--include-ignored",
                "--test-threads=1",
                "--nocapture",
            ])
            .env(CHILD_DATA_DIR, dir.path())
            .stdin(std::process::Stdio::piped())
            .stdout(std::process::Stdio::piped())
            .spawn()
            .unwrap();
        let mut lines = BufReader::new(child.stdout.take().unwrap()).lines();
        let held = lines
            .by_ref()
            .map_while(Result::ok)
            .any(|line| line.ends_with(HELD_MARK));
        assert!(held, "the child took no lock");
        let locks = ConversationLocks {
            data_dir: dir.path().to_owned(),
        };
        assert_eq!(
            locks.hold(ProviderId::Codex, "th_shared").unwrap_err(),
            HELD_ELSEWHERE
        );
        // Its input closes: it lets go and ends.
        drop(child.stdin.take());
        assert!(child.wait().unwrap().success());
        drop(lines);
        locks.hold(ProviderId::Codex, "th_shared").unwrap();
    }

    /// The child half of the test above: holds the lock until its input closes. Ignored on its
    /// own; the test above runs it.
    #[ignore = "run by a_conversation_another_process_holds_is_refused in a child process"]
    #[test]
    fn held_in_a_child() {
        let Some(data_dir) = std::env::var_os(CHILD_DATA_DIR) else {
            return;
        };
        let locks = ConversationLocks {
            data_dir: data_dir.into(),
        };
        let _held = locks.hold(ProviderId::Codex, "th_shared").unwrap();
        println!("{HELD_MARK}");
        // Held until its input closes, and never past a bound, so a failed parent never
        // leaves it waiting.
        let (closed, input) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            std::io::Read::read_to_end(&mut std::io::stdin(), &mut Vec::new()).ok();
            closed.send(()).ok();
        });
        input.recv_timeout(std::time::Duration::from_secs(30)).ok();
    }
}
