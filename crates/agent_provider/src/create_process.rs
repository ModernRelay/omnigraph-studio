//! Studio's own `CreateProcessW`, for an agent's program on Windows ([`crate::supervise`]).
//!
//! Std's `Command` cannot pass a process-thread attribute list on stable Rust, and containment
//! needs two attributes:
//!
//! - `PROC_THREAD_ATTRIBUTE_JOB_LIST` creates the program inside its job, so there is no moment
//!   in which it is outside it. Std could only create it suspended and put it in its job
//!   afterwards, and Studio dying between the two left it suspended, never run.
//! - `PROC_THREAD_ATTRIBUTE_HANDLE_LIST` passes it its three standard handles and nothing else.
//!   Without the list a child inherits every inheritable handle Studio holds (the evaluation of
//!   Diri, 2026-12-16).
//!
//! Everything else is done as std 1.100 does it, so a program starts as it did through
//! `Command`: the program is found as std finds it (the child's PATH, Studio's own folder, the
//! system folders, then Studio's PATH, with `.exe` added to a bare name); a batch file runs
//! under `cmd.exe` with std's quoting; each argument is quoted as std quotes it; the environment
//! block holds one entry per name as Windows compares names, in Windows' order; and Studio's
//! ends of the pipes are overlapped, as std's `ChildStdin`, `ChildStdout` and `ChildStderr`
//! require. Adapted from Rust's standard library (`library/std/src/sys/process/windows.rs` and
//! `library/std/src/sys/args/windows.rs`, MIT OR Apache-2.0).
//!
//! A child's ends of its pipes are inheritable only from just before `CreateProcessW` until
//! they are closed just after it. A program Studio starts through std in that moment (std's
//! `Command` passes no list) could inherit them too, as with std's own spawn.

use std::cmp::Ordering;
use std::collections::BTreeMap;
use std::ffi::{OsStr, OsString, c_void};
use std::hash::{BuildHasher as _, Hasher as _};
use std::io;
use std::os::windows::ffi::{OsStrExt as _, OsStringExt as _};
use std::os::windows::io::{AsRawHandle as _, FromRawHandle as _, OwnedHandle};
use std::path::{Path, PathBuf};
use std::process::{ChildStderr, ChildStdin, ChildStdout};
use std::ptr;
use std::sync::atomic::{AtomicU64, Ordering as AtomicOrdering};

use windows_sys::Win32::Foundation::{
    ERROR_ACCESS_DENIED, ERROR_INSUFFICIENT_BUFFER, GENERIC_READ, GENERIC_WRITE, HANDLE,
    HANDLE_FLAG_INHERIT, INVALID_HANDLE_VALUE, SetHandleInformation,
};
use windows_sys::Win32::Globalization::{CSTR_EQUAL, CSTR_LESS_THAN, CompareStringOrdinal};
use windows_sys::Win32::Storage::FileSystem::{
    CreateFileW, FILE_FLAG_FIRST_PIPE_INSTANCE, FILE_FLAG_OVERLAPPED, FILE_READ_ATTRIBUTES,
    GetFileAttributesW, GetFullPathNameW, INVALID_FILE_ATTRIBUTES, OPEN_EXISTING,
    PIPE_ACCESS_INBOUND, PIPE_ACCESS_OUTBOUND,
};
use windows_sys::Win32::System::Pipes::{
    CreateNamedPipeW, PIPE_READMODE_BYTE, PIPE_REJECT_REMOTE_CLIENTS, PIPE_TYPE_BYTE, PIPE_WAIT,
};
use windows_sys::Win32::System::SystemInformation::{GetSystemDirectoryW, GetWindowsDirectoryW};
use windows_sys::Win32::System::Threading::{
    CREATE_UNICODE_ENVIRONMENT, CreateProcessW, DeleteProcThreadAttributeList,
    EXTENDED_STARTUPINFO_PRESENT, GetCurrentProcessId, InitializeProcThreadAttributeList,
    LPPROC_THREAD_ATTRIBUTE_LIST, PROC_THREAD_ATTRIBUTE_HANDLE_LIST,
    PROC_THREAD_ATTRIBUTE_JOB_LIST, PROCESS_INFORMATION, STARTF_USESTDHANDLES, STARTUPINFOEXW,
    STARTUPINFOW, UpdateProcThreadAttribute,
};

use crate::supervise::Invocation;

/// A program created inside its job and running: its process, and Studio's ends of its pipes.
pub(crate) struct Created {
    pub process: OwnedHandle,
    pub stdin: ChildStdin,
    pub stdout: ChildStdout,
    pub stderr: ChildStderr,
}

/// Creates `invocation`'s program inside `job`, running, with pipes for its standard input,
/// output and error and no other handle of Studio's. Every handle made on the way is closed on
/// every path; nothing is created unless every step before `CreateProcessW` succeeded, and
/// nothing after it can fail.
pub(crate) fn create(invocation: &Invocation, job: &OwnedHandle) -> io::Result<Created> {
    let program = resolve(&invocation.program, child_path(&invocation.env))?;
    let (application, mut command_line) = if is_batch_file(&program)? {
        (
            command_prompt()?,
            batch_command_line(&program, &invocation.args)?,
        )
    } else {
        (
            program,
            command_line(&invocation.program, &invocation.args)?,
        )
    };
    command_line.push(0);
    let environment = environment_block(&invocation.env)?;
    let folder = invocation.cwd.as_deref().map(folder).transpose()?;

    let (stdin, their_stdin) = pipe(false)?;
    let (stdout, their_stdout) = pipe(true)?;
    let (stderr, their_stderr) = pipe(true)?;
    // What the attribute list points at: it holds their addresses, not copies, until
    // `CreateProcessW` has read them, so they live, unmoved, until then.
    let jobs: [HANDLE; 1] = [job.as_raw_handle()];
    let inherited: [HANDLE; 3] = [
        their_stdin.as_raw_handle(),
        their_stdout.as_raw_handle(),
        their_stderr.as_raw_handle(),
    ];
    let mut attributes = Attributes::new(2)?;
    // SAFETY: `jobs` and `inherited` outlive `attributes` and are not moved.
    unsafe {
        attributes.set(PROC_THREAD_ATTRIBUTE_JOB_LIST, &jobs)?;
        attributes.set(PROC_THREAD_ATTRIBUTE_HANDLE_LIST, &inherited)?;
    }
    for handle in inherited {
        // A handle on the list must be inheritable; it is closed just after the program is
        // created, and only the program, through the list, inherits it.
        // SAFETY: a live handle of ours.
        if unsafe { SetHandleInformation(handle, HANDLE_FLAG_INHERIT, HANDLE_FLAG_INHERIT) } == 0 {
            return Err(io::Error::last_os_error());
        }
    }

    // SAFETY: zeroed is a valid STARTUPINFOEXW; every field set below is.
    let mut startup: STARTUPINFOEXW = unsafe { std::mem::zeroed() };
    startup.StartupInfo.cb = std::mem::size_of::<STARTUPINFOEXW>() as u32;
    startup.StartupInfo.dwFlags = STARTF_USESTDHANDLES;
    startup.StartupInfo.hStdInput = inherited[0];
    startup.StartupInfo.hStdOutput = inherited[1];
    startup.StartupInfo.hStdError = inherited[2];
    startup.lpAttributeList = attributes.list();
    // SAFETY: zeroed is a valid out value.
    let mut created: PROCESS_INFORMATION = unsafe { std::mem::zeroed() };
    // SAFETY: every pointer is to a live, NUL-terminated buffer or structure of ours; the
    // command line is writable, as `CreateProcessW` requires.
    let made = unsafe {
        CreateProcessW(
            application.as_ptr(),
            command_line.as_mut_ptr(),
            ptr::null(),
            ptr::null(),
            1,
            CREATE_UNICODE_ENVIRONMENT | EXTENDED_STARTUPINFO_PRESENT,
            environment.as_ptr().cast(),
            folder
                .as_ref()
                .map_or(ptr::null(), |folder| folder.as_ptr()),
            (&raw const startup).cast::<STARTUPINFOW>(),
            &mut created,
        )
    };
    if made == 0 {
        return Err(io::Error::last_os_error());
    }
    // SAFETY: `CreateProcessW` gave both handles to us alone.
    let (process, _thread) = unsafe {
        (
            OwnedHandle::from_raw_handle(created.hProcess),
            OwnedHandle::from_raw_handle(created.hThread),
        )
    };
    Ok(Created {
        process,
        stdin: ChildStdin::from(stdin),
        stdout: ChildStdout::from(stdout),
        stderr: ChildStderr::from(stderr),
    })
}

/// Whether this Windows creates a program inside a job (`PROC_THREAD_ATTRIBUTE_JOB_LIST`,
/// Windows 10 and later), or why not: local agents are refused where it cannot, rather than
/// started outside their job.
pub(crate) fn supported() -> Result<(), &'static str> {
    const NO: &str = "Local agents need Windows 10 or later: this Windows cannot start an agent \
                      inside the job that ends what it starts.";
    let Ok(mut attributes) = Attributes::new(1) else {
        return Err(NO);
    };
    let job: [HANDLE; 1] = [ptr::null_mut()];
    // SAFETY: `job` outlives `attributes`; the list is never used to create anything.
    unsafe { attributes.set(PROC_THREAD_ATTRIBUTE_JOB_LIST, &job) }.map_err(|_| NO)
}

/// A process-thread attribute list, deleted when dropped.
struct Attributes {
    /// The list's storage, aligned as a pointer.
    buffer: Vec<usize>,
}

impl Attributes {
    fn new(count: u32) -> io::Result<Self> {
        let mut size = 0;
        // SAFETY: asks only for the size: a null list.
        let sized =
            unsafe { InitializeProcThreadAttributeList(ptr::null_mut(), count, 0, &mut size) };
        let error = io::Error::last_os_error();
        if sized == 0 && error.raw_os_error() != Some(ERROR_INSUFFICIENT_BUFFER as i32) {
            return Err(error);
        }
        let mut buffer = vec![0usize; size.div_ceil(std::mem::size_of::<usize>())];
        // SAFETY: `buffer` holds at least `size` bytes, aligned.
        if unsafe {
            InitializeProcThreadAttributeList(buffer.as_mut_ptr().cast(), count, 0, &mut size)
        } == 0
        {
            return Err(io::Error::last_os_error());
        }
        Ok(Self { buffer })
    }

    fn list(&mut self) -> LPPROC_THREAD_ATTRIBUTE_LIST {
        self.buffer.as_mut_ptr().cast()
    }

    /// Sets `attribute` to the handles `value`.
    ///
    /// # Safety
    /// `value` must stay where it is, alive, while the list is used.
    unsafe fn set(&mut self, attribute: u32, value: &[HANDLE]) -> io::Result<()> {
        // SAFETY: the list was initialized; `value` is the caller's to keep alive.
        let set = unsafe {
            UpdateProcThreadAttribute(
                self.list(),
                0,
                attribute as usize,
                value.as_ptr().cast::<c_void>(),
                std::mem::size_of_val(value),
                ptr::null_mut(),
                ptr::null(),
            )
        };
        if set == 0 {
            return Err(io::Error::last_os_error());
        }
        Ok(())
    }
}

impl Drop for Attributes {
    fn drop(&mut self) {
        // SAFETY: initialized in `new`.
        unsafe { DeleteProcThreadAttributeList(self.list()) };
    }
}

/// A pipe between Studio and its child: Studio's end, overlapped (std's child pipes read and
/// write it with alertable I/O), and the child's, synchronous, as a console handle is, not yet
/// inheritable. `ours_readable`: Studio reads (the child's output) rather than writes (its
/// input). The pipe has a name no one can guess and one instance, made by Studio
/// (`FILE_FLAG_FIRST_PIPE_INSTANCE`), local only; should anyone else connect to it first, the
/// child's end cannot be opened and the start fails.
fn pipe(ours_readable: bool) -> io::Result<(OwnedHandle, OwnedHandle)> {
    const CAPACITY: u32 = 64 * 1024;
    const TRIES: usize = 8;
    static NEXT: AtomicU64 = AtomicU64::new(0);
    let mut tries = 0;
    loop {
        let nonce = std::hash::RandomState::new().build_hasher().finish();
        let name = wide(OsStr::new(&format!(
            r"\\.\pipe\omnigraph-studio-agent-{}-{}-{nonce:016x}",
            // SAFETY: takes nothing.
            unsafe { GetCurrentProcessId() },
            NEXT.fetch_add(1, AtomicOrdering::Relaxed),
        )))?;
        let access = if ours_readable {
            PIPE_ACCESS_INBOUND
        } else {
            PIPE_ACCESS_OUTBOUND
        };
        // SAFETY: a NUL-terminated name; no security attributes: not inheritable.
        let ours = unsafe {
            CreateNamedPipeW(
                name.as_ptr(),
                access | FILE_FLAG_FIRST_PIPE_INSTANCE | FILE_FLAG_OVERLAPPED,
                PIPE_TYPE_BYTE | PIPE_READMODE_BYTE | PIPE_WAIT | PIPE_REJECT_REMOTE_CLIENTS,
                1,
                CAPACITY,
                CAPACITY,
                0,
                ptr::null(),
            )
        };
        if ours == INVALID_HANDLE_VALUE {
            let error = io::Error::last_os_error();
            tries += 1;
            // The name is taken: another, unlikely as that is.
            if error.raw_os_error() == Some(ERROR_ACCESS_DENIED as i32) && tries < TRIES {
                continue;
            }
            return Err(error);
        }
        // SAFETY: just made, ours alone.
        let ours = unsafe { OwnedHandle::from_raw_handle(ours) };
        let access = if ours_readable {
            GENERIC_WRITE | FILE_READ_ATTRIBUTES
        } else {
            GENERIC_READ
        };
        // SAFETY: a NUL-terminated name; no security attributes: not inheritable.
        let theirs = unsafe {
            CreateFileW(
                name.as_ptr(),
                access,
                0,
                ptr::null(),
                OPEN_EXISTING,
                0,
                ptr::null_mut(),
            )
        };
        if theirs == INVALID_HANDLE_VALUE {
            return Err(io::Error::last_os_error());
        }
        // SAFETY: just opened, ours alone.
        return Ok((ours, unsafe { OwnedHandle::from_raw_handle(theirs) }));
    }
}

/// `text` as UTF-16, NUL-terminated; an error if it holds a NUL.
fn wide(text: &OsStr) -> io::Result<Vec<u16>> {
    let mut wide = no_nuls(text)?;
    wide.push(0);
    Ok(wide)
}

/// `text` as UTF-16, not terminated; an error if it holds a NUL.
fn no_nuls(text: &OsStr) -> io::Result<Vec<u16>> {
    let wide: Vec<u16> = text.encode_wide().collect();
    if wide.contains(&0) {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "nul byte found in provided data",
        ));
    }
    Ok(wide)
}

/// What a Windows call that fills a buffer gives (`GetSystemDirectoryW` and its kind: the
/// length written, or the size needed when the buffer is too small, or 0 on failure), without
/// its NUL.
fn filled(fill: impl Fn(*mut u16, u32) -> u32) -> io::Result<Vec<u16>> {
    let mut buffer = vec![0u16; 512];
    loop {
        let length = fill(buffer.as_mut_ptr(), buffer.len() as u32) as usize;
        if length == 0 {
            return Err(io::Error::last_os_error());
        }
        if length < buffer.len() {
            buffer.truncate(length);
            return Ok(buffer);
        }
        buffer.resize(length + 1, 0);
    }
}

/// The value of PATH in `env`, by Windows' comparison of names.
fn child_path(env: &BTreeMap<OsString, OsString>) -> Option<&OsStr> {
    env.iter()
        .find(|(name, _)| {
            name.to_str()
                .is_some_and(|name| name.eq_ignore_ascii_case("PATH"))
        })
        .map(|(_, value)| value.as_os_str())
}

/// Finds `program` as std does (`resolve_exe`): a path is taken as it is, with `.exe` added when
/// that names a file; a bare name is looked for, with `.exe` added when it has no extension, in
/// the child's PATH, Studio's own folder, the system folders, then Studio's PATH. The path
/// found, NUL-terminated.
fn resolve(program: &OsStr, child_path: Option<&OsStr>) -> io::Result<Vec<u16>> {
    let bytes = program.as_encoded_bytes();
    if bytes.is_empty() || matches!(bytes.last(), Some(b'/' | b'\\')) {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "program path has no file name",
        ));
    }
    let has_exe = bytes.len() >= 4 && bytes[bytes.len() - 4..].eq_ignore_ascii_case(b".exe");
    if bytes.iter().any(|byte| matches!(byte, b'/' | b'\\')) {
        if has_exe {
            return wide(program);
        }
        let mut with_exe = program.to_owned();
        with_exe.push(".exe");
        return Ok(exists(Path::new(&with_exe)).unwrap_or(wide(program)?));
    }
    no_nuls(program)?;
    let has_extension = bytes.contains(&b'.');
    let candidate = |folder: PathBuf| {
        let mut path = folder.join(program);
        if !has_extension {
            path.set_extension("exe");
        }
        exists(&path)
    };
    let in_path = |path: &OsStr| {
        std::env::split_paths(path)
            .filter(|folder| !folder.as_os_str().is_empty())
            .find_map(candidate)
    };
    let found = child_path
        .and_then(in_path)
        .or_else(|| {
            let mut folder = std::env::current_exe().ok()?;
            folder.pop();
            candidate(folder)
        })
        .or_else(|| {
            // SAFETY: the buffer and its size are `filled`'s.
            let system = filled(|buffer, size| unsafe { GetSystemDirectoryW(buffer, size) });
            candidate(PathBuf::from(OsString::from_wide(&system.ok()?)))
        })
        .or_else(|| {
            // SAFETY: the buffer and its size are `filled`'s.
            let windows = filled(|buffer, size| unsafe { GetWindowsDirectoryW(buffer, size) });
            candidate(PathBuf::from(OsString::from_wide(&windows.ok()?)))
        })
        .or_else(|| in_path(&std::env::var_os("PATH")?));
    found.ok_or_else(|| io::Error::new(io::ErrorKind::NotFound, "program not found"))
}

/// `path`, NUL-terminated, when something is there (not following a link, as std does).
fn exists(path: &Path) -> Option<Vec<u16>> {
    let path = wide(path.as_os_str()).ok()?;
    // SAFETY: a NUL-terminated path.
    (unsafe { GetFileAttributesW(path.as_ptr()) } != INVALID_FILE_ATTRIBUTES).then_some(path)
}

/// Whether the NUL-terminated `program` is a batch file, by the name Windows resolves it to
/// (trailing dots and spaces dropped), as std decides it.
fn is_batch_file(program: &[u16]) -> io::Result<bool> {
    let verbatim =
        program.starts_with(&wide_ascii(r"\\?\")) || program.starts_with(&wide_ascii(r"\??\"));
    let name = if verbatim {
        program[..program.len() - 1].to_vec()
    } else {
        // SAFETY: a NUL-terminated path; the buffer and its size are `filled`'s.
        filled(|buffer, size| unsafe {
            GetFullPathNameW(program.as_ptr(), size, buffer, ptr::null_mut())
        })?
    };
    let ending = name.len().checked_sub(4).map(|at| &name[at..]);
    Ok(ending.is_some_and(|ending| {
        let ending = String::from_utf16_lossy(ending).to_ascii_lowercase();
        ending == ".bat" || ending == ".cmd"
    }))
}

fn wide_ascii(text: &str) -> Vec<u16> {
    text.encode_utf16().collect()
}

/// `cmd.exe` in the system folder, NUL-terminated: what runs a batch file.
fn command_prompt() -> io::Result<Vec<u16>> {
    // SAFETY: the buffer and its size are `filled`'s.
    let mut system = filled(|buffer, size| unsafe { GetSystemDirectoryW(buffer, size) })?;
    system.extend(r"\cmd.exe".encode_utf16().chain([0]));
    Ok(system)
}

/// The command line std gives a program (`make_command_line`): the program as named, quoted,
/// then each argument quoted as `CommandLineToArgvW` reads it back. Not terminated.
fn command_line(program: &OsStr, args: &[OsString]) -> io::Result<Vec<u16>> {
    let mut line = vec![u16::from(b'"')];
    line.extend(no_nuls(program)?);
    line.push(u16::from(b'"'));
    for arg in args {
        line.push(u16::from(b' '));
        append_arg(&mut line, arg)?;
    }
    Ok(line)
}

/// One argument as std's `append_arg` writes it: quoted when it is empty or holds a space or a
/// tab, with the backslashes before a quote doubled and the quote escaped.
fn append_arg(line: &mut Vec<u16>, arg: &OsStr) -> io::Result<()> {
    let wide = no_nuls(arg)?;
    let quote = wide.is_empty()
        || wide
            .iter()
            .any(|&unit| unit == u16::from(b' ') || unit == u16::from(b'\t'));
    if quote {
        line.push(u16::from(b'"'));
    }
    let mut backslashes = 0;
    for unit in wide {
        if unit == u16::from(b'\\') {
            backslashes += 1;
        } else {
            if unit == u16::from(b'"') {
                line.extend(std::iter::repeat_n(u16::from(b'\\'), backslashes + 1));
            }
            backslashes = 0;
        }
        line.push(unit);
    }
    if quote {
        line.extend(std::iter::repeat_n(u16::from(b'\\'), backslashes));
        line.push(u16::from(b'"'));
    }
    Ok(())
}

/// The command line std gives `cmd.exe` to run the batch file `script` (NUL-terminated) with
/// `args` (`make_bat_command_line`): every argument `cmd.exe` could read as more than text is
/// quoted, `%` cannot expand a variable, and a line break is refused.
fn batch_command_line(script: &[u16], args: &[OsString]) -> io::Result<Vec<u16>> {
    let mut line = wide_ascii("cmd.exe /e:ON /v:OFF /d /c \"");
    line.push(u16::from(b'"'));
    let script = script.strip_suffix(&[0]).unwrap_or(script);
    if script.contains(&u16::from(b'"')) || script.last() == Some(&u16::from(b'\\')) {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "Windows file names may not contain `\"` or end with `\\`",
        ));
    }
    line.extend_from_slice(script);
    line.push(u16::from(b'"'));
    for arg in args {
        line.push(u16::from(b' '));
        if arg
            .as_encoded_bytes()
            .iter()
            .any(|byte| matches!(byte, b'\r' | b'\n'))
        {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "batch file arguments are invalid",
            ));
        }
        append_batch_arg(&mut line, arg)?;
    }
    line.push(u16::from(b'"'));
    Ok(line)
}

/// One argument to a batch file as std's `append_bat_arg` writes it.
fn append_batch_arg(line: &mut Vec<u16>, arg: &OsStr) -> io::Result<()> {
    const UNQUOTED: &str = r"#$*+-./:?@\_";
    let wide = no_nuls(arg)?;
    let quote = wide.is_empty()
        || wide.last() == Some(&u16::from(b'\\'))
        || char::decode_utf16(wide.iter().copied())
            .flatten()
            .any(|code| {
                (code.is_ascii() && !(code.is_ascii_alphanumeric() || UNQUOTED.contains(code)))
                    || code.is_control()
            });
    if quote {
        line.push(u16::from(b'"'));
    }
    let mut backslashes = 0;
    for unit in wide {
        if unit == u16::from(b'\\') {
            backslashes += 1;
        } else {
            if unit == u16::from(b'"') {
                line.extend(std::iter::repeat_n(u16::from(b'\\'), backslashes));
                line.push(u16::from(b'"'));
            } else if unit == u16::from(b'%') || unit == u16::from(b'\r') {
                // `%%cd:~,%`: an empty substring of a variable that always exists, so what
                // follows is never expanded as one.
                line.extend(wide_ascii("%%cd:~,"));
            }
            backslashes = 0;
        }
        line.push(unit);
    }
    if quote {
        line.extend(std::iter::repeat_n(u16::from(b'\\'), backslashes));
        line.push(u16::from(b'"'));
    }
    Ok(())
}

/// Windows' order of two names, which ignores case (`CompareStringOrdinal`), as std's `EnvKey`
/// compares them.
fn compare_names(a: &[u16], b: &[u16]) -> Ordering {
    // SAFETY: two buffers of the lengths given.
    let compared =
        unsafe { CompareStringOrdinal(a.as_ptr(), a.len() as i32, b.as_ptr(), b.len() as i32, 1) };
    match compared {
        CSTR_LESS_THAN => Ordering::Less,
        CSTR_EQUAL => Ordering::Equal,
        0 => a.cmp(b),
        _ => Ordering::Greater,
    }
}

/// The environment block of `env` as std builds it: one `name=value` per name as Windows
/// compares names (the first spelling and the last value, as std's `EnvKey` map keeps them),
/// sorted in that order, each NUL-terminated, and a NUL after the last.
fn environment_block(env: &BTreeMap<OsString, OsString>) -> io::Result<Vec<u16>> {
    let mut entries: Vec<(Vec<u16>, &OsStr)> = Vec::new();
    for (name, value) in env {
        let name = no_nuls(name)?;
        match entries.binary_search_by(|(kept, _)| compare_names(kept, &name)) {
            Ok(at) => entries[at].1 = value,
            Err(at) => entries.insert(at, (name, value)),
        }
    }
    let mut block = Vec::new();
    if entries.is_empty() {
        block.push(0);
    }
    for (name, value) in entries {
        block.extend(name);
        block.push(u16::from(b'='));
        block.extend(no_nuls(value)?);
        block.push(0);
    }
    block.push(0);
    Ok(block)
}

/// `folder` as the current folder of a new process takes it, NUL-terminated: without the
/// verbatim prefix (`\\?\`) a canonical path carries, which a current folder does not accept,
/// where dropping it names the same folder, as std does (`make_dirp`).
fn folder(folder: &Path) -> io::Result<Vec<u16>> {
    let path = wide(folder.as_os_str())?;
    let unc = wide_ascii(r"\\?\UNC\");
    let verbatim = wide_ascii(r"\\?\");
    let plain = if path.starts_with(&unc) {
        let mut plain = wide_ascii(r"\\");
        plain.extend_from_slice(&path[unc.len()..]);
        plain
    } else if path.starts_with(&verbatim) {
        path[verbatim.len()..].to_vec()
    } else {
        return Ok(path);
    };
    // SAFETY: a NUL-terminated path; the buffer and its size are `filled`'s.
    let full = filled(|buffer, size| unsafe {
        GetFullPathNameW(plain.as_ptr(), size, buffer, ptr::null_mut())
    });
    Ok(match full {
        Ok(full) if full == plain[..plain.len() - 1] => plain,
        _ => path,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn text(wide: &[u16]) -> String {
        String::from_utf16(wide).unwrap()
    }

    /// The block holds one entry per name as Windows compares names, the first spelling with
    /// the last value, sorted by name ignoring case, as `CreateProcessW` requires and std's
    /// `Command` builds it: `A`, `b`, `PATH`, not the byte order `A`, `PATH`, `b`.
    #[test]
    fn the_environment_block_is_as_std_builds_it() {
        let env: BTreeMap<OsString, OsString> = [
            ("b", "x"),
            ("Path", "second"),
            ("PATH", "first"),
            ("A", "y"),
        ]
        .into_iter()
        .map(|(name, value)| (OsString::from(name), OsString::from(value)))
        .collect();
        assert_eq!(
            text(&environment_block(&env).unwrap()),
            "A=y\0b=x\0PATH=second\0\0"
        );
        assert_eq!(text(&environment_block(&BTreeMap::new()).unwrap()), "\0\0");
    }

    /// Arguments read back by `CommandLineToArgvW` as they were given.
    #[test]
    fn arguments_are_quoted_as_std_quotes_them() {
        let args: Vec<OsString> = ["plain", "two words", "", r#"say "hi""#, r"ends\"]
            .into_iter()
            .map(OsString::from)
            .collect();
        assert_eq!(
            text(&command_line(OsStr::new("claude"), &args).unwrap()),
            r#""claude" plain "two words" "" "say \"hi\"" ends\"#
        );
        assert_eq!(
            text(
                &batch_command_line(
                    &wide_ascii("C:\\a\\b.cmd\0"),
                    &[OsString::from("50%"), OsString::from("--version")]
                )
                .unwrap()
            ),
            r#"cmd.exe /e:ON /v:OFF /d /c ""C:\a\b.cmd" "50%%cd:~,%" --version""#
        );
    }

    #[test]
    fn a_bare_name_is_found_as_std_finds_it() {
        let found = resolve(OsStr::new("cmd"), None).unwrap();
        assert!(text(&found).to_ascii_lowercase().ends_with("\\cmd.exe\0"));
        assert!(resolve(OsStr::new("no-such-program-anywhere"), None).is_err());
    }

    #[test]
    fn this_windows_creates_a_program_inside_its_job() {
        assert_eq!(supported(), Ok(()));
    }
}
