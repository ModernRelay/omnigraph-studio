//! The agent's sessions, kept for all of Studio: one list on this computer, in Studio's data
//! directory (`agent-sessions.json`), whatever graph, branch or tab is shown. A session is a
//! conversation as it was last seen (the person's messages, the agent's traces and replies), the
//! model it names, and when it was made and last used. The list is ordered by last use and
//! grouped by how recent that was, as a chat app's sidebar is.
//!
//! No `gpui` in the store itself; the panel holds it in an entity every window shares.
//!
//! The file is the person's history, so the store never loses it by accident:
//!
//! - **One lifecycle** (round 2 of PR #232's review, finding 10). The store is unread, then
//!   owned or refused. Until the file is read ([`SessionStore::loaded`], off the main thread)
//!   nothing is written, so a save at launch cannot replace it; what is put meanwhile is kept and
//!   merged over the file's, and the demo's seeds are only ever added where the file has no
//!   session of their id. Quitting before the read is done reads it then, merges, and saves
//!   ([`SessionStore::finish`]), so nothing sent or typed while Studio started is lost. A save
//!   hands Studio's write thread the sessions as they stand, shared, not copied; the thread
//!   writes the file, whole and in one step, from the newest save only (saves made meanwhile
//!   are one write), and a write that fails is said in the Sessions list.
//! - **Never replaced unread.** A file that is not this version's JSON is set aside beside it
//!   (`agent-sessions.damaged-<ms>.json`) before a new one is started; one a later Studio wrote,
//!   or one that cannot be read, is left as it is and not written over. Either way the Sessions
//!   list says so ([`SessionStore::problem`]).
//! - **Bounded, visibly, by one budget** ([`agent_provider::BUDGET`], round 2 of PR #232's
//!   review, finding 9). An entry keeps at most `entry_bytes` (a reply, a note, a thought, its
//!   start; a tool's output, its end), and a line says how much went; a call keeps its last
//!   [`CALL_LINES`] lines. A session keeps at most `session_bytes`: its earliest entries go
//!   first, whole, and a notice in their place says how many; when one trace is left and still
//!   too large, its earliest steps and then its earliest calls go, and a note at its start says
//!   how many. Names and labels (a title, a model, a tool's headline and summary) keep at most
//!   `meta_bytes`. So every session fits its budget, whatever it holds, and one session can
//!   never push the others out. The history keeps at most `sessions` sessions and
//!   `file_bytes`, measured on the bytes written: the least recently used go first and the
//!   list says how many went; a session that is open ([`SessionStore::pin`]) is never let go.
//!   Open sessions can together pass `file_bytes`; then nothing is written, the last file
//!   stays as it was, and the list says so (third review of PR #232, finding 8): Studio never
//!   writes a file it would refuse to read. A file larger than `file_read_bytes` is not read
//!   into memory at all, and is left as it is.
//! - **The store owns every change.** A change to a session takes a revision when it is made
//!   ([`SessionStore::submit`]); its bytes are prepared off the main thread and only the
//!   newest revision is taken in ([`SessionStore::apply`]). A deletion is a revision too, and
//!   final: nothing prepared before it brings the session back. Quitting takes in every change
//!   still being prepared.
//! - **Private.** The file is created `0600` on Unix, and on Windows with an access list of
//!   one entry, the person's own account, that takes nothing from its folder's
//!   ([`studio_settings::Access::Private`], third review of PR #232, finding 14).
//! - **Kept until removed.** A session stays until the history's bounds let it go or the person
//!   deletes it from the Sessions list; what it keeps is what was shown (messages, replies,
//!   thoughts, tools' commands and output, notices), so it holds what the agent read.
//! - **Drafts and the last reply kept.** A session keeps its composer's unsent text, and every
//!   session is kept as it stands when Studio quits.

use std::path::{Path, PathBuf};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use std::collections::{BTreeSet, HashMap};
use std::io::Read as _;
use std::sync::Arc;

use agent_provider::{BUDGET, ContextUsage, Label, Presentation, ToolKind};
use serde::{Deserialize, Serialize};

use crate::conversation::{
    Call, Conversation, Entry, EntryKind, Item, Phase, Reply, Step, Thinking, ToolCall, ToolStatus,
    Trace, Turn,
};
use crate::motion::Folding;

/// The file's name in Studio's data directory.
pub const FILE: &str = "agent-sessions.json";
/// The file's version. A file of another version is never written over.
pub const VERSION: u32 = 1;
/// The most sessions kept; the least recently used go first.
pub const KEEP: usize = BUDGET.sessions;
/// The most the file holds, in the bytes written; the least recently used sessions go first.
pub const FILE_BYTES: usize = BUDGET.file_bytes;
/// The most one session keeps, in the bytes it takes in the file; its earliest entries go first.
pub const SESSION_BYTES: usize = BUDGET.session_bytes;
/// The most lines of output one call keeps at rest; its earliest lines go first.
pub const CALL_LINES: usize = 200;

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct SavedSession {
    pub id: String,
    pub title: String,
    pub created_ms: u64,
    pub updated_ms: u64,
    /// The model the agent said it runs.
    #[serde(default)]
    pub model_name: Option<String>,
    #[serde(default)]
    pub usage: Option<(u64, u64)>,
    #[serde(default)]
    pub entries: Vec<SavedEntry>,
    /// What the composer held, unsent.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub draft: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum SavedEntry {
    User {
        text: String,
    },
    Reply {
        text: String,
    },
    Trace {
        seconds: u64,
        model: Option<String>,
        steps: Vec<SavedStep>,
    },
    Notice {
        text: String,
        error: bool,
    },
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum SavedStep {
    Note { text: String },
    Phase { items: Vec<SavedItem>, hidden: bool },
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum SavedItem {
    Thought { text: String, seconds: u64 },
    Call(SavedCall),
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct SavedCall {
    pub tool: String,
    pub title: String,
    pub detail: Option<String>,
    pub output: String,
    pub status: String,
    pub summary: Option<String>,
    /// Its presentation's verb, running and done, and its icon's name. Absent from a session
    /// kept before calls carried them: it draws with its kind's.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub label: Option<(String, String)>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub icon: Option<String>,
}

#[derive(Debug, Default, Serialize, Deserialize)]
struct File {
    version: u32,
    sessions: Vec<SavedSession>,
    /// How many sessions were let go to keep within [`KEEP`] and [`FILE_BYTES`].
    #[serde(default, skip_serializing_if = "is_zero")]
    dropped: u64,
}

fn is_zero(n: &u64) -> bool {
    *n == 0
}

/// Whether the store may write its file.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Kept {
    /// Not read yet: nothing is written until it is.
    Unread,
    /// Read, or there was none: a save replaces it.
    Owned,
    /// Left as it is and never written over: it could not be read, or a later Studio wrote it.
    Refused,
}

/// A file as read, off the main thread.
#[derive(Debug)]
pub struct Loaded {
    /// Bounded and measured where the file was read, off the main thread (third review of PR
    /// #232, finding 15): the main thread only takes them in.
    sessions: Vec<Held>,
    dropped: u64,
    kept: Kept,
    problem: Option<String>,
}

/// Reads the file at `path`. A file that is not this version's JSON is set aside beside it, so
/// a new one can be started without losing it; one a later Studio wrote, or one that cannot be
/// read, is left alone and the store refuses to write over it.
pub fn read(path: &Path) -> Loaded {
    let empty = |kept, problem: Option<String>| Loaded {
        sessions: Vec::new(),
        dropped: 0,
        kept,
        problem,
    };
    let bytes = match read_within(path, BUDGET.file_read_bytes) {
        Ok(Some(bytes)) => bytes,
        Ok(None) => {
            return empty(
                Kept::Refused,
                Some(format!(
                    "Your sessions file is larger than the {} MB Studio reads. It is left as it \
                     is, and new sessions are not saved until it is moved away.",
                    BUDGET.file_read_bytes >> 20
                )),
            );
        }
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            return empty(Kept::Owned, None);
        }
        Err(error) => {
            return empty(
                Kept::Refused,
                Some(format!(
                    "Studio could not read your sessions ({error}). They are left as they are, \
                     and new ones are not saved until Studio is restarted and can read them."
                )),
            );
        }
    };
    let version = serde_json::from_slice::<serde_json::Value>(&bytes)
        .ok()
        .and_then(|value| value.get("version")?.as_u64());
    if let Some(version) = version.filter(|version| *version != u64::from(VERSION)) {
        return empty(
            Kept::Refused,
            Some(format!(
                "Your sessions were saved by another release of Studio (format {version}). This \
                 one leaves them as they are and saves no new ones."
            )),
        );
    }
    match serde_json::from_slice::<File>(&bytes) {
        Ok(file) => Loaded {
            sessions: file
                .sessions
                .into_iter()
                .map(|mut session| {
                    bound(&mut session);
                    Held::new(session)
                })
                .collect(),
            dropped: file.dropped,
            kept: Kept::Owned,
            problem: None,
        },
        Err(_) => {
            let aside = path.with_file_name(format!(
                "{}.damaged-{}.json",
                path.file_stem()
                    .and_then(|stem| stem.to_str())
                    .unwrap_or("agent-sessions"),
                now_ms()
            ));
            match std::fs::rename(path, &aside) {
                Ok(()) => empty(
                    Kept::Owned,
                    Some(format!(
                        "Studio could not read your sessions, so it set the file aside as {} and \
                         started a new list.",
                        aside.display()
                    )),
                ),
                Err(error) => empty(
                    Kept::Refused,
                    Some(format!(
                        "Studio could not read your sessions, nor set the file aside ({error}). \
                         It is left as it is, and new sessions are not saved."
                    )),
                ),
            }
        }
    }
}

/// The file at `path` read whole, or `None` when it holds more than `most` bytes: its size is
/// looked at before anything is read, and the read stops past `most` all the same.
fn read_within(path: &Path, most: usize) -> std::io::Result<Option<Vec<u8>>> {
    let file = std::fs::File::open(path)?;
    if file.metadata()?.len() > most as u64 {
        return Ok(None);
    }
    let mut bytes = Vec::new();
    file.take(most as u64 + 1).read_to_end(&mut bytes)?;
    Ok((bytes.len() <= most).then_some(bytes))
}

/// How recently a session was used, as the list groups it.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Recency {
    Today,
    Yesterday,
    LastWeek,
    Older,
}

impl Recency {
    pub fn label(self) -> &'static str {
        match self {
            Recency::Today => "Today",
            Recency::Yesterday => "Yesterday",
            Recency::LastWeek => "Last 7 days",
            Recency::Older => "Older",
        }
    }
}

/// A session as the store holds it: shared, so a save hands the writer the sessions without
/// copying them, with the bytes it takes in the file, measured once when it is put.
#[derive(Debug, Clone)]
struct Held {
    session: Arc<SavedSession>,
    bytes: usize,
}

impl Held {
    fn new(session: SavedSession) -> Self {
        let bytes = size(&session);
        Self {
            session: Arc::new(session),
            bytes,
        }
    }
}

/// One change of a session the store has taken, newest last: the store's own count, so the
/// order of changes holds across every view and every entity of a session, whichever of them
/// made the change (third review of PR #232, finding 9).
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Revision(u64);

/// A change the store has taken and not yet applied: a session to keep, still being made ready
/// off the main thread, or its removal.
#[derive(Debug, Clone)]
enum Change {
    Keep(Arc<SavedSession>),
    /// Cleared or deleted: not in the history, whatever an older change still being made ready
    /// says.
    Gone,
}

/// Every session Studio keeps, newest first.
#[derive(Debug)]
pub struct SessionStore {
    path: Option<PathBuf>,
    sessions: Vec<Held>,
    /// The store's count of changes taken, for the next [`Revision`].
    revisions: u64,
    /// Each session's newest change, and what it is when it is not applied yet. A change is
    /// taken (registered) at once, on the main thread, before anything is made ready; one made
    /// ready later is applied only if it is still its session's newest.
    newest: HashMap<String, (Revision, Option<Change>)>,
    /// Sessions deleted: no older change can bring one back.
    deleted: BTreeSet<String>,
    /// Sessions open in Studio (a view shows them, or their agent works): never let go to keep
    /// the history within its bounds, so the way back to one is never lost.
    pinned: BTreeSet<String>,
    kept: Kept,
    /// What the Sessions list tells the person about the file.
    problem: Option<String>,
    /// How many sessions were let go, ever, to stay within the bounds.
    dropped: u64,
    /// The demo's sessions, waiting for the file to be read: each is added only if the file has
    /// no session of its id.
    seeds: Vec<SavedSession>,
    /// The saves handed to the write thread, and what the last write said.
    writes: Arc<Writes>,
    /// How many sessions were put, for the test that holds keeps coalesced.
    #[cfg(test)]
    pub(crate) puts: usize,
}

/// The saves of one store on Studio's write thread: the newest asked for, which alone is
/// written, and why the last write failed, if it did.
#[derive(Debug, Default)]
struct Writes {
    newest: std::sync::atomic::AtomicU64,
    failed: std::sync::Mutex<Option<String>>,
}

impl Default for SessionStore {
    fn default() -> Self {
        Self {
            path: None,
            sessions: Vec::new(),
            revisions: 0,
            newest: HashMap::new(),
            deleted: BTreeSet::new(),
            pinned: BTreeSet::new(),
            kept: Kept::Owned,
            problem: None,
            dropped: 0,
            seeds: Vec::new(),
            writes: Arc::default(),
            #[cfg(test)]
            puts: 0,
        }
    }
}

pub fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|since| since.as_millis() as u64)
        .unwrap_or_default()
}

impl SessionStore {
    /// The sessions saved at `path`, read now ([`read`]): for tests, and tools.
    pub fn load(path: PathBuf) -> Self {
        let loaded = read(&path);
        let mut store = Self::unread(path);
        store.loaded(loaded);
        store
    }

    /// A store of the file at `path`, not read yet: it writes nothing until [`Self::loaded`].
    pub fn unread(path: PathBuf) -> Self {
        Self {
            path: Some(path),
            kept: Kept::Unread,
            ..Self::default()
        }
    }

    /// Takes in the file as read. A session put meanwhile is kept over the file's of its id,
    /// and then saved.
    pub fn loaded(&mut self, loaded: Loaded) {
        let meanwhile = std::mem::take(&mut self.sessions);
        self.sessions = loaded.sessions;
        self.dropped = loaded.dropped;
        self.kept = loaded.kept;
        self.problem = loaded.problem;
        let mut changed = !meanwhile.is_empty();
        for held in meanwhile {
            self.put_held(held);
        }
        for seed in std::mem::take(&mut self.seeds) {
            if self.get(&seed.id).is_none() {
                self.put(seed);
                changed = true;
            }
        }
        self.order();
        if changed {
            self.save();
        }
    }

    /// Adds the demo's sessions where the history has none of their id; never over one it has.
    /// Before the file is read they wait for it.
    pub fn seed(&mut self, seeds: Vec<SavedSession>) {
        if self.kept == Kept::Unread {
            self.seeds.extend(seeds);
            return;
        }
        let mut added = false;
        for seed in seeds {
            if self.get(&seed.id).is_none() {
                self.put(seed);
                added = true;
            }
        }
        if added {
            self.save();
        }
    }

    /// At quit: reads the file now if it has not been read (merging what was put meanwhile),
    /// takes in every change still being made ready, here and now, then saves. The caller waits
    /// for the write thread after.
    pub fn finish(&mut self) {
        if self.kept == Kept::Unread
            && let Some(path) = self.path.clone()
        {
            self.loaded(read(&path));
        }
        let pending: Vec<(String, Revision, Change)> = self
            .newest
            .iter()
            .filter_map(|(id, (revision, change))| {
                change.clone().map(|change| (id.clone(), *revision, change))
            })
            .collect();
        for (id, revision, change) in pending {
            match change {
                Change::Keep(session) => {
                    self.apply(&id, revision, prepare(session));
                }
                Change::Gone => {
                    self.newest.insert(id, (revision, None));
                }
            }
        }
        self.save();
    }

    /// Whether the store writes its file.
    pub fn kept(&self) -> &Kept {
        &self.kept
    }

    /// What the person should know of the file: that it was set aside, is left unwritten, or
    /// could not be written.
    pub fn problem(&self) -> Option<String> {
        let failed = self
            .writes
            .failed
            .lock()
            .ok()
            .and_then(|failed| failed.clone());
        self.problem.clone().or(failed)
    }

    /// How many sessions were let go to stay within the bounds.
    pub fn dropped(&self) -> u64 {
        self.dropped
    }

    /// A store that is never written (tests that do not look at the file).
    pub fn in_memory() -> Self {
        Self::default()
    }

    pub fn path(&self) -> Option<&Path> {
        self.path.as_deref()
    }

    pub fn sessions(&self) -> Vec<&SavedSession> {
        self.sessions.iter().map(|held| &*held.session).collect()
    }

    /// Session `id` as the store has it now: its newest change taken, still being made ready,
    /// before the one kept, so reopening a session sees what was last written in it.
    pub fn get(&self, id: &str) -> Option<&SavedSession> {
        match self.newest.get(id) {
            Some((_, Some(Change::Keep(session)))) => return Some(session),
            Some((_, Some(Change::Gone))) => return None,
            _ => {}
        }
        self.sessions
            .iter()
            .find(|held| held.session.id == id)
            .map(|held| &*held.session)
    }

    /// Takes a change of session `session.id`, at once: it is the session's newest, and what
    /// [`Self::get`] gives, from now. It is kept when [`Self::apply`] is given it made ready
    /// ([`prepare`], off the main thread), unless a newer change was taken meanwhile. `None` for
    /// a session deleted: nothing brings one back. The store shares the session it is handed,
    /// so taking a change copies nothing on the caller's thread.
    pub fn submit(&mut self, session: impl Into<Arc<SavedSession>>) -> Option<Revision> {
        let session = session.into();
        if self.deleted.contains(&session.id) {
            return None;
        }
        let revision = self.next_revision();
        let id = session.id.clone();
        self.newest
            .insert(id, (revision, Some(Change::Keep(session))));
        Some(revision)
    }

    /// Session `id`'s change `revision`, made ready: kept and saved if it is still the session's
    /// newest; false, and nothing changes, if a newer change was taken since (a newer keep, a
    /// clear, a deletion).
    pub fn apply(&mut self, id: &str, revision: Revision, prepared: Prepared) -> bool {
        if self.deleted.contains(id)
            || self.newest.get(id).map(|(newest, _)| *newest) != Some(revision)
        {
            return false;
        }
        self.newest.insert(id.to_owned(), (revision, None));
        #[cfg(test)]
        {
            self.puts += 1;
        }
        self.put_held(prepared.0);
        self.save();
        true
    }

    /// Session `id` holds nothing any more (its conversation is empty and its draft was
    /// cleared): it leaves the history, and no older change still being made ready brings it
    /// back. A later change of it is kept again.
    pub fn clear(&mut self, id: &str) {
        let revision = self.next_revision();
        self.newest
            .insert(id.to_owned(), (revision, Some(Change::Gone)));
        let before = self.sessions.len();
        self.sessions.retain(|held| held.session.id != id);
        if self.sessions.len() != before {
            self.save();
        }
    }

    fn next_revision(&mut self) -> Revision {
        self.revisions += 1;
        Revision(self.revisions)
    }

    /// Keeps session `id` from being let go while it is open in Studio.
    pub fn pin(&mut self, id: &str) {
        self.pinned.insert(id.to_owned());
    }

    /// Session `id` is no longer open; it may be let go again, as the least recently used.
    pub fn unpin(&mut self, id: &str) {
        self.pinned.remove(id);
    }

    /// Deletes session `id` from the history and saves; false, and nothing changes, for a
    /// session open in Studio or one the history does not hold.
    pub fn remove(&mut self, id: &str) -> bool {
        if self.pinned.contains(id) || self.get(id).is_none() {
            return false;
        }
        // A deletion is a change like any other, and the last: no change of it still being
        // made ready (a view let go as the person deleted it) brings it back.
        let revision = self.next_revision();
        self.newest
            .insert(id.to_owned(), (revision, Some(Change::Gone)));
        self.deleted.insert(id.to_owned());
        self.sessions.retain(|held| held.session.id != id);
        self.save();
        true
    }

    /// Whether session `id` is open in Studio, and so may not be deleted.
    pub fn is_pinned(&self, id: &str) -> bool {
        self.pinned.contains(id)
    }

    /// Adds a session, or replaces the one with its id, within the session's budget, at once:
    /// a change taken and applied in one step.
    pub fn put(&mut self, session: SavedSession) {
        let session = Arc::new(session);
        if let Some(revision) = self.submit(session.clone()) {
            self.apply(&session.id.clone(), revision, prepare(session));
        }
    }

    fn put_held(&mut self, held: Held) {
        match self
            .sessions
            .iter_mut()
            .find(|kept| kept.session.id == held.session.id)
        {
            Some(kept) => *kept = held,
            None => self.sessions.push(held),
        }
        self.order();
    }

    /// Newest first, within [`KEEP`] sessions and [`FILE_BYTES`] of the file as written: the
    /// least recently used go, and are counted; a pinned session never goes. Every session is
    /// within the session's budget, so the newest always fits, and one session cannot push the
    /// others out.
    fn order(&mut self) {
        self.sessions.sort_by(|a, b| {
            b.session
                .updated_ms
                .cmp(&a.session.updated_ms)
                .then(a.session.id.cmp(&b.session.id))
        });
        let pinned = |held: &Held| self.pinned.contains(&held.session.id);
        // What the pinned sessions take is set aside first.
        let mut bytes = FILE_OVERHEAD
            + self
                .sessions
                .iter()
                .filter(|held| pinned(held))
                .map(|held| held.bytes + 1)
                .sum::<usize>();
        let mut count = self.sessions.iter().filter(|held| pinned(held)).count();
        let keep: Vec<bool> = self
            .sessions
            .iter()
            .map(|held| {
                if pinned(held) {
                    return true;
                }
                let fits = count < KEEP && bytes + held.bytes < FILE_BYTES;
                if fits {
                    count += 1;
                    bytes += held.bytes + 1;
                }
                fits
            })
            .collect();
        let before = self.sessions.len();
        let mut keep = keep.into_iter();
        self.sessions.retain(|_| keep.next().unwrap_or(true));
        self.dropped += (before - self.sessions.len()) as u64;
    }

    /// The file's contents: the bytes written, whose length the bounds measure.
    pub fn to_json(&self) -> Vec<u8> {
        file_bytes(
            self.dropped,
            self.sessions.iter().map(|held| &*held.session),
        )
    }

    /// Writes the store on Studio's write thread, whole and in one step; nothing while the file
    /// is unread or refused. The sessions are handed over shared, and turned into the file's
    /// bytes there, off the main thread; of the saves waiting, only the newest is written.
    pub fn save(&self) {
        use std::sync::atomic::Ordering;
        if self.kept != Kept::Owned {
            return;
        }
        let Some(path) = self.path.clone() else {
            return;
        };
        let save = self.writes.newest.fetch_add(1, Ordering::SeqCst) + 1;
        let writes = self.writes.clone();
        let dropped = self.dropped;
        let sessions: Vec<Arc<SavedSession>> = self
            .sessions
            .iter()
            .map(|held| held.session.clone())
            .collect();
        studio_settings::run_in_turn(move || {
            if writes.newest.load(Ordering::SeqCst) != save {
                return;
            }
            let bytes = file_bytes(dropped, sessions.iter().map(|session| &**session));
            // The bytes as written are checked against the file's budget, which the reader
            // reads at least: a file Studio would refuse to read is never written. The last
            // file written stays as it was, and the person is told (third review, finding 8).
            let failure = if bytes.len() > FILE_BYTES {
                Some(format!(
                    "Studio did not save your sessions: the sessions open now take {} MB, more \
                     than the {} MB the history file holds. The last saved history is kept as it \
                     was; close some sessions and it is saved again with your next change.",
                    bytes.len().div_ceil(1 << 20),
                    FILE_BYTES >> 20
                ))
            } else {
                studio_settings::write_atomic(&path, &bytes, studio_settings::Access::Private)
                    .err()
                    .map(|error| {
                        format!(
                            "Studio could not save your sessions ({error}). What you see is kept \
                             while Studio runs, and saved again with your next change."
                        )
                    })
            };
            if let Ok(mut failed) = writes.failed.lock() {
                *failed = failure;
            }
        });
    }

    /// The sessions grouped by recency at `now`, newest first in each group.
    pub fn groups(&self, now: u64) -> Vec<(Recency, Vec<&SavedSession>)> {
        let mut groups: Vec<(Recency, Vec<&SavedSession>)> = Vec::new();
        for held in &self.sessions {
            let session = &*held.session;
            let recency = recency(session.updated_ms, now);
            match groups.last_mut() {
                Some((held, list)) if *held == recency => list.push(session),
                _ => groups.push((recency, vec![session])),
            }
        }
        groups
    }
}

/// A session made ready to keep: within its budget, its bytes as written measured. Both serialize
/// the session, so a live session prepares it on the background executor and only puts it on
/// the main thread (second review of PR #232, finding 16).
pub struct Prepared(Held);

/// Bounds `session` and measures it, anywhere but the main thread.
pub fn prepare(session: impl Into<Arc<SavedSession>>) -> Prepared {
    // A session the store still shares as its newest change is copied here, where this runs:
    // off the main thread in Studio (third review of PR #232, finding 15).
    let mut session = Arc::unwrap_or_clone(session.into());
    bound(&mut session);
    Prepared(Held::new(session))
}

/// The bytes `session` takes in the file: its JSON as written.
fn size(session: &SavedSession) -> usize {
    #[cfg(test)]
    MEASURED.with(|measured| measured.set(measured.get() + 1));
    serde_json::to_vec(session).map_or(0, |bytes| bytes.len())
}

#[cfg(test)]
thread_local! {
    /// How many sessions this thread serialized to measure them.
    static MEASURED: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

/// What the file holds besides its sessions (its version and count of sessions let go, and the
/// list's brackets), at most.
const FILE_OVERHEAD: usize = 64;

/// The file's bytes: the sessions' JSON as [`size`] measures it, one after another, so what the
/// bounds count is what is written.
fn file_bytes<'a>(dropped: u64, sessions: impl Iterator<Item = &'a SavedSession>) -> Vec<u8> {
    let mut bytes =
        format!("{{\"version\":{VERSION},\"dropped\":{dropped},\"sessions\":[").into_bytes();
    for (at, session) in sessions.enumerate() {
        if at > 0 {
            bytes.push(b',');
        }
        if serde_json::to_writer(&mut bytes, session).is_err() {
            return Vec::new();
        }
    }
    bytes.extend_from_slice(b"]}");
    bytes
}

/// The notice that stands for a session's earliest entries, let go.
fn earlier_entries(n: usize) -> String {
    if n == 1 {
        "1 earlier entry of this session was not kept.".to_owned()
    } else {
        format!("{n} earlier entries of this session were not kept.")
    }
}

/// How many entries a notice of [`earlier_entries`] stands for.
fn earlier_entries_of(entry: &SavedEntry) -> Option<usize> {
    let SavedEntry::Notice { text, error: false } = entry else {
        return None;
    };
    let n = text.split(' ').next()?.parse().ok()?;
    (*text == earlier_entries(n)).then_some(n)
}

/// The line that stands for a call's earliest lines of output, let go.
fn earlier_lines(n: usize) -> String {
    format!("… {n} earlier lines were not kept")
}

/// How many lines a line of [`earlier_lines`] stands for.
fn earlier_lines_of(line: &str) -> Option<usize> {
    let n = line.strip_prefix("… ")?.split(' ').next()?.parse().ok()?;
    (line == earlier_lines(n)).then_some(n)
}

/// Keeps `session` within its bounds, whole entries and whole lines at a time, and says what
/// went: each call's output to its last [`CALL_LINES`] lines, then the session to
/// [`SESSION_BYTES`], its earliest entries first. The latest entry is always kept.
fn bound(session: &mut SavedSession) {
    bound_start(&mut session.draft, BUDGET.draft_bytes);
    // Names and labels are bounded too, so no field is unbounded (third review, finding 8).
    let meta = BUDGET.meta_bytes;
    bound_start(&mut session.title, meta);
    if let Some(model) = &mut session.model_name {
        bound_start(model, meta);
    }
    for entry in &mut session.entries {
        match entry {
            SavedEntry::User { text }
            | SavedEntry::Reply { text }
            | SavedEntry::Notice { text, .. } => bound_start(text, BUDGET.entry_bytes),
            SavedEntry::Trace { steps, model, .. } => {
                if let Some(model) = model {
                    bound_start(model, meta);
                }
                for step in steps {
                    match step {
                        SavedStep::Note { text } => bound_start(text, BUDGET.entry_bytes),
                        SavedStep::Phase { items, .. } => {
                            for item in items {
                                match item {
                                    SavedItem::Thought { text, .. } => {
                                        bound_start(text, BUDGET.entry_bytes)
                                    }
                                    SavedItem::Call(call) => {
                                        bound_output(&mut call.output);
                                        bound_end(&mut call.output, BUDGET.entry_bytes);
                                        bound_start(&mut call.title, meta);
                                        bound_start(&mut call.tool, meta);
                                        bound_start(&mut call.status, meta);
                                        for text in
                                            [&mut call.detail, &mut call.summary, &mut call.icon]
                                                .into_iter()
                                                .flatten()
                                        {
                                            bound_start(text, meta);
                                        }
                                        if let Some((pending, completed)) = &mut call.label {
                                            bound_start(pending, meta);
                                            bound_start(completed, meta);
                                        }
                                    }
                                }
                            }
                        }
                    }
                }
            }
        }
    }
    if size(session) <= SESSION_BYTES {
        return;
    }
    let mut gone = match session.entries.first().and_then(earlier_entries_of) {
        Some(n) => {
            session.entries.remove(0);
            n
        }
        None => 0,
    };
    let mut bytes = size(session);
    while bytes > SESSION_BYTES && session.entries.len() > 1 {
        let entry = session.entries.remove(0);
        bytes = bytes.saturating_sub(serde_json::to_vec(&entry).map_or(0, |entry| entry.len()));
        gone += 1;
    }
    if gone > 0 {
        session.entries.insert(
            0,
            SavedEntry::Notice {
                text: earlier_entries(gone),
                error: false,
            },
        );
    }
    // One entry left, still past the budget: a trace of many steps, each within its own
    // bounds. It keeps its latest steps, and then its latest items, whole, and says what went
    // (third review of PR #232, finding 8): a session always fits its budget.
    let mut bytes = size(session);
    while bytes > SESSION_BYTES
        && let Some(SavedEntry::Trace { steps, .. }) = session.entries.last_mut()
    {
        if !shed_earliest(steps) {
            break;
        }
        bytes = size(session);
    }
}

/// The note that stands for a trace's earliest work, let go.
fn earlier_work(n: usize) -> String {
    if n == 1 {
        "1 earlier step of this work was not kept.".to_owned()
    } else {
        format!("{n} earlier steps of this work were not kept.")
    }
}

/// How many steps a note of [`earlier_work`] stands for.
fn earlier_work_of(step: &SavedStep) -> Option<usize> {
    let SavedStep::Note { text } = step else {
        return None;
    };
    let n = text.split(' ').next()?.parse().ok()?;
    (*text == earlier_work(n)).then_some(n)
}

/// Lets a trace's earliest step go (or, with one step left, a phase's earliest item), and says
/// so in a note at its start; false when there is nothing more to let go.
fn shed_earliest(steps: &mut Vec<SavedStep>) -> bool {
    let (mut gone, at) = match steps.first().and_then(earlier_work_of) {
        Some(n) => (n, 1),
        None => (0, 0),
    };
    if steps.len() > at + 1 {
        steps.remove(at);
    } else {
        match steps.get_mut(at) {
            Some(SavedStep::Phase { items, .. }) if items.len() > 1 => {
                items.remove(0);
            }
            _ => return false,
        }
    }
    gone += 1;
    if at == 1 {
        steps[0] = SavedStep::Note {
            text: earlier_work(gone),
        };
    } else {
        steps.insert(
            0,
            SavedStep::Note {
                text: earlier_work(gone),
            },
        );
    }
    true
}

/// What stands after a text's start, kept, for the rest of it, let go.
fn later_bytes(n: usize) -> String {
    format!("\n… {} KB more were not kept", n.div_ceil(1024))
}

/// Keeps the start of `text` within `most` bytes, cut at a character, and says how much went.
fn bound_start(text: &mut String, most: usize) {
    if text.len() <= most {
        return;
    }
    let mut cut = most.saturating_sub(64);
    while !text.is_char_boundary(cut) {
        cut -= 1;
    }
    let gone = text.len() - cut;
    text.truncate(cut);
    text.push_str(&later_bytes(gone));
}

/// Keeps the end of `text` within `most` bytes, cut after a line where it can be, and says how
/// much went before it.
fn bound_end(text: &mut String, most: usize) {
    if text.len() <= most {
        return;
    }
    let mut cut = text.len() - most.saturating_sub(64);
    while !text.is_char_boundary(cut) {
        cut += 1;
    }
    if let Some(line) = text[cut..].find('\n') {
        cut += line + 1;
    }
    *text = format!(
        "… {} KB earlier were not kept\n{}",
        cut.div_ceil(1024),
        &text[cut..]
    );
}

/// Keeps a call's last [`CALL_LINES`] lines of output, and a line before them that says how
/// many went.
fn bound_output(output: &mut String) {
    let mut lines: Vec<&str> = output.lines().collect();
    let mut gone = match lines.first().and_then(|line| earlier_lines_of(line)) {
        Some(n) => {
            lines.remove(0);
            n
        }
        None => 0,
    };
    if lines.len() <= CALL_LINES {
        return;
    }
    gone += lines.len() - CALL_LINES;
    let kept = lines[lines.len() - CALL_LINES..].join("\n");
    *output = format!("{}\n{kept}", earlier_lines(gone));
}

/// How recent `then` is at `now`, by the days on this computer's calendar.
///
/// Ported from hardbeat920/monocode `crates/monocode-gpui/src/shell/sidebar_list.rs` `age_label` @
/// 09d0443 (MIT).
pub fn recency(then: u64, now: u64) -> Recency {
    use chrono::TimeZone as _;
    let day = |ms: u64| {
        chrono::Local
            .timestamp_millis_opt(ms.min(i64::MAX as u64) as i64)
            .single()
            .map(|at| at.date_naive())
    };
    match day(now)
        .zip(day(then))
        .map(|(today, day)| (today - day).num_days())
    {
        Some(days) if days <= 0 => Recency::Today,
        Some(1) => Recency::Yesterday,
        Some(2..=6) => Recency::LastWeek,
        _ => Recency::Older,
    }
}

/// How long ago `then` was, in a row's few characters: "now" under a minute, then "15m",
/// "1h" or "2h 59m", "1d" to "6d", then the date ("Nov 14"). Nothing for no time at all.
///
/// Ported from hardbeat920/monocode `crates/monocode-core/src/time.rs` `relative` @ 09d0443 (MIT).
pub fn age(then: u64, now: u64) -> String {
    if then == 0 {
        return String::new();
    }
    let seconds = now.saturating_sub(then).saturating_add(500) / 1_000;
    if seconds < 60 {
        return "now".into();
    }
    let minutes = seconds / 60;
    if minutes < 60 {
        return format!("{minutes}m");
    }
    let hours = minutes / 60;
    if hours < 24 {
        return if minutes.is_multiple_of(60) {
            format!("{hours}h")
        } else {
            format!("{hours}h {}m", minutes % 60)
        };
    }
    let days = hours / 24;
    if days < 7 {
        return format!("{days}d");
    }
    i64::try_from(then)
        .ok()
        .and_then(chrono::DateTime::from_timestamp_millis)
        .map(|date| date.format("%b %-d").to_string())
        .unwrap_or_default()
}

/// A session's title from its first message: its first line, cut at a word.
pub fn title_from(message: &str) -> String {
    const MOST: usize = 48;
    let line = message.lines().next().unwrap_or_default().trim();
    if line.chars().count() <= MOST {
        return line.to_owned();
    }
    let cut: String = line.chars().take(MOST).collect();
    let cut = cut.rsplit_once(' ').map_or(cut.as_str(), |(head, _)| head);
    format!("{}…", cut.trim_end_matches([',', '.', ';', ':']))
}

fn tool_name(kind: ToolKind) -> &'static str {
    match kind {
        ToolKind::Read => "read",
        ToolKind::Edit => "edit",
        ToolKind::Write => "write",
        ToolKind::Command => "command",
        ToolKind::Search => "search",
        ToolKind::Web => "web",
        ToolKind::Plan => "plan",
        ToolKind::Task => "task",
        ToolKind::Other => "other",
    }
}

fn tool_kind(name: &str) -> ToolKind {
    match name {
        "read" => ToolKind::Read,
        "edit" => ToolKind::Edit,
        "write" => ToolKind::Write,
        "command" => ToolKind::Command,
        "search" => ToolKind::Search,
        "web" => ToolKind::Web,
        "plan" => ToolKind::Plan,
        "task" => ToolKind::Task,
        _ => ToolKind::Other,
    }
}

/// How a kept call draws: its kind's presentation, with the verb, icon, headline and detail
/// it was kept with.
fn saved_presentation(call: &SavedCall) -> Presentation {
    let mut presentation = Presentation::of(tool_kind(&call.tool))
        .title(call.title.clone())
        .detail(call.detail.as_deref());
    if let Some((pending, completed)) = &call.label {
        presentation = presentation.label(Label::verbs(pending, completed));
    }
    if let Some(icon) = &call.icon {
        presentation = presentation.icon(icon);
    }
    presentation
}

fn status_name(status: ToolStatus) -> &'static str {
    match status {
        ToolStatus::Running | ToolStatus::Waiting => "stopped",
        ToolStatus::Done => "done",
        ToolStatus::Failed => "failed",
        ToolStatus::Declined => "declined",
        ToolStatus::Stopped => "stopped",
    }
}

/// A call's end as kept. A name this release does not know, and `cancelled` as earlier releases
/// wrote it for both a refusal and an interrupt, read as stopped: it did not run to its end,
/// and nothing claims it did.
fn status(name: &str) -> ToolStatus {
    match name {
        "done" => ToolStatus::Done,
        "failed" => ToolStatus::Failed,
        "declined" => ToolStatus::Declined,
        _ => ToolStatus::Stopped,
    }
}

/// What of a conversation a session keeps: everything shown, at rest. A tool still running
/// when the session is left is kept as stopped.
pub fn snapshot(conversation: &Conversation, now: Instant) -> Vec<SavedEntry> {
    conversation
        .entries
        .iter()
        .filter_map(|entry| match &entry.kind {
            EntryKind::User(text) => Some(SavedEntry::User { text: text.clone() }),
            EntryKind::Reply(reply) => {
                let mut text = reply.shown.clone();
                text.push_str(reply.pacer.peek());
                (!text.trim().is_empty()).then_some(SavedEntry::Reply { text })
            }
            EntryKind::Notice { text, error } => Some(SavedEntry::Notice {
                text: text.clone(),
                error: *error,
            }),
            EntryKind::Trace(trace) => Some(SavedEntry::Trace {
                seconds: trace.seconds(now),
                model: trace.model.clone(),
                steps: trace
                    .steps
                    .iter()
                    .map(|step| match step {
                        Step::Note { text, .. } => SavedStep::Note { text: text.clone() },
                        Step::Phase(phase) => SavedStep::Phase {
                            hidden: phase.hidden,
                            items: phase
                                .items
                                .iter()
                                .map(|item| match item {
                                    Item::Thought(thinking) => SavedItem::Thought {
                                        text: thinking.text.clone(),
                                        seconds: thinking
                                            .ended
                                            .unwrap_or(now)
                                            .saturating_duration_since(thinking.started)
                                            .as_secs(),
                                    },
                                    Item::Call(call) => SavedItem::Call(SavedCall {
                                        tool: tool_name(call.call.kind).to_owned(),
                                        title: call
                                            .call
                                            .presentation
                                            .title
                                            .clone()
                                            .unwrap_or_default(),
                                        detail: call.call.presentation.detail.clone(),
                                        label: Some((
                                            call.call.presentation.label.pending.clone(),
                                            call.call.presentation.label.completed.clone(),
                                        )),
                                        icon: Some(call.call.presentation.icon.clone()),
                                        output: call.call.output.clone(),
                                        status: status_name(call.call.status).to_owned(),
                                        summary: call.call.summary.clone(),
                                    }),
                                })
                                .collect(),
                        },
                    })
                    .collect(),
            }),
        })
        .collect()
}

/// A kept session's conversation, at rest: shown as it was, with nothing arriving, every trace
/// closed to its one line.
pub fn restore(session: &SavedSession, now: Instant) -> Conversation {
    let long_ago = now.checked_sub(Duration::from_secs(3600)).unwrap_or(now);
    let mut conversation = Conversation::default();
    conversation.model = session.model_name.clone();
    conversation.usage = session
        .usage
        .map(|(used, window)| ContextUsage { used, window });
    conversation.turn = Some(Turn::Idle);
    for entry in &session.entries {
        let kind = match entry {
            SavedEntry::User { text } => EntryKind::User(text.clone()),
            SavedEntry::Reply { text } => {
                let mut reply = Reply {
                    shown: text.clone(),
                    complete: true,
                    ..Reply::default()
                };
                reply.pacer.end();
                EntryKind::Reply(reply)
            }
            SavedEntry::Notice { text, error } => EntryKind::Notice {
                text: text.clone(),
                error: *error,
            },
            SavedEntry::Trace {
                seconds,
                model,
                steps,
            } => {
                let started = long_ago
                    .checked_sub(Duration::from_secs(*seconds))
                    .unwrap_or(long_ago);
                EntryKind::Trace(Trace {
                    started,
                    ended: Some(long_ago),
                    model: model.clone(),
                    open: Folding::at(0., long_ago),
                    steps: steps
                        .iter()
                        .map(|step| match step {
                            SavedStep::Note { text } => Step::Note {
                                text: text.clone(),
                                appeared: long_ago,
                                parts: Vec::new(),
                            },
                            SavedStep::Phase { items, hidden } => Step::Phase(Phase {
                                hidden: *hidden,
                                toggled: None,
                                shown: Folding::at(0., long_ago),
                                appeared: long_ago,
                                items: items
                                    .iter()
                                    .map(|item| match item {
                                        SavedItem::Thought { text, seconds } => {
                                            Item::Thought(Thinking {
                                                text: text.clone(),
                                                started: long_ago
                                                    .checked_sub(Duration::from_secs(*seconds))
                                                    .unwrap_or(long_ago),
                                                ended: Some(long_ago),
                                                open: Folding::at(0., long_ago),
                                            })
                                        }
                                        SavedItem::Call(call) => Item::Call(Call {
                                            call: ToolCall {
                                                kind: tool_kind(&call.tool),
                                                presentation: saved_presentation(call),
                                                output: call.output.clone(),
                                                status: status(&call.status),
                                                summary: call.summary.clone(),
                                                finished: Some(long_ago),
                                            },
                                            open: Folding::at(0., long_ago),
                                            appeared: long_ago,
                                        }),
                                    })
                                    .collect(),
                            }),
                        })
                        .collect(),
                })
            }
        };
        conversation.entries.push(Entry {
            kind,
            appeared: long_ago,
        });
    }
    conversation
}

#[cfg(test)]
mod tests {
    use super::*;
    use agent_provider::{Delta, ItemKind, ItemShape, Outcome, TurnEnd};

    use crate::conversation::Feed;

    const HOUR: u64 = 3_600_000;
    const DAY: u64 = 24 * HOUR;

    fn session(id: &str, updated_ms: u64) -> SavedSession {
        SavedSession {
            id: id.to_owned(),
            title: format!("Session {id}"),
            created_ms: updated_ms,
            updated_ms,
            model_name: None,
            usage: None,
            entries: Vec::new(),
            draft: String::new(),
        }
    }

    /// Local noon on a day well inside every time zone's calendar, so "today" is unambiguous.
    fn noon() -> u64 {
        use chrono::TimeZone as _;
        chrono::Local
            .with_ymd_and_hms(2026, 12, 11, 12, 0, 0)
            .single()
            .unwrap()
            .timestamp_millis() as u64
    }

    #[test]
    fn the_store_round_trips_through_its_file() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join(FILE);
        let now = Instant::now();
        let mut feed = Feed::new(now);
        feed.say("Fix the flicker", true);
        let shape = ItemShape::tool(
            ToolKind::Command,
            Presentation::of(ToolKind::Command)
                .title("Run")
                .detail(Some("cargo test")),
        );
        feed.delta(Delta::ItemOpen {
            key: "c1".to_owned(),
            shape: shape.clone(),
        });
        feed.delta(Delta::ItemClose {
            key: "c1".to_owned(),
            shape,
            outcome: Outcome::Done,
            summary: Some("12 passed".to_owned()),
            content: None,
        });
        feed.delta(Delta::TextDelta {
            key: "m1".to_owned(),
            kind: ItemKind::Message,
            text: "Fixed.".to_owned(),
        });
        feed.end(TurnEnd::Done);
        let conversation = feed.conversation;

        let mut saved = session("a", noon());
        saved.entries = snapshot(&conversation, now);
        let mut store = SessionStore::load(path.clone());
        store.put(saved.clone());
        std::fs::write(&path, store.to_json()).unwrap();

        let again = SessionStore::load(path);
        assert_eq!(again.sessions(), [&saved]);
        let restored = restore(again.get("a").unwrap(), now);
        assert_eq!(snapshot(&restored, now), saved.entries);
        assert!(!restored.is_running());
    }

    /// A call kept before calls carried their presentation draws with its kind's.
    #[test]
    fn a_call_kept_without_its_presentation_draws_with_its_kinds() {
        let call: SavedCall = serde_json::from_value(serde_json::json!({
            "tool": "read", "title": "Read", "detail": "/src/a.rs",
            "output": "", "status": "done", "summary": null,
        }))
        .unwrap();
        let presentation = saved_presentation(&call);
        assert_eq!(presentation, {
            Presentation::of(ToolKind::Read)
                .title("Read")
                .detail(Some("/src/a.rs"))
        });
    }

    /// A call's end is kept as itself; `cancelled`, which earlier releases wrote for a refusal
    /// and an interrupt alike, reads as stopped, never as done.
    #[test]
    fn a_calls_end_is_kept_as_itself() {
        for kept in [
            ToolStatus::Done,
            ToolStatus::Failed,
            ToolStatus::Declined,
            ToolStatus::Stopped,
        ] {
            assert_eq!(status(status_name(kept)), kept);
        }
        assert_eq!(
            status(status_name(ToolStatus::Running)),
            ToolStatus::Stopped
        );
        assert_eq!(status("cancelled"), ToolStatus::Stopped);
        assert_eq!(status("a later release's word"), ToolStatus::Stopped);
    }

    /// Finding 14 of PR #232's review: a file that could not be read started an empty list,
    /// which the next save wrote over, losing every session. It is set aside, whole, and the
    /// Sessions list says where.
    #[test]
    fn a_damaged_file_is_set_aside_not_written_over() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join(FILE);
        std::fs::write(&path, b"{ not json").unwrap();
        let mut store = SessionStore::load(path.clone());
        assert!(store.sessions().is_empty());
        assert!(store.problem().unwrap().contains("set the file aside"));
        let aside: Vec<_> = std::fs::read_dir(dir.path())
            .unwrap()
            .map(|entry| entry.unwrap().path())
            .filter(|found| *found != path)
            .collect();
        assert_eq!(aside.len(), 1, "{aside:?}");
        assert_eq!(std::fs::read(&aside[0]).unwrap(), b"{ not json");
        store.put(session("a", noon()));
        std::fs::write(&path, store.to_json()).unwrap();
        assert_eq!(SessionStore::load(path).sessions().len(), 1);
    }

    /// A file another release wrote is left as it is: the store neither reads it as its own
    /// nor writes over it.
    #[test]
    fn a_file_of_another_version_is_left_as_it_is() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join(FILE);
        let later = br#"{"version": 2, "sessions": [], "threads": ["kept"]}"#;
        std::fs::write(&path, later).unwrap();
        let mut store = SessionStore::load(path.clone());
        assert_eq!(store.kept(), &Kept::Refused);
        assert!(store.problem().unwrap().contains("format 2"));
        store.put(session("a", noon()));
        store.save();
        studio_settings::writes_done();
        assert_eq!(std::fs::read(&path).unwrap(), later);
    }

    /// Until the file is read, nothing is written; a session put meanwhile joins what it held.
    #[test]
    fn nothing_is_written_before_the_file_is_read() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join(FILE);
        let mut kept = SessionStore::load(path.clone());
        kept.put(session("old", noon() - DAY));
        std::fs::write(&path, kept.to_json()).unwrap();

        let mut store = SessionStore::unread(path.clone());
        store.put(session("new", noon()));
        store.save();
        studio_settings::writes_done();
        assert_eq!(
            SessionStore::load(path.clone()).sessions().len(),
            1,
            "not yet written"
        );
        store.loaded(read(&path));
        let ids: Vec<&str> = store.sessions().iter().map(|s| s.id.as_str()).collect();
        assert_eq!(ids, ["new", "old"]);
        studio_settings::writes_done();
        assert_eq!(
            SessionStore::load(path).sessions().len(),
            2,
            "saved once read"
        );
    }

    /// A session keeps its composer's unsent text.
    #[test]
    fn a_draft_is_kept_with_its_session() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join(FILE);
        let mut store = SessionStore::load(path.clone());
        let mut drafted = session("a", noon());
        drafted.draft = "Half a thought".to_owned();
        store.put(drafted);
        std::fs::write(&path, store.to_json()).unwrap();
        assert_eq!(
            SessionStore::load(path).get("a").unwrap().draft,
            "Half a thought"
        );
    }

    /// Finding 9 of PR #232's review, at rest: the store dropped sessions past its cap without
    /// a word, and kept every session and call output whole however large. Each bound lets the
    /// earliest go, whole, and says how much went.
    /// Round 2 of PR #232's review, finding 9: one 20 MiB message made the newest session larger
    /// than the file, and the store kept it alone, letting every other session go. Now an entry
    /// keeps its start within the budget, said, so a session fits and the others stay.
    #[test]
    fn one_oversized_session_cannot_replace_the_history() {
        let mut store = SessionStore::in_memory();
        store.put(session("a", noon()));
        store.put(session("b", noon() + 1));
        let mut big = session("big", noon() + 2);
        big.entries = vec![SavedEntry::User {
            text: "x".repeat(20 << 20),
        }];
        big.draft = "y".repeat(20 << 20);
        store.put(big);
        assert!(store.get("a").is_some() && store.get("b").is_some());
        let big = store.get("big").unwrap();
        let SavedEntry::User { text } = &big.entries[0] else {
            panic!()
        };
        assert!(text.len() <= BUDGET.entry_bytes);
        assert!(
            text.ends_with("KB more were not kept"),
            "said, not cut silently"
        );
        assert!(big.draft.len() <= BUDGET.draft_bytes);
        assert!(size(big) <= SESSION_BYTES);
        assert_eq!(store.dropped(), 0);
    }

    /// The file's bounds count the bytes written, and an open session is never let go.
    #[test]
    fn the_bounds_count_the_bytes_written_and_keep_open_sessions() {
        let mut store = SessionStore::in_memory();
        store.pin("s0");
        let reply = "word ".repeat(40_000);
        for n in 0..KEEP + 20 {
            let mut held = session(&format!("s{n}"), noon() + n as u64);
            held.entries.push(SavedEntry::Reply {
                text: reply.clone(),
            });
            store.put(held);
        }
        let written = store.to_json();
        assert!(written.len() <= FILE_BYTES, "{} bytes", written.len());
        assert!(store.get("s0").is_some(), "the oldest, open, is kept");
        assert!(store.dropped() > 0, "others went, counted");
        let file: serde_json::Value = serde_json::from_slice(&written).unwrap();
        assert_eq!(
            file["sessions"].as_array().unwrap().len(),
            store.sessions().len()
        );
        store.unpin("s0");
        store.put(session("newest", noon() + 10_000));
        assert!(store.get("s0").is_none(), "closed, it goes as the oldest");
    }

    /// A file larger than Studio reads is not read into memory, and is left as it is.
    #[test]
    fn a_file_too_large_to_read_is_left_unread() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join(FILE);
        let file = std::fs::File::create(&path).unwrap();
        file.set_len(BUDGET.file_read_bytes as u64 + 1).unwrap();
        let store = SessionStore::load(path.clone());
        assert_eq!(store.kept(), &Kept::Refused);
        assert!(store.problem().unwrap().contains("larger than"));
        assert_eq!(
            std::fs::metadata(&path).unwrap().len(),
            BUDGET.file_read_bytes as u64 + 1
        );
    }

    fn said(id: &str, updated_ms: u64) -> SavedSession {
        let mut kept = session(id, updated_ms);
        kept.entries.push(SavedEntry::User {
            text: format!("hello from {id}"),
        });
        kept
    }

    /// The file as written on disk, read back as a restarted Studio would.
    fn restart(path: &Path) -> SessionStore {
        studio_settings::writes_done();
        SessionStore::load(path.to_owned())
    }

    /// A kept session is deleted from the file; one open in Studio is not.
    #[test]
    fn a_kept_session_is_deleted_and_an_open_one_is_not() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join(FILE);
        let mut store = SessionStore::load(path.clone());
        store.put(said("a", noon()));
        store.put(said("b", noon() + 1));
        store.pin("b");
        assert!(store.remove("a"));
        assert!(!store.remove("b"), "open");
        assert!(!store.remove("nobody"));
        let again = restart(&path);
        assert!(again.get("a").is_none() && again.get("b").is_some());
    }

    /// Third review of PR #232, finding 15: a history read is bounded and measured where it is
    /// read (off the main thread in Studio); taking it in serializes nothing.
    #[test]
    fn taking_a_read_history_in_measures_nothing() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join(FILE);
        let mut store = SessionStore::load(path.clone());
        for n in 0..50 {
            store.put(said(&format!("s{n}"), noon() + n));
        }
        studio_settings::writes_done();
        let loaded = read(&path);
        MEASURED.with(|measured| measured.set(0));
        let mut again = SessionStore::unread(path);
        again.loaded(loaded);
        assert_eq!(again.sessions().len(), 50);
        assert_eq!(MEASURED.with(std::cell::Cell::get), 0);
    }

    /// Third review of PR #232, finding 15: taking a change on the main thread neither copies
    /// nor measures the session; the store shares it until it is made ready elsewhere.
    #[test]
    fn taking_a_change_copies_and_measures_nothing() {
        let mut store = SessionStore::in_memory();
        let session = Arc::new(said("a", noon()));
        let before = MEASURED.with(std::cell::Cell::get);
        let revision = store.submit(session.clone()).unwrap();
        assert!(std::ptr::eq(store.get("a").unwrap(), &*session), "shared");
        assert_eq!(
            MEASURED.with(std::cell::Cell::get),
            before,
            "nothing measured"
        );
        assert!(store.apply("a", revision, prepare(session)));
        assert_eq!(store.get("a").unwrap().entries.len(), 1);
    }

    /// Third review of PR #232, finding 9: the store orders every change of a session, from
    /// any view or entity, by its own count. A change taken later wins over an older one still
    /// being made ready; reopening sees the newest taken; quitting writes it even if it was
    /// never made ready; and all of it is read back from the file on disk.
    #[test]
    fn the_newest_change_taken_is_the_one_kept() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join(FILE);
        let mut store = SessionStore::load(path.clone());
        let mut older = said("a", noon());
        older.draft = "older".into();
        let mut newer = said("a", noon() + 1);
        newer.draft = "newer".into();
        // Two entities of one session (let go, then reopened) each take a change.
        let first = store.submit(older.clone()).unwrap();
        let second = store.submit(newer.clone()).unwrap();
        assert_eq!(
            store.get("a").unwrap().draft,
            "newer",
            "reopening sees the newest"
        );
        assert!(store.apply("a", second, prepare(newer)));
        assert!(
            !store.apply("a", first, prepare(older)),
            "an older change made ready late changes nothing"
        );
        assert_eq!(restart(&path).get("a").unwrap().draft, "newer");

        // Quit with a change taken and not made ready yet: it is written all the same.
        let mut latest = said("a", noon() + 2);
        latest.draft = "at quit".into();
        store.submit(latest).unwrap();
        store.finish();
        assert_eq!(restart(&path).get("a").unwrap().draft, "at quit");
    }

    /// Finding 9: a session deleted while a change of it was being made ready never comes back,
    /// in the store or in the file.
    #[test]
    fn a_deleted_session_never_comes_back() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join(FILE);
        let mut store = SessionStore::load(path.clone());
        store.put(said("a", noon()));
        let pending = store.submit(said("a", noon() + 1)).unwrap();
        assert!(store.remove("a"));
        assert!(!store.apply("a", pending, prepare(said("a", noon() + 1))));
        assert!(
            store.submit(said("a", noon() + 2)).is_none(),
            "nothing brings it back"
        );
        store.put(said("a", noon() + 3));
        store.finish();
        assert!(store.get("a").is_none());
        assert!(restart(&path).get("a").is_none());
    }

    /// Finding 9: a session that held only a draft, whose draft was cleared, leaves the history;
    /// before, the last draft that had something in it stayed in the file.
    #[test]
    fn a_cleared_draft_leaves_the_history() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join(FILE);
        let mut store = SessionStore::load(path.clone());
        let mut draft_only = session("a", noon());
        draft_only.draft = "half a thought".into();
        store.put(draft_only.clone());
        let pending = store.submit(draft_only.clone()).unwrap();
        store.clear("a");
        assert!(store.get("a").is_none());
        assert!(!store.apply("a", pending, prepare(draft_only)));
        assert!(restart(&path).get("a").is_none());
        // Written in again, it is kept again.
        let mut again = session("a", noon() + 1);
        again.draft = "a new thought".into();
        store.put(again);
        assert_eq!(restart(&path).get("a").unwrap().draft, "a new thought");
    }

    /// Round 2 of PR #232's review, finding 10: a message sent while the history was still
    /// being read, and Studio quit before the read was done, was lost: the store wrote nothing
    /// until it had read the file. At quit it now reads it, merges, and saves.
    #[test]
    fn quitting_before_the_history_is_read_loses_nothing() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join(FILE);
        let mut first = SessionStore::load(path.clone());
        first.put(said("x", noon()));
        first.save();
        let first_file = restart(&path);
        assert!(first_file.get("x").is_some());

        let mut store = SessionStore::unread(path.clone());
        store.put(said("y", noon() + 1));
        store.finish();
        let again = restart(&path);
        assert!(again.get("x").is_some(), "the file's session is kept");
        assert!(again.get("y").is_some(), "the one sent meanwhile is kept");
    }

    /// Finding 10: the demo's seeds, put while the history was read, replaced a session of the
    /// same id the person had kept. Seeds now only fill gaps, after the read.
    #[test]
    fn seeds_never_replace_a_kept_session() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join(FILE);
        let mut mine = said("demo-coding", noon() + 5);
        mine.title = "mine".to_owned();
        mine.draft = "my unsent words".to_owned();
        let mut first = SessionStore::load(path.clone());
        first.put(mine);
        first.save();
        studio_settings::writes_done();

        let mut store = SessionStore::unread(path.clone());
        let mut seed = said("demo-coding", noon());
        seed.title = "seed".to_owned();
        store.seed(vec![seed.clone(), said("demo-other", noon())]);
        assert!(store.get("demo-coding").is_none(), "waits for the read");
        store.loaded(read(&path));
        let kept = store.get("demo-coding").unwrap();
        assert_eq!(
            (kept.title.as_str(), kept.draft.as_str()),
            ("mine", "my unsent words")
        );
        assert!(store.get("demo-other").is_some(), "a missing one is added");
        store.seed(vec![seed]);
        assert_eq!(store.get("demo-coding").unwrap().title, "mine", "nor after");
        let again = restart(&path);
        assert_eq!(again.get("demo-coding").unwrap().title, "mine");
    }

    /// A save that cannot be written is said in the Sessions list, and the next that can be
    /// clears it.
    #[test]
    fn a_failed_save_is_said() {
        let dir = tempfile::tempdir().unwrap();
        let folder = dir.path().join("data");
        std::fs::create_dir(&folder).unwrap();
        let path = folder.join(FILE);
        let mut store = SessionStore::load(path.clone());
        std::fs::remove_dir(&folder).unwrap();
        std::fs::write(&folder, b"not a folder").unwrap();
        store.put(said("a", noon()));
        store.save();
        studio_settings::writes_done();
        let problem = store.problem().expect("said");
        assert!(problem.contains("could not save"), "{problem}");
        std::fs::remove_file(&folder).unwrap();
        std::fs::create_dir(&folder).unwrap();
        store.put(said("b", noon() + 1));
        store.save();
        studio_settings::writes_done();
        assert_eq!(store.problem(), None);
        assert!(restart(&path).get("b").is_some());
    }

    /// Third review of PR #232, finding 8: a trace of many calls, each within its own bounds,
    /// is still one session within the session's budget; its earliest work goes, said.
    #[test]
    fn a_long_trace_keeps_its_latest_work_within_the_budget() {
        let mut store = SessionStore::in_memory();
        let mut long = session("long", noon());
        let call = |n: usize| {
            SavedItem::Call(SavedCall {
                tool: "execute".to_owned(),
                title: format!("call {n} {}", "t".repeat(64 << 10)),
                detail: Some("d".repeat(64 << 10)),
                output: "o".repeat(64 << 10),
                status: "completed".to_owned(),
                summary: Some("s".repeat(64 << 10)),
                label: Some(("p".repeat(64 << 10), "c".repeat(64 << 10))),
                icon: None,
            })
        };
        long.entries = vec![SavedEntry::Trace {
            seconds: 1,
            model: Some("m".repeat(64 << 10)),
            steps: vec![
                SavedStep::Phase {
                    items: (0..17).map(call).collect(),
                    hidden: false,
                },
                SavedStep::Note {
                    text: "between".to_owned(),
                },
                SavedStep::Phase {
                    items: (17..34).map(call).collect(),
                    hidden: false,
                },
            ],
        }];
        long.title = "x".repeat(1 << 20);
        store.put(long);
        let kept = store.get("long").unwrap();
        assert!(size(kept) <= SESSION_BYTES, "{} bytes", size(kept));
        assert!(kept.title.len() <= BUDGET.meta_bytes);
        let SavedEntry::Trace { steps, model, .. } = &kept.entries[0] else {
            panic!("the trace is kept")
        };
        assert!(model.as_ref().unwrap().len() <= BUDGET.meta_bytes);
        let gone = earlier_work_of(&steps[0]).expect("what went is said first");
        let SavedStep::Phase { items, .. } = steps.last().unwrap() else {
            panic!("the latest phase is kept")
        };
        let SavedItem::Call(last) = items.last().unwrap() else {
            panic!()
        };
        assert!(
            last.title.starts_with("call 33 "),
            "the latest call is kept"
        );
        assert!(gone >= 3, "the earliest steps and calls went: {gone}");
    }

    /// The length of the file the store would write, from the sizes it measured as it took each
    /// session: serializing the whole store after every change would make a test of a full
    /// file quadratic, and starve the tests running beside it.
    fn written_len(store: &SessionStore) -> usize {
        let sessions = store.sessions.len();
        file_bytes(store.dropped, std::iter::empty()).len()
            + store.sessions.iter().map(|held| held.bytes).sum::<usize>()
            + sessions.saturating_sub(1)
    }

    /// Third review of PR #232, finding 8: open sessions are never let go, so together they can
    /// pass the file's budget. Then nothing is written, the last file stays readable as it was,
    /// and the person is told; the file is written again once it fits.
    #[test]
    fn a_history_too_large_to_read_is_never_written() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join(FILE);
        let mut store = SessionStore::load(path.clone());
        store.put(said("small", noon()));
        studio_settings::writes_done();
        let open = FILE_BYTES / SESSION_BYTES + 8;
        let text = "w".repeat(BUDGET.entry_bytes - 1024);
        let mut last_fitting = None;
        for n in 0..open {
            let id = format!("open{n}");
            store.pin(&id);
            let mut held = session(&id, noon() + 1 + n as u64);
            held.entries = (0..SESSION_BYTES / BUDGET.entry_bytes)
                .map(|_| SavedEntry::Reply { text: text.clone() })
                .collect();
            store.put(held);
            if written_len(&store) <= FILE_BYTES {
                last_fitting = Some(n);
            }
        }
        assert_eq!(
            written_len(&store),
            store.to_json().len(),
            "measured as written"
        );
        let last_fitting = last_fitting.expect("some fit");
        assert!(last_fitting + 1 < open, "the case is real");
        studio_settings::writes_done();
        let problem = store.problem().expect("said");
        assert!(problem.contains("did not save"), "{problem}");
        let written = std::fs::metadata(&path).unwrap().len() as usize;
        assert!(written <= FILE_BYTES, "{written} bytes written");
        let kept = restart(&path);
        assert_eq!(kept.kept(), &Kept::Owned, "the last file is still read");
        assert!(kept.get("small").is_some());
        // Saves waiting are merged, the newest written: which state that fit was written last
        // depends on how far the write thread kept up. Whichever it was, it is one the store
        // held, and none past the last that fit.
        assert!(
            (last_fitting + 1..open).all(|n| kept.get(&format!("open{n}")).is_none()),
            "no file past the budget was written"
        );
        let held = (0..=last_fitting)
            .take_while(|n| kept.get(&format!("open{n}")).is_some())
            .count();
        assert!(
            (held..=last_fitting).all(|n| kept.get(&format!("open{n}")).is_none()),
            "the file is a state the store held: the first {held} sessions opened"
        );
        for n in 0..open {
            store.unpin(&format!("open{n}"));
        }
        store.put(said("after", noon() + 10_000));
        studio_settings::writes_done();
        assert_eq!(store.problem(), None);
        let again = restart(&path);
        assert!(again.get("after").is_some());
        assert!(std::fs::metadata(&path).unwrap().len() as usize <= FILE_BYTES);
    }

    /// Saves made one after another are written as one, the newest: the file ends as the store
    /// stands.
    #[test]
    fn saves_in_a_row_land_as_the_newest() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join(FILE);
        let mut store = SessionStore::load(path.clone());
        for n in 0..50 {
            store.put(said(&format!("s{n}"), noon() + n));
            store.save();
        }
        let again = restart(&path);
        assert_eq!(again.sessions().len(), 50);
        assert_eq!(again.sessions(), store.sessions());
    }

    #[test]
    fn what_the_store_lets_go_is_whole_and_said() {
        let mut store = SessionStore::in_memory();
        for n in 0..KEEP + 3 {
            store.put(session(&format!("s{n}"), noon() + n as u64));
        }
        assert_eq!(store.sessions().len(), KEEP);
        assert_eq!(store.dropped(), 3);
        assert!(store.get("s0").is_none() && store.get(&format!("s{}", KEEP + 2)).is_some());

        // A call's output: its last lines, and a line that says how many went.
        let mut output = (0..CALL_LINES + 50)
            .map(|n| format!("line {n}"))
            .collect::<Vec<_>>()
            .join("\n");
        bound_output(&mut output);
        let lines: Vec<&str> = output.lines().collect();
        assert_eq!(lines.len(), CALL_LINES + 1);
        assert_eq!(lines[0], "… 50 earlier lines were not kept");
        assert_eq!(lines[1], "line 50");
        output.push_str("\nline more");
        bound_output(&mut output);
        assert_eq!(
            output.lines().next(),
            Some("… 51 earlier lines were not kept")
        );

        // A session: its earliest entries go whole, a notice in their place.
        let mut long = session("long", noon());
        let reply = "word ".repeat(20_000);
        for n in 0..12 {
            long.entries.push(SavedEntry::User {
                text: format!("message {n}"),
            });
            long.entries.push(SavedEntry::Reply {
                text: reply.clone(),
            });
        }
        let mut store = SessionStore::in_memory();
        store.put(long);
        let kept = &store.get("long").unwrap().entries;
        assert!(size(store.get("long").unwrap()) <= SESSION_BYTES + 1_000);
        let Some(gone) = earlier_entries_of(&kept[0]) else {
            panic!("{:?}", kept[0])
        };
        assert_eq!(gone + kept.len() - 1, 24, "every entry kept or counted");
        assert!(
            kept[1..]
                .iter()
                .all(|entry| earlier_entries_of(entry).is_none()),
            "one notice"
        );
        assert!(matches!(kept.last(), Some(SavedEntry::Reply { text }) if *text == reply));
        // Kept again with more, the notice counts all that went.
        let mut again = store.get("long").unwrap().clone();
        again.entries.push(SavedEntry::Reply {
            text: reply.clone(),
        });
        store.put(again);
        let kept = &store.get("long").unwrap().entries;
        assert_eq!(earlier_entries_of(&kept[0]).unwrap() + kept.len() - 1, 25);
    }

    #[test]
    fn sessions_group_by_recency_newest_first() {
        let now = noon();
        let mut store = SessionStore::in_memory();
        store.put(session("old", now - 30 * DAY));
        store.put(session("ten-minutes", now - 10 * 60_000));
        store.put(session("yesterday", now - DAY));
        store.put(session("this-morning", now - 3 * HOUR));
        store.put(session("five-days", now - 5 * DAY));
        let groups: Vec<(Recency, Vec<&str>)> = store
            .groups(now)
            .into_iter()
            .map(|(recency, list)| (recency, list.iter().map(|s| s.id.as_str()).collect()))
            .collect();
        assert_eq!(
            groups,
            [
                (Recency::Today, vec!["ten-minutes", "this-morning"]),
                (Recency::Yesterday, vec!["yesterday"]),
                (Recency::LastWeek, vec!["five-days"]),
                (Recency::Older, vec!["old"]),
            ]
        );
        assert_eq!(age(0, now), "");
        assert_eq!(age(now - 59_000, now), "now");
        assert_eq!(age(now - 60_000, now), "1m");
        assert_eq!(age(now - 15 * 60_000, now), "15m");
        assert_eq!(age(now - HOUR, now), "1h");
        assert_eq!(age(now - 3 * HOUR + 60_000, now), "2h 59m");
        assert_eq!(age(now - DAY, now), "1d");
    }

    #[test]
    fn putting_a_session_again_replaces_it_and_moves_it_up() {
        let mut store = SessionStore::in_memory();
        store.put(session("a", 1_000));
        store.put(session("b", 2_000));
        let mut a = session("a", 3_000);
        a.title = "Renamed".to_owned();
        store.put(a);
        let ids: Vec<&str> = store.sessions().iter().map(|s| s.id.as_str()).collect();
        assert_eq!(ids, ["a", "b"]);
        assert_eq!(store.get("a").unwrap().title, "Renamed");
    }

    #[test]
    fn a_title_is_the_first_line_cut_at_a_word() {
        assert_eq!(title_from("Fix it\nplease"), "Fix it");
        let long = "The cards view flickers when a card's height changes while I scroll";
        assert_eq!(
            title_from(long),
            "The cards view flickers when a card's height…"
        );
    }
}
