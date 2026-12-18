//! A session's write-ahead record: what a running turn adds, appended beside the session's file
//! (`<id>.journal`) in bounded steps, so a crash loses at most the last step of a turn and never
//! a message the person sent (spec 056, Sessions).
//!
//! The journal is a chain. A session's file says which state of the chain it holds
//! ([`SavedSession::journal`]); each record says the state it follows (`after`) and the one it
//! makes (`seq`). Reading a session replays, over its file, the records that follow it one after
//! another, and stops at the first that does not: a record the file already holds is passed
//! over, and after a gap (a step that was written whole into the file instead, whose write did
//! not land) nothing later is applied, so what is read is always a state the session was in.
//!
//! A record holds the session's head (its title, its agent, model and the agent's own
//! conversation, times, usage and whether its agent was working) and what changed in its entries since the state it follows, as operations on the
//! entries' kept form ([`Op`]): an entry whole, text added at a text's end, a trace's time, a
//! step or an item of a trace. Entries, steps and items are addressed by ordinal, their place
//! counted from the session's first entry ever, so bounds that let the earliest go
//! ([`SavedSession::earlier`]) never move what a record names.
//!
//! No `gpui`: the journal is written and read on Studio's write thread.

use std::sync::Arc;

use agent_provider::BUDGET;
use serde::{Deserialize, Serialize};

use crate::sessions::{SavedEntry, SavedItem, SavedSession, SavedStep};

/// What a conversation says of the turn Studio stopped in without quitting (it crashed, or was
/// killed): read again, the session says so plainly, and nothing of the turn is sent again.
pub const CRASH_NOTICE: &str = "Studio stopped before this turn finished. Nothing was sent again.";

/// A session's head as a record carries it: everything of the session but its entries and
/// draft.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Head {
    pub title: String,
    /// The agent's program and whether the demo plays it ([`SavedSession::provider`]), with
    /// their defaults: a record written before live execution is the demo's.
    #[serde(default = "crate::sessions::demo_provider")]
    pub provider: String,
    #[serde(default = "crate::sessions::written_by_the_demo")]
    pub demo: bool,
    /// The model and effort chosen, by the ids its program gave ([`SavedSession::model_id`]).
    #[serde(default)]
    pub model_id: Option<String>,
    #[serde(default)]
    pub effort: Option<String>,
    pub created_ms: u64,
    pub updated_ms: u64,
    #[serde(default)]
    pub model_name: Option<String>,
    #[serde(default)]
    pub usage: Option<(u64, u64)>,
    /// Its agent was working when the record was made.
    #[serde(default)]
    pub working: bool,
    /// The provider's own conversation, whose it is and where it ran
    /// ([`SavedSession::provider_conversation`]), held from the first record after the agent
    /// names it.
    #[serde(default)]
    pub provider_conversation: Option<crate::sessions::KeptConversation>,
    /// The folder picked for the session ([`SavedSession::folder`]).
    #[serde(default)]
    pub folder: Option<std::path::PathBuf>,
}

impl Head {
    /// The head as it stands, its time aside: what says whether anything changed.
    pub fn same_as(&self, other: &Head) -> bool {
        Head {
            updated_ms: other.updated_ms,
            ..self.clone()
        } == *other
    }
}

/// One step of the chain.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Record {
    /// The state this record makes.
    pub seq: u64,
    /// The state it follows: it applies only over that one.
    pub after: u64,
    pub head: Head,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub ops: Vec<Op>,
}

/// A change of a session's entries, addressed by ordinal.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "op", rename_all = "snake_case")]
pub enum Op {
    /// Entry `at`, whole: a new one at the end, or one that changed otherwise.
    Entry { at: u64, entry: SavedEntry },
    /// Entry `at`'s text (a message, a reply, a notice) is its first `from` bytes and then
    /// `text`.
    Text { at: u64, from: usize, text: String },
    /// Trace `at`'s time and model.
    Trace {
        at: u64,
        seconds: u64,
        model: Option<String>,
    },
    /// Step `step` of trace `at`, whole.
    Step {
        at: u64,
        step: u64,
        value: SavedStep,
    },
    /// Item `item` of step `step` of trace `at`, whole.
    Item {
        at: u64,
        step: u64,
        item: u64,
        value: SavedItem,
    },
}

/// What changed from `old` to `new`, entry `at`'s kept forms, as operations: the least that
/// says it, down to an item of a trace or the words added to a reply. `None` for an entry the
/// chain does not hold yet.
pub fn diff(at: u64, old: Option<&SavedEntry>, new: &SavedEntry, ops: &mut Vec<Op>) {
    let whole = |ops: &mut Vec<Op>| {
        ops.push(Op::Entry {
            at,
            entry: new.clone(),
        })
    };
    let Some(old) = old else {
        return whole(ops);
    };
    if old == new {
        return;
    }
    match (old, new) {
        (SavedEntry::User { text: was, .. }, SavedEntry::User { text, .. })
        | (SavedEntry::Reply { text: was }, SavedEntry::Reply { text })
        | (
            SavedEntry::Notice {
                text: was,
                error: false,
            },
            SavedEntry::Notice { text, error: false },
        )
        | (
            SavedEntry::Notice {
                text: was,
                error: true,
            },
            SavedEntry::Notice { text, error: true },
        ) => {
            // Words added at the end, within the entry's bound (so the file's copy of it is
            // whole, never cut where the text goes on).
            if text.len() <= BUDGET.entry_bytes && text.starts_with(was.as_str()) {
                ops.push(Op::Text {
                    at,
                    from: was.len(),
                    text: text[was.len()..].to_owned(),
                });
            } else {
                whole(ops);
            }
        }
        (
            SavedEntry::Trace {
                seconds: was_seconds,
                model: was_model,
                steps: was_steps,
                earlier: was_earlier,
            },
            SavedEntry::Trace {
                seconds,
                model,
                steps,
                earlier,
            },
        ) if was_earlier == earlier && steps.len() >= was_steps.len() => {
            if (was_seconds, was_model) != (seconds, model) {
                ops.push(Op::Trace {
                    at,
                    seconds: *seconds,
                    model: model.clone(),
                });
            }
            for (index, step) in steps.iter().enumerate() {
                let ordinal = (*earlier + index) as u64;
                let put = |ops: &mut Vec<Op>| {
                    ops.push(Op::Step {
                        at,
                        step: ordinal,
                        value: step.clone(),
                    })
                };
                match (was_steps.get(index), step) {
                    (Some(was), now) if was == now => {}
                    (
                        Some(SavedStep::Phase {
                            items: was_items,
                            hidden: was_hidden,
                            earlier: was_earlier,
                        }),
                        SavedStep::Phase {
                            items,
                            hidden,
                            earlier,
                        },
                    ) if was_hidden == hidden
                        && was_earlier == earlier
                        && items.len() >= was_items.len() =>
                    {
                        for (place, item) in items.iter().enumerate() {
                            if was_items.get(place) != Some(item) {
                                ops.push(Op::Item {
                                    at,
                                    step: ordinal,
                                    item: (*earlier + place) as u64,
                                    value: item.clone(),
                                });
                            }
                        }
                    }
                    _ => put(ops),
                }
            }
        }
        _ => whole(ops),
    }
}

/// What reading the journal over a session did.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct Replayed {
    /// Records applied.
    pub applied: usize,
    /// Records passed over: the file holds them already.
    pub held: usize,
    /// Records not applied after a gap in the chain, or one that did not fit the session.
    pub stopped: usize,
}

/// Applies to `session`, in order, the records that follow the state it holds, one after
/// another; stops at the first that does not follow, or does not fit.
pub fn replay(session: &mut SavedSession, records: impl IntoIterator<Item = Record>) -> Replayed {
    let mut replayed = Replayed::default();
    let mut stopped = false;
    for record in records {
        if stopped {
            replayed.stopped += 1;
            continue;
        }
        if record.seq <= session.journal {
            replayed.held += 1;
            continue;
        }
        if record.after != session.journal {
            stopped = true;
            replayed.stopped += 1;
            continue;
        }
        // Applied to a copy, so a record that does not fit leaves the session as it was.
        let mut next = session.clone();
        if !record.ops.into_iter().all(|op| apply(&mut next, op)) {
            stopped = true;
            replayed.stopped += 1;
            continue;
        }
        next.set_head(record.head);
        next.journal = record.seq;
        *session = next;
        replayed.applied += 1;
    }
    replayed
}

/// Where ordinal `ordinal` is among `len` things of which the first `earlier` were let go:
/// `Ok(None)` for one let go, `Ok(Some(index))` up to one past the end, `Err` beyond.
fn place(ordinal: u64, earlier: u64, len: usize) -> Result<Option<usize>, ()> {
    let Some(index) = ordinal.checked_sub(earlier) else {
        return Ok(None);
    };
    let index = usize::try_from(index).map_err(|_| ())?;
    if index > len {
        return Err(());
    }
    Ok(Some(index))
}

/// Puts `value` at `index` of `list`: over the one there, or at the end.
fn put<T>(list: &mut Vec<T>, index: usize, value: T) {
    if index == list.len() {
        list.push(value);
    } else {
        list[index] = value;
    }
}

/// Applies one operation; false when it does not fit the session (an entry, step or item past
/// the end, a text shorter than where it goes on, a trace that is not one).
fn apply(session: &mut SavedSession, op: Op) -> bool {
    let at = match &op {
        Op::Entry { at, .. }
        | Op::Text { at, .. }
        | Op::Trace { at, .. }
        | Op::Step { at, .. }
        | Op::Item { at, .. } => *at,
    };
    let index = match place(at, session.earlier, session.entries.len()) {
        // An entry the session let go: what changed in it is let go with it.
        Ok(None) => return true,
        Ok(Some(index)) => index,
        Err(()) => return false,
    };
    if let Op::Entry { entry, .. } = op {
        put(&mut session.entries, index, Arc::new(entry));
        return true;
    }
    let Some(entry) = session.entries.get_mut(index) else {
        return false;
    };
    let entry = Arc::make_mut(entry);
    match (op, entry) {
        (
            Op::Text { from, text, .. },
            SavedEntry::User { text: kept, .. }
            | SavedEntry::Reply { text: kept }
            | SavedEntry::Notice { text: kept, .. },
        ) => {
            if kept.len() < from || !kept.is_char_boundary(from) {
                return false;
            }
            kept.truncate(from);
            kept.push_str(&text);
            true
        }
        (
            Op::Trace { seconds, model, .. },
            SavedEntry::Trace {
                seconds: kept_seconds,
                model: kept_model,
                ..
            },
        ) => {
            *kept_seconds = seconds;
            *kept_model = model;
            true
        }
        (Op::Step { step, value, .. }, SavedEntry::Trace { steps, earlier, .. }) => {
            match place(step, *earlier as u64, steps.len()) {
                Ok(None) => true,
                Ok(Some(index)) => {
                    put(steps, index, value);
                    true
                }
                Err(()) => false,
            }
        }
        (
            Op::Item {
                step, item, value, ..
            },
            SavedEntry::Trace { steps, earlier, .. },
        ) => {
            let index = match place(step, *earlier as u64, steps.len()) {
                Ok(None) => return true,
                Ok(Some(index)) => index,
                Err(()) => return false,
            };
            let Some(SavedStep::Phase { items, earlier, .. }) = steps.get_mut(index) else {
                return false;
            };
            match place(item, *earlier as u64, items.len()) {
                Ok(None) => true,
                Ok(Some(index)) => {
                    put(items, index, value);
                    true
                }
                Err(()) => false,
            }
        }
        _ => false,
    }
}

/// The records of a journal's bytes, in order. A line that is not a record (one cut short as
/// Studio stopped, or damaged) is passed over: the chain stops at the gap it leaves.
pub fn records(bytes: &[u8]) -> Vec<Record> {
    bytes
        .split(|byte| *byte == b'\n')
        .filter(|line| !line.is_empty())
        .filter_map(|line| serde_json::from_slice(line).ok())
        .collect()
}

/// A record's line as appended: its JSON and a line's end, or why it cannot be written; never
/// an empty line in its place (fourth review of PR #232, finding 3).
pub fn line(record: &Record) -> Result<Vec<u8>, String> {
    let mut bytes = serde_json::to_vec(record)
        .map_err(|error| format!("a step could not be written as JSON: {error}"))?;
    bytes.push(b'\n');
    Ok(bytes)
}

/// The state a record's line makes, read without the rest of it.
pub fn seq_of(line: &[u8]) -> Option<u64> {
    #[derive(Deserialize)]
    struct Seq {
        seq: u64,
    }
    serde_json::from_slice::<Seq>(line).ok().map(|seq| seq.seq)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::sessions::SavedCall;

    fn head(title: &str, working: bool) -> Head {
        Head {
            title: title.to_owned(),
            created_ms: 1,
            updated_ms: 2,
            working,
            ..SavedSession::empty("s").head()
        }
    }

    fn call(output: &str) -> SavedItem {
        SavedItem::Call(SavedCall {
            tool: "command".to_owned(),
            title: "Run".to_owned(),
            detail: None,
            output: output.to_owned(),
            status: "stopped".to_owned(),
            summary: None,
            label: None,
            icon: None,
        })
    }

    fn trace(items: Vec<SavedItem>) -> SavedEntry {
        SavedEntry::Trace {
            seconds: 1,
            model: None,
            steps: vec![SavedStep::Phase {
                items,
                hidden: false,
                earlier: 0,
            }],
            earlier: 0,
        }
    }

    fn record(seq: u64, entries: &[(u64, Option<&SavedEntry>, &SavedEntry)]) -> Record {
        let mut ops = Vec::new();
        for (at, old, new) in entries {
            diff(*at, *old, new, &mut ops);
        }
        Record {
            seq,
            after: seq - 1,
            head: head("t", true),
            ops,
        }
    }

    /// A reply's words are added at its end, an item changed alone, and the chain read back
    /// gives the entries as they were made.
    #[test]
    fn a_turns_changes_are_small_and_replay_to_what_was_made() {
        let user = SavedEntry::User {
            text: "Run it".to_owned(),
            shared: None,
        };
        let reply = |text: &str| SavedEntry::Reply {
            text: text.to_owned(),
        };
        let first = trace(vec![call("a")]);
        let second = trace(vec![call("a\nb"), call("")]);
        let records = [
            record(2, &[(0, None, &user), (1, None, &first)]),
            record(3, &[(1, Some(&first), &second), (2, None, &reply("Hello"))]),
            record(4, &[(2, Some(&reply("Hello")), &reply("Hello, world"))]),
        ];
        assert!(matches!(records[2].ops[..], [Op::Text { from: 5, .. }]));
        assert!(
            records[1]
                .ops
                .iter()
                .all(|op| !matches!(op, Op::Entry { at: 1, .. })),
            "the trace changes by its items: {:?}",
            records[1].ops
        );
        let mut session = SavedSession::empty("s");
        session.journal = 1;
        let bytes: Vec<u8> = records.iter().flat_map(|r| line(r).unwrap()).collect();
        let replayed = replay(&mut session, super::records(&bytes));
        assert_eq!(replayed.applied, 3);
        assert_eq!(
            session.entries,
            vec![
                Arc::new(user),
                Arc::new(second),
                Arc::new(reply("Hello, world"))
            ]
        );
        assert!(session.working);
        assert_eq!(session.journal, 4);
    }

    /// Records the file holds are passed over; after a gap nothing is applied; a line cut short
    /// is passed over, and the chain stops at the gap it leaves.
    #[test]
    fn the_chain_applies_only_what_follows_the_file() {
        let reply = |text: &str| SavedEntry::Reply {
            text: text.to_owned(),
        };
        let mut session = SavedSession::empty("s");
        session.entries = vec![Arc::new(reply("Hello"))];
        session.journal = 3;
        let held = record(3, &[(0, None, &reply("Hel"))]);
        let next = record(4, &[(0, Some(&reply("Hello")), &reply("Hello, w"))]);
        let after_gap = record(
            6,
            &[(0, Some(&reply("Hello, wor")), &reply("Hello, world"))],
        );
        let mut bytes = line(&held).unwrap();
        bytes.extend(line(&next).unwrap());
        bytes.extend(br#"{"seq":5,"after":4,"hea"#);
        bytes.push(b'\n');
        bytes.extend(line(&after_gap).unwrap());
        let replayed = replay(&mut session, records(&bytes));
        assert_eq!(
            replayed,
            Replayed {
                applied: 1,
                held: 1,
                stopped: 1
            }
        );
        assert_eq!(session.entries, vec![Arc::new(reply("Hello, w"))]);
    }

    /// Ordinals count from the session's first entry ever: a file whose earliest entries were
    /// let go still takes what a record says of its later ones, and lets go what it says of
    /// those let go.
    #[test]
    fn ordinals_hold_when_the_earliest_entries_were_let_go() {
        let notice = |text: &str| SavedEntry::Notice {
            text: text.to_owned(),
            error: false,
        };
        let mut session = SavedSession::empty("s");
        session.earlier = 10;
        session.entries = vec![Arc::new(notice("ten"))];
        let mut ops = Vec::new();
        diff(3, None, &notice("three"), &mut ops);
        diff(10, Some(&notice("ten")), &notice("ten, more"), &mut ops);
        diff(11, None, &notice("eleven"), &mut ops);
        let replayed = replay(
            &mut session,
            [Record {
                seq: 1,
                after: 0,
                head: head("t", false),
                ops,
            }],
        );
        assert_eq!(replayed.applied, 1);
        assert_eq!(
            session.entries,
            vec![Arc::new(notice("ten, more")), Arc::new(notice("eleven"))]
        );
        // An entry past the end does not fit: the record is not applied, whole.
        let mut ops = Vec::new();
        diff(13, None, &notice("thirteen"), &mut ops);
        diff(12, None, &notice("twelve"), &mut ops);
        let replayed = replay(
            &mut session,
            [Record {
                seq: 2,
                after: 1,
                head: head("changed", false),
                ops,
            }],
        );
        assert_eq!(replayed.stopped, 1);
        assert_eq!(session.entries.len(), 2);
        assert_eq!(session.title, "t");
    }
}
