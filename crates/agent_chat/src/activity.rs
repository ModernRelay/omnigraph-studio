//! What a run of tools did, in a line: the title of a trace's phase ("Ran 3 commands",
//! "Read cards.rs · Ran a command") and the kind of work its tile shows, with the icon of the
//! first call of that kind. The kinds are named in the order they first happen; while the phase
//! runs, the kind under way takes its "-ing" verb. A tie in counts goes to an edit, then a
//! command, a subagent, then reading. A lone tool of no core kind (an MCP tool) is named by its
//! own label ("Called query"). A call that did not run to its end is named for how it ended,
//! after the work that was done ("Edited cards.rs · Declined an edit"), and counts toward no
//! verb of work done.

use agent_provider::ToolKind;
use studio_theme::agent::Tile;

use crate::conversation::{ToolCall, ToolStatus};

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Kind {
    Research,
    Edit,
    Run,
    Agent,
    Other,
}

fn kind(tool: ToolKind) -> Kind {
    match tool {
        ToolKind::Read | ToolKind::Search => Kind::Research,
        ToolKind::Edit | ToolKind::Write => Kind::Edit,
        ToolKind::Command => Kind::Run,
        ToolKind::Task => Kind::Agent,
        ToolKind::Web | ToolKind::Plan | ToolKind::Other => Kind::Other,
    }
}

/// A kind of work counted as calls: "an edit", "3 edits".
fn noun(kind: Kind) -> (&'static str, &'static str) {
    match kind {
        Kind::Research => ("a lookup", "lookups"),
        Kind::Edit => ("an edit", "edits"),
        Kind::Run => ("a command", "commands"),
        Kind::Agent => ("a subagent", "subagents"),
        Kind::Other => ("a tool", "tools"),
    }
}

/// The tile a kind of work takes.
fn tile(kind: Kind) -> Tile {
    match kind {
        Kind::Research => Tile::Search,
        Kind::Edit => Tile::Edit,
        Kind::Agent => Tile::Delegate,
        Kind::Run | Kind::Other => Tile::Command,
    }
}

/// A phase as its heading draws it: its title, the tile of its main kind of work, and that
/// tile's icon (a design-system name, from the first call of the kind).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Summary {
    pub title: String,
    pub tile: Tile,
    pub icon: String,
}

/// The last part of a path.
fn file(path: &str) -> String {
    path.rsplit('/').next().unwrap_or("").to_owned()
}

/// A phase's title, and the tile its kind of work takes.
///
/// Ported from hardbeat920/monocode `crates/monocode-gpui/src/activity.rs` `summary` @ 09d0443
/// (MIT): the kinds, their wording, the failed-subagent title and the tie order. Naming a call that
/// did not run to its end for how it ended is Studio's.
pub fn summary(calls: &[&ToolCall], live: bool) -> Summary {
    let mut order = Vec::new();
    let mut reads = std::collections::BTreeSet::new();
    let mut edits = std::collections::BTreeSet::new();
    let mut searches = 0;
    let (mut commands, mut agents, mut failed_agents, mut others) = (0, 0, 0, 0);
    let mut current = None;
    let mut lone: Option<String> = None;
    // The calls that did not run to their end, by how they ended and their kind of work.
    let mut unfinished: Vec<(&str, Kind, usize)> = Vec::new();
    let mut tally = [0usize; 5];
    for call in calls {
        let kind = kind(call.kind);
        tally[match tile(kind) {
            Tile::Edit => 0,
            Tile::Command if kind == Kind::Run => 1,
            Tile::Delegate => 2,
            Tile::Search => 3,
            _ => 4,
        }] += 1;
        if matches!(call.status, ToolStatus::Declined | ToolStatus::Stopped) {
            let verb = call.verb();
            match unfinished
                .iter_mut()
                .find(|(how, of, _)| *how == verb && *of == kind)
            {
                Some((_, _, n)) => *n += 1,
                None => unfinished.push((verb, kind, 1)),
            }
            continue;
        }
        if !order.contains(&kind) {
            order.push(kind);
        }
        if live {
            current = Some(kind);
        }
        let presentation = &call.presentation;
        let target = presentation
            .detail
            .clone()
            .or_else(|| presentation.title.clone())
            .unwrap_or_default();
        match call.kind {
            ToolKind::Read => {
                reads.insert(target);
            }
            ToolKind::Edit | ToolKind::Write => {
                edits.insert(target);
            }
            ToolKind::Search => searches += 1,
            ToolKind::Command => commands += 1,
            ToolKind::Task => {
                agents += 1;
                if call.status == ToolStatus::Failed {
                    failed_agents += 1;
                }
            }
            _ => {
                others += 1;
                lone = Some(if live || !call.status.live() {
                    call.verb().to_owned()
                } else {
                    presentation.label.completed.clone()
                });
            }
        }
    }
    let icon = |tile_of: Tile| {
        calls
            .iter()
            .find(|call| tile(kind(call.kind)) == tile_of)
            .map(|call| call.presentation.icon.clone())
            .unwrap_or_else(|| agent_provider::glyph::COMMAND.to_owned())
    };
    if failed_agents > 0 {
        return Summary {
            title: if failed_agents == 1 {
                "Subagent failed".into()
            } else {
                format!("{failed_agents} subagents failed")
            },
            tile: Tile::Delegate,
            icon: icon(Tile::Delegate),
        };
    }
    let files = |paths: &std::collections::BTreeSet<String>| {
        if paths.len() == 1 {
            file(paths.iter().next().unwrap())
        } else {
            format!("{} files", paths.len())
        }
    };
    let count = |n: usize, one: &str, many: &str| {
        if n == 1 {
            one.to_owned()
        } else {
            format!("{n} {many}")
        }
    };
    let title = order
        .iter()
        .map(|kind| {
            let live = Some(*kind) == current;
            let verb = |running: &str, ran: &str| if live { running } else { ran }.to_owned();
            match kind {
                Kind::Research if searches > 0 && !reads.is_empty() => {
                    verb("Exploring the project", "Explored the project")
                }
                Kind::Research if !reads.is_empty() => {
                    format!("{} {}", verb("Reading", "Read"), files(&reads))
                }
                Kind::Research => verb("Searching the project", "Searched the project"),
                Kind::Edit => format!("{} {}", verb("Editing", "Edited"), files(&edits)),
                Kind::Run => format!(
                    "{} {}",
                    verb("Running", "Ran"),
                    count(commands, "a command", "commands")
                ),
                Kind::Agent => format!(
                    "{} {}",
                    verb("Running", "Ran"),
                    count(agents, "a subagent", "subagents")
                ),
                Kind::Other => match (&lone, others) {
                    (Some(label), 1) => label.clone(),
                    _ => format!(
                        "{} {}",
                        verb("Running", "Ran"),
                        count(others, "a tool", "tools")
                    ),
                },
            }
        })
        .chain(unfinished.iter().map(|(how, kind, n)| {
            let (one, many) = noun(*kind);
            format!("{how} {}", count(*n, one, many))
        }))
        .collect::<Vec<String>>()
        .join(" · ");
    let mut dominant = Tile::Command;
    let mut most = 0;
    // Every call counts toward the tile, ended or not: it is the kind of work the phase was.
    for (n, tile) in tally.into_iter().zip([
        Tile::Edit,
        Tile::Command,
        Tile::Delegate,
        Tile::Search,
        Tile::Command,
    ]) {
        if n > most {
            most = n;
            dominant = tile;
        }
    }
    Summary {
        title,
        tile: dominant,
        icon: icon(dominant),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    use agent_provider::{Label, Presentation, glyph};

    fn call(kind: ToolKind, detail: &str) -> ToolCall {
        ToolCall {
            kind,
            presentation: Presentation::of(kind).detail(Some(detail)),
            output: String::new(),
            status: ToolStatus::Done,
            summary: None,
            finished: None,
        }
    }

    #[test]
    fn a_phase_names_each_kind_of_work_in_order() {
        let calls = [
            call(ToolKind::Command, "ls"),
            call(ToolKind::Command, "cargo test"),
            call(ToolKind::Command, "git log"),
        ];
        let refs: Vec<&ToolCall> = calls.iter().collect();
        assert_eq!(
            summary(&refs, false),
            Summary {
                title: "Ran 3 commands".to_owned(),
                tile: Tile::Command,
                icon: glyph::COMMAND.to_owned()
            }
        );
        assert_eq!(summary(&refs[..1], false).title, "Ran a command");
        assert_eq!(summary(&refs[..1], true).title, "Running a command");

        let mixed = [
            call(ToolKind::Edit, "src/cards.rs"),
            call(ToolKind::Command, "cargo test"),
        ];
        let refs: Vec<&ToolCall> = mixed.iter().collect();
        let edited = summary(&refs, false);
        assert_eq!(
            (edited.title.as_str(), edited.tile),
            ("Edited cards.rs · Ran a command", Tile::Edit),
            "a tie goes to the edit"
        );
        assert_eq!(edited.icon, glyph::EDIT, "the edit's own icon");
        let research = [call(ToolKind::Read, "a/b.rs"), call(ToolKind::Search, "x")];
        let refs: Vec<&ToolCall> = research.iter().collect();
        let explored = summary(&refs, false);
        assert_eq!(
            (explored.title.as_str(), explored.tile),
            ("Explored the project", Tile::Search)
        );
    }

    /// A tool of no core kind is named by the label its protocol gave it, and drawn with its
    /// icon.
    #[test]
    fn a_lone_tool_is_named_by_its_own_label() {
        let mut query = call(ToolKind::Other, "omnigraph");
        query.presentation = Presentation::of(ToolKind::Other)
            .label(Label::verbs("Calling query", "Called query"))
            .icon(glyph::SEARCH);
        let lone = summary(&[&query], false);
        assert_eq!(lone.title, "Called query");
        assert_eq!(lone.icon, glyph::SEARCH);
        query.status = ToolStatus::Running;
        assert_eq!(summary(&[&query], true).title, "Calling query");
    }

    /// Finding 13 of PR #232's review: a refused edit was titled "Edited cards.rs" and its row
    /// read "Edited", as if the file had changed. A call is named for how it ended, and one that
    /// did not run to its end counts toward no verb of work done.
    #[test]
    fn a_call_that_did_not_run_to_its_end_is_named_for_how_it_ended() {
        let mut declined = call(ToolKind::Edit, "src/cards.rs");
        declined.status = ToolStatus::Declined;
        assert_eq!(declined.verb(), "Declined");
        let alone = summary(&[&declined], false);
        assert_eq!(
            (alone.title.as_str(), alone.tile),
            ("Declined an edit", Tile::Edit)
        );

        let read = call(ToolKind::Read, "src/cards.rs");
        let mut stopped = call(ToolKind::Command, "cargo test");
        stopped.status = ToolStatus::Stopped;
        let mut also = call(ToolKind::Command, "cargo build");
        also.status = ToolStatus::Stopped;
        assert_eq!(stopped.verb(), "Stopped");
        assert_eq!(
            summary(&[&read, &declined, &stopped, &also], false).title,
            "Read cards.rs · Declined an edit · Stopped 2 commands"
        );

        let mut agent = call(ToolKind::Task, "explore");
        agent.status = ToolStatus::Stopped;
        assert_eq!(
            summary(&[&agent], false).title,
            "Stopped a subagent",
            "a stopped subagent did not fail"
        );
        agent.status = ToolStatus::Failed;
        assert_eq!(summary(&[&agent], false).title, "Subagent failed");
    }
}
