//! The sessions on disk: one folder in Studio's data directory ([`DIR`]) holding a file per
//! session (`<id>.json`), its journal while a turn runs (`<id>.journal`, [`crate::journal`]),
//! and an index ([`INDEX`]) of what the Sessions list draws, so Studio starts without reading
//! every session in full.
//!
//! The index is derived: each row is a session file's title and times, with the file's length
//! and modification time as it was written. A row is used only while its file still has that
//! length and time; a file the index has no row for, or a different one, is read and its row
//! made again, and a missing or damaged index is made again from every file. Nothing is only in
//! the index but the count of sessions let go to keep the history within its bounds, which a
//! rebuilt index starts again from nothing.
//!
//! Every write is made on Studio's write thread, one at a time in the order asked, so a
//! session's file, its journal and the index never interleave: a session's file whole and in
//! one step (`studio_settings::write_atomic`), a journal's record appended and synced, and the
//! index after the files it describes. All of them owner-only (`Access::Private`), in a folder
//! only the person may open.
//!
//! No `gpui`.

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::io::Read as _;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::UNIX_EPOCH;

use agent_provider::BUDGET;
use serde::{Deserialize, Serialize};
use studio_settings::Access;

use crate::journal::{self, CRASH_NOTICE, Record};
use crate::sessions::{self, Kept, SavedEntry, SavedSession, SessionRow};

/// The sessions' folder in Studio's data directory.
pub const DIR: &str = "agent-sessions";
/// The index's name in it.
pub const INDEX: &str = "index.json";
/// The version of a session's file and of the index. A session's file of another version is
/// left as it is and never written over; an index of another is made again.
pub const VERSION: u32 = 1;

/// Whether `id` names a session's files: letters, digits, `-` and `_`, as Studio makes them,
/// and never the index's name.
pub fn is_id(id: &str) -> bool {
    !id.is_empty()
        && id.len() <= 128
        && id != "index"
        && id
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || byte == b'-' || byte == b'_')
}

pub fn session_path(dir: &Path, id: &str) -> PathBuf {
    dir.join(format!("{id}.json"))
}

pub fn journal_path(dir: &Path, id: &str) -> PathBuf {
    dir.join(format!("{id}.journal"))
}

/// A session's file: its version, then the session.
#[derive(Serialize)]
struct SessionFile<'a> {
    version: u32,
    #[serde(flatten)]
    session: &'a SavedSession,
}

#[derive(Deserialize)]
struct SessionFileOwned {
    #[serde(flatten)]
    session: SavedSession,
}

/// A session file's bytes as written, or why it cannot be written: never an empty or partial
/// file in its place, which would be written over the session's history (fourth review of
/// PR #232, finding 3).
pub fn session_bytes(session: &SavedSession) -> Result<Vec<u8>, String> {
    serde_json::to_vec(&SessionFile {
        version: VERSION,
        session,
    })
    .map_err(|error| format!("it could not be written as JSON: {error}"))
}

/// The index as written.
#[derive(Debug, Default, Serialize, Deserialize)]
struct IndexFile {
    version: u32,
    /// How many sessions were let go to keep the history within its bounds.
    #[serde(default)]
    dropped: u64,
    sessions: Vec<IndexRow>,
}

/// A session's row in the index: what the list draws, and the file it was read from.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct IndexRow {
    pub id: String,
    pub title: String,
    /// Its agent's program, whose mark the list draws. A row written before live execution
    /// names none: the demo's.
    #[serde(default = "crate::sessions::demo_provider")]
    pub provider: String,
    pub created_ms: u64,
    pub updated_ms: u64,
    /// The file's length and modification time (nanoseconds since 1970) as written.
    pub bytes: u64,
    pub modified: u64,
}

impl IndexRow {
    fn of(session: &SavedSession, stamp: Stamp) -> Self {
        Self {
            id: session.id.clone(),
            title: session.title.clone(),
            provider: session.provider.clone(),
            created_ms: session.created_ms,
            updated_ms: session.updated_ms,
            bytes: stamp.bytes,
            modified: stamp.modified,
        }
    }

    pub fn row(&self) -> SessionRow {
        SessionRow {
            id: self.id.clone(),
            title: self.title.clone(),
            provider: self.provider.clone(),
            created_ms: self.created_ms,
            updated_ms: self.updated_ms,
            bytes: self.bytes as usize,
        }
    }
}

/// A file's length and modification time: what says it is the file a row was made from.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Stamp {
    bytes: u64,
    modified: u64,
}

fn stamp(path: &Path) -> std::io::Result<Stamp> {
    let meta = std::fs::metadata(path)?;
    let modified = meta
        .modified()
        .ok()
        .and_then(|time| time.duration_since(UNIX_EPOCH).ok())
        .map_or(0, |since| since.as_nanos() as u64);
    Ok(Stamp {
        bytes: meta.len(),
        modified,
    })
}

/// The file at `path` read whole, or `None` when it holds more than `most` bytes: its size is
/// looked at before anything is read, and the read stops past `most` all the same.
pub fn read_within(path: &Path, most: usize) -> std::io::Result<Option<Vec<u8>>> {
    let file = std::fs::File::open(path)?;
    if file.metadata()?.len() > most as u64 {
        return Ok(None);
    }
    let mut bytes = Vec::new();
    file.take(most as u64 + 1).read_to_end(&mut bytes)?;
    Ok((bytes.len() <= most).then_some(bytes))
}

/// The folder, made where it is missing; on Unix only the person may open it.
fn ensure_dir(dir: &Path) -> std::io::Result<()> {
    let mut builder = std::fs::DirBuilder::new();
    builder.recursive(true);
    #[cfg(unix)]
    std::os::unix::fs::DirBuilderExt::mode(&mut builder, 0o700);
    builder.create(dir)
}

/// One session as read from its files.
#[derive(Debug)]
pub enum ReadOne {
    /// Read, its journal replayed over it and bounded. `repaired` when what was read is not
    /// what its file holds (a journal was folded in, or a turn cut off by a crash was said),
    /// so it is to be written back.
    Session {
        session: Box<SavedSession>,
        repaired: bool,
    },
    /// Neither a file nor a journal with anything to apply.
    Missing,
    /// It could not be read as a session: its files were set aside, and this says where.
    Damaged(String),
    /// Left as it is and never written over: another release wrote it, or it could not be
    /// read at all.
    Refused(String),
}

/// Reads session `id` from `dir`: its file, then its journal replayed over it ([`journal`]). A
/// turn Studio stopped in without quitting (the session's agent was working in the last state
/// read) is said with [`CRASH_NOTICE`]. One damaged session fails alone: its file and journal
/// are set aside beside it (`<id>.damaged-<ms>.json`, `.journal`) and the others load.
pub fn read_session(dir: &Path, id: &str) -> ReadOne {
    let path = session_path(dir, id);
    let journal_file = journal_path(dir, id);
    let base = match read_within(&path, BUDGET.file_read_bytes) {
        Ok(Some(bytes)) => {
            #[derive(Deserialize)]
            struct Version {
                version: Option<u64>,
            }
            match serde_json::from_slice::<Version>(&bytes)
                .ok()
                .and_then(|probe| probe.version)
            {
                Some(version) if version != u64::from(VERSION) => {
                    return ReadOne::Refused(format!(
                        "A session from another release of Studio (format {version}) is left \
                         as it is."
                    ));
                }
                _ => {}
            }
            match serde_json::from_slice::<SessionFileOwned>(&bytes) {
                Ok(file) => Some(file.session),
                Err(_) => return set_aside(dir, id),
            }
        }
        Ok(None) => {
            return ReadOne::Refused(format!(
                "A session's file is larger than the {} MB Studio reads. It is left as it is.",
                BUDGET.file_read_bytes >> 20
            ));
        }
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => None,
        Err(error) => {
            return ReadOne::Refused(format!(
                "Studio could not read a session ({error}). It is left as it is."
            ));
        }
    };
    let (records, journaled) = match read_within(&journal_file, BUDGET.file_read_bytes) {
        Ok(Some(bytes)) => (journal::records(&bytes), true),
        // Larger than any journal Studio writes: not one of its own. Set aside, and the
        // session read from its file.
        Ok(None) => {
            let aside = journal_file.with_extension(format!("damaged-{}.journal", now_ms()));
            std::fs::rename(&journal_file, aside).ok();
            (Vec::new(), false)
        }
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => (Vec::new(), false),
        Err(error) => {
            return ReadOne::Refused(format!(
                "Studio could not read a session's record of its last turn ({error}). It is \
                 left as it is."
            ));
        }
    };
    let had_file = base.is_some();
    let mut session = base.unwrap_or_else(|| SavedSession::empty(id));
    // The file's name is the session's id.
    session.id = id.to_owned();
    let replayed = journal::replay(&mut session, records);
    if !had_file && replayed.applied == 0 {
        return ReadOne::Missing;
    }
    let crashed = session.working;
    if crashed {
        session.entries.push(Arc::new(SavedEntry::Notice {
            text: CRASH_NOTICE.to_owned(),
            error: false,
        }));
        session.working = false;
    }
    sessions::bound(&mut session);
    ReadOne::Session {
        session: Box::new(session),
        repaired: journaled || crashed,
    }
}

/// Moves a session's damaged file and its journal aside, and says where.
fn set_aside(dir: &Path, id: &str) -> ReadOne {
    let stamp = now_ms();
    let aside = dir.join(format!("{id}.damaged-{stamp}.json"));
    match std::fs::rename(session_path(dir, id), &aside) {
        Ok(()) => {
            std::fs::rename(
                journal_path(dir, id),
                dir.join(format!("{id}.damaged-{stamp}.journal")),
            )
            .ok();
            ReadOne::Damaged(format!(
                "Studio could not read a session, so it set its file aside as {}.",
                aside.display()
            ))
        }
        Err(error) => ReadOne::Refused(format!(
            "Studio could not read a session, nor set its file aside ({error}). It is left as \
             it is."
        )),
    }
}

fn now_ms() -> u64 {
    sessions::now_ms()
}

/// The history as read, off the main thread: the rows of every session, and in full only the
/// sessions that had to be read (the index had no current row for them, or they had a journal).
#[derive(Debug)]
pub struct Loaded {
    pub rows: Vec<SessionRow>,
    /// Sessions read in full, bounded and measured.
    pub sessions: Vec<SavedSession>,
    /// Sessions read differently from their files, to be written back.
    pub repaired: Vec<String>,
    /// Sessions left as they are and never written.
    pub refused: BTreeSet<String>,
    /// The index's rows as on disk, and whether the index is to be written again.
    pub index: BTreeMap<String, IndexRow>,
    pub index_stale: bool,
    pub dropped: u64,
    pub kept: Kept,
    pub problems: Vec<String>,
}

impl Loaded {
    fn empty(kept: Kept, problem: Option<String>) -> Self {
        Self {
            rows: Vec::new(),
            sessions: Vec::new(),
            repaired: Vec::new(),
            refused: BTreeSet::new(),
            index: BTreeMap::new(),
            index_stale: false,
            dropped: 0,
            kept,
            problems: problem.into_iter().collect(),
        }
    }
}

/// Reads the history in `dir`: the index, checked against the folder's files, and in full only
/// the sessions the index cannot stand for.
pub fn read(dir: &Path) -> Loaded {
    let listing = match std::fs::read_dir(dir) {
        Ok(listing) => listing,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            return Loaded::empty(Kept::Owned, None);
        }
        Err(error) => {
            return Loaded::empty(
                Kept::Refused,
                Some(format!(
                    "Studio could not read your sessions ({error}). Nothing is saved until \
                     Studio restarts and can read them."
                )),
            );
        }
    };
    let mut files = BTreeSet::new();
    let mut journals = BTreeSet::new();
    for entry in listing.flatten() {
        let name = entry.file_name();
        let Some(name) = name.to_str() else {
            continue;
        };
        if let Some(id) = name.strip_suffix(".json").filter(|id| is_id(id)) {
            files.insert(id.to_owned());
        } else if let Some(id) = name.strip_suffix(".journal").filter(|id| is_id(id)) {
            journals.insert(id.to_owned());
        }
    }
    let index = read_within(&dir.join(INDEX), BUDGET.file_read_bytes)
        .ok()
        .flatten()
        .and_then(|bytes| serde_json::from_slice::<IndexFile>(&bytes).ok())
        .filter(|index| index.version == VERSION);
    let mut index_stale = index.is_none();
    let (indexed, dropped) = match index {
        Some(index) => (
            index
                .sessions
                .into_iter()
                .map(|row| (row.id.clone(), row))
                .collect::<HashMap<_, _>>(),
            index.dropped,
        ),
        None => (HashMap::new(), 0),
    };
    let mut loaded = Loaded::empty(Kept::Owned, None);
    loaded.dropped = dropped;
    for id in files.union(&journals) {
        let current = indexed.get(id).filter(|row| {
            !journals.contains(id)
                && stamp(&session_path(dir, id)).is_ok_and(|stamp| {
                    stamp
                        == Stamp {
                            bytes: row.bytes,
                            modified: row.modified,
                        }
                })
        });
        if let Some(row) = current {
            loaded.rows.push(row.row());
            loaded.index.insert(id.clone(), row.clone());
            continue;
        }
        index_stale = true;
        match read_session(dir, id) {
            ReadOne::Session { session, repaired } => {
                let session = *session;
                let mut row = SessionRow::of(&session);
                if repaired {
                    loaded.repaired.push(id.clone());
                } else if let Ok(stamp) = stamp(&session_path(dir, id)) {
                    row.bytes = stamp.bytes as usize;
                    loaded
                        .index
                        .insert(id.clone(), IndexRow::of(&session, stamp));
                }
                loaded.rows.push(row);
                loaded.sessions.push(session);
            }
            ReadOne::Missing => {}
            ReadOne::Damaged(problem) => loaded.problems.push(problem),
            ReadOne::Refused(problem) => {
                loaded.refused.insert(id.clone());
                loaded.problems.push(problem);
            }
        }
    }
    // A row whose file is gone goes with it.
    index_stale |= indexed.keys().any(|id| !files.contains(id));
    loaded.index_stale = index_stale;
    loaded
}

/// A write's outcome as the main thread waits for it: at once, or when the write thread has
/// made it.
pub enum Landing<T> {
    Now(T),
    Later(smol::channel::Receiver<T>),
}

/// What became of a journal record.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Appended {
    /// Appended and synced.
    Kept,
    /// Not appended: the step is larger than a step may be, or the journal is full. The
    /// session is to be written whole instead, which folds the journal in.
    Full,
}

/// Who waits for a session's save to land: the revision they wait for, and where to say it.
type Waiter = (u64, smol::channel::Sender<Result<(), String>>);

/// What one store asks of Studio's write thread, and what it said back: the newest save of each
/// session (only that one is written), who waits for a session's save to land, what failed,
/// and the index's rows as the files were written.
#[derive(Default)]
pub struct Writes {
    next: AtomicU64,
    newest: Mutex<HashMap<String, u64>>,
    /// Who waits for session `id`'s save of a revision at least theirs to land.
    waiters: Mutex<HashMap<String, Vec<Waiter>>>,
    /// Why each session's last write failed, if it did.
    failed: Mutex<BTreeMap<String, String>>,
    /// Says on the main thread that what failed changed, so what the store tells the person
    /// is drawn again (fourth review of #235, finding 3).
    told: Told,
    index: Mutex<IndexState>,
    index_wanted: AtomicU64,
}

/// A signal from the write thread that what failed changed: one waits to be taken at most,
/// so changes in a row are told once.
struct Told {
    send: smol::channel::Sender<()>,
    take: smol::channel::Receiver<()>,
}

impl Default for Told {
    fn default() -> Self {
        let (send, take) = smol::channel::bounded(1);
        Self { send, take }
    }
}

#[derive(Default)]
struct IndexState {
    rows: BTreeMap<String, IndexRow>,
    dropped: u64,
}

fn lock<T>(mutex: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    mutex
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
}

impl Writes {
    /// Why a write failed, the first if several did.
    pub fn failed(&self) -> Option<String> {
        lock(&self.failed).values().next().cloned()
    }

    /// What the write thread says each time what failed changes: a signal to take, on the main
    /// thread, as a write's outcome.
    pub fn failures_changed(&self) -> smol::channel::Receiver<()> {
        self.told.take.clone()
    }

    /// Session `id`'s last write failed (`Some`, why) or landed: what failed changes, and is
    /// told, only when it is not what it was.
    fn set_failed(&self, id: &str, why: Option<String>) {
        let changed = {
            let mut failed = lock(&self.failed);
            match why {
                Some(why) => failed.insert(id.to_owned(), why.clone()) != Some(why),
                None => failed.remove(id).is_some(),
            }
        };
        if changed {
            self.told.send.try_send(()).ok();
        }
    }

    /// Takes the index as read.
    pub fn adopt(&self, rows: BTreeMap<String, IndexRow>, dropped: u64) {
        let mut index = lock(&self.index);
        index.rows = rows;
        index.dropped = dropped;
    }

    /// Writes session `session` whole, on the write thread: only if no newer save of it was
    /// asked for meanwhile. Then the journal records its file now holds leave the journal, its
    /// row is the file's, and whoever waited for this revision or an older one is told.
    pub fn save(self: &Arc<Self>, dir: &Path, session: Arc<SavedSession>, revision: u64) {
        let id = session.id.clone();
        let folder = dir.to_owned();
        let save = self.next.fetch_add(1, Ordering::SeqCst) + 1;
        lock(&self.newest).insert(id.clone(), save);
        let (writes, dir) = (self.clone(), dir.to_owned());
        studio_settings::run_in_turn(move || {
            if lock(&writes.newest).get(&id) != Some(&save) {
                return;
            }
            let path = session_path(&dir, &id);
            // Nothing is written of a session that cannot be written whole: its file keeps what
            // it held, and the failure is said.
            let written = session_bytes(&session)
                .map_err(std::io::Error::other)
                .and_then(|bytes| {
                    ensure_dir(&dir)?;
                    studio_settings::write_atomic(&path, &bytes, Access::Private)
                })
                .and_then(|()| fold_journal(&dir, &id, session.journal))
                .and_then(|()| stamp(&path));
            let result = match written {
                Ok(stamp) => {
                    writes.set_failed(&id, None);
                    lock(&writes.index)
                        .rows
                        .insert(id.clone(), IndexRow::of(&session, stamp));
                    Ok(())
                }
                Err(error) => {
                    let said = format!(
                        "Studio could not save a session ({error}). It tries again at your \
                         next change."
                    );
                    writes.set_failed(&id, Some(said.clone()));
                    Err(said)
                }
            };
            writes.tell(&id, Some(revision), &result);
        });
        // Asked for here, after the save: it is written after it, and before what is asked next.
        self.want_index(&folder);
    }

    /// Deletes session `id`'s files, on the write thread, after every write asked for before.
    /// A save of it asked for before is not written after; whoever waits for it is told.
    pub fn delete(self: &Arc<Self>, dir: &Path, id: &str) {
        let folder = dir.to_owned();
        let save = self.next.fetch_add(1, Ordering::SeqCst) + 1;
        lock(&self.newest).insert(id.to_owned(), save);
        let (writes, dir, id) = (self.clone(), dir.to_owned(), id.to_owned());
        studio_settings::run_in_turn(move || {
            for path in [session_path(&dir, &id), journal_path(&dir, &id)] {
                if let Err(error) = std::fs::remove_file(&path)
                    && error.kind() != std::io::ErrorKind::NotFound
                {
                    log::warn!("Studio could not remove {}: {error}", path.display());
                }
            }
            writes.set_failed(&id, None);
            lock(&writes.index).rows.remove(&id);
            writes.tell(&id, None, &Err("The session was removed.".to_owned()));
        });
        self.want_index(&folder);
    }

    /// Appends `record` to session `id`'s journal, on the write thread, and syncs it.
    pub fn append(
        self: &Arc<Self>,
        dir: &Path,
        id: &str,
        record: Record,
    ) -> Landing<Result<Appended, String>> {
        let (reply, landed) = smol::channel::bounded(1);
        let (dir, id) = (dir.to_owned(), id.to_owned());
        studio_settings::run_in_turn(move || {
            reply.try_send(append(&dir, &id, &record)).ok();
        });
        Landing::Later(landed)
    }

    /// Reads session `id`, on the write thread: after every write of it asked for before.
    pub fn read(&self, dir: &Path, id: &str) -> Landing<ReadOne> {
        let (reply, landed) = smol::channel::bounded(1);
        let (dir, id) = (dir.to_owned(), id.to_owned());
        studio_settings::run_in_turn(move || {
            reply.try_send(read_session(&dir, &id)).ok();
        });
        Landing::Later(landed)
    }

    /// Waits for a save of session `id` at revision `revision` or later to land.
    pub fn wait(&self, id: &str, revision: u64) -> Landing<Result<(), String>> {
        let (reply, landed) = smol::channel::bounded(1);
        lock(&self.waiters)
            .entry(id.to_owned())
            .or_default()
            .push((revision, reply));
        Landing::Later(landed)
    }

    /// Tells whoever waits on session `id` for `revision` or older (`None`: everyone) what
    /// became of it.
    fn tell(&self, id: &str, revision: Option<u64>, result: &Result<(), String>) {
        let mut waiters = lock(&self.waiters);
        let Some(waiting) = waiters.get_mut(id) else {
            return;
        };
        waiting.retain(|(wanted, reply)| {
            if revision.is_some_and(|revision| *wanted > revision) {
                return true;
            }
            reply.try_send(result.clone()).ok();
            false
        });
        if waiting.is_empty() {
            waiters.remove(id);
        }
    }

    /// Counts sessions let go, in the index.
    pub fn set_dropped(self: &Arc<Self>, dir: &Path, dropped: u64) {
        lock(&self.index).dropped = dropped;
        self.want_index(dir);
    }

    /// Writes the index after the writes asked for so far; of several asked in a row, once.
    /// Asked for on the caller's thread, never from a write, so it is in the queue before what
    /// the caller asks next (`studio_settings::writes_done` waits for it).
    pub fn want_index(self: &Arc<Self>, dir: &Path) {
        let wanted = self.index_wanted.fetch_add(1, Ordering::SeqCst) + 1;
        let (writes, dir) = (self.clone(), dir.to_owned());
        studio_settings::run_in_turn(move || {
            if writes.index_wanted.load(Ordering::SeqCst) != wanted {
                return;
            }
            let bytes = {
                let index = lock(&writes.index);
                serde_json::to_vec(&IndexFile {
                    version: VERSION,
                    dropped: index.dropped,
                    sessions: index.rows.values().cloned().collect(),
                })
            };
            // Never an empty index over the one there: it is made again from the files.
            let Ok(bytes) = bytes else {
                log::warn!("Studio could not write the sessions' index as JSON");
                return;
            };
            if let Err(error) = ensure_dir(&dir).and_then(|()| {
                studio_settings::write_atomic(&dir.join(INDEX), &bytes, Access::Private)
            }) {
                // The index is made again from the files when it is behind them.
                log::warn!("Studio could not write the sessions' index: {error}");
            }
        });
    }
}

/// Appends a record to a journal, unless the step is larger than a step may be or the journal
/// would pass its bound: then nothing is appended and the session is to be written whole.
fn append(dir: &Path, id: &str, record: &Record) -> Result<Appended, String> {
    let mut line = journal::line(record)?;
    if line.len() > BUDGET.journal_step_bytes {
        return Ok(Appended::Full);
    }
    let path = journal_path(dir, id);
    let held = match std::fs::read(&path).map(|bytes| bytes.last().copied()) {
        Ok(last) => {
            // A line cut short as Studio stopped ends here, so this record starts its own.
            if last.is_some_and(|last| last != b'\n') {
                line.insert(0, b'\n');
            }
            std::fs::metadata(&path).map_or(0, |meta| meta.len() as usize)
        }
        Err(_) => 0,
    };
    if held + line.len() > BUDGET.journal_bytes {
        return Ok(Appended::Full);
    }
    ensure_dir(dir)
        .and_then(|()| studio_settings::append(&path, &line, Access::Private))
        .map(|()| Appended::Kept)
        .map_err(|error| format!("Studio could not keep a record of this turn on disk ({error})."))
}

/// Removes from session `id`'s journal the records its file now holds (those through
/// `through`), and the journal itself when nothing is left: a record made after the session
/// was taken to be written stays.
fn fold_journal(dir: &Path, id: &str, through: u64) -> std::io::Result<()> {
    let path = journal_path(dir, id);
    let bytes = match read_within(&path, BUDGET.file_read_bytes) {
        Ok(Some(bytes)) => bytes,
        Ok(None) => return std::fs::remove_file(&path),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(()),
        Err(error) => return Err(error),
    };
    let mut later = Vec::new();
    for line in bytes.split(|byte| *byte == b'\n') {
        if journal::seq_of(line).is_some_and(|seq| seq > through) {
            later.extend_from_slice(line);
            later.push(b'\n');
        }
    }
    if later.is_empty() {
        std::fs::remove_file(&path)
    } else if later.len() != bytes.len() {
        studio_settings::write_atomic(&path, &later, Access::Private)
    } else {
        Ok(())
    }
}
