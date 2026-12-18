//! Who runs the client (spec 055, What the person sees): the name a `do` call carries as `caller`,
//! which Studio's status bar shows beside the action. A caller names itself with `--caller`, or
//! with `OMNIGRAPH_STUDIO_CALLER` in its environment, as a program that starts agents can set for
//! them (Studio's agent panel names itself "Agent panel" so). Otherwise the client names the
//! program that ran it: its parent process, past the shells and wrappers between (`bash -c`,
//! `env`), so a coding agent that runs commands through a shell is named, not its shell.
//!
//! The name is a label. Studio shows it and uses it for nothing else, since any program can say
//! it is any other.

/// The variable a program sets to name the clients it starts.
pub const ENV: &str = "OMNIGRAPH_STUDIO_CALLER";

/// Programs that pass a command through rather than being the one that asks: shells, and the
/// wrappers a command is run under. The caller is the first process above the client not in it.
pub const PASSED_THROUGH: &[&str] = &[
    "sh",
    "bash",
    "zsh",
    "fish",
    "dash",
    "ksh",
    "mksh",
    "tcsh",
    "csh",
    "nu",
    "elvish",
    "xonsh",
    "pwsh",
    "powershell",
    "cmd",
    "env",
    "sudo",
    "doas",
    "timeout",
    "nohup",
    "xargs",
    "time",
    "script",
    "login",
];

/// How many processes above the client are looked at.
const DEPTH: usize = 6;

/// The client's name: `flag`, else `env`, else the program that ran it; none when none is known,
/// which Studio shows as "A program".
pub fn name(flag: Option<&str>, env: Option<String>) -> Option<String> {
    let given = |name: Option<String>| name.filter(|name| !name.trim().is_empty());
    given(flag.map(str::to_owned))
        .or_else(|| given(env))
        .or_else(|| program(ancestors()))
}

/// The first of `names`, nearest first, that is not passed through: a process's file name
/// without its path or `.exe`.
pub fn program(names: impl IntoIterator<Item = String>) -> Option<String> {
    names
        .into_iter()
        .map(|name| {
            let file = name.rsplit(['/', '\\']).next().unwrap_or(&name).to_owned();
            match file.len().checked_sub(4) {
                Some(at) if file[at..].eq_ignore_ascii_case(".exe") => file[..at].to_owned(),
                _ => file,
            }
        })
        .filter(|name| !name.trim().is_empty())
        .find(|name| {
            let bare = name.trim_start_matches('-').to_ascii_lowercase();
            !PASSED_THROUGH.contains(&bare.as_str())
        })
}

/// The names of the processes above this one, its parent first.
fn ancestors() -> Vec<String> {
    let mut names = Vec::new();
    let mut pid = parent_of(std::process::id());
    while let Some(at) = pid.filter(|pid| *pid > 1) {
        if names.len() >= DEPTH {
            break;
        }
        let Some((name, parent)) = process(at) else {
            break;
        };
        names.push(name);
        pid = Some(parent);
    }
    names
}

fn parent_of(pid: u32) -> Option<u32> {
    process(pid).map(|(_, parent)| parent)
}

/// A process's name and its parent's id, from `/proc`.
#[cfg(target_os = "linux")]
fn process(pid: u32) -> Option<(String, u32)> {
    let stat = std::fs::read_to_string(format!("/proc/{pid}/stat")).ok()?;
    // `pid (name) state ppid …`: the name may hold spaces and parentheses.
    let open = stat.find('(')?;
    let close = stat.rfind(')')?;
    let name = stat.get(open + 1..close)?.to_owned();
    let parent = stat
        .get(close + 1..)?
        .split_whitespace()
        .nth(1)?
        .parse()
        .ok()?;
    Some((name, parent))
}

/// A process's name and its parent's id, from `ps`.
#[cfg(all(unix, not(target_os = "linux")))]
fn process(pid: u32) -> Option<(String, u32)> {
    let out = std::process::Command::new("ps")
        .args(["-o", "ppid=", "-o", "comm=", "-p", &pid.to_string()])
        .output()
        .ok()?;
    let text = String::from_utf8_lossy(&out.stdout);
    let (parent, name) = text.trim().split_once(char::is_whitespace)?;
    Some((name.trim().to_owned(), parent.trim().parse().ok()?))
}

/// A process's name and its parent's id, from a snapshot of the system's processes.
#[cfg(windows)]
fn process(pid: u32) -> Option<(String, u32)> {
    use windows_sys::Win32::Foundation::{CloseHandle, INVALID_HANDLE_VALUE};
    use windows_sys::Win32::System::Diagnostics::ToolHelp::{
        CreateToolhelp32Snapshot, PROCESSENTRY32W, Process32FirstW, Process32NextW,
        TH32CS_SNAPPROCESS,
    };
    // SAFETY: the snapshot handle is checked before use and closed once; each entry is written
    // by the system into a value of the size it is told.
    unsafe {
        let snapshot = CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0);
        if snapshot == INVALID_HANDLE_VALUE {
            return None;
        }
        let mut entry = PROCESSENTRY32W {
            dwSize: std::mem::size_of::<PROCESSENTRY32W>() as u32,
            ..Default::default()
        };
        let mut found = None;
        let mut more = Process32FirstW(snapshot, &mut entry) != 0;
        while more {
            if entry.th32ProcessID == pid {
                let len = entry
                    .szExeFile
                    .iter()
                    .position(|unit| *unit == 0)
                    .unwrap_or(entry.szExeFile.len());
                let name = String::from_utf16_lossy(&entry.szExeFile[..len]);
                found = Some((name, entry.th32ParentProcessID));
                break;
            }
            more = Process32NextW(snapshot, &mut entry) != 0;
        }
        CloseHandle(snapshot);
        found
    }
}

#[cfg(not(any(unix, windows)))]
fn process(_: u32) -> Option<(String, u32)> {
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The caller is the first program above the client that is not a shell or a wrapper.
    #[test]
    fn the_caller_is_the_program_past_its_shells() {
        let names = |list: &[&str]| {
            list.iter()
                .map(|name| (*name).to_owned())
                .collect::<Vec<_>>()
        };
        assert_eq!(
            program(names(&["bash", "-zsh", "claude", "launchd"])).as_deref(),
            Some("claude")
        );
        assert_eq!(
            program(names(&["/usr/bin/env", "/Users/a/.local/bin/codex"])).as_deref(),
            Some("codex")
        );
        assert_eq!(
            program(names(&["pwsh.exe", "Cursor.EXE"])).as_deref(),
            Some("Cursor")
        );
        assert_eq!(program(names(&["sh", "bash"])), None);
    }

    /// A name given wins over the environment's, which wins over the program found.
    #[test]
    fn a_name_given_wins() {
        assert_eq!(
            name(Some("my script"), Some("Agent panel".into())).as_deref(),
            Some("my script")
        );
        assert_eq!(
            name(None, Some("Agent panel".into())).as_deref(),
            Some("Agent panel")
        );
        assert_eq!(
            name(Some("  "), Some("Agent panel".into())).as_deref(),
            Some("Agent panel")
        );
    }

    /// This test's own process has a parent, which the client can name. Linux only: elsewhere the
    /// lookup starts a process (`ps`), and a process started while another test holds the control
    /// socket's lock (`flock`) shares that lock until it runs, which that test reads as another
    /// Studio holding it.
    #[cfg(target_os = "linux")]
    #[test]
    fn this_process_has_a_parent() {
        assert!(parent_of(std::process::id()).is_some());
    }
}
