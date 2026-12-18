//! Writing Studio's files so a crash or a full disk never leaves one empty or half written: the
//! new contents go to a temporary file beside the target, which is synced and then renamed over
//! it. A rename within one directory replaces the file in one step, so a reader sees the old
//! file or the new one.

use std::io::Write as _;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

static NEXT: AtomicU64 = AtomicU64::new(0);

/// Who may read a written file.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Access {
    /// Only the person: Studio's own state. On Unix the file is created `0600`; on Windows it
    /// is created with a protected access list of one entry, the person's own account, so it
    /// takes nothing from its folder's list (third review of PR #232, finding 14). Either way
    /// it is private from the call that creates it, and a rename keeps it so.
    Private,
    /// As the file was, or as a new file is by default: a file the person chose.
    Keep,
}

/// One write waiting its turn, a read, edit and write of one file ([`run_in_turn`]), or a mark
/// that everything asked for before it is done.
enum Job {
    Write(PathBuf, Vec<u8>, Access),
    Run(Box<dyn FnOnce() + Send>),
    Done(std::sync::mpsc::Sender<()>),
}

/// The thread Studio's own state files are written on, one at a time in the order asked: a
/// sync to disk can take tens of milliseconds, too long for the main thread, and a later save of
/// a file must never land before an earlier one.
fn writer() -> &'static std::sync::mpsc::Sender<Job> {
    static WRITER: std::sync::OnceLock<std::sync::mpsc::Sender<Job>> = std::sync::OnceLock::new();
    WRITER.get_or_init(|| {
        let (jobs, queue) = std::sync::mpsc::channel::<Job>();
        std::thread::Builder::new()
            .name("studio-writes".into())
            .spawn(move || {
                for job in queue {
                    // One job that panics is said in the log and the next runs: it must not
                    // stop every later save.
                    let ran =
                        std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| match job {
                            // Said in the log, by its path only: a full disk would otherwise stop
                            // every save without a word.
                            Job::Write(path, contents, access) => {
                                if let Err(error) = write_atomic(&path, &contents, access) {
                                    log::warn!(
                                        "Studio could not write {}: {error}",
                                        path.display()
                                    );
                                }
                            }
                            Job::Run(run) => run(),
                            Job::Done(done) => {
                                done.send(()).ok();
                            }
                        }));
                    if ran.is_err() {
                        log::error!("A write of Studio's files stopped with a panic");
                    }
                }
            })
            .expect("the write thread starts");
        jobs
    })
}

/// [`write_atomic`] on the write thread, after every write asked for before it. What fails is
/// left as it was, as a failed [`write_atomic`] leaves it.
pub fn write_atomic_in_turn(path: PathBuf, contents: Vec<u8>, access: Access) {
    writer().send(Job::Write(path, contents, access)).ok();
}

/// Runs `job` on the write thread, after every write asked for before it: a read, edit and
/// write of a file that must not interleave with another's, or what follows writes landing.
pub fn run_in_turn(job: impl FnOnce() + Send + 'static) {
    writer().send(Job::Run(Box::new(job))).ok();
}

/// Waits until every write asked for so far is done: at quit, a few seconds at most, so the last
/// state is on disk without holding the quit up. Every quit handler that writes waits, one
/// after another, so the calls share one deadline, set by the first: a write that hangs holds
/// the quit up once, not once per window. In a test build, each call as long as a loaded
/// machine takes: every test in the process shares the one write thread, and a test that reads
/// a file back after a capped wait could read it before its own write lands.
pub fn writes_done() {
    static DEADLINE: std::sync::OnceLock<std::time::Instant> = std::sync::OnceLock::new();
    let wait = if cfg!(any(test, feature = "test-support")) {
        std::time::Duration::from_secs(120)
    } else {
        left_until(&DEADLINE, std::time::Duration::from_secs(5))
    };
    let (done, finished) = std::sync::mpsc::channel();
    if writer().send(Job::Done(done)).is_ok() {
        finished.recv_timeout(wait).ok();
    }
}

/// The time left until `deadline`, which the first call sets `wait` from now.
fn left_until(
    deadline: &std::sync::OnceLock<std::time::Instant>,
    wait: std::time::Duration,
) -> std::time::Duration {
    let now = std::time::Instant::now();
    deadline
        .get_or_init(|| now + wait)
        .saturating_duration_since(now)
}

/// Replaces `path` with `contents` in one step. A link is written through to its target, so the
/// link stays. A failed write leaves the old file as it was and no temporary file behind.
pub fn write_atomic(path: &Path, contents: &[u8], access: Access) -> std::io::Result<()> {
    replace(path, contents, access, Place::Over, |_| Ok(true)).map(|_| ())
}

/// Writes `contents` to `path` whole, in one step, only where nothing is there: whether it was
/// written. A file made at `path` meanwhile, by the person or another program, is kept, where a
/// look then a [`write_atomic`] would replace it.
pub fn write_new(path: &Path, contents: &[u8], access: Access) -> std::io::Result<bool> {
    replace(path, contents, access, Place::IfAbsent, |_| Ok(true))
}

/// Appends `contents` to the file at `path`, first made empty as `access` says where there is
/// none, and syncs it: a record added to a log, never the file replaced. A reader sees what the
/// file held before and, after a crash during the append, at most its end cut short.
pub fn append(path: &Path, contents: &[u8], access: Access) -> std::io::Result<()> {
    if std::fs::symlink_metadata(path).is_err() {
        // Made as a whole new file is, so it is private from the call that makes it.
        write_new(path, b"", access)?;
    }
    let mut file = std::fs::OpenOptions::new().append(true).open(path)?;
    file.write_all(contents)?;
    file.sync_data()
}

/// How [`replace`] puts its contents at the path.
#[derive(Clone, Copy, PartialEq)]
enum Place {
    /// Over what is there (a rename).
    Over,
    /// Only where nothing is (a hard link, which refuses a path that is taken).
    IfAbsent,
}

/// What [`write_atomic_unless_changed`] did.
#[derive(Debug, PartialEq)]
pub(crate) enum Replaced {
    /// The file holds the contents, modified at this time as written.
    Written(Option<SystemTime>),
    /// The file changed elsewhere while the contents were synced: it was left as it is.
    Changed,
}

/// [`write_atomic`] only while `unchanged` still holds once the contents are written and
/// synced, just before they replace the file: the sync is the slow part, and a save made
/// elsewhere during it is not replaced. The time given is the new contents' own, read before
/// the rename, so a save made elsewhere right after it is not taken for this one.
pub(crate) fn write_atomic_unless_changed(
    path: &Path,
    contents: &[u8],
    access: Access,
    unchanged: impl FnOnce() -> bool,
) -> std::io::Result<Replaced> {
    let mut modified = None;
    let replaced = replace(path, contents, access, Place::Over, |file| {
        modified = file.metadata()?.modified().ok();
        Ok(unchanged())
    })?;
    Ok(if replaced {
        Replaced::Written(modified)
    } else {
        Replaced::Changed
    })
}

/// Writes and syncs `contents` beside `path`, then puts them there as `place` says if `ready`
/// says so: whether it was. No temporary file is left behind but the one renamed into place.
fn replace(
    path: &Path,
    contents: &[u8],
    access: Access,
    place: Place,
    ready: impl FnOnce(&std::fs::File) -> std::io::Result<bool>,
) -> std::io::Result<bool> {
    let target = match std::fs::symlink_metadata(path) {
        Ok(meta) if meta.file_type().is_symlink() => std::fs::canonicalize(path)?,
        _ => path.to_path_buf(),
    };
    let dir = target
        .parent()
        .filter(|dir| !dir.as_os_str().is_empty())
        .unwrap_or(Path::new("."));
    std::fs::create_dir_all(dir)?;
    let name = target
        .file_name()
        .ok_or_else(|| std::io::Error::other("the path names no file"))?;
    let temp = dir.join(format!(
        ".{}.{}-{}.tmp",
        name.to_string_lossy(),
        std::process::id(),
        NEXT.fetch_add(1, Ordering::Relaxed)
    ));
    let existing = std::fs::metadata(&target).ok();
    let written = (|| {
        let mut options = std::fs::OpenOptions::new();
        options.write(true).create_new(true);
        #[cfg(unix)]
        if access == Access::Private {
            std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o600);
        }
        let mut file = match access {
            #[cfg(windows)]
            Access::Private => owner_only::create_new(&temp)?,
            _ => options.open(&temp)?,
        };
        if access == Access::Keep
            && let Some(existing) = &existing
        {
            file.set_permissions(existing.permissions())?;
        }
        file.write_all(contents)?;
        file.sync_all()?;
        if !ready(&file)? {
            return Ok(false);
        }
        match place {
            Place::Over => std::fs::rename(&temp, &target)?,
            Place::IfAbsent => match std::fs::hard_link(&temp, &target) {
                Ok(()) => {}
                Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => {
                    return Ok(false);
                }
                Err(error) => return Err(error),
            },
        }
        Ok(true)
    })();
    // A link leaves the temporary name beside the file's own.
    if !matches!(written, Ok(true)) || place == Place::IfAbsent {
        std::fs::remove_file(&temp).ok();
    }
    written
}

/// Moves a file Studio could not read out of the way, to `<name>.unreadable-<seconds>` beside
/// it, so the next save does not overwrite what the person may want back. One set aside in the
/// same second is kept: this one takes the next free number (`…-<seconds>-2`). Anything else
/// in the way (a folder) stops it, as a file held open does on Windows. Returns where it went.
pub fn set_aside(path: &Path) -> Option<PathBuf> {
    let seconds = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |elapsed| elapsed.as_secs());
    let name = path.file_name()?.to_string_lossy();
    let aside = (1..=1000)
        .map(|n| match n {
            1 => path.with_file_name(format!("{name}.unreadable-{seconds}")),
            n => path.with_file_name(format!("{name}.unreadable-{seconds}-{n}")),
        })
        .find(|aside| !aside.symlink_metadata().is_ok_and(|taken| !taken.is_dir()))?;
    std::fs::rename(path, &aside).ok()?;
    Some(aside)
}

/// The person's own account alone, as a Windows security descriptor for a file Studio creates.
#[cfg(windows)]
mod owner_only {
    use std::mem::size_of;

    use std::os::windows::ffi::OsStrExt as _;
    use std::os::windows::io::FromRawHandle as _;
    use std::path::Path;

    use windows_sys::Win32::Foundation::{
        CloseHandle, GENERIC_WRITE, HANDLE, INVALID_HANDLE_VALUE,
    };
    use windows_sys::Win32::Security::{
        ACCESS_ALLOWED_ACE, ACL, ACL_REVISION, AddAccessAllowedAce, GetLengthSid,
        GetTokenInformation, InitializeAcl, InitializeSecurityDescriptor, SE_DACL_PROTECTED,
        SECURITY_ATTRIBUTES, SECURITY_DESCRIPTOR, SetSecurityDescriptorControl,
        SetSecurityDescriptorDacl, TOKEN_QUERY, TOKEN_USER, TokenUser,
    };
    use windows_sys::Win32::Storage::FileSystem::{
        CREATE_NEW, CreateFileW, FILE_ALL_ACCESS, FILE_ATTRIBUTE_NORMAL, FILE_READ_ATTRIBUTES,
        FILE_SHARE_DELETE, FILE_SHARE_READ, FILE_SHARE_WRITE,
    };
    use windows_sys::Win32::System::SystemServices::SECURITY_DESCRIPTOR_REVISION;
    use windows_sys::Win32::System::Threading::{GetCurrentProcess, OpenProcessToken};

    /// A protected access list with one entry, full access for the account Studio runs as, and
    /// the buffers it points into, which live as long as it does.
    pub(super) struct OwnerOnly {
        _user: Vec<u64>,
        _acl: Vec<u64>,
        descriptor: Box<SECURITY_DESCRIPTOR>,
        attributes: Box<SECURITY_ATTRIBUTES>,
    }

    impl OwnerOnly {
        pub fn new() -> std::io::Result<Self> {
            let error = std::io::Error::last_os_error;
            // SAFETY: each call is given buffers of the size it asks for, owned by the value
            // returned, and the token handle is closed on every path.
            unsafe {
                let mut token: HANDLE = std::ptr::null_mut();
                if OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut token) == 0 {
                    return Err(error());
                }
                let mut needed = 0u32;
                GetTokenInformation(token, TokenUser, std::ptr::null_mut(), 0, &mut needed);
                let mut user = vec![0u64; (needed as usize).div_ceil(8)];
                let read = GetTokenInformation(
                    token,
                    TokenUser,
                    user.as_mut_ptr().cast(),
                    needed,
                    &mut needed,
                );
                let read = if read == 0 { Err(error()) } else { Ok(()) };
                CloseHandle(token);
                read?;
                let sid = (*user.as_ptr().cast::<TOKEN_USER>()).User.Sid;
                let length = size_of::<ACL>() + size_of::<ACCESS_ALLOWED_ACE>() - size_of::<u32>()
                    + GetLengthSid(sid) as usize;
                let mut acl = vec![0u64; length.div_ceil(8)];
                let list = acl.as_mut_ptr().cast::<ACL>();
                if InitializeAcl(list, length as u32, ACL_REVISION) == 0
                    || AddAccessAllowedAce(list, ACL_REVISION, FILE_ALL_ACCESS, sid) == 0
                {
                    return Err(error());
                }
                let mut descriptor = Box::new(SECURITY_DESCRIPTOR::default());
                let described = (&mut *descriptor as *mut SECURITY_DESCRIPTOR).cast();
                // Protected: nothing is inherited from the folder's list.
                if InitializeSecurityDescriptor(described, SECURITY_DESCRIPTOR_REVISION) == 0
                    || SetSecurityDescriptorDacl(described, 1, list, 0) == 0
                    || SetSecurityDescriptorControl(described, SE_DACL_PROTECTED, SE_DACL_PROTECTED)
                        == 0
                {
                    return Err(error());
                }
                let attributes = Box::new(SECURITY_ATTRIBUTES {
                    nLength: size_of::<SECURITY_ATTRIBUTES>() as u32,
                    lpSecurityDescriptor: described,
                    bInheritHandle: 0,
                });
                Ok(Self {
                    _user: user,
                    _acl: acl,
                    descriptor,
                    attributes,
                })
            }
        }

        /// What `CreateFileW` takes, valid while `self` is.
        fn attributes(&self) -> *const SECURITY_ATTRIBUTES {
            debug_assert!(std::ptr::eq(
                self.attributes.lpSecurityDescriptor.cast_const(),
                (&*self.descriptor as *const SECURITY_DESCRIPTOR).cast()
            ));
            &*self.attributes
        }
    }

    /// Creates `path`, which must not exist, for writing, with [`OwnerOnly`]'s access list
    /// from the call that creates it: there is no moment another account may open it. It is
    /// shared as `std::fs::File` shares, so it may be renamed while open.
    pub(super) fn create_new(path: &Path) -> std::io::Result<std::fs::File> {
        let owner_only = OwnerOnly::new()?;
        let wide: Vec<u16> = path.as_os_str().encode_wide().chain([0]).collect();
        // SAFETY: the name is NUL-terminated and the attributes outlive the call; a valid
        // handle returned is owned by the file made from it, and by nothing else.
        unsafe {
            let handle = CreateFileW(
                wide.as_ptr(),
                GENERIC_WRITE | FILE_READ_ATTRIBUTES,
                FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE,
                owner_only.attributes(),
                CREATE_NEW,
                FILE_ATTRIBUTE_NORMAL,
                std::ptr::null_mut(),
            );
            if handle == INVALID_HANDLE_VALUE {
                return Err(std::io::Error::last_os_error());
            }
            Ok(std::fs::File::from_raw_handle(handle))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Third review of PR #232, finding 14: on Windows a private file took its folder's access
    /// list. It is created with one entry, the person's own account, protected from the
    /// folder's, and keeps it when renamed into place.
    #[cfg(windows)]
    #[test]
    fn a_private_file_is_its_owners_alone_on_windows() {
        use std::os::windows::ffi::OsStrExt as _;
        use windows_sys::Win32::Foundation::LocalFree;
        use windows_sys::Win32::Security::Authorization::{GetNamedSecurityInfoW, SE_FILE_OBJECT};
        use windows_sys::Win32::Security::{
            ACCESS_ALLOWED_ACE, ACL, ACL_SIZE_INFORMATION, AclSizeInformation,
            DACL_SECURITY_INFORMATION, EqualSid, GetAce, GetAclInformation,
            GetSecurityDescriptorControl, GetTokenInformation, PSECURITY_DESCRIPTOR,
            SE_DACL_PROTECTED, TOKEN_QUERY, TOKEN_USER, TokenUser,
        };
        use windows_sys::Win32::System::Threading::{GetCurrentProcess, OpenProcessToken};

        let dir = scratch("owner-only");
        let path = dir.join("agent-sessions.json");
        write_atomic(&path, b"private", Access::Private).unwrap();
        let wide: Vec<u16> = path.as_os_str().encode_wide().chain([0]).collect();
        // SAFETY: the descriptor and token buffers are the system's or sized as it asks.
        unsafe {
            let mut dacl: *mut ACL = std::ptr::null_mut();
            let mut descriptor: PSECURITY_DESCRIPTOR = std::ptr::null_mut();
            assert_eq!(
                GetNamedSecurityInfoW(
                    wide.as_ptr(),
                    SE_FILE_OBJECT,
                    DACL_SECURITY_INFORMATION,
                    std::ptr::null_mut(),
                    std::ptr::null_mut(),
                    &mut dacl,
                    std::ptr::null_mut(),
                    &mut descriptor,
                ),
                0
            );
            let mut control = 0u16;
            let mut revision = 0u32;
            GetSecurityDescriptorControl(descriptor, &mut control, &mut revision);
            assert_ne!(control & SE_DACL_PROTECTED, 0, "nothing inherited");
            let mut size = ACL_SIZE_INFORMATION::default();
            GetAclInformation(
                dacl,
                (&mut size as *mut ACL_SIZE_INFORMATION).cast(),
                std::mem::size_of::<ACL_SIZE_INFORMATION>() as u32,
                AclSizeInformation,
            );
            assert_eq!(size.AceCount, 1, "one entry");
            let mut ace: *mut std::ffi::c_void = std::ptr::null_mut();
            GetAce(dacl, 0, &mut ace);
            let sid = (&(*ace.cast::<ACCESS_ALLOWED_ACE>()).SidStart as *const u32)
                .cast_mut()
                .cast();
            let mut token = std::ptr::null_mut();
            OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut token);
            let mut needed = 0u32;
            GetTokenInformation(token, TokenUser, std::ptr::null_mut(), 0, &mut needed);
            let mut user = vec![0u64; (needed as usize).div_ceil(8)];
            GetTokenInformation(
                token,
                TokenUser,
                user.as_mut_ptr().cast(),
                needed,
                &mut needed,
            );
            let me = (*user.as_ptr().cast::<TOKEN_USER>()).User.Sid;
            assert_ne!(EqualSid(sid, me), 0, "the person's own account");
            LocalFree(descriptor);
        }
    }

    fn scratch(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("studio-files-{name}-{}", std::process::id()));
        std::fs::remove_dir_all(&dir).ok();
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn leftovers(dir: &Path) -> Vec<String> {
        std::fs::read_dir(dir)
            .unwrap()
            .filter_map(|entry| entry.ok()?.file_name().into_string().ok())
            .filter(|name| name.ends_with(".tmp"))
            .collect()
    }

    /// A new file is written whole where none is, and one already there is kept as it is, with
    /// nothing left behind either way.
    #[test]
    fn a_new_file_never_replaces_one() {
        let dir = scratch("new");
        let path = dir.join("keymap.json");
        assert!(write_new(&path, b"starting", Access::Private).unwrap());
        assert_eq!(std::fs::read_to_string(&path).unwrap(), "starting");
        std::fs::write(&path, "the person's own").unwrap();
        assert!(!write_new(&path, b"starting", Access::Private).unwrap());
        assert_eq!(std::fs::read_to_string(&path).unwrap(), "the person's own");
        assert!(leftovers(&dir).is_empty());
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt as _;
            let made = dir.join("private.json");
            write_new(&made, b"x", Access::Private).unwrap();
            let mode = std::fs::metadata(&made).unwrap().permissions().mode();
            assert_eq!(mode & 0o777, 0o600);
        }
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn replaces_the_whole_file_and_leaves_nothing_behind() {
        let dir = scratch("replace");
        let path = dir.join("state.json");
        std::fs::write(&path, "a much longer old text than the new one").unwrap();
        write_atomic(&path, b"new", Access::Private).unwrap();
        assert_eq!(std::fs::read_to_string(&path).unwrap(), "new");
        assert!(leftovers(&dir).is_empty());
        // A missing directory is made.
        write_atomic(&dir.join("deeper/state.json"), b"x", Access::Private).unwrap();
        std::fs::remove_dir_all(&dir).ok();
    }

    /// An append adds to the file, never replaces it; a new one is made private.
    #[test]
    fn an_append_adds_to_the_file_and_makes_it_private() {
        let dir = scratch("append");
        let path = dir.join("log.journal");
        append(&path, b"one\n", Access::Private).unwrap();
        append(&path, b"two\n", Access::Private).unwrap();
        assert_eq!(std::fs::read(&path).unwrap(), b"one\ntwo\n");
        assert!(leftovers(&dir).is_empty(), "no temporary file is left");
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt as _;
            let mode = std::fs::metadata(&path).unwrap().permissions().mode() & 0o777;
            assert_eq!(mode, 0o600);
        }
        std::fs::remove_dir_all(&dir).ok();
    }

    #[cfg(unix)]
    #[test]
    fn private_files_are_the_owners_and_kept_files_keep_their_mode() {
        use std::os::unix::fs::PermissionsExt as _;
        let dir = scratch("modes");
        let mode = |path: &Path| std::fs::metadata(path).unwrap().permissions().mode() & 0o777;
        let private = dir.join("private.json");
        std::fs::write(&private, "old").unwrap();
        std::fs::set_permissions(&private, std::fs::Permissions::from_mode(0o644)).unwrap();
        write_atomic(&private, b"new", Access::Private).unwrap();
        assert_eq!(mode(&private), 0o600);

        let chosen = dir.join("query.gq");
        std::fs::write(&chosen, "old").unwrap();
        std::fs::set_permissions(&chosen, std::fs::Permissions::from_mode(0o640)).unwrap();
        write_atomic(&chosen, b"new", Access::Keep).unwrap();
        assert_eq!(mode(&chosen), 0o640);
        std::fs::remove_dir_all(&dir).ok();
    }

    #[cfg(unix)]
    #[test]
    fn a_link_is_written_through_and_stays_a_link() {
        let dir = scratch("link");
        let real = dir.join("real.json");
        std::fs::write(&real, "old").unwrap();
        let link = dir.join("link.json");
        std::os::unix::fs::symlink(&real, &link).unwrap();
        write_atomic(&link, b"new", Access::Keep).unwrap();
        assert!(
            std::fs::symlink_metadata(&link)
                .unwrap()
                .file_type()
                .is_symlink()
        );
        assert_eq!(std::fs::read_to_string(&real).unwrap(), "new");
        std::fs::remove_dir_all(&dir).ok();
    }

    /// A save made elsewhere while the new contents were synced stays, and nothing is left
    /// behind; otherwise the file is replaced and its time is the new contents'.
    #[test]
    fn a_file_changed_while_its_save_was_synced_is_kept() {
        let dir = scratch("unless");
        let path = dir.join("settings.json");
        std::fs::write(&path, "old").unwrap();
        let replaced = write_atomic_unless_changed(&path, b"ours", Access::Private, || {
            std::fs::write(&path, "theirs").unwrap();
            false
        })
        .unwrap();
        assert_eq!(replaced, Replaced::Changed);
        assert_eq!(std::fs::read_to_string(&path).unwrap(), "theirs");
        assert!(leftovers(&dir).is_empty());
        let replaced =
            write_atomic_unless_changed(&path, b"ours", Access::Private, || true).unwrap();
        let on_disk = std::fs::metadata(&path).unwrap().modified().ok();
        assert_eq!(replaced, Replaced::Written(on_disk));
        assert_eq!(std::fs::read_to_string(&path).unwrap(), "ours");
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn a_failed_write_keeps_the_old_file() {
        let dir = scratch("fail");
        // The target is a directory, so the rename fails after the temporary file is written.
        let path = dir.join("taken");
        std::fs::create_dir_all(path.join("inside")).unwrap();
        assert!(write_atomic(&path, b"new", Access::Private).is_err());
        assert!(path.join("inside").is_dir());
        assert!(leftovers(&dir).is_empty());
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn an_unreadable_file_is_set_aside_beside_itself() {
        let dir = scratch("aside");
        let path = dir.join("session.json");
        std::fs::write(&path, "{ not json").unwrap();
        let aside = set_aside(&path).unwrap();
        assert!(!path.exists());
        assert_eq!(aside.parent(), Some(dir.as_path()));
        assert!(
            aside
                .file_name()
                .unwrap()
                .to_string_lossy()
                .starts_with("session.json.unreadable-")
        );
        assert_eq!(std::fs::read_to_string(&aside).unwrap(), "{ not json");
        // Set aside again in the same second, it keeps those before: it takes the next free
        // number.
        std::fs::write(&path, "{ again").unwrap();
        let first = aside.file_name().unwrap().to_string_lossy().into_owned();
        let after_it = aside.with_file_name(format!("{first}-2"));
        std::fs::write(&after_it, "taken").unwrap();
        let again = set_aside(&path).unwrap();
        assert_ne!(again, aside);
        assert_ne!(again, after_it);
        assert_eq!(std::fs::read_to_string(&aside).unwrap(), "{ not json");
        assert_eq!(std::fs::read_to_string(&after_it).unwrap(), "taken");
        assert_eq!(std::fs::read_to_string(&again).unwrap(), "{ again");
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn waits_for_writes_share_the_first_ones_deadline() {
        let deadline = std::sync::OnceLock::new();
        let wait = std::time::Duration::from_millis(200);
        assert!(left_until(&deadline, wait) <= wait);
        std::thread::sleep(wait);
        assert_eq!(
            left_until(&deadline, wait),
            std::time::Duration::ZERO,
            "a later wait gets what is left of the first one's, not a wait of its own"
        );
    }

    #[test]
    fn writes_in_turn_land_in_the_order_asked() {
        let dir = scratch("in-turn");
        let path = dir.join("state.json");
        for n in 0..50 {
            write_atomic_in_turn(path.clone(), format!("{n}").into_bytes(), Access::Private);
        }
        writes_done();
        assert_eq!(
            std::fs::read_to_string(&path).unwrap(),
            "49",
            "the last asked, last"
        );
        std::fs::remove_dir_all(&dir).ok();
    }
}
