//! The agent's sessions, kept for all of Studio: one history on this computer, in Studio's data
//! directory, whatever graph, branch or tab is shown. A session is a conversation as it was last
//! seen (the person's messages, the agent's traces and replies), its agent and model, and when it
//! was made and last used. The list is ordered by last use and grouped by how recent that was,
//! as a chat app's sidebar is.
//!
//! Each session is a file of its own, with an index of what the list draws beside them, and a
//! journal while a turn runs ([`crate::history`], [`crate::journal`]). No `gpui` in the store
//! itself; the panel holds it in an entity every window shares.
//!
//! The history is the person's, so the store never loses it by accident:
//!
//! - **One lifecycle** (round 2 of PR #232's review, finding 10). The store is unread, then
//!   owned or refused. Until the history is read ([`SessionStore::loaded`], off the main
//!   thread) nothing is written, so a save at launch cannot replace a session; what is put
//!   meanwhile is kept and merged over the history's, and the demo's seeds are only ever added
//!   where the history has no session of their id. Quitting before the read is done reads it
//!   then, merges, and saves ([`SessionStore::finish`]), so nothing sent or typed while Studio
//!   started is lost.
//! - **One session, one file.** A change writes its session's file alone, whole and in one
//!   step, on Studio's write thread, from the newest save of it only (saves made meanwhile are
//!   one write). The list is drawn from the index; a session is read in full when it is opened
//!   ([`SessionStore::open`]), so starting Studio reads no session it does not need.
//! - **Never replaced unread.** A session whose file is not this version's JSON is set aside
//!   beside it before anything else is kept under its id; one a later Studio wrote, or one that
//!   cannot be read, is left as it is and never written over. One damaged session fails alone:
//!   the others load, and the Sessions list says what happened ([`SessionStore::problem`]).
//! - **Bounded, visibly, by one budget** ([`agent_provider::BUDGET`], round 2 of PR #232's
//!   review, finding 9). An entry keeps at most `entry_bytes` (a reply, a note, a thought, its
//!   start; a tool's output, its end), and a line says how much went; a call keeps its last
//!   [`CALL_LINES`] lines. A session keeps at most `session_bytes`: its earliest entries go
//!   first, whole, counted ([`SavedSession::earlier`]) and said in their place when it is shown;
//!   when one trace is left and still too large, its earliest steps and then its earliest items
//!   go, counted and said the same way. Names and labels keep at most `meta_bytes`. So every
//!   session's file fits its budget, whatever it holds, and Studio never writes a file it
//!   would refuse to read. The history keeps at most `sessions` sessions and `history_bytes`
//!   together: the least recently used go first, their files removed, and the list says how
//!   many went; a session that is open ([`SessionStore::pin`]) is never let go.
//! - **The store owns every change.** A change to a session takes a revision when it is made
//!   ([`SessionStore::submit`]); it is bounded and measured off the main thread and only the
//!   newest revision is taken in ([`SessionStore::apply`]). A deletion is a revision too, and
//!   final: nothing prepared before it brings the session back, and its files are removed after
//!   every write of it asked for before. Quitting takes in every change still being prepared.
//! - **Written ahead.** A message the person sends is in its session's file before any agent
//!   is given it ([`SessionStore::landing`]); a running turn's progress is appended to the
//!   session's journal in bounded steps ([`SessionStore::append`]). A session read after Studio
//!   stopped mid-turn without quitting says so ([`crate::journal::CRASH_NOTICE`]).
//! - **Private.** Every file is created owner-only on Unix, and on Windows with an access list
//!   of one entry, the person's own account ([`studio_settings::Access::Private`], third review
//!   of PR #232, finding 14), in a folder only the person may open on Unix.
//! - **Drafts and the last reply kept.** A session keeps its composer's unsent text, and every
//!   session is kept as it stands when Studio quits.

use std::path::{Path, PathBuf};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use std::collections::{BTreeSet, HashMap};
use std::sync::Arc;

use agent_provider::{BUDGET, ContextUsage, Label, Presentation, ProviderId, ToolKind};
use serde::{Deserialize, Serialize};

use crate::conversation::{
    Call, Conversation, Entry, EntryKind, Item, Phase, Reply, Step, Thinking, ToolCall, ToolStatus,
    Trace, Turn,
};
use crate::history::{self, Appended, Landing, ReadOne, Writes};
use crate::journal::{Head, Record};
use crate::motion::Folding;

/// The most sessions kept; the least recently used go first.
pub const KEEP: usize = BUDGET.sessions;
/// The most the sessions' files take together; the least recently used go first.
pub const HISTORY_BYTES: usize = BUDGET.history_bytes;
/// The most one session keeps, in the bytes its file takes; its earliest entries go first.
pub const SESSION_BYTES: usize = BUDGET.session_bytes;
/// The most lines of output one call keeps at rest; its earliest lines go first.
pub const CALL_LINES: usize = 200;

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct SavedSession {
    pub id: String,
    pub title: String,
    /// The agent's program: `claude` or `codex`. A session written before live execution names
    /// none, and is Claude Code's demo.
    #[serde(default = "demo_provider")]
    pub provider: String,
    /// The model chosen as Studio before model ids kept it: its place in Claude Code's fixed
    /// list ([`LEGACY_MODELS`]). Read, never written: [`Self::model`] reads it.
    #[serde(default, rename = "model", skip_serializing)]
    pub legacy_model: usize,
    /// The model chosen, by the id its program gave; none: the program's own default.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model_id: Option<String>,
    /// The effort chosen for it, by the id its program gave; none: the model's default.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub effort: Option<String>,
    /// Played by the demo. Every session written before live execution was.
    #[serde(default = "written_by_the_demo")]
    pub demo: bool,
    pub created_ms: u64,
    pub updated_ms: u64,
    #[serde(default)]
    pub model_name: Option<String>,
    #[serde(default)]
    pub usage: Option<(u64, u64)>,
    /// How many of its earliest entries were let go to keep it within its budget: its entries
    /// are the conversation's from this one on, and a record of its journal names an entry by
    /// its place counted from the first ever.
    #[serde(default, skip_serializing_if = "is_zero")]
    pub earlier: u64,
    /// Shared, so a session as it runs hands the store its entries without copying them.
    #[serde(default)]
    pub entries: Vec<Arc<SavedEntry>>,
    /// What the composer held, unsent.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub draft: String,
    /// Its agent was working when it was kept: read again with nothing after, the turn was cut
    /// off by Studio stopping without quitting, and says so.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub working: bool,
    /// The state of its journal it holds ([`crate::journal`]): the records after it are applied
    /// over it when it is read.
    #[serde(default, skip_serializing_if = "is_zero")]
    pub journal: u64,
    /// The provider's own conversation (Claude Code's session, Codex's thread), which the
    /// agent resumes when the person next writes, so it remembers what was said: with the
    /// agent that named it and the canonical folder it ran in. A session kept before Studio
    /// wrote them together (`provider_session` and `provider_session_folder` apart) has none,
    /// and its agent starts fresh.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub provider_conversation: Option<KeptConversation>,
    /// The folder picked for the session under its composer, where its agent works in place of
    /// the setting's or Studio's own. None picked: the session follows them.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub folder: Option<PathBuf>,
}

/// The provider's own conversation as a session keeps it: the agent whose it is, its id and the
/// canonical folder it ran in, one value. An id is never kept apart from the agent that named
/// it, so a session whose agent changed (to the demo's, say) never hands it to another
/// (fourth review of PR #232, finding 7).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct KeptConversation {
    /// The program of the agent that named it: `claude` or `codex`.
    pub provider: String,
    pub id: String,
    pub folder: PathBuf,
}

impl KeptConversation {
    /// The agent whose it is; `None` for a program this Studio does not run, whose conversation
    /// is never resumed.
    pub fn provider_id(&self) -> Option<ProviderId> {
        agent_provider::PROVIDERS
            .iter()
            .find(|provider| provider.program == self.provider)
            .map(|provider| provider.id)
    }
}

/// The program of a session written before live execution: the demo's, Claude Code.
pub(crate) fn demo_provider() -> String {
    ProviderId::ClaudeCode.info().program.to_owned()
}

/// Whether a session that does not say was played by the demo: it was, since only the demo ran
/// before live execution.
pub(crate) fn written_by_the_demo() -> bool {
    true
}

/// The models Studio offered Claude Code, by place, before it kept a model's id: Default (the
/// program's own), then its aliases. A session kept then names its model by its place here.
const LEGACY_MODELS: [Option<&str>; 4] = [None, Some("opus"), Some("sonnet"), Some("haiku")];

impl SavedSession {
    /// A session with nothing in it.
    pub fn empty(id: &str) -> Self {
        Self {
            id: id.to_owned(),
            title: String::new(),
            provider: ProviderId::ClaudeCode.info().program.to_owned(),
            legacy_model: 0,
            model_id: None,
            effort: None,
            demo: true,
            created_ms: 0,
            updated_ms: 0,
            model_name: None,
            usage: None,
            earlier: 0,
            entries: Vec::new(),
            draft: String::new(),
            working: false,
            journal: 0,
            provider_conversation: None,
            folder: None,
        }
    }

    /// Its head, as a journal's record carries it.
    pub fn head(&self) -> Head {
        Head {
            title: self.title.clone(),
            provider: self.provider.clone(),
            model_id: self.model(),
            effort: self.effort.clone(),
            demo: self.demo,
            created_ms: self.created_ms,
            updated_ms: self.updated_ms,
            model_name: self.model_name.clone(),
            usage: self.usage,
            working: self.working,
            provider_conversation: self.provider_conversation.clone(),
            folder: self.folder.clone(),
        }
    }

    /// The model chosen: by its id, or, in a session kept before ids were, by its place in the
    /// list Studio offered then (Codex's held only its default).
    pub fn model(&self) -> Option<String> {
        if self.model_id.is_some() || self.provider_id() != ProviderId::ClaudeCode {
            return self.model_id.clone();
        }
        LEGACY_MODELS
            .get(self.legacy_model)
            .copied()
            .flatten()
            .map(str::to_owned)
    }

    /// Takes `head` as its own: everything of it but its entries, draft and journal state.
    pub fn set_head(&mut self, head: Head) {
        let Head {
            title,
            provider,
            model_id,
            effort,
            demo,
            created_ms,
            updated_ms,
            model_name,
            usage,
            working,
            provider_conversation,
            folder,
        } = head;
        self.title = title;
        self.provider = provider;
        // The head names its model by id, as the session is written.
        self.legacy_model = 0;
        self.model_id = model_id;
        self.effort = effort;
        self.demo = demo;
        self.created_ms = created_ms;
        self.updated_ms = updated_ms;
        self.model_name = model_name;
        self.usage = usage;
        self.working = working;
        self.provider_conversation = provider_conversation;
        self.folder = folder;
    }

    pub fn provider_id(&self) -> ProviderId {
        provider_id(&self.provider)
    }
}

/// The agent a kept program's name stands for: Codex's, else Claude Code's.
fn provider_id(program: &str) -> ProviderId {
    if program == ProviderId::Codex.info().program {
        ProviderId::Codex
    } else {
        ProviderId::ClaudeCode
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum SavedEntry {
    User {
        text: String,
        /// What Studio shared of what the person was looking at as they sent it, as its chip
        /// said it (spec 056); none when it shared nothing.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        shared: Option<String>,
    },
    Reply {
        text: String,
    },
    Trace {
        seconds: u64,
        model: Option<String>,
        steps: Vec<SavedStep>,
        /// How many of its earliest steps were let go to keep the session within its budget.
        #[serde(default, skip_serializing_if = "is_zero_usize")]
        earlier: usize,
    },
    Notice {
        text: String,
        error: bool,
    },
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum SavedStep {
    Note {
        text: String,
    },
    Phase {
        items: Vec<SavedItem>,
        hidden: bool,
        /// How many of its earliest items were let go to keep the session within its budget.
        #[serde(default, skip_serializing_if = "is_zero_usize")]
        earlier: usize,
    },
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

fn is_zero(n: &u64) -> bool {
    *n == 0
}

fn is_zero_usize(n: &usize) -> bool {
    *n == 0
}

/// A session as the list draws it, without its conversation: what the index holds.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SessionRow {
    pub id: String,
    pub title: String,
    /// Its agent's program ([`SavedSession::provider`]).
    pub provider: String,
    pub created_ms: u64,
    pub updated_ms: u64,
    /// The bytes its file takes, for the history's bounds.
    pub bytes: usize,
}

impl SessionRow {
    /// `session`'s row, its bytes measured as its file takes them.
    pub fn of(session: &SavedSession) -> Self {
        Self {
            id: session.id.clone(),
            title: session.title.clone(),
            provider: session.provider.clone(),
            created_ms: session.created_ms,
            updated_ms: session.updated_ms,
            bytes: size(session),
        }
    }

    pub fn provider_id(&self) -> ProviderId {
        provider_id(&self.provider)
    }
}

/// Whether the store may write the history.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Kept {
    /// Not read yet: nothing is written until it is.
    Unread,
    /// Read, or there was none: saves replace sessions' files.
    Owned,
    /// Left as it is and never written over: its folder could not be read.
    Refused,
}

pub use history::Loaded;

/// Reads the history in folder `dir` ([`history::read`]).
pub fn read(dir: &Path) -> Loaded {
    history::read(dir)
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

/// A session the store holds in full, and the revision it was taken at (0 for one read).
#[derive(Debug, Clone)]
struct Held {
    session: Arc<SavedSession>,
    revision: Revision,
}

/// One change of a session the store has taken, newest last: the store's own count, so the
/// order of changes holds across every view and every entity of a session, whichever of them
/// made the change (third review of PR #232, finding 9).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord, Hash)]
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
pub struct SessionStore {
    /// The history's folder; `None` for a store that is never written.
    dir: Option<PathBuf>,
    /// Every session kept, newest first: what the list draws.
    rows: Vec<SessionRow>,
    /// The sessions held in full: read or put while Studio runs. The others are read when they
    /// are opened.
    held: HashMap<String, Held>,
    /// The store's count of changes taken, for the next [`Revision`].
    revisions: u64,
    /// Each session's newest change, and what it is when it is not applied yet. A change is
    /// taken (registered) at once, on the main thread, before anything is made ready; one made
    /// ready later is applied only if it is still its session's newest.
    newest: HashMap<String, (Revision, Option<Change>)>,
    /// Sessions deleted: no older change can bring one back.
    deleted: BTreeSet<String>,
    /// Sessions whose files this Studio leaves as they are: never written.
    refused: BTreeSet<String>,
    /// Sessions open in Studio (a view shows them, or their agent works): never let go to keep
    /// the history within its bounds, so the way back to one is never lost.
    pinned: BTreeSet<String>,
    kept: Kept,
    /// What the Sessions list tells the person about the history.
    problems: Vec<String>,
    /// How many sessions were let go, ever, to stay within the bounds.
    dropped: u64,
    /// The demo's sessions, waiting for the history to be read: each is added only if the
    /// history has no session of its id.
    seeds: Vec<SavedSession>,
    /// What this store asked of the write thread, and what it said back.
    writes: Arc<Writes>,
    /// How many sessions were put, for the test that holds keeps coalesced.
    #[cfg(test)]
    pub(crate) puts: usize,
}

impl std::fmt::Debug for SessionStore {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("SessionStore")
            .field("dir", &self.dir)
            .field("rows", &self.rows.len())
            .field("kept", &self.kept)
            .finish_non_exhaustive()
    }
}

impl Default for SessionStore {
    fn default() -> Self {
        Self {
            dir: None,
            rows: Vec::new(),
            held: HashMap::new(),
            revisions: 0,
            newest: HashMap::new(),
            deleted: BTreeSet::new(),
            refused: BTreeSet::new(),
            pinned: BTreeSet::new(),
            kept: Kept::Owned,
            problems: Vec::new(),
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
    /// The history in folder `dir`, read now ([`read`]): for tests, and tools.
    pub fn load(dir: PathBuf) -> Self {
        let loaded = read(&dir);
        let mut store = Self::unread(dir);
        store.loaded(loaded);
        store
    }

    /// A store of the history in folder `dir`, not read yet: it writes nothing until
    /// [`Self::loaded`].
    pub fn unread(dir: PathBuf) -> Self {
        Self {
            dir: Some(dir),
            kept: Kept::Unread,
            ..Self::default()
        }
    }

    /// A store that is never written (tests that do not look at the disk).
    pub fn in_memory() -> Self {
        Self::default()
    }

    /// Takes in the history as read. A session put meanwhile is kept over the history's of its
    /// id, and then saved; a session read differently from its files (a journal folded in, a
    /// turn a crash cut off) is written back; one deleted meanwhile is removed.
    pub fn loaded(&mut self, loaded: Loaded) {
        let meanwhile: Vec<Held> = std::mem::take(&mut self.held).into_values().collect();
        self.rows = loaded.rows;
        self.held = loaded
            .sessions
            .into_iter()
            .map(|session| {
                (
                    session.id.clone(),
                    Held {
                        session: Arc::new(session),
                        revision: Revision::default(),
                    },
                )
            })
            .collect();
        self.dropped = loaded.dropped;
        self.kept = loaded.kept;
        self.problems.extend(loaded.problems);
        self.refused = loaded.refused;
        self.writes.adopt(loaded.index, loaded.dropped);
        if self.kept != Kept::Owned {
            return;
        }
        for id in loaded.repaired {
            self.save(&id);
        }
        for id in self.deleted.clone() {
            self.forget(&id);
        }
        for held in meanwhile {
            if self.refused.contains(&held.session.id) {
                continue;
            }
            let id = held.session.id.clone();
            self.put_held(held);
            self.save(&id);
        }
        for seed in std::mem::take(&mut self.seeds) {
            if !self.has(&seed.id) {
                self.put(seed);
            }
        }
        self.order();
        if loaded.index_stale
            && let Some(dir) = &self.dir
        {
            self.writes.want_index(dir);
        }
    }

    /// Adds the demo's sessions where the history has none of their id; never over one it has.
    /// Before the history is read they wait for it.
    pub fn seed(&mut self, seeds: Vec<SavedSession>) {
        if self.kept == Kept::Unread {
            self.seeds.extend(seeds);
            return;
        }
        for seed in seeds {
            if !self.has(&seed.id) {
                self.put(seed);
            }
        }
    }

    /// At quit: reads the history now if it has not been read (merging what was put
    /// meanwhile), and takes in every change still being made ready, here and now; each is
    /// saved. The caller waits for the write thread after.
    pub fn finish(&mut self) {
        if self.kept == Kept::Unread
            && let Some(dir) = self.dir.clone()
        {
            self.loaded(read(&dir));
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
    }

    /// Whether the store writes the history.
    pub fn kept(&self) -> &Kept {
        &self.kept
    }

    /// Signalled, from Studio's write thread, each time what could not be written changes:
    /// the store's entity is notified then, so [`Self::problem`] is drawn as it is.
    pub(crate) fn failures_changed(&self) -> smol::channel::Receiver<()> {
        self.writes.failures_changed()
    }

    /// What the person should know of the history: sessions set aside, left unwritten, or that
    /// could not be written.
    pub fn problem(&self) -> Option<String> {
        let mut said: Vec<String> = self.problems.clone();
        said.extend(self.writes.failed());
        match said.len() {
            0 => None,
            1 | 2 => Some(said.join("\n")),
            n => Some(format!("{}\n{}\n… and {} more.", said[0], said[1], n - 2)),
        }
    }

    /// How many sessions were let go to stay within the bounds.
    pub fn dropped(&self) -> u64 {
        self.dropped
    }

    /// The history's folder.
    pub fn dir(&self) -> Option<&Path> {
        self.dir.as_deref()
    }

    /// Every session kept, newest first, as the list draws it.
    pub fn sessions(&self) -> &[SessionRow] {
        &self.rows
    }

    /// Session `id`'s row.
    pub fn row(&self, id: &str) -> Option<&SessionRow> {
        self.rows.iter().find(|row| row.id == id)
    }

    /// Whether the history has session `id`: kept, or a change of it taken.
    pub fn has(&self, id: &str) -> bool {
        match self.newest.get(id) {
            Some((_, Some(Change::Keep(_)))) => true,
            Some((_, Some(Change::Gone))) => false,
            _ => self.row(id).is_some() || self.held.contains_key(id),
        }
    }

    /// Session `id` in full, as the store has it now: its newest change taken, still being made
    /// ready, before the one kept, so reopening a session sees what was last written in it.
    /// `None` for a session not held in full: [`Self::open`] reads it.
    pub fn get(&self, id: &str) -> Option<&SavedSession> {
        match self.newest.get(id) {
            Some((_, Some(Change::Keep(session)))) => return Some(session),
            Some((_, Some(Change::Gone))) => return None,
            _ => {}
        }
        self.held.get(id).map(|held| &*held.session)
    }

    /// Reads session `id` in full, on the write thread, after every write of it asked for
    /// before: one the list draws from the index and that was not read yet. What was read is
    /// taken in with [`Self::opened`].
    pub fn open(&self, id: &str) -> Landing<ReadOne> {
        if let Some(session) = self.get(id) {
            return Landing::Now(ReadOne::Session {
                session: Box::new(session.clone()),
                repaired: false,
            });
        }
        match &self.dir {
            Some(dir) if history::is_id(id) => self.writes.read(dir, id),
            _ => Landing::Now(ReadOne::Missing),
        }
    }

    /// Takes in session `id` as [`Self::open`] read it: held from now on, and written back if
    /// it was read differently from its files. A damaged one leaves the list, said.
    pub fn opened(&mut self, id: &str, read: ReadOne) -> Result<SavedSession, String> {
        if let Some(session) = self.get(id) {
            // Taken meanwhile (put again, or read by another view first): the store's wins.
            return Ok(session.clone());
        }
        match read {
            ReadOne::Session { session, repaired } => {
                if !self.has(id) {
                    return Err("This session was removed.".to_owned());
                }
                let shared = Arc::new(*session);
                self.put_held(Held {
                    session: shared.clone(),
                    revision: Revision::default(),
                });
                if repaired {
                    self.save(id);
                }
                Ok(Arc::unwrap_or_clone(shared))
            }
            ReadOne::Missing => {
                self.rows.retain(|row| row.id != id);
                Err("Studio could not find this session's file.".to_owned())
            }
            ReadOne::Damaged(problem) => {
                self.rows.retain(|row| row.id != id);
                self.problems.push(problem.clone());
                Err(problem)
            }
            ReadOne::Refused(problem) => {
                self.refused.insert(id.to_owned());
                self.problems.push(problem.clone());
                Err(problem)
            }
        }
    }

    /// Takes a change of session `session.id`, at once: it is the session's newest, and what
    /// [`Self::get`] gives, from now. It is kept when [`Self::apply`] is given it made ready
    /// ([`prepare`], off the main thread), unless a newer change was taken meanwhile. `None` for
    /// a session deleted, or one this Studio leaves as it is: nothing brings one back. The
    /// store shares the session it is handed, so taking a change copies nothing on the
    /// caller's thread.
    pub fn submit(&mut self, session: impl Into<Arc<SavedSession>>) -> Option<Revision> {
        let session = session.into();
        if self.deleted.contains(&session.id)
            || self.refused.contains(&session.id)
            || !history::is_id(&session.id)
        {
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
        let Prepared(session, bytes) = prepared;
        self.put_held(Held {
            session: Arc::new(session),
            revision,
        });
        if let Some(row) = self.rows.iter_mut().find(|row| row.id == id) {
            row.bytes = bytes;
        }
        self.order();
        self.save(id);
        true
    }

    /// Waits for session `id`'s save of change `revision`, or a later one, to land on disk: at
    /// once for a store that is never written. A session that cannot be saved says why.
    pub fn landing(&self, id: &str, revision: Revision) -> Landing<Result<(), String>> {
        if self.dir.is_none() {
            return Landing::Now(Ok(()));
        }
        if self.kept == Kept::Refused || self.refused.contains(id) {
            return Landing::Now(Err(self.problem().unwrap_or_else(|| {
                "Studio is not saving sessions while it cannot read them.".to_owned()
            })));
        }
        if self.deleted.contains(id) {
            return Landing::Now(Err("The session was removed.".to_owned()));
        }
        self.writes.wait(id, revision.0)
    }

    /// Appends `record` to session `id`'s journal, on the write thread. A store that is never
    /// written keeps it at once; one that does not write yet, or a step too large, asks for the
    /// session to be written whole instead.
    pub fn append(&self, id: &str, record: Record) -> Landing<Result<Appended, String>> {
        let Some(dir) = &self.dir else {
            return Landing::Now(Ok(Appended::Kept));
        };
        if self.deleted.contains(id) || self.refused.contains(id) || !history::is_id(id) {
            return Landing::Now(Ok(Appended::Kept));
        }
        if self.kept != Kept::Owned {
            return Landing::Now(Ok(Appended::Full));
        }
        self.writes.append(dir, id, record)
    }

    /// Session `id` holds nothing any more (its conversation is empty and its draft was
    /// cleared): it leaves the history, and no older change still being made ready brings it
    /// back. A later change of it is kept again.
    pub fn clear(&mut self, id: &str) {
        let revision = self.next_revision();
        self.newest
            .insert(id.to_owned(), (revision, Some(Change::Gone)));
        self.forget(id);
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

    /// Deletes session `id` from the history and its files from the disk; false, and nothing
    /// changes, for a session open in Studio or one the history does not hold.
    pub fn remove(&mut self, id: &str) -> bool {
        if self.pinned.contains(id) || !self.has(id) {
            return false;
        }
        // A deletion is a change like any other, and the last: no change of it still being
        // made ready (a view let go as the person deleted it) brings it back.
        let revision = self.next_revision();
        self.newest
            .insert(id.to_owned(), (revision, Some(Change::Gone)));
        self.deleted.insert(id.to_owned());
        self.forget(id);
        true
    }

    /// Session `id` leaves the list, the store and, once read, the disk.
    fn forget(&mut self, id: &str) {
        self.rows.retain(|row| row.id != id);
        self.held.remove(id);
        if self.kept == Kept::Owned
            && let Some(dir) = &self.dir
            && history::is_id(id)
            && !self.refused.contains(id)
        {
            self.writes.delete(dir, id);
        }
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
        let row = SessionRow {
            bytes: self
                .row(&held.session.id)
                .map_or_else(|| size(&held.session), |row| row.bytes),
            ..SessionRow {
                id: held.session.id.clone(),
                title: held.session.title.clone(),
                provider: held.session.provider.clone(),
                created_ms: held.session.created_ms,
                updated_ms: held.session.updated_ms,
                bytes: 0,
            }
        };
        match self.rows.iter_mut().find(|kept| kept.id == row.id) {
            Some(kept) => *kept = row,
            None => self.rows.push(row),
        }
        self.held.insert(held.session.id.clone(), held);
        self.order();
    }

    /// Writes session `id` as the store holds it, on the write thread; nothing while the
    /// history is unread or refused, or for a session this Studio leaves as it is.
    fn save(&self, id: &str) {
        if self.kept != Kept::Owned || self.refused.contains(id) {
            return;
        }
        let (Some(dir), Some(held)) = (&self.dir, self.held.get(id)) else {
            return;
        };
        self.writes.save(dir, held.session.clone(), held.revision.0);
    }

    /// Newest first, within [`KEEP`] sessions and [`HISTORY_BYTES`] of files: the least
    /// recently used go, their files removed, and are counted; a pinned session never goes.
    /// Every session is within the session's budget, so one session cannot push the others
    /// out. Nothing goes before the history is read.
    fn order(&mut self) {
        self.rows
            .sort_by(|a, b| b.updated_ms.cmp(&a.updated_ms).then(a.id.cmp(&b.id)));
        if self.kept != Kept::Owned {
            return;
        }
        let pinned = |row: &SessionRow| self.pinned.contains(&row.id);
        // What the pinned sessions take is set aside first.
        let mut bytes: usize = self
            .rows
            .iter()
            .filter(|row| pinned(row))
            .map(|row| row.bytes)
            .sum();
        let mut count = self.rows.iter().filter(|row| pinned(row)).count();
        let mut gone = Vec::new();
        for row in &self.rows {
            if pinned(row) {
                continue;
            }
            if count < KEEP && bytes + row.bytes <= HISTORY_BYTES {
                count += 1;
                bytes += row.bytes;
            } else {
                gone.push(row.id.clone());
            }
        }
        if gone.is_empty() {
            return;
        }
        self.dropped += gone.len() as u64;
        for id in &gone {
            self.forget(id);
        }
        if let Some(dir) = &self.dir {
            self.writes.set_dropped(dir, self.dropped);
        }
    }

    /// The sessions grouped by recency at `now`, newest first in each group.
    pub fn groups(&self, now: u64) -> Vec<(Recency, Vec<&SessionRow>)> {
        let mut groups: Vec<(Recency, Vec<&SessionRow>)> = Vec::new();
        for row in &self.rows {
            let recency = recency(row.updated_ms, now);
            match groups.last_mut() {
                Some((held, list)) if *held == recency => list.push(row),
                _ => groups.push((recency, vec![row])),
            }
        }
        groups
    }
}

/// A session made ready to keep: within its budget, and the bytes its file takes. Both
/// serialize the session, so a live session prepares it on the background executor and only
/// puts it on the main thread (second review of PR #232, finding 16).
pub struct Prepared(SavedSession, usize);

/// Bounds `session` and measures it, anywhere but the main thread.
pub fn prepare(session: impl Into<Arc<SavedSession>>) -> Prepared {
    // A session the store still shares as its newest change is copied here, where this runs:
    // off the main thread in Studio (third review of PR #232, finding 15). Its entries stay
    // shared; only those a bound changes are copied.
    let mut session = Arc::unwrap_or_clone(session.into());
    bound(&mut session);
    let bytes = size(&session);
    Prepared(session, bytes)
}

/// The bytes `session` takes in its file, as written.
fn size(session: &SavedSession) -> usize {
    #[cfg(test)]
    MEASURED.with(|measured| measured.set(measured.get() + 1));
    // One that cannot be written is never written, and counts for nothing (fourth review of
    // PR #232, finding 3).
    history::session_bytes(session).map_or(0, |bytes| bytes.len())
}

#[cfg(test)]
thread_local! {
    /// How many sessions this thread serialized to measure them.
    static MEASURED: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
    /// How many entries this thread made the kept form of.
    pub(crate) static SNAPSHOTTED: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

/// What `entry` weighs against [`agent_provider::Budget::live_session_bytes`]: the text it
/// keeps, and a little for each part of it. Read from what the session took anyway, so
/// weighing is no work beyond what changed.
pub(crate) fn weight(entry: &SavedEntry) -> usize {
    const PART: usize = 64;
    let text = |text: &str| text.len() + PART;
    match entry {
        SavedEntry::User { text: said, .. } | SavedEntry::Reply { text: said } => text(said),
        SavedEntry::Notice { text: said, .. } => text(said),
        SavedEntry::Trace { model, steps, .. } => {
            model.as_deref().map_or(PART, text)
                + steps
                    .iter()
                    .map(|step| match step {
                        SavedStep::Note { text: said } => text(said),
                        SavedStep::Phase { items, .. } => {
                            PART + items
                                .iter()
                                .map(|item| match item {
                                    SavedItem::Thought { text: said, .. } => text(said),
                                    SavedItem::Call(call) => {
                                        text(&call.tool)
                                            + text(&call.title)
                                            + call.detail.as_deref().map_or(0, text)
                                            + text(&call.output)
                                            + call.summary.as_deref().map_or(0, text)
                                    }
                                })
                                .sum::<usize>()
                        }
                    })
                    .sum::<usize>()
        }
    }
}

/// The notice that stands for a session's earliest entries, let go.
pub(crate) fn earlier_entries(n: u64) -> String {
    if n == 1 {
        "1 earlier entry of this session was not kept.".to_owned()
    } else {
        format!("{n} earlier entries of this session were not kept.")
    }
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

/// Keeps one entry within its bounds, whole lines at a time, and says what went: its texts to
/// `entry_bytes`, each call's output to its last [`CALL_LINES`] lines, names and labels to
/// `meta_bytes`. What a session keeps of an entry is always within these.
pub(crate) fn bound_entry(entry: &mut SavedEntry) {
    // Names and labels are bounded too, so no field is unbounded (third review, finding 8).
    let meta = BUDGET.meta_bytes;
    match entry {
        SavedEntry::User { text, .. }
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

/// Whether `entry` is already within its bounds ([`bound_entry`] would change nothing), looked
/// at without copying it.
fn within_bounds(entry: &SavedEntry) -> bool {
    let (meta, most) = (BUDGET.meta_bytes, BUDGET.entry_bytes);
    let short = |text: &str| text.len() <= meta;
    match entry {
        SavedEntry::User { text, .. }
        | SavedEntry::Reply { text }
        | SavedEntry::Notice { text, .. } => text.len() <= most,
        SavedEntry::Trace { steps, model, .. } => {
            model.as_deref().is_none_or(short)
                && steps.iter().all(|step| match step {
                    SavedStep::Note { text } => text.len() <= most,
                    SavedStep::Phase { items, .. } => items.iter().all(|item| match item {
                        SavedItem::Thought { text, .. } => text.len() <= most,
                        SavedItem::Call(call) => {
                            let said = call
                                .output
                                .lines()
                                .next()
                                .is_some_and(|line| earlier_lines_of(line).is_some());
                            call.output.len() <= most
                                && call.output.lines().count() - usize::from(said) <= CALL_LINES
                                && [&call.title, &call.tool, &call.status]
                                    .into_iter()
                                    .all(|text| short(text))
                                && [&call.detail, &call.summary, &call.icon]
                                    .into_iter()
                                    .flatten()
                                    .all(|text| short(text))
                                && call
                                    .label
                                    .as_ref()
                                    .is_none_or(|(pending, done)| short(pending) && short(done))
                        }
                    }),
                })
        }
    }
}

/// Keeps `session` within its bounds, whole entries and whole lines at a time, and counts what
/// went: each entry within its own ([`bound_entry`]), then the session to [`SESSION_BYTES`],
/// its earliest entries first, counted in [`SavedSession::earlier`]. The latest entry is always
/// kept.
pub(crate) fn bound(session: &mut SavedSession) {
    bound_start(&mut session.draft, BUDGET.draft_bytes);
    let meta = BUDGET.meta_bytes;
    bound_start(&mut session.title, meta);
    bound_start(&mut session.provider, meta);
    if let Some(text) = &mut session.model_name {
        bound_start(text, meta);
    }
    // An id is whole or useless: one past the bound is not kept, and the agent starts fresh.
    if session
        .provider_conversation
        .as_ref()
        .is_some_and(|kept| kept.id.len() > meta || kept.provider.len() > meta)
    {
        session.provider_conversation = None;
    }
    for entry in &mut session.entries {
        // Only an entry past its bounds is copied out of what it shares.
        if !within_bounds(entry) {
            bound_entry(Arc::make_mut(entry));
        }
    }
    let mut bytes = size(session);
    if bytes <= SESSION_BYTES {
        return;
    }
    let mut gone = 0;
    while bytes > SESSION_BYTES && session.entries.len() - gone > 1 {
        bytes = bytes.saturating_sub(
            serde_json::to_vec(&*session.entries[gone]).map_or(0, |entry| entry.len()) + 1,
        );
        gone += 1;
    }
    session.entries.drain(..gone);
    session.earlier += gone as u64;
    // One entry left, still past the budget: a trace of many steps, each within its own
    // bounds. It keeps its latest steps, and then its latest items, whole, and counts what
    // went (third review of PR #232, finding 8): a session always fits its budget.
    let mut bytes = size(session);
    while bytes > SESSION_BYTES
        && let Some(last) = session.entries.last_mut()
        && let SavedEntry::Trace { steps, earlier, .. } = Arc::make_mut(last)
    {
        if !shed_earliest(steps, earlier) {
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

/// Lets a trace's earliest step go (or, with one step left, its phase's earliest item), and
/// counts it; false when there is nothing more to let go.
fn shed_earliest(steps: &mut Vec<SavedStep>, earlier: &mut usize) -> bool {
    if steps.len() > 1 {
        steps.remove(0);
        *earlier += 1;
        return true;
    }
    match steps.first_mut() {
        Some(SavedStep::Phase { items, earlier, .. }) if items.len() > 1 => {
            items.remove(0);
            *earlier += 1;
            true
        }
        _ => false,
    }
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

/// The kept form of one entry: everything it shows, at rest, within its bounds. A tool still
/// running when the session is left is kept as stopped; a reply with no words yet is kept as
/// one, so a session's entries are its conversation's, one for one.
pub fn snapshot_entry(entry: &Entry, now: Instant) -> SavedEntry {
    #[cfg(test)]
    SNAPSHOTTED.with(|snapshotted| snapshotted.set(snapshotted.get() + 1));
    let mut saved = match &entry.kind {
        EntryKind::User { text, shared } => SavedEntry::User {
            text: text.clone(),
            shared: shared.clone(),
        },
        EntryKind::Reply(reply) => {
            let mut text = reply.shown.clone();
            text.push_str(reply.pacer.peek());
            SavedEntry::Reply { text }
        }
        EntryKind::Notice { text, error } => SavedEntry::Notice {
            text: text.clone(),
            error: *error,
        },
        EntryKind::Trace(trace) => SavedEntry::Trace {
            seconds: trace.seconds(now),
            model: trace.model.clone(),
            earlier: 0,
            steps: trace
                .steps
                .iter()
                .map(|step| match step {
                    Step::Note { text, .. } => SavedStep::Note { text: text.clone() },
                    Step::Phase(phase) => SavedStep::Phase {
                        hidden: phase.hidden,
                        earlier: 0,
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
                                    title: call.call.presentation.title.clone().unwrap_or_default(),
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
        },
    };
    bound_entry(&mut saved);
    saved
}

/// What of a conversation a session keeps: each entry's kept form ([`snapshot_entry`]).
pub fn snapshot(conversation: &Conversation, now: Instant) -> Vec<Arc<SavedEntry>> {
    conversation
        .entries
        .iter()
        .map(|entry| Arc::new(snapshot_entry(entry, now)))
        .collect()
}

/// A kept session's conversation, at rest: shown as it was, with nothing arriving, every trace
/// closed to its one line. What its bounds let go is said where it was: a notice before its
/// entries, a note at a trace's start.
pub fn restore(session: &SavedSession, now: Instant) -> Conversation {
    let long_ago = now.checked_sub(Duration::from_secs(3600)).unwrap_or(now);
    let mut conversation = Conversation::default();
    conversation.model = session.model_name.clone();
    conversation.usage = session
        .usage
        .map(|(used, window)| ContextUsage { used, window });
    conversation.turn = Some(Turn::Idle);
    if session.earlier > 0 {
        conversation.entries.push(Entry {
            kind: EntryKind::Notice {
                text: earlier_entries(session.earlier),
                error: false,
            },
            appeared: long_ago,
        });
    }
    for entry in &session.entries {
        let kind = match &**entry {
            SavedEntry::User { text, shared } => EntryKind::User {
                text: text.clone(),
                shared: shared.clone(),
            },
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
                earlier,
            } => {
                let started = long_ago
                    .checked_sub(Duration::from_secs(*seconds))
                    .unwrap_or(long_ago);
                let let_go = earlier
                    + steps
                        .iter()
                        .map(|step| match step {
                            SavedStep::Phase { earlier, .. } => *earlier,
                            SavedStep::Note { .. } => 0,
                        })
                        .sum::<usize>();
                let said = (let_go > 0).then(|| Step::Note {
                    text: earlier_work(let_go),
                    appeared: long_ago,
                    parts: Vec::new(),
                });
                EntryKind::Trace(Trace {
                    started,
                    ended: Some(long_ago),
                    model: model.clone(),
                    open: Folding::at(0., long_ago),
                    steps: said
                        .into_iter()
                        .chain(steps.iter().map(|step| {
                            match step {
                                SavedStep::Note { text } => Step::Note {
                                    text: text.clone(),
                                    appeared: long_ago,
                                    parts: Vec::new(),
                                },
                                SavedStep::Phase { items, hidden, .. } => Step::Phase(Phase {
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
                            }
                        }))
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

    /// The history of the part before live execution (`agent-sessions/`) names no agent, model
    /// or demo flag, in a session's file, its index row or its journal's records: its sessions
    /// read as Claude Code's demo, so continuing one never starts a program.
    #[test]
    fn a_session_written_before_live_execution_reads_as_the_demo() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(
            session_path(dir.path(), "s1"),
            format!(
                r#"{{"version":{},"id":"s1","title":"Fix the flicker","created_ms":1,"updated_ms":2,"entries":[{{"kind":"user","text":"Hi"}}],"working":true,"journal":1}}"#,
                history::VERSION
            ),
        )
        .unwrap();
        // A record of a turn it was in, as that part wrote it.
        std::fs::write(
            journal_path(dir.path(), "s1"),
            r#"{"seq":2,"after":1,"head":{"title":"Fix the flicker","created_ms":1,"updated_ms":3,"working":true},"ops":[]}"#.to_owned()
                + "\n",
        )
        .unwrap();
        let mut store = SessionStore::load(dir.path().to_owned());
        assert_eq!(
            store.row("s1").map(SessionRow::provider_id),
            Some(ProviderId::ClaudeCode)
        );
        let session = full(&mut store, "s1").expect("read");
        assert_eq!(session.journal, 2, "its record applied");
        assert_eq!(session.provider, "claude");
        assert_eq!(session.model(), None);
        assert!(session.demo);
        assert_eq!(session.provider_id(), ProviderId::ClaudeCode);
        let row: history::IndexRow = serde_json::from_str(
            r#"{"id":"s1","title":"Fix the flicker","created_ms":1,"updated_ms":2,"bytes":1,"modified":1}"#,
        )
        .unwrap();
        assert_eq!(row.row().provider_id(), ProviderId::ClaudeCode);
    }

    use crate::conversation::Feed;
    use crate::history::{INDEX, journal_path, session_path};
    use crate::journal::{CRASH_NOTICE, Op};

    const HOUR: u64 = 3_600_000;
    const DAY: u64 = 24 * HOUR;

    fn session(id: &str, updated_ms: u64) -> SavedSession {
        SavedSession {
            title: format!("Session {id}"),
            created_ms: updated_ms,
            updated_ms,
            ..SavedSession::empty(id)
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

    fn said(id: &str, updated_ms: u64) -> SavedSession {
        let mut kept = session(id, updated_ms);
        kept.entries.push(Arc::new(SavedEntry::User {
            text: format!("hello from {id}"),
            shared: None,
        }));
        kept
    }

    /// The history on disk, read back as a restarted Studio would, once every write landed.
    fn restart(dir: &Path) -> SessionStore {
        studio_settings::writes_done();
        SessionStore::load(dir.to_owned())
    }

    /// Session `id` in full, opened as a view opens it.
    fn full(store: &mut SessionStore, id: &str) -> Option<SavedSession> {
        let read = match store.open(id) {
            Landing::Now(read) => read,
            Landing::Later(landed) => landed.recv_blocking().unwrap(),
        };
        store.opened(id, read).ok()
    }

    /// Session `id` as a restarted Studio reads it.
    fn kept(dir: &Path, id: &str) -> Option<SavedSession> {
        full(&mut restart(dir), id)
    }

    fn files(dir: &Path) -> Vec<String> {
        let mut names: Vec<String> = std::fs::read_dir(dir)
            .unwrap()
            .filter_map(|entry| entry.ok()?.file_name().into_string().ok())
            .collect();
        names.sort();
        names
    }

    #[test]
    fn the_store_round_trips_through_its_files() {
        let dir = tempfile::tempdir().unwrap();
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
        let mut store = SessionStore::load(dir.path().to_owned());
        store.put(saved.clone());

        assert_eq!(kept(dir.path(), "a").unwrap(), saved);
        let restored = restore(&saved, now);
        assert_eq!(snapshot(&restored, now), saved.entries);
        assert!(!restored.is_running());
        // One file per session, its index beside them, each the person's alone.
        assert_eq!(files(dir.path()), ["a.json", INDEX]);
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt as _;
            let mode = |path: &Path| std::fs::metadata(path).unwrap().permissions().mode() & 0o777;
            assert_eq!(mode(&session_path(dir.path(), "a")), 0o600);
            assert_eq!(mode(&dir.path().join(INDEX)), 0o600);
        }
    }

    /// The list is drawn from the index: starting Studio reads no session in full, and a
    /// session is read when it is opened.
    #[test]
    fn the_list_is_drawn_from_the_index_and_a_session_read_when_opened() {
        let dir = tempfile::tempdir().unwrap();
        let mut store = SessionStore::load(dir.path().to_owned());
        for n in 0..20 {
            store.put(said(&format!("s{n}"), noon() + n));
        }
        let mut again = restart(dir.path());
        assert_eq!(again.sessions().len(), 20);
        assert_eq!(again.sessions()[0].title, "Session s19");
        assert!(again.held.is_empty(), "no session read in full");
        assert!(again.get("s3").is_none());
        let opened = full(&mut again, "s3").unwrap();
        assert_eq!(opened, said("s3", noon() + 3));
        assert!(again.get("s3").is_some(), "held once read");
    }

    /// The index is derived: missing, damaged, or behind a file changed since it was written,
    /// it is made again from the files, and a row whose file is gone goes.
    #[test]
    fn the_index_is_made_again_from_the_files() {
        let dir = tempfile::tempdir().unwrap();
        let mut store = SessionStore::load(dir.path().to_owned());
        store.put(said("a", noon()));
        store.put(said("b", noon() + 1));
        studio_settings::writes_done();
        let titles = |store: &SessionStore| -> Vec<String> {
            store
                .sessions()
                .iter()
                .map(|row| row.title.clone())
                .collect()
        };

        std::fs::remove_file(dir.path().join(INDEX)).unwrap();
        assert_eq!(titles(&restart(dir.path())), ["Session b", "Session a"]);
        studio_settings::writes_done();
        assert!(dir.path().join(INDEX).exists(), "written again");

        std::fs::write(dir.path().join(INDEX), b"{ not an index").unwrap();
        assert_eq!(restart(dir.path()).sessions().len(), 2);

        // A file changed behind the index: its row is read from the file.
        let mut renamed = said("a", noon() + 5);
        renamed.title = "Renamed elsewhere".to_owned();
        std::fs::write(
            session_path(dir.path(), "a"),
            history::session_bytes(&renamed).unwrap(),
        )
        .unwrap();
        std::fs::remove_file(session_path(dir.path(), "b")).unwrap();
        assert_eq!(titles(&restart(dir.path())), ["Renamed elsewhere"]);
        studio_settings::writes_done();
        let index = std::fs::read_to_string(dir.path().join(INDEX)).unwrap();
        assert!(index.contains("Renamed elsewhere") && !index.contains("Session b"));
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

    /// Finding 14 of PR #232's review, per session: a session that could not be read is set
    /// aside whole, its journal with it, and said; the others load, and a session kept later
    /// under its id does not touch what was set aside.
    #[test]
    fn a_damaged_session_is_set_aside_and_the_others_load() {
        let dir = tempfile::tempdir().unwrap();
        let mut store = SessionStore::load(dir.path().to_owned());
        store.put(said("a", noon()));
        store.put(said("b", noon() + 1));
        studio_settings::writes_done();
        std::fs::write(session_path(dir.path(), "a"), b"{ not json").unwrap();
        std::fs::write(journal_path(dir.path(), "a"), b"a journal").unwrap();

        let mut store = restart(dir.path());
        assert_eq!(store.sessions().len(), 1);
        assert!(store.row("b").is_some(), "the others load");
        assert!(store.problem().unwrap().contains("set its file aside"));
        let aside: Vec<String> = files(dir.path())
            .into_iter()
            .filter(|name| name.starts_with("a.damaged-"))
            .collect();
        assert_eq!(aside.len(), 2, "{aside:?}");
        assert_eq!(
            std::fs::read(dir.path().join(&aside[1])).unwrap(),
            b"{ not json"
        );
        store.put(said("a", noon() + 2));
        assert_eq!(kept(dir.path(), "a").unwrap().entries.len(), 1);
        assert_eq!(
            std::fs::read(dir.path().join(&aside[1])).unwrap(),
            b"{ not json"
        );
    }

    /// A session another release wrote is left as it is: the store neither reads it as its own
    /// nor writes over it, and the others are kept as before.
    #[test]
    fn a_session_of_another_version_is_left_as_it_is() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(dir.path()).unwrap();
        let later = br#"{"version": 2, "id": "a", "threads": ["kept"]}"#;
        std::fs::write(session_path(dir.path(), "a"), later).unwrap();
        let mut store = SessionStore::load(dir.path().to_owned());
        assert_eq!(store.kept(), &Kept::Owned);
        assert!(store.problem().unwrap().contains("format 2"));
        assert!(store.row("a").is_none());
        store.put(said("a", noon()));
        store.put(said("b", noon()));
        studio_settings::writes_done();
        assert_eq!(std::fs::read(session_path(dir.path(), "a")).unwrap(), later);
        assert!(kept(dir.path(), "b").is_some());
    }

    /// Until the history is read, nothing is written; a session put meanwhile joins what it held.
    #[test]
    fn nothing_is_written_before_the_history_is_read() {
        let dir = tempfile::tempdir().unwrap();
        let mut first = SessionStore::load(dir.path().to_owned());
        first.put(session("old", noon() - DAY));
        studio_settings::writes_done();

        let mut store = SessionStore::unread(dir.path().to_owned());
        store.put(session("new", noon()));
        studio_settings::writes_done();
        assert_eq!(restart(dir.path()).sessions().len(), 1, "not yet written");
        store.loaded(read(dir.path()));
        let ids: Vec<&str> = store.sessions().iter().map(|s| s.id.as_str()).collect();
        assert_eq!(ids, ["new", "old"]);
        assert_eq!(restart(dir.path()).sessions().len(), 2, "saved once read");
    }

    /// A session keeps its composer's unsent text.
    #[test]
    fn a_draft_is_kept_with_its_session() {
        let dir = tempfile::tempdir().unwrap();
        let mut store = SessionStore::load(dir.path().to_owned());
        let mut drafted = session("a", noon());
        drafted.draft = "Half a thought".to_owned();
        store.put(drafted);
        assert_eq!(kept(dir.path(), "a").unwrap().draft, "Half a thought");
    }

    /// Round 2 of PR #232's review, finding 9: one 20 MiB message made the newest session larger
    /// than the file, and the store kept it alone, letting every other session go. Now an entry
    /// keeps its start within the budget, said, so a session fits and the others stay.
    #[test]
    fn one_oversized_session_cannot_replace_the_history() {
        let mut store = SessionStore::in_memory();
        store.put(session("a", noon()));
        store.put(session("b", noon() + 1));
        let mut big = session("big", noon() + 2);
        big.entries = vec![Arc::new(SavedEntry::User {
            text: "x".repeat(20 << 20),
            shared: None,
        })];
        big.draft = "y".repeat(20 << 20);
        store.put(big);
        assert!(store.get("a").is_some() && store.get("b").is_some());
        let big = store.get("big").unwrap();
        let SavedEntry::User { text, .. } = &*big.entries[0] else {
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

    /// The history's bounds count the bytes of the files as written; the least recently used
    /// go, their files removed, counted; an open session is never let go, and every file stays
    /// within the session's budget, so Studio reads every one it writes.
    #[test]
    fn the_bounds_count_the_files_and_keep_open_sessions() {
        let dir = tempfile::tempdir().unwrap();
        let mut store = SessionStore::load(dir.path().to_owned());
        store.pin("s0");
        let reply = "word ".repeat(40_000);
        for n in 0..KEEP + 20 {
            let mut held = session(&format!("s{n}"), noon() + n as u64);
            held.entries.push(Arc::new(SavedEntry::Reply {
                text: reply.clone(),
            }));
            store.put(held);
        }
        studio_settings::writes_done();
        let written: Vec<u64> = files(dir.path())
            .iter()
            .filter(|name| name.ends_with(".json") && *name != INDEX)
            .map(|name| std::fs::metadata(dir.path().join(name)).unwrap().len())
            .collect();
        assert_eq!(
            written.len(),
            store.sessions().len(),
            "a file per session kept"
        );
        assert!(written.iter().sum::<u64>() as usize <= HISTORY_BYTES);
        assert!(
            written
                .iter()
                .all(|bytes| *bytes as usize <= BUDGET.file_read_bytes)
        );
        assert!(store.get("s0").is_some(), "the oldest, open, is kept");
        assert!(store.dropped() > 0, "others went, counted");
        assert_eq!(
            restart(dir.path()).dropped(),
            store.dropped(),
            "the count is kept"
        );
        store.unpin("s0");
        store.put(session("newest", noon() + 10_000));
        assert!(store.get("s0").is_none(), "closed, it goes as the oldest");
        studio_settings::writes_done();
        assert!(!session_path(dir.path(), "s0").exists(), "and its file");
    }

    /// A session's file larger than Studio reads is not read into memory, and is left as it is.
    #[test]
    fn a_session_too_large_to_read_is_left_unread() {
        let dir = tempfile::tempdir().unwrap();
        let path = session_path(dir.path(), "big");
        let file = std::fs::File::create(&path).unwrap();
        file.set_len(BUDGET.file_read_bytes as u64 + 1).unwrap();
        let mut store = SessionStore::load(dir.path().to_owned());
        assert!(store.problem().unwrap().contains("larger than"));
        store.put(said("big", noon()));
        studio_settings::writes_done();
        assert_eq!(
            std::fs::metadata(&path).unwrap().len(),
            BUDGET.file_read_bytes as u64 + 1
        );
    }

    /// A kept session is deleted, its file with it; one open in Studio is not.
    #[test]
    fn a_kept_session_is_deleted_and_an_open_one_is_not() {
        let dir = tempfile::tempdir().unwrap();
        let mut store = SessionStore::load(dir.path().to_owned());
        store.put(said("a", noon()));
        store.put(said("b", noon() + 1));
        store.pin("b");
        assert!(store.remove("a"));
        assert!(!store.remove("b"), "open");
        assert!(!store.remove("nobody"));
        let again = restart(dir.path());
        assert!(again.row("a").is_none() && again.row("b").is_some());
        assert_eq!(files(dir.path()), ["b.json", INDEX]);
    }

    /// Third review of PR #232, finding 15: a history read is bounded and measured where it is
    /// read (off the main thread in Studio); taking it in serializes nothing.
    #[test]
    fn taking_a_read_history_in_measures_nothing() {
        let dir = tempfile::tempdir().unwrap();
        let mut store = SessionStore::load(dir.path().to_owned());
        for n in 0..50 {
            store.put(said(&format!("s{n}"), noon() + n));
        }
        studio_settings::writes_done();
        std::fs::remove_file(dir.path().join(INDEX)).unwrap();
        let loaded = read(dir.path());
        MEASURED.with(|measured| measured.set(0));
        let mut again = SessionStore::unread(dir.path().to_owned());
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
        assert!(store.apply("a", revision, prepare(session.clone())));
        assert!(
            Arc::ptr_eq(&store.get("a").unwrap().entries[0], &session.entries[0]),
            "its entries still shared"
        );
    }

    /// Third review of PR #232, finding 9: the store orders every change of a session, from
    /// any view or entity, by its own count. A change taken later wins over an older one still
    /// being made ready; reopening sees the newest taken; quitting writes it even if it was
    /// never made ready; and all of it is read back from the disk.
    #[test]
    fn the_newest_change_taken_is_the_one_kept() {
        let dir = tempfile::tempdir().unwrap();
        let mut store = SessionStore::load(dir.path().to_owned());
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
        assert_eq!(kept(dir.path(), "a").unwrap().draft, "newer");

        // Quit with a change taken and not made ready yet: it is written all the same.
        let mut latest = said("a", noon() + 2);
        latest.draft = "at quit".into();
        store.submit(latest).unwrap();
        store.finish();
        assert_eq!(kept(dir.path(), "a").unwrap().draft, "at quit");
    }

    /// Finding 9: a session deleted while a change of it was being made ready never comes back,
    /// in the store or on the disk, nor does a late journal record bring its file back.
    #[test]
    fn a_deleted_session_never_comes_back() {
        let dir = tempfile::tempdir().unwrap();
        let mut store = SessionStore::load(dir.path().to_owned());
        store.put(said("a", noon()));
        let pending = store.submit(said("a", noon() + 1)).unwrap();
        assert!(store.remove("a"));
        assert!(!store.apply("a", pending, prepare(said("a", noon() + 1))));
        assert!(
            store.submit(said("a", noon() + 2)).is_none(),
            "nothing brings it back"
        );
        store.put(said("a", noon() + 3));
        let late = Record {
            seq: 9,
            after: 8,
            head: said("a", noon()).head(),
            ops: Vec::new(),
        };
        assert!(matches!(store.append("a", late), Landing::Now(Ok(_))));
        store.finish();
        assert!(store.get("a").is_none());
        assert!(restart(dir.path()).row("a").is_none());
        assert_eq!(files(dir.path()), [INDEX]);
    }

    /// Finding 9: a session that held only a draft, whose draft was cleared, leaves the history;
    /// before, the last draft that had something in it stayed in the file.
    #[test]
    fn a_cleared_draft_leaves_the_history() {
        let dir = tempfile::tempdir().unwrap();
        let mut store = SessionStore::load(dir.path().to_owned());
        let mut draft_only = session("a", noon());
        draft_only.draft = "half a thought".into();
        store.put(draft_only.clone());
        let pending = store.submit(draft_only.clone()).unwrap();
        store.clear("a");
        assert!(store.get("a").is_none());
        assert!(!store.apply("a", pending, prepare(draft_only)));
        assert!(restart(dir.path()).row("a").is_none());
        // Written in again, it is kept again.
        let mut again = session("a", noon() + 1);
        again.draft = "a new thought".into();
        store.put(again);
        assert_eq!(kept(dir.path(), "a").unwrap().draft, "a new thought");
    }

    /// Round 2 of PR #232's review, finding 10: a message sent while the history was still
    /// being read, and Studio quit before the read was done, was lost: the store wrote nothing
    /// until it had read the history. At quit it now reads it, merges, and saves.
    #[test]
    fn quitting_before_the_history_is_read_loses_nothing() {
        let dir = tempfile::tempdir().unwrap();
        let mut first = SessionStore::load(dir.path().to_owned());
        first.put(said("x", noon()));
        assert!(kept(dir.path(), "x").is_some());

        let mut store = SessionStore::unread(dir.path().to_owned());
        store.put(said("y", noon() + 1));
        store.finish();
        let again = restart(dir.path());
        assert!(again.row("x").is_some(), "the history's session is kept");
        assert!(again.row("y").is_some(), "the one sent meanwhile is kept");
    }

    /// Finding 10: the demo's seeds, put while the history was read, replaced a session of the
    /// same id the person had kept. Seeds now only fill gaps, after the read.
    #[test]
    fn seeds_never_replace_a_kept_session() {
        let dir = tempfile::tempdir().unwrap();
        let mut mine = said("demo-coding", noon() + 5);
        mine.title = "mine".to_owned();
        mine.draft = "my unsent words".to_owned();
        let mut first = SessionStore::load(dir.path().to_owned());
        first.put(mine);
        studio_settings::writes_done();

        let mut store = SessionStore::unread(dir.path().to_owned());
        let mut seed = said("demo-coding", noon());
        seed.title = "seed".to_owned();
        store.seed(vec![seed.clone(), said("demo-other", noon())]);
        assert!(store.get("demo-coding").is_none(), "waits for the read");
        store.loaded(read(dir.path()));
        assert_eq!(store.row("demo-coding").unwrap().title, "mine");
        assert!(store.get("demo-other").is_some(), "a missing one is added");
        store.seed(vec![seed]);
        assert_eq!(store.row("demo-coding").unwrap().title, "mine", "nor after");
        let kept = kept(dir.path(), "demo-coding").unwrap();
        assert_eq!(
            (kept.title.as_str(), kept.draft.as_str()),
            ("mine", "my unsent words")
        );
    }

    /// A save that cannot be written is said in the Sessions list, and tells whoever waits for
    /// it; the next that can be written clears it.
    #[test]
    fn a_failed_save_is_said() {
        let root = tempfile::tempdir().unwrap();
        let dir = root.path().join("sessions");
        let mut store = SessionStore::load(dir.clone());
        std::fs::write(&dir, b"not a folder").unwrap();
        let revision = store.submit(said("a", noon())).unwrap();
        let landing = store.landing("a", revision);
        store.apply("a", revision, prepare(said("a", noon())));
        studio_settings::writes_done();
        let problem = store.problem().expect("said");
        assert!(problem.contains("could not save"), "{problem}");
        let Landing::Later(landed) = landing else {
            panic!("a disk-backed save lands later")
        };
        assert!(
            landed.recv_blocking().unwrap().is_err(),
            "the waiter is told"
        );
        std::fs::remove_file(&dir).unwrap();
        store.put(said("a", noon() + 1));
        studio_settings::writes_done();
        assert_eq!(store.problem(), None);
        assert!(kept(&dir, "a").is_some());
    }

    /// Fourth review of PR #232, finding 3: a folder whose path is not text (a Unix path of
    /// bytes that are not UTF-8) could not be written as JSON, and the session's file was
    /// written as nothing over its history. A session that cannot be written as it is leaves
    /// its file as it was, and the failure is said.
    #[cfg(unix)]
    #[test]
    fn a_session_that_cannot_be_written_leaves_its_file_whole() {
        use std::os::unix::ffi::OsStrExt as _;
        let dir = tempfile::tempdir().unwrap();
        let mut store = SessionStore::load(dir.path().to_owned());
        store.put(said("a", noon()));
        studio_settings::writes_done();
        let before = std::fs::read(history::session_path(dir.path(), "a")).unwrap();
        assert!(!before.is_empty());

        let mut unwritable = said("a", noon() + 1);
        unwritable.folder = Some(PathBuf::from(std::ffi::OsStr::from_bytes(b"/work/\xff")));
        unwritable.provider_conversation = Some(KeptConversation {
            provider: "claude".to_owned(),
            id: "s1".to_owned(),
            folder: unwritable.folder.clone().unwrap(),
        });
        store.put(unwritable);
        studio_settings::writes_done();
        assert_eq!(
            std::fs::read(history::session_path(dir.path(), "a")).unwrap(),
            before,
            "the file holds the session as it was last written"
        );
        let problem = store.problem().expect("said");
        assert!(problem.contains("could not save"), "{problem}");
        assert_eq!(kept(dir.path(), "a").unwrap().updated_ms, noon());
    }

    /// Third review of PR #232, finding 8: a trace of many calls, each within its own bounds,
    /// is still one session within the session's budget; its earliest work goes, counted and
    /// said where it was when the session is shown.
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
        long.entries = vec![Arc::new(SavedEntry::Trace {
            seconds: 1,
            model: Some("m".repeat(64 << 10)),
            earlier: 0,
            steps: vec![
                SavedStep::Phase {
                    items: (0..17).map(call).collect(),
                    hidden: false,
                    earlier: 0,
                },
                SavedStep::Note {
                    text: "between".to_owned(),
                },
                SavedStep::Phase {
                    items: (17..34).map(call).collect(),
                    hidden: false,
                    earlier: 0,
                },
            ],
        })];
        long.title = "x".repeat(1 << 20);
        store.put(long);
        let kept = store.get("long").unwrap();
        assert!(size(kept) <= SESSION_BYTES, "{} bytes", size(kept));
        assert!(kept.title.len() <= BUDGET.meta_bytes);
        let SavedEntry::Trace {
            steps,
            model,
            earlier,
            ..
        } = &*kept.entries[0]
        else {
            panic!("the trace is kept")
        };
        assert!(model.as_ref().unwrap().len() <= BUDGET.meta_bytes);
        let SavedStep::Phase {
            items,
            earlier: items_gone,
            ..
        } = steps.last().unwrap()
        else {
            panic!("the latest phase is kept")
        };
        let SavedItem::Call(last) = items.last().unwrap() else {
            panic!()
        };
        assert!(
            last.title.starts_with("call 33 "),
            "the latest call is kept"
        );
        let gone = earlier + items_gone;
        assert!(gone >= 3, "the earliest steps and calls went: {gone}");
        let restored = restore(kept, Instant::now());
        let EntryKind::Trace(trace) = &restored.entries[0].kind else {
            panic!()
        };
        assert!(
            matches!(&trace.steps[0], Step::Note { text, .. } if *text == earlier_work(gone)),
            "what went is said first"
        );
    }

    /// Saves made one after another are written as one, the newest: the files end as the store
    /// stands.
    #[test]
    fn saves_in_a_row_land_as_the_newest() {
        let dir = tempfile::tempdir().unwrap();
        let mut store = SessionStore::load(dir.path().to_owned());
        for n in 0..50 {
            let mut changed = said("a", noon() + n);
            changed.draft = format!("draft {n}");
            store.put(changed);
            store.put(said(&format!("s{n}"), noon() + n));
        }
        let again = restart(dir.path());
        assert_eq!(again.sessions(), store.sessions());
        assert_eq!(kept(dir.path(), "a").unwrap().draft, "draft 49");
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

        // A session: its earliest entries go whole, counted, and said when it is shown.
        let mut long = session("long", noon());
        let reply = "word ".repeat(20_000);
        for n in 0..12 {
            long.entries.push(Arc::new(SavedEntry::User {
                text: format!("message {n}"),
                shared: None,
            }));
            long.entries.push(Arc::new(SavedEntry::Reply {
                text: reply.clone(),
            }));
        }
        let mut store = SessionStore::in_memory();
        store.put(long.clone());
        let kept = store.get("long").unwrap();
        assert!(size(kept) <= SESSION_BYTES);
        assert_eq!(
            kept.earlier as usize + kept.entries.len(),
            24,
            "kept or counted"
        );
        assert!(
            matches!(&*kept.entries[kept.entries.len() - 1], SavedEntry::Reply { text } if *text == reply)
        );
        let restored = restore(kept, Instant::now());
        assert!(matches!(
            &restored.entries[0].kind,
            EntryKind::Notice { text, .. } if *text == earlier_entries(kept.earlier)
        ));
        // Kept again with more, from where it began, the count is of all that went.
        long.entries.push(Arc::new(SavedEntry::Reply {
            text: reply.clone(),
        }));
        store.put(long);
        let kept = store.get("long").unwrap();
        assert_eq!(kept.earlier as usize + kept.entries.len(), 25);
    }

    /// A turn's progress is kept in its journal, beside its file, and a session read after
    /// Studio stopped without quitting (no quit path, only the records on disk) holds the
    /// message it sent and what the agent did after, says the turn was cut off, and is written
    /// back with its journal folded in.
    #[test]
    fn a_crash_mid_turn_loses_nothing_kept_and_says_so() {
        let dir = tempfile::tempdir().unwrap();
        let mut store = SessionStore::load(dir.path().to_owned());
        let mut running = said("a", noon());
        running.working = true;
        running.journal = 1;
        let revision = store.submit(running.clone()).unwrap();
        let Landing::Later(landed) = store.landing("a", revision) else {
            panic!()
        };
        store.apply("a", revision, prepare(running.clone()));
        assert_eq!(
            landed.recv_blocking().unwrap(),
            Ok(()),
            "the message is on disk"
        );
        let reply = |text: &str| SavedEntry::Reply {
            text: text.to_owned(),
        };
        let mut head = running.head();
        let step = |seq: u64, ops: Vec<Op>, head: &Head| Record {
            seq,
            after: seq - 1,
            head: head.clone(),
            ops,
        };
        let mut ops = Vec::new();
        crate::journal::diff(1, None, &reply("Looking"), &mut ops);
        head.model_name = Some("claude".to_owned());
        let landed = [
            store.append("a", step(2, ops, &head)),
            store.append(
                "a",
                step(
                    3,
                    vec![Op::Text {
                        at: 1,
                        from: 7,
                        text: " at it now.".to_owned(),
                    }],
                    &head,
                ),
            ),
        ];
        for landing in landed {
            let Landing::Later(landed) = landing else {
                panic!()
            };
            assert_eq!(landed.recv_blocking().unwrap(), Ok(Appended::Kept));
        }
        assert!(journal_path(dir.path(), "a").exists());
        // Studio is killed here: no quit, nothing more written.
        drop(store);

        let mut again = restart(dir.path());
        let restored = full(&mut again, "a").unwrap();
        let texts: Vec<&SavedEntry> = restored.entries.iter().map(|entry| &**entry).collect();
        assert_eq!(
            texts,
            [
                &SavedEntry::User {
                    text: "hello from a".to_owned(),
                    shared: None,
                },
                &reply("Looking at it now."),
                &SavedEntry::Notice {
                    text: CRASH_NOTICE.to_owned(),
                    error: false
                },
            ]
        );
        assert_eq!(restored.model_name.as_deref(), Some("claude"));
        assert!(!restored.working);
        // Written back, folded: read again, it says so once, and the journal is gone.
        studio_settings::writes_done();
        assert!(!journal_path(dir.path(), "a").exists());
        let again = kept(dir.path(), "a").unwrap();
        assert_eq!(again.entries.len(), 3);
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
