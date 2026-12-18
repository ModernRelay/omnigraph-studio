//! What the commands an agent runs do, as data (spec 056, "Fewer cards under Ask first" and "A
//! card says what its command does"): one table, [`COMMANDS`], a row per program Studio knows,
//! each of its commands with what it does. Two things are read from it: what runs without
//! asking under Ask first ([`KnownCommands::unasked`]), and what an approval card says a
//! command does ([`does`]). A command Studio does not know is said to do what Studio cannot
//! tell, never to read.

/// What a command does, from what changes least to what Studio cannot tell. A command line of
/// several commands does the most any of them does.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Does {
    /// Reads what Studio's windows show, or Studio's own help.
    ReadsStudio,
    /// Reads a graph, or the `omnigraph` CLI's own settings and help, and changes nothing.
    ReadsGraph,
    /// Shows or opens things in the person's Studio window; changes no graph, setting or file.
    ShowsInStudio,
    /// Can change a graph, a branch, a file or the CLI's settings.
    Writes,
    /// Anything else: Studio cannot tell what it does, so it claims nothing.
    Unknown,
}

impl Does {
    /// What an approval card of a command that does it is titled: what will happen, in a few
    /// words. A command Studio cannot tell is only run.
    pub fn title(self) -> &'static str {
        match self {
            Does::ReadsStudio => "Read from Studio",
            Does::ReadsGraph => "Read with the omnigraph CLI",
            Does::ShowsInStudio => "Show something in Studio",
            Does::Writes => "Write with the omnigraph CLI",
            Does::Unknown => "Run a command",
        }
    }

    /// What its card's "Does" row says: what it changes, which its title leaves out.
    pub fn says(self) -> &'static str {
        match self {
            Does::ReadsStudio | Does::ReadsGraph => "Changes nothing",
            Does::ShowsInStudio => "Changes only what your window shows",
            Does::Writes => "Can change a graph, a branch, a file or your CLI settings",
            Does::Unknown => "Studio cannot tell what it changes",
        }
    }

    /// Whether it changes nothing but what a Studio window shows, so it may run without asking.
    pub fn changes_no_data(self) -> bool {
        self < Does::Writes
    }
}

/// A program Studio knows the commands of.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct KnownCommands {
    pub program: &'static str,
    /// Its commands, by their words, each with what it does. One not here does what Studio
    /// cannot tell.
    pub commands: &'static [(&'static str, Does)],
    /// Commands known only alone, with nothing after them, each with what it does: one with
    /// more words after it is not this command (`omnigraph --help` reads, `omnigraph --help …`
    /// is what Studio cannot tell), and its rule matches it exactly.
    pub alone: &'static [(&'static str, Does)],
    /// Options that make any of its commands write, wherever they are on the line.
    pub writes_with: &'static [&'static str],
    /// Whether all of it runs without asking, its commands listed or not, as all it can do is
    /// bounded; otherwise only its commands that change no data do.
    pub unasked_whole: bool,
    /// Why what runs without asking is safe, as the panel says it.
    pub why: &'static str,
}

use Does::{ReadsGraph, ReadsStudio, ShowsInStudio, Writes};

/// The programs Studio knows the commands of.
pub const COMMANDS: &[KnownCommands] = &[
    // This Studio's command. Its control socket runs only actions registered as reachable by
    // agents, and those change only what a window shows (spec 055): never the graph, a setting
    // or a file. Its subcommands are the client's (`studio_control::client`).
    KnownCommands {
        program: "omnigraph-studio",
        commands: &[
            ("do", ShowsInStudio),
            ("view", ReadsStudio),
            ("actions", ReadsStudio),
            ("describe", ReadsStudio),
            ("events", ReadsStudio),
            ("skill", ReadsStudio),
            ("help", ReadsStudio),
            ("--help", ReadsStudio),
        ],
        alone: &[],
        writes_with: &[],
        unasked_whole: true,
        why: "which only shows things in Studio",
    },
    // The `omnigraph` CLI, from `omnigraph --help` and each command's own help, checked against
    // omnigraph 0.18.1. Its reads: `query` refuses a mutation or a branch write ("mutation query
    // cannot be typechecked with read-query API", "'branch create' is a control write"). Every
    // command takes `--stats <PATH>`, which writes a file, and `--claim`, which claims a branch.
    // Its writes, each by its own help. Not here, as what they do depends on their arguments or
    // Studio has not checked it: `export` and `blob get` (stdout or a file), `changes`
    // (streams), `schema plan`, `alias`, `studio`, `mcp`, `organization`, `policy`,
    // `credentials export|status`, `cluster`'s reads, and the rest. Its help: `help …` is
    // clap's help subcommand, which prints the help of the commands it names and runs none
    // (`omnigraph help mutate` prints `mutate`'s usage); `--help` alone prints the CLI's. A
    // command's own `--help` is that command here, a write for a write: Studio claims no more
    // than the table's words show.
    KnownCommands {
        program: "omnigraph",
        commands: &[
            ("query", ReadsGraph),
            ("schema show", ReadsGraph),
            ("snapshot", ReadsGraph),
            ("diff", ReadsGraph),
            ("commit list", ReadsGraph),
            ("commit show", ReadsGraph),
            ("commit changes", ReadsGraph),
            ("branch list", ReadsGraph),
            ("branch diff", ReadsGraph),
            ("branch merge-base", ReadsGraph),
            ("access", ReadsGraph),
            ("queries list", ReadsGraph),
            ("target list", ReadsGraph),
            ("target inspect", ReadsGraph),
            ("lint", ReadsGraph),
            ("catalogue", ReadsGraph),
            ("skill show", ReadsGraph),
            ("version", ReadsGraph),
            ("help", ReadsGraph),
            ("mutate", Writes),
            ("load", Writes),
            ("init", Writes),
            ("upgrade", Writes),
            ("optimize", Writes),
            ("cleanup", Writes),
            ("embed", Writes),
            ("login", Writes),
            ("logout", Writes),
            ("branch create", Writes),
            ("branch delete", Writes),
            ("branch merge", Writes),
            ("blob put", Writes),
            ("blob clear", Writes),
            ("commit publish", Writes),
            ("commit drop", Writes),
            ("schema apply", Writes),
            ("schema upgrade-system-columns", Writes),
            ("index build", Writes),
            ("index rebuild", Writes),
            ("target add", Writes),
            ("target refresh", Writes),
            ("target remove", Writes),
            ("credentials set", Writes),
            ("credentials remove", Writes),
            ("config rename-profile", Writes),
            ("config rename-target", Writes),
            ("config recover-rename", Writes),
            ("config recover-operations", Writes),
            ("cluster apply", Writes),
            ("cluster create", Writes),
            ("cluster delete", Writes),
            ("cluster undo-delete", Writes),
            ("cluster push", Writes),
            ("cluster force-unlock", Writes),
            ("cluster upgrade-ledger", Writes),
            ("cluster token", Writes),
            ("cluster cancel", Writes),
            ("skill export", Writes),
        ],
        alone: &[("--help", ReadsGraph)],
        writes_with: &["--stats", "--claim"],
        unasked_whole: false,
        why: "which only read",
    },
];

/// A command that runs without asking, as typed (`omnigraph query`): with whatever follows it,
/// or, `alone`, only with nothing after it (`omnigraph --help`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct UnaskedLine {
    pub line: String,
    pub alone: bool,
}

impl KnownCommands {
    /// Each command of it that runs without asking: the program when all of it does, else
    /// each command that changes no data, those known only alone among them.
    pub fn unasked(&self) -> Vec<UnaskedLine> {
        if self.unasked_whole {
            return vec![UnaskedLine {
                line: self.program.to_owned(),
                alone: false,
            }];
        }
        let line = |alone: bool| {
            move |(command, _): &(&str, Does)| UnaskedLine {
                line: format!("{} {command}", self.program),
                alone,
            }
        };
        let changes_no_data = |(_, does): &&(&str, Does)| does.changes_no_data();
        self.commands
            .iter()
            .filter(changes_no_data)
            .map(line(false))
            .chain(self.alone.iter().filter(changes_no_data).map(line(true)))
            .collect()
    }

    /// What its command `words` (the words after the program) does: the longest of its
    /// commands they start with, or what Studio cannot tell; and a write when an option that
    /// writes is among them.
    fn does(&self, words: &[String]) -> Does {
        let alone = self
            .alone
            .iter()
            .find(|(command, _)| command.split(' ').eq(words.iter().map(String::as_str)))
            .map(|(_, does)| *does);
        let known = alone.or_else(|| {
            self.commands
                .iter()
                .filter(|(command, _)| {
                    let command: Vec<&str> = command.split(' ').collect();
                    words.len() >= command.len()
                        && command.iter().zip(words).all(|(want, word)| want == word)
                })
                .max_by_key(|(command, _)| command.split(' ').count())
                .map(|(_, does)| *does)
        });
        let Some(does) = known else {
            return Does::Unknown;
        };
        let writes = words.iter().any(|word| {
            self.writes_with.iter().any(|option| {
                word == option
                    || word
                        .strip_prefix(option)
                        .is_some_and(|rest| rest.starts_with('='))
            })
        });
        if writes { does.max(Writes) } else { does }
    }
}

/// What the command line `line` does, as a shell would run it: the most any of its commands
/// does. A line Studio cannot read whole (a substitution, a redirection, a variable, a pattern,
/// a quote left open) is one it cannot tell, and so is a program not in [`COMMANDS`], or one
/// named by a path, since only the bare name is the one Studio knows.
pub fn does(line: &str) -> Does {
    let Some(commands) = simple_commands(line) else {
        return Does::Unknown;
    };
    if commands.is_empty() {
        return Does::Unknown;
    }
    commands
        .iter()
        .map(|words| {
            let Some((program, rest)) = words.split_first() else {
                return Does::Unknown;
            };
            COMMANDS
                .iter()
                .find(|known| known.program == program)
                .map_or(Does::Unknown, |known| known.does(rest))
        })
        .max()
        .unwrap_or(Does::Unknown)
}

/// The simple commands of a shell line, each as its words with quotes taken off: split at `;`,
/// `&&`, `||`, `|` and line ends. `None` when the line holds anything that could run or write
/// what its words do not show (`$`, backquotes, `<`, `>`, a lone `&`, parentheses, braces, a
/// comment, a pattern), or a quote it does not close.
fn simple_commands(line: &str) -> Option<Vec<Vec<String>>> {
    let mut commands: Vec<Vec<String>> = Vec::new();
    let mut words: Vec<String> = Vec::new();
    let mut word: Option<String> = None;
    let mut chars = line.chars().peekable();
    let end_word = |word: &mut Option<String>, words: &mut Vec<String>| {
        if let Some(word) = word.take() {
            words.push(word);
        }
    };
    let end_command = |words: &mut Vec<String>, commands: &mut Vec<Vec<String>>| {
        if !words.is_empty() {
            commands.push(std::mem::take(words));
        }
    };
    while let Some(c) = chars.next() {
        match c {
            '\'' => {
                let text = word.get_or_insert_with(String::new);
                loop {
                    match chars.next()? {
                        '\'' => break,
                        c => text.push(c),
                    }
                }
            }
            '"' => {
                let text = word.get_or_insert_with(String::new);
                loop {
                    match chars.next()? {
                        '"' => break,
                        '$' | '`' => return None,
                        '\\' => match chars.next()? {
                            c @ ('"' | '\\' | '$' | '`') => text.push(c),
                            '\n' => {}
                            c => {
                                text.push('\\');
                                text.push(c);
                            }
                        },
                        c => text.push(c),
                    }
                }
            }
            '\\' => match chars.next()? {
                '\n' => {}
                c => word.get_or_insert_with(String::new).push(c),
            },
            ' ' | '\t' => end_word(&mut word, &mut words),
            '\n' | ';' => {
                end_word(&mut word, &mut words);
                end_command(&mut words, &mut commands);
            }
            '|' => {
                chars.next_if_eq(&'|');
                end_word(&mut word, &mut words);
                end_command(&mut words, &mut commands);
            }
            '&' => {
                chars.next_if_eq(&'&')?;
                end_word(&mut word, &mut words);
                end_command(&mut words, &mut commands);
            }
            '#' if word.is_none() => return None,
            '$' | '`' | '<' | '>' | '(' | ')' | '{' | '}' | '*' | '?' | '[' => return None,
            c => word.get_or_insert_with(String::new).push(c),
        }
    }
    end_word(&mut word, &mut words);
    end_command(&mut words, &mut commands);
    Some(commands)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Finding 14: each command says what it does, from the table: Studio's `do` shows, its other
    /// commands read Studio, the CLI's reads read and its writes write, an option that writes
    /// makes a read write, and anything else is a command Studio cannot tell, never a read.
    #[test]
    fn a_command_is_said_to_do_what_the_table_says() {
        for (line, said) in [
            (
                "omnigraph-studio do studio_graph::OpenType type_name=Person",
                ShowsInStudio,
            ),
            ("omnigraph-studio view --json", ReadsStudio),
            ("omnigraph-studio actions", ReadsStudio),
            ("omnigraph-studio describe studio::ShowLink", ReadsStudio),
            ("omnigraph-studio skill show", ReadsStudio),
            ("omnigraph-studio --help", ReadsStudio),
            ("omnigraph-studio frobnicate", Does::Unknown),
            ("omnigraph-studio", Does::Unknown),
            (
                "omnigraph query --target dev --graph notes -e 'match { $p: Person } return $p; limit 3'",
                ReadsGraph,
            ),
            ("omnigraph schema show --target dev", ReadsGraph),
            ("omnigraph branch list", ReadsGraph),
            ("omnigraph branch merge-base a b", ReadsGraph),
            ("omnigraph version", ReadsGraph),
            // Its help: `help …` names commands and runs none; `--help` alone. A command's own
            // `--help` is that command, a write for a write.
            ("omnigraph --help", ReadsGraph),
            ("omnigraph help", ReadsGraph),
            ("omnigraph help mutate", ReadsGraph),
            ("omnigraph help branch create", ReadsGraph),
            ("omnigraph query --help", ReadsGraph),
            ("omnigraph mutate --help", Writes),
            ("omnigraph branch create --help", Writes),
            ("omnigraph --help mutate", Does::Unknown),
            ("omnigraph help --stats out.json", Writes),
            ("omnigraph query -e 'x' --stats out.json", Writes),
            ("omnigraph query -e 'x' --stats=out.json", Writes),
            ("omnigraph branch list --claim", Writes),
            ("omnigraph mutate --target dev -e 'insert'", Writes),
            ("omnigraph branch create feature", Writes),
            ("omnigraph branch merge feature --into main", Writes),
            ("omnigraph schema apply schema.pg", Writes),
            ("omnigraph target add dev", Writes),
            ("omnigraph target remove dev", Writes),
            ("omnigraph commit publish abc", Writes),
            ("omnigraph blob put x", Writes),
            ("omnigraph load data.jsonl", Writes),
            // Known to the CLI, but what it does depends on its arguments: claimed by no one.
            ("omnigraph export --target dev", Does::Unknown),
            ("omnigraph schema plan schema.pg", Does::Unknown),
            ("omnigraph branch", Does::Unknown),
            // Options before the command: not the command a rule matches, so not claimed.
            ("omnigraph --target dev query -e 'x'", Does::Unknown),
            ("/usr/local/bin/omnigraph query -e 'x'", Does::Unknown),
            ("ls -la", Does::Unknown),
            ("rm -rf data", Does::Unknown),
            ("", Does::Unknown),
        ] {
            assert_eq!(does(line), said, "{line}");
        }
    }

    /// A line of several commands does the most any of them does: never "reads" when one of
    /// them writes or is one Studio cannot tell; and a line it cannot read whole is one it
    /// cannot tell.
    #[test]
    fn a_compound_command_says_the_most_any_part_does() {
        for (line, said) in [
            (
                "omnigraph-studio view && omnigraph-studio actions",
                ReadsStudio,
            ),
            ("omnigraph version; omnigraph-studio view", ReadsGraph),
            (
                "omnigraph query -e 'x' && omnigraph-studio do studio_graph::OpenType",
                ShowsInStudio,
            ),
            ("omnigraph query -e 'x' && omnigraph mutate -e 'y'", Writes),
            ("omnigraph-studio view | omnigraph target add x", Writes),
            ("omnigraph query -e 'x' | jq .", Does::Unknown),
            ("omnigraph query -e 'x' || rm -rf /", Does::Unknown),
            ("omnigraph query -e 'x'\nrm -rf /", Does::Unknown),
            ("omnigraph query -e 'x' > out.json", Does::Unknown),
            ("omnigraph query -e \"$(cat q.gq)\"", Does::Unknown),
            ("omnigraph query -e `cat q.gq`", Does::Unknown),
            ("omnigraph query $OPTIONS", Does::Unknown),
            ("omnigraph query -e 'x' &", Does::Unknown),
            ("(omnigraph query -e 'x')", Does::Unknown),
            ("omnigraph query *", Does::Unknown),
            ("omnigraph query -e 'unclosed", Does::Unknown),
            ("cd /tmp && omnigraph query -e 'x'", Does::Unknown),
            ("OMNIGRAPH_TARGET=x omnigraph query", Does::Unknown),
            // Quotes keep what they hold one word: a `;` or `|` in a query is no separator.
            ("omnigraph query -e 'a; b | c && d'", ReadsGraph),
            ("omnigraph query -e \"a; b\"", ReadsGraph),
            ("omnigraph \"query\" -e x", ReadsGraph),
        ] {
            assert_eq!(does(line), said, "{line}");
        }
    }

    /// What runs without asking is read from the same rows: none that writes, all of Studio's
    /// command, and each command of the CLI that only reads.
    #[test]
    fn what_runs_without_asking_is_what_changes_no_data() {
        let studio = COMMANDS
            .iter()
            .find(|row| row.program == "omnigraph-studio")
            .unwrap();
        assert_eq!(
            studio.unasked(),
            [UnaskedLine {
                line: "omnigraph-studio".to_owned(),
                alone: false
            }]
        );
        let cli = COMMANDS
            .iter()
            .find(|row| row.program == "omnigraph")
            .unwrap();
        let unasked = cli.unasked();
        for (commands, alone) in [(cli.commands, false), (cli.alone, true)] {
            for (command, said) in commands {
                let line = format!("omnigraph {command}");
                let unasked_line = UnaskedLine {
                    line: line.clone(),
                    alone,
                };
                assert_eq!(
                    unasked.contains(&unasked_line),
                    said.changes_no_data(),
                    "{line}"
                );
                assert_eq!(does(&line), *said, "{line}");
            }
        }
        let alone: Vec<&str> = unasked
            .iter()
            .filter(|command| command.alone)
            .map(|command| command.line.as_str())
            .collect();
        assert_eq!(alone, ["omnigraph --help"]);
        assert!(
            unasked
                .iter()
                .any(|command| command.line == "omnigraph query")
        );
        assert!(
            unasked
                .iter()
                .any(|command| command.line == "omnigraph help")
        );
        assert!(
            !unasked
                .iter()
                .any(|command| command.line.contains("target add"))
        );
    }
}
