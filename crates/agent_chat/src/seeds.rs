//! Sessions the demo starts with, so its list reads as a real one: a few finished
//! conversations, made from events as an agent would send them, dated minutes, a day and weeks
//! ago. Added only when the demo is played, and marked as the demo's.

use std::time::{Duration, Instant};

use std::collections::HashMap;

use agent_provider::{
    ContextUsage, Delta, ItemKind, ItemShape, Outcome, Presentation, ProviderId, ToolKind, TurnEnd,
};

use crate::conversation::Feed;
use crate::sessions::{SavedSession, snapshot};

const MINUTE: u64 = 60_000;
const DAY: u64 = 24 * 60 * MINUTE;

/// One step of a seeded turn, played as an agent's deltas; `Wait` lets seconds pass.
enum Beat {
    Say(&'static str),
    Done,
    Tool(&'static str, ToolKind, &'static str, &'static str),
    Finished(&'static str, Option<&'static str>),
    Output(&'static str, &'static str),
    Wait(u64),
}

struct Seed {
    id: &'static str,
    title: &'static str,
    provider: ProviderId,
    model: &'static str,
    ago: u64,
    prompt: &'static str,
    beats: Vec<Beat>,
    used: u64,
}

fn play(seed: &Seed, now: Instant, now_ms: u64) -> SavedSession {
    let mut feed = Feed::new(now);
    feed.delta(Delta::Ready {
        model: Some(seed.model.to_owned()),
    });
    feed.say(seed.prompt, true);
    let mut shapes: HashMap<&str, ItemShape> = HashMap::new();
    let mut messages = 0;
    let mut message: Option<String> = None;
    for beat in &seed.beats {
        let delta = match beat {
            Beat::Wait(seconds) => {
                feed.now += Duration::from_secs(*seconds);
                continue;
            }
            Beat::Say(text) => {
                let key = message.get_or_insert_with(|| {
                    messages += 1;
                    format!("m{messages}")
                });
                Delta::TextDelta {
                    key: key.clone(),
                    kind: ItemKind::Message,
                    text: (*text).to_owned(),
                }
            }
            Beat::Done => match message.take() {
                Some(key) => Delta::TextClose {
                    key,
                    kind: ItemKind::Message,
                    full: None,
                },
                None => continue,
            },
            Beat::Tool(id, kind, title, detail) => {
                let shape = ItemShape::tool(
                    *kind,
                    Presentation::of(*kind).title(*title).detail(Some(*detail)),
                );
                shapes.insert(id, shape.clone());
                Delta::ItemOpen {
                    key: (*id).to_owned(),
                    shape,
                }
            }
            Beat::Output(id, text) => Delta::OutputDelta {
                key: (*id).to_owned(),
                text: format!("{text}\n"),
            },
            Beat::Finished(id, summary) => Delta::ItemClose {
                key: (*id).to_owned(),
                shape: shapes
                    .remove(id)
                    .expect("a seeded tool opens before it closes"),
                outcome: Outcome::Done,
                summary: summary.map(str::to_owned),
                content: None,
            },
        };
        feed.delta(delta);
    }
    let at = feed.now;
    feed.conversation.advance(Duration::from_secs(60), at, true);
    feed.end(TurnEnd::Done);
    debug_assert!(feed.assembler.violations().is_empty());
    let mut conversation = feed.conversation;
    let window = seed.provider.info().context_window;
    conversation.usage = Some(ContextUsage {
        used: seed.used,
        window,
    });
    let updated_ms = now_ms.saturating_sub(seed.ago);
    SavedSession {
        id: seed.id.to_owned(),
        title: seed.title.to_owned(),
        provider: seed.provider.info().program.to_owned(),
        legacy_model: 0,
        model_id: None,
        effort: None,
        demo: true,
        created_ms: updated_ms,
        updated_ms,
        model_name: Some(seed.model.to_owned()),
        usage: Some((seed.used, window)),
        entries: snapshot(&conversation, at),
        ..SavedSession::empty(seed.id)
    }
}

/// The demo's sessions at `now_ms`.
pub fn demo_sessions(now: Instant, now_ms: u64) -> Vec<SavedSession> {
    use Beat::*;
    let seeds = [
        Seed {
            id: "demo-inspirations",
            title: "Track website inspirations",
            provider: ProviderId::ClaudeCode,
            model: "claude-opus-5-5",
            ago: 10 * MINUTE,
            prompt: "How do I track website inspirations in my personal graph?",
            used: 52_000,
            beats: vec![
                Wait(2),
                Tool("s1", ToolKind::Command, "List the schema", "ls schema/"),
                Output("s1", "personal.pg  queries/"),
                Finished("s1", None),
                Wait(3),
                Tool(
                    "s2",
                    ToolKind::Command,
                    "Find inspirations",
                    "rg -n \"Inspiration\" schema/personal.pg",
                ),
                Output("s2", "41:node Inspiration {"),
                Output(
                    "s2",
                    "57:edge InspirationForProject: Inspiration -> Project",
                ),
                Finished("s2", Some("9 matches")),
                Wait(4),
                Tool(
                    "s3",
                    ToolKind::Command,
                    "Read the node",
                    "sed -n 41,56p schema/personal.pg",
                ),
                Finished("s3", None),
                Wait(2),
                Say("The schema already supports this."),
                Done,
                Wait(5),
                Tool(
                    "s4",
                    ToolKind::Command,
                    "Check the aspects",
                    "rg -n \"aspect\" schema/personal.pg",
                ),
                Finished("s4", Some("3 matches")),
                Wait(8),
                Say(
                    "Your personal graph already supports this. You don't need to change the \
                     schema. Save each site as an `Inspiration` node with `aspect: website`, \
                     which works like a pin on a board.\n\n\
                     **One site = one pin**\n\n\
                     - `name`: for example \"Linear homepage\".\n\
                     - `aspect: website`: the part of the site you're borrowing. Use one pin per \
                     aspect.\n\
                     - `fit`: `reference` means follow it, `maybe` means undecided, and `avoid` \
                     marks an example of what not to do.\n\
                     - `notes`: why you saved it and what to copy or avoid.\n\n\
                     **What it links to**\n\n\
                     - **The board it serves**: `InspirationForProject` for the site you're \
                     redesigning, or `InspirationForInterest` for a general taste board.",
                ),
                Done,
            ],
        },
        Seed {
            id: "demo-coding",
            title: "Coding Session",
            provider: ProviderId::ClaudeCode,
            model: "claude-opus-5-5",
            ago: DAY + 2 * 60 * MINUTE,
            prompt: "Add keyset paging to the type table, so a page never repeats a row.",
            used: 88_000,
            beats: vec![
                Wait(3),
                Tool(
                    "k1",
                    ToolKind::Read,
                    "Read",
                    "crates/type_table/src/paging.rs",
                ),
                Finished("k1", None),
                Tool(
                    "k2",
                    ToolKind::Read,
                    "Read",
                    "crates/graph_store/src/session.rs",
                ),
                Finished("k2", None),
                Wait(6),
                Say("Paging is by offset today, so a row inserted ahead shifts every page."),
                Done,
                Wait(20),
                Tool(
                    "k3",
                    ToolKind::Edit,
                    "Edit",
                    "crates/type_table/src/paging.rs",
                ),
                Finished("k3", Some("+48 −19")),
                Tool(
                    "k4",
                    ToolKind::Edit,
                    "Edit",
                    "crates/type_table/src/type_table.rs",
                ),
                Finished("k4", Some("+6 −3")),
                Wait(40),
                Tool(
                    "k5",
                    ToolKind::Command,
                    "Run the tests",
                    "cargo test -p type_table paging",
                ),
                Finished("k5", Some("9 passed")),
                Tool(
                    "k6",
                    ToolKind::Command,
                    "Lint",
                    "cargo clippy -p type_table -- -D warnings",
                ),
                Finished("k6", None),
                Wait(5),
                Say(
                    "Pages now carry a **cursor**: the last row's sort key and id. The next page \
                     asks for rows after it, so an insert ahead of the page no longer repeats a \
                     row.\n\n- `Page::after(cursor)` replaces `offset`\n- 9 paging tests pass",
                ),
                Done,
            ],
        },
        Seed {
            id: "demo-review",
            title: "Review the q4-hires branch",
            provider: ProviderId::Codex,
            model: "gpt-5.5-codex",
            ago: 3 * DAY,
            prompt: "What does the q4-hires branch change, and is it safe to merge?",
            used: 61_000,
            beats: vec![
                Wait(2),
                Tool(
                    "r1",
                    ToolKind::Command,
                    "Diff the branch",
                    "git diff --stat main...q4-hires",
                ),
                Finished("r1", None),
                Tool(
                    "r2",
                    ToolKind::Command,
                    "Check the tests",
                    "cargo test -p review",
                ),
                Finished("r2", Some("31 passed")),
                Wait(9),
                Say(
                    "It adds two people and their `WorksAt` edges, retitles three people and \
                     removes one. Nothing else changes, and the review tests pass: **safe to \
                     merge**.",
                ),
                Done,
            ],
        },
        Seed {
            id: "demo-onboarding",
            title: "Draft the onboarding schema",
            provider: ProviderId::Codex,
            model: "gpt-5.5-codex",
            ago: 12 * DAY,
            prompt: "Draft a schema for onboarding checklists.",
            used: 23_000,
            beats: vec![
                Wait(4),
                Tool("o1", ToolKind::Write, "Write", "schema/onboarding.pg"),
                Finished("o1", Some("+34")),
                Wait(6),
                Say(
                    "A `Checklist` has ordered `Step`s; each step links to the `Person` who owns it.",
                ),
                Done,
            ],
        },
    ];
    seeds.iter().map(|seed| play(seed, now, now_ms)).collect()
}
