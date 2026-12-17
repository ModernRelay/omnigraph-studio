//! What an approval card shows of the operation it would allow: each place it acts, named, and
//! every line of what it runs or changes (round 2 of PR #232's review, finding 3). Made once per
//! card from the operation its protocol decoded, so the card never rebuilds it while it draws,
//! and every kind of operation is shown in full, by one function the compiler holds to every
//! kind.

use agent_provider::{CellType, FileChangeKind, NotebookMode, Operation};

/// An approval card's content: labelled rows (where it acts), then the lines of what it does,
/// or the document it would carry out; and what its two decisions are called.
#[derive(Debug, PartialEq, Eq)]
pub struct Inspection {
    pub rows: Vec<(&'static str, String)>,
    /// Each line whole; a change's lines start `-` or `+`, a part of it `@@`.
    pub lines: Vec<String>,
    /// Markdown the card shows as a document, whole (a plan).
    pub document: Option<String>,
    /// The words of its Allow and Deny buttons.
    pub verbs: Verbs,
    /// Whether the card's details are open when it arrives: a plan's are, since the plan is
    /// what is approved; everything else's wait behind Details until opened.
    pub arrives_open: bool,
}

/// What an approval card's two decisions are called.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Verbs {
    pub allow: &'static str,
    pub deny: &'static str,
}

/// Allowing what was shown, once (finding 4 of PR #232's review), or denying it.
const ALLOW_ONCE: Verbs = Verbs {
    allow: "Allow once",
    deny: "Deny",
};

/// A plan is approved, and the agent carries it out, or rejected, and it keeps planning.
const APPROVE: Verbs = Verbs {
    allow: "Approve plan",
    deny: "Keep planning",
};

pub fn inspect(operation: &Operation) -> Inspection {
    let mut rows = Vec::new();
    let mut lines: Vec<String> = Vec::new();
    let mut document = None;
    let mut verbs = ALLOW_ONCE;
    let mut arrives_open = false;
    match operation {
        Operation::Command {
            command,
            cwd,
            may_move,
            environment,
        } => {
            // What it does, first, from the table both what runs unasked and this read
            // (spec 056, finding 14): never a read Studio cannot vouch for.
            rows.push(("Does", agent_provider::does(command).says().to_owned()));
            if let Some(environment) = environment {
                rows.push(("Environment", environment.clone()));
            }
            if *may_move {
                rows.push(("Starts in", cwd.clone()));
                rows.push((
                    "Note",
                    "An earlier command may have moved its shell elsewhere.".to_owned(),
                ));
            } else {
                rows.push(("Runs in", cwd.clone()));
            }
            lines.extend(command.lines().map(str::to_owned));
        }
        Operation::Network {
            host,
            protocol,
            command,
            cwd,
            environment,
            offered,
        } => {
            rows.push(("Reaches", format!("{host} ({protocol})")));
            if let Some(environment) = environment {
                rows.push(("Environment", environment.clone()));
            }
            if let Some(cwd) = cwd {
                rows.push(("Runs in", cwd.clone()));
            }
            for offer in offered {
                rows.push(("Not offered", format!("Codex also offered {offer}.")));
            }
            lines.extend(
                command
                    .iter()
                    .flat_map(|command| command.lines().map(str::to_owned)),
            );
        }
        Operation::Files { changes } => {
            for (at, change) in changes.iter().enumerate() {
                let label = match &change.kind {
                    FileChangeKind::Add => "Adds",
                    FileChangeKind::Delete => "Deletes",
                    FileChangeKind::Update { .. } => "Changes",
                    FileChangeKind::Write => "Writes",
                };
                if !rows.iter().any(|(_, path)| *path == change.path) {
                    rows.push((label, change.path.clone()));
                }
                if let FileChangeKind::Update {
                    move_to: Some(to), ..
                } = &change.kind
                {
                    rows.push(("Moves it to", to.clone()));
                }
                // Each change under its own heading: its file, which of that file's changes it
                // is, and its reach, beside the lines it changes (third review, finding 11).
                let mut heading = format!("@@ {}", change.path);
                let of_file = changes.iter().filter(|c| c.path == change.path).count();
                if of_file > 1 {
                    let nth = changes[..=at]
                        .iter()
                        .filter(|c| c.path == change.path)
                        .count();
                    heading.push_str(&format!(" · edit {nth} of {of_file}"));
                }
                if change.every_match {
                    heading.push_str(" · replaces every match");
                }
                lines.push(heading);
                lines.extend(change.diff.lines().map(str::to_owned));
            }
        }
        Operation::Notebook {
            path,
            cell,
            mode,
            cell_type,
            source,
        } => {
            rows.push(("Notebook", path.clone()));
            let cell = cell.clone();
            rows.push(match (mode, cell) {
                (NotebookMode::Replace, Some(cell)) => ("Replaces cell", cell),
                (NotebookMode::Delete, Some(cell)) => ("Deletes cell", cell),
                (NotebookMode::Insert, Some(cell)) => ("Inserts after cell", cell),
                (NotebookMode::Insert, None) => ("Inserts", "a cell first".to_owned()),
                // The protocol refuses these; shown plainly if one ever came.
                (_, None) => ("Cell", "not named".to_owned()),
            });
            if let Some(cell_type) = cell_type {
                let holds = match cell_type {
                    CellType::Code => "code",
                    CellType::Markdown => "Markdown",
                };
                rows.push(("Cell type", holds.to_owned()));
            }
            lines.extend(source.lines().map(|line| format!("+ {line}")));
        }
        Operation::Plan { plan } => {
            document = Some(plan.clone());
            verbs = APPROVE;
            arrives_open = true;
        }
        Operation::Tool { name, input } => {
            rows.push(("Tool", name.clone()));
            lines.extend(input.lines().map(str::to_owned));
        }
    }
    Inspection {
        rows,
        lines,
        document,
        verbs,
        arrives_open,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use agent_provider::FileChange;

    /// Round 2, finding 3: each kind of operation shows every place it acts: a command's
    /// folder (and that a shell may have moved), a move's destination, each edit's reach, a
    /// notebook's cell and mode, a destination and what Codex offered that Studio does not.
    #[test]
    fn every_operation_shows_where_it_acts_and_all_it_does() {
        let command = inspect(&Operation::Command {
            command: "ls\nrm -rf build".to_owned(),
            cwd: "/work".to_owned(),
            may_move: true,
            environment: None,
        });
        assert_eq!(command.rows[1], ("Starts in", "/work".to_owned()));
        assert_eq!(command.lines, ["ls", "rm -rf build"]);

        let files = inspect(&Operation::Files {
            changes: vec![
                FileChange {
                    path: "/a.rs".to_owned(),
                    kind: FileChangeKind::Update {
                        move_to: Some("/b.rs".to_owned()),
                    },
                    diff: "-a\n+b".to_owned(),
                    every_match: false,
                },
                FileChange {
                    path: "/c.rs".to_owned(),
                    kind: FileChangeKind::Delete,
                    diff: "-c".to_owned(),
                    every_match: true,
                },
            ],
        });
        assert_eq!(
            files.rows,
            [
                ("Changes", "/a.rs".to_owned()),
                ("Moves it to", "/b.rs".to_owned()),
                ("Deletes", "/c.rs".to_owned()),
            ]
        );
        assert_eq!(
            files.lines,
            [
                "@@ /a.rs",
                "-a",
                "+b",
                "@@ /c.rs · replaces every match",
                "-c"
            ]
        );

        let notebook = inspect(&Operation::Notebook {
            path: "/n.ipynb".to_owned(),
            cell: Some("c3".to_owned()),
            mode: NotebookMode::Delete,
            cell_type: None,
            source: String::new(),
        });
        assert_eq!(notebook.rows[1], ("Deletes cell", "c3".to_owned()));

        let network = inspect(&Operation::Network {
            host: "example.com".to_owned(),
            protocol: "https".to_owned(),
            command: Some("curl example.com".to_owned()),
            cwd: None,
            environment: None,
            offered: vec!["a lasting rule to allow example.com".to_owned()],
        });
        assert_eq!(
            network.rows[0],
            ("Reaches", "example.com (https)".to_owned())
        );
        assert!(network.rows[1].1.contains("lasting rule"));
    }

    /// Third review, finding 11: every field that changes what an operation does is shown.
    /// Each edit of a file is headed by its file, which edit of that file it is, and its own
    /// reach, beside its lines; a cell's type; the environment a command runs in.
    #[test]
    fn each_edit_is_shown_with_its_file_and_reach_and_each_field_that_matters() {
        let edit = |path: &str, diff: &str, every_match| FileChange {
            path: path.to_owned(),
            kind: FileChangeKind::Update { move_to: None },
            diff: diff.to_owned(),
            every_match,
        };
        let edits = inspect(&Operation::Files {
            changes: vec![
                edit("/a.rs", "- a\n+ b", false),
                edit("/z.rs", "- y\n+ z", false),
                edit("/a.rs", "- c\n+ d", true),
            ],
        });
        assert_eq!(
            edits.lines,
            [
                "@@ /a.rs · edit 1 of 2",
                "- a",
                "+ b",
                "@@ /z.rs",
                "- y",
                "+ z",
                "@@ /a.rs · edit 2 of 2 · replaces every match",
                "- c",
                "+ d",
            ]
        );
        let one = inspect(&Operation::Files {
            changes: vec![edit("/a.rs", "- a\n+ b", true)],
        });
        assert_eq!(one.lines[0], "@@ /a.rs · replaces every match");

        let notebook = inspect(&Operation::Notebook {
            path: "/n.ipynb".to_owned(),
            cell: None,
            mode: NotebookMode::Insert,
            cell_type: Some(CellType::Markdown),
            source: "# Notes".to_owned(),
        });
        assert!(
            notebook
                .rows
                .contains(&("Cell type", "Markdown".to_owned()))
        );

        let command = inspect(&Operation::Command {
            command: "ls".to_owned(),
            cwd: "/work".to_owned(),
            may_move: false,
            environment: Some("remote-1".to_owned()),
        });
        assert!(
            command
                .rows
                .contains(&("Environment", "remote-1".to_owned()))
        );
    }

    /// Finding 14: a command's card says first what it does, from the table of commands Studio
    /// knows: shows in the window, reads, writes, or a command Studio cannot tell, never "reads"
    /// for a line of which any part writes or is unknown.
    #[test]
    fn a_commands_card_says_what_it_does() {
        let does = |command: &str| {
            inspect(&Operation::Command {
                command: command.to_owned(),
                cwd: "/w".to_owned(),
                may_move: false,
                environment: None,
            })
            .rows[0]
                .clone()
        };
        for (command, said) in [
            (
                "omnigraph-studio do studio_graph::OpenType type_name=Person",
                "Shows things in your Studio window; changes no graph",
            ),
            ("omnigraph-studio view", "Only reads what Studio shows"),
            (
                "omnigraph query --target dev --graph notes -e 'x'",
                "Only reads: a graph, or the omnigraph CLI's settings",
            ),
            (
                "omnigraph branch create --target dev --graph notes fix",
                "Writes: it can change a graph, a branch, a file or your CLI settings",
            ),
            (
                "omnigraph query -e 'x' && rm -rf build",
                "Runs a command on this computer; Studio cannot tell what it changes",
            ),
        ] {
            assert_eq!(does(command), ("Does", said.to_owned()), "{command}");
        }
    }

    /// A plan is shown as the document it is, whole, to approve or to keep planning.
    #[test]
    fn a_plan_is_shown_whole_as_a_document() {
        let plan = "## Steps\n1. Write `hello.txt`.\n2. Read it back.";
        let shown = inspect(&Operation::Plan {
            plan: plan.to_owned(),
        });
        assert_eq!(shown.document.as_deref(), Some(plan));
        assert!(shown.rows.is_empty() && shown.lines.is_empty());
        assert_eq!(shown.verbs, APPROVE);
        let command = inspect(&Operation::Command {
            command: "ls".to_owned(),
            cwd: "/w".to_owned(),
            may_move: false,
            environment: None,
        });
        assert_eq!((command.document, command.verbs), (None, ALLOW_ONCE));
    }
}
