//! Where the control socket listens (spec 055, The control socket): on macOS and Linux a Unix
//! socket, `<data dir>/control/studio.sock`, in a folder only its owner may enter; on Windows a
//! named pipe whose name comes from the data directory and that only its owner may open. Both
//! follow Studio's data directory (`OMNIGRAPH_STUDIO_DATA`, else the installed or the development
//! one), so a development build never answers for the installed app, and the client finds the
//! Studio that keeps its data where it does.
//!
//! On Unix one Studio owns the control socket at a time: it holds a lock on `control/lock` for as
//! long as it listens, so two Studios started at once cannot both put a socket in place. Under that
//! lock it removes only a socket of its own user's that no one answers on, and leaves anything else
//! it finds at the socket's path. Both ends check that the other runs as the same user.

use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};

/// A connection, in two halves, so that an `events` stream hears the caller leave while it
/// waits to write.
pub struct Connection {
    pub reader: Box<dyn Read + Send>,
    pub writer: Box<dyn Write + Send>,
    /// Whether a read and a write may wait on the connection at once from two threads. A Unix
    /// socket's may; a synchronous named pipe's wait for each other, so there a caller who
    /// leaves an `events` stream is heard at the next write.
    pub duplex: bool,
    /// Sets how long a read may wait (`None`: as long as it takes). The control socket waits for a
    /// call to start for as long as the caller likes, and for the rest of it only until its
    /// deadline. A synchronous named pipe has no such limit, so on Windows this does nothing.
    pub read_timeout: Box<dyn Fn(Option<std::time::Duration>) -> io::Result<()> + Send>,
    /// Whether the other end is still there, asked without reading: where the connection is
    /// not `duplex`, an `events` stream asks it now and then, since it cannot wait to read.
    pub alive: Box<dyn Fn() -> bool + Send>,
}

/// Where the control socket of the Studio with the data directory `data_dir` listens.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Place {
    /// The socket's path; on Windows, the data directory the pipe is named from.
    pub path: PathBuf,
    /// On Windows, the pipe's name under `\\.\pipe\`.
    pub pipe: Option<String>,
}

impl Place {
    pub fn of(data_dir: &Path) -> Self {
        if cfg!(windows) {
            Self {
                path: data_dir.to_path_buf(),
                pipe: Some(pipe_name(data_dir)),
            }
        } else {
            Self {
                path: data_dir.join("control").join("studio.sock"),
                pipe: None,
            }
        }
    }

    /// What the client says when it cannot reach the control socket.
    pub fn describe(&self) -> String {
        match &self.pipe {
            Some(pipe) => format!(r"\\.\pipe\{pipe}"),
            None => self.path.display().to_string(),
        }
    }
}

/// `omnigraph-studio-control-<16 hex digits>`, from the data directory's path, which is the
/// person's own (`%APPDATA%`), so the name is the person's and the data directory's.
fn pipe_name(data_dir: &Path) -> String {
    use sha2::Digest as _;
    let path = data_dir.to_string_lossy().to_lowercase();
    let digest = sha2::Sha256::digest(path.as_bytes());
    let hex: String = digest[..8].iter().map(|b| format!("{b:02x}")).collect();
    format!("omnigraph-studio-control-{hex}")
}

/// Opens a connection to the control socket at `place`, as the client does.
pub fn connect(place: &Place) -> io::Result<Connection> {
    platform::connect(place)
}

/// The control socket's listener, which accepts one connection at a time.
pub struct Listener(platform::Listener);

impl Listener {
    pub fn accept(&self) -> io::Result<Connection> {
        self.0.accept()
    }
}

/// Listens at `place`. Fails when another Studio answers there already, leaving it alone; a
/// socket left by a Studio that is gone is replaced.
pub fn listen(place: &Place) -> io::Result<Listener> {
    platform::listen(place).map(Listener)
}

/// Lets go of `place` when Studio quits, if it is still this listener's.
pub fn release(listener: &Listener, place: &Place) {
    platform::release(&listener.0, place);
}

#[cfg(unix)]
mod platform {
    use std::fs::{File, OpenOptions};
    use std::io;
    use std::os::fd::AsRawFd as _;
    use std::os::unix::fs::{
        DirBuilderExt as _, FileTypeExt as _, MetadataExt as _, OpenOptionsExt as _,
        PermissionsExt as _,
    };
    use std::os::unix::net::{UnixListener, UnixStream};
    use std::path::Path;

    use super::{Connection, Place};

    pub struct Listener {
        listener: UnixListener,
        /// The socket file's device and inode once it was in place, to tell it from another's.
        file: (u64, u64),
        /// `control/lock`, locked for as long as this Studio listens.
        _lock: File,
    }

    impl Listener {
        /// The next connection from a process of this user's; any other is closed unanswered.
        /// An answer that cannot be written within the call's timeout closes the connection.
        pub fn accept(&self) -> io::Result<Connection> {
            loop {
                let (stream, _) = self.listener.accept()?;
                match peer_uid(&stream) {
                    Ok(uid) if uid == own_uid() => {
                        stream.set_write_timeout(Some(crate::protocol::CALL_TIMEOUT))?;
                        return halves(stream);
                    }
                    Ok(uid) => log::warn!("the control socket closed a connection from user {uid}"),
                    Err(error) => {
                        log::warn!("the control socket could not tell who connected: {error}")
                    }
                }
            }
        }
    }

    /// The writing half, which closes the connection both ways when dropped: a thread still
    /// reading the other half then hears it end.
    struct Writer(UnixStream);

    impl io::Write for Writer {
        fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
            self.0.write(buf)
        }

        fn flush(&mut self) -> io::Result<()> {
            self.0.flush()
        }
    }

    impl Drop for Writer {
        fn drop(&mut self) {
            self.0.shutdown(std::net::Shutdown::Both).ok();
        }
    }

    fn halves(stream: UnixStream) -> io::Result<Connection> {
        let timeouts = stream.try_clone()?;
        Ok(Connection {
            reader: Box::new(stream.try_clone()?),
            writer: Box::new(Writer(stream)),
            duplex: true,
            read_timeout: Box::new(move |timeout| timeouts.set_read_timeout(timeout)),
            // A reader thread hears the other end leave.
            alive: Box::new(|| true),
        })
    }

    pub(super) fn own_uid() -> u32 {
        // SAFETY: `geteuid` takes nothing and cannot fail.
        unsafe { libc::geteuid() }
    }

    /// The user of the process at the other end of `stream`.
    #[cfg(any(target_os = "linux", target_os = "android"))]
    pub(super) fn peer_uid(stream: &UnixStream) -> io::Result<u32> {
        let mut credentials = libc::ucred {
            pid: 0,
            uid: 0,
            gid: 0,
        };
        let mut length = std::mem::size_of::<libc::ucred>() as libc::socklen_t;
        // SAFETY: the buffer and its length describe `credentials`, which outlives the call.
        let read = unsafe {
            libc::getsockopt(
                stream.as_raw_fd(),
                libc::SOL_SOCKET,
                libc::SO_PEERCRED,
                (&raw mut credentials).cast(),
                &raw mut length,
            )
        };
        if read != 0 {
            return Err(io::Error::last_os_error());
        }
        Ok(credentials.uid)
    }

    /// The user of the process at the other end of `stream`.
    #[cfg(not(any(target_os = "linux", target_os = "android")))]
    pub(super) fn peer_uid(stream: &UnixStream) -> io::Result<u32> {
        let (mut uid, mut gid) = (0, 0);
        // SAFETY: both pointers name locals that outlive the call.
        let read = unsafe { libc::getpeereid(stream.as_raw_fd(), &raw mut uid, &raw mut gid) };
        if read != 0 {
            return Err(io::Error::last_os_error());
        }
        Ok(uid)
    }

    /// The control socket's folder: made owner-only if absent, and refused unless it is a real
    /// folder of this user's that no one else may enter.
    fn private_folder(dir: &Path, make: bool) -> io::Result<()> {
        if make {
            if let Some(parent) = dir.parent() {
                std::fs::create_dir_all(parent)?;
            }
            match std::fs::DirBuilder::new().mode(0o700).create(dir) {
                Err(error) if error.kind() != io::ErrorKind::AlreadyExists => return Err(error),
                _ => {}
            }
        }
        let meta = std::fs::symlink_metadata(dir)?;
        let refused = |why: &str| {
            Err(io::Error::new(
                io::ErrorKind::PermissionDenied,
                format!("{} {why}", dir.display()),
            ))
        };
        if !meta.file_type().is_dir() {
            return refused("is not a folder");
        }
        if meta.uid() != own_uid() {
            return refused("belongs to another user");
        }
        if meta.mode() & 0o077 != 0 {
            if !make {
                return refused("may be entered by other users");
            }
            std::fs::set_permissions(dir, std::fs::Permissions::from_mode(0o700))?;
        }
        Ok(())
    }

    pub fn connect(place: &Place) -> io::Result<Connection> {
        let dir = place.path.parent().unwrap_or(Path::new("/"));
        private_folder(dir, false)?;
        let stream = UnixStream::connect(&place.path)?;
        if peer_uid(&stream)? != own_uid() {
            return Err(io::Error::new(
                io::ErrorKind::PermissionDenied,
                "the control socket is held by another user",
            ));
        }
        halves(stream)
    }

    pub fn listen(place: &Place) -> io::Result<Listener> {
        let path = &place.path;
        let dir = path
            .parent()
            .ok_or_else(|| io::Error::other("the socket has no folder"))?;
        private_folder(dir, true)?;
        let lock = OpenOptions::new()
            .read(true)
            .write(true)
            .create(true)
            .truncate(false)
            .mode(0o600)
            .custom_flags(libc::O_NOFOLLOW)
            .open(dir.join("lock"))?;
        // SAFETY: the descriptor is the open file's, which outlives the call.
        if unsafe { libc::flock(lock.as_raw_fd(), libc::LOCK_EX | libc::LOCK_NB) } != 0 {
            let error = io::Error::last_os_error();
            return Err(if error.kind() == io::ErrorKind::WouldBlock {
                io::Error::new(
                    io::ErrorKind::AddrInUse,
                    format!(
                        "another Studio holds the control socket at {}",
                        path.display()
                    ),
                )
            } else {
                error
            });
        }
        // Holding the lock: whatever is at the path is no live Studio's but by mistake.
        match std::fs::symlink_metadata(path) {
            Err(error) if error.kind() == io::ErrorKind::NotFound => {}
            Err(error) => return Err(error),
            Ok(meta) => {
                if !meta.file_type().is_socket() || meta.uid() != own_uid() {
                    return Err(io::Error::new(
                        io::ErrorKind::AlreadyExists,
                        format!(
                            "{} is not a socket of this user's; Studio leaves it",
                            path.display()
                        ),
                    ));
                }
                match UnixStream::connect(path) {
                    Ok(_) => {
                        return Err(io::Error::new(
                            io::ErrorKind::AddrInUse,
                            format!("another Studio answers at {}", path.display()),
                        ));
                    }
                    // No one listens on it: a Studio that is gone left it.
                    Err(error) if error.kind() == io::ErrorKind::ConnectionRefused => {
                        std::fs::remove_file(path)?;
                    }
                    Err(error) => return Err(error),
                }
            }
        }
        let listener = UnixListener::bind(path)?;
        std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o600))?;
        let meta = std::fs::symlink_metadata(path)?;
        Ok(Listener {
            listener,
            file: (meta.dev(), meta.ino()),
            _lock: lock,
        })
    }

    pub fn release(listener: &Listener, place: &Place) {
        let now = std::fs::symlink_metadata(&place.path)
            .ok()
            .map(|meta| (meta.dev(), meta.ino()));
        if now == Some(listener.file) {
            std::fs::remove_file(&place.path).ok();
        }
    }
}

#[cfg(windows)]
mod platform {
    use std::io;

    use interprocess::local_socket::traits::{Listener as _, Stream as _, StreamCommon as _};
    use interprocess::local_socket::{GenericNamespaced, ListenerOptions, Stream, ToNsName as _};
    use interprocess::os::windows::local_socket::ListenerOptionsExt as _;
    use interprocess::os::windows::security_descriptor::SecurityDescriptor;

    use super::{Connection, Place};

    /// Full access for the pipe's owner, and none for anyone else, protected from inheriting
    /// any other entry.
    const OWNER_ONLY: &str = "D:P(A;;GA;;;OW)";

    pub struct Listener(interprocess::local_socket::Listener);

    impl Listener {
        /// The next connection from a process of this user's; any other is closed unanswered.
        pub fn accept(&self) -> io::Result<Connection> {
            loop {
                let stream = self.0.accept()?;
                match same_user(&stream) {
                    Ok(true) => return Ok(halves(stream)),
                    Ok(false) => {
                        log::warn!("the control socket closed a connection from another user")
                    }
                    Err(error) => {
                        log::warn!("the control socket could not tell who connected: {error}")
                    }
                }
            }
        }
    }

    /// Whether the process at the other end of `stream` runs as this process's user: its
    /// token's user SID is this one's. A process that cannot be asked is not.
    fn same_user(stream: &Stream) -> io::Result<bool> {
        use windows_sys::Win32::Foundation::{CloseHandle, HANDLE};
        use windows_sys::Win32::Security::{
            EqualSid, GetTokenInformation, TOKEN_QUERY, TOKEN_USER, TokenUser,
        };
        use windows_sys::Win32::System::Threading::{
            GetCurrentProcess, OpenProcess, OpenProcessToken, PROCESS_QUERY_LIMITED_INFORMATION,
        };

        /// The process's token's user, in a buffer aligned for `TOKEN_USER`.
        fn token_user(process: HANDLE) -> io::Result<Vec<u64>> {
            let mut token: HANDLE = std::ptr::null_mut();
            // SAFETY: `token` is a local the call writes a handle into.
            if unsafe { OpenProcessToken(process, TOKEN_QUERY, &raw mut token) } == 0 {
                return Err(io::Error::last_os_error());
            }
            let mut length = 0u32;
            // SAFETY: a null buffer of length 0 asks only for the length, into `length`.
            unsafe {
                GetTokenInformation(token, TokenUser, std::ptr::null_mut(), 0, &raw mut length)
            };
            let mut buffer = vec![0u64; (length as usize).div_ceil(8).max(1)];
            // SAFETY: the buffer holds at least `length` bytes and outlives the call.
            let read = unsafe {
                GetTokenInformation(
                    token,
                    TokenUser,
                    buffer.as_mut_ptr().cast(),
                    length,
                    &raw mut length,
                )
            };
            let error = io::Error::last_os_error();
            // SAFETY: `token` is the handle opened above, closed once.
            unsafe { CloseHandle(token) };
            if read == 0 {
                return Err(error);
            }
            Ok(buffer)
        }

        let pid = stream
            .peer_creds()?
            .pid()
            .ok_or_else(|| io::Error::other("no process at the other end"))?;
        // SAFETY: the pseudo-handle of this process needs no closing.
        let own = token_user(unsafe { GetCurrentProcess() })?;
        // SAFETY: asks only to read the process's token; a null handle is checked below.
        let process = unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid) };
        if process.is_null() {
            return Ok(false);
        }
        let theirs = token_user(process);
        // SAFETY: `process` is the handle opened above, closed once.
        unsafe { CloseHandle(process) };
        let Ok(theirs) = theirs else {
            return Ok(false);
        };
        // SAFETY: each buffer holds a `TOKEN_USER` that `GetTokenInformation` wrote, whose SID
        // points into the same buffer, alive for the call.
        let same = unsafe {
            let own = &*own.as_ptr().cast::<TOKEN_USER>();
            let theirs = &*theirs.as_ptr().cast::<TOKEN_USER>();
            EqualSid(own.User.Sid, theirs.User.Sid) != 0
        };
        Ok(same)
    }

    /// Both halves read and write the one stream, which `&Stream` does.
    struct Half(std::sync::Arc<Stream>);

    impl io::Read for Half {
        fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
            (&*self.0).read(buf)
        }
    }

    impl io::Write for Half {
        fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
            (&*self.0).write(buf)
        }

        fn flush(&mut self) -> io::Result<()> {
            (&*self.0).flush()
        }
    }

    fn halves(stream: Stream) -> Connection {
        let stream = std::sync::Arc::new(stream);
        let peeked = stream.clone();
        Connection {
            reader: Box::new(Half(stream.clone())),
            writer: Box::new(Half(stream)),
            duplex: false,
            read_timeout: Box::new(|_| Ok(())),
            alive: Box::new(move || still_there(&peeked)),
        }
    }

    /// Whether the client is still at the other end: `PeekNamedPipe` fails once it has gone,
    /// and reads nothing, so it neither waits nor takes anything the client sent.
    fn still_there(stream: &Stream) -> bool {
        use std::os::windows::io::{AsHandle as _, AsRawHandle as _};
        use windows_sys::Win32::System::Pipes::PeekNamedPipe;
        let Stream::NamedPipe(pipe) = stream;
        let handle = pipe.inner().as_handle().as_raw_handle();
        let mut available = 0u32;
        // SAFETY: the handle is the stream's, alive for the call; the null buffer of length 0
        // asks only how much waits, into `available`.
        let peeked = unsafe {
            PeekNamedPipe(
                handle,
                std::ptr::null_mut(),
                0,
                std::ptr::null_mut(),
                &raw mut available,
                std::ptr::null_mut(),
            )
        };
        peeked != 0
    }

    fn name(place: &Place) -> io::Result<interprocess::local_socket::Name<'static>> {
        let pipe = place
            .pipe
            .clone()
            .ok_or_else(|| io::Error::other("no pipe name"))?;
        pipe.to_ns_name::<GenericNamespaced>()
    }

    /// Connects, and sends nothing to a pipe another user's process holds under the name.
    pub fn connect(place: &Place) -> io::Result<Connection> {
        let stream = Stream::connect(name(place)?)?;
        if !same_user(&stream)? {
            return Err(io::Error::new(
                io::ErrorKind::PermissionDenied,
                format!("{} is held by another user", place.describe()),
            ));
        }
        Ok(halves(stream))
    }

    /// Listens on the pipe's first instance, which fails while any process holds the name: a Studio
    /// of this user's, or another user's process, whose pipe the control socket never yields to as
    /// its own.
    pub fn listen(place: &Place) -> io::Result<Listener> {
        if let Ok(stream) = Stream::connect(name(place)?) {
            let whose = if same_user(&stream).unwrap_or(false) {
                "another Studio answers at"
            } else {
                "another user's process holds"
            };
            return Err(io::Error::new(
                io::ErrorKind::AddrInUse,
                format!("{whose} {}", place.describe()),
            ));
        }
        let sddl = widestring::U16CString::from_str(OWNER_ONLY).map_err(io::Error::other)?;
        let descriptor = SecurityDescriptor::deserialize(&sddl)?;
        let listener = ListenerOptions::new()
            .name(name(place)?)
            .security_descriptor(descriptor)
            .create_sync()?;
        Ok(Listener(listener))
    }

    pub fn release(_: &Listener, _: &Place) {}
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The place follows the data directory, so two data directories never share a control socket.
    #[test]
    fn the_place_follows_the_data_directory() {
        let one = Place::of(Path::new("/data/one"));
        let two = Place::of(Path::new("/data/two"));
        assert_ne!(one, two);
        if cfg!(windows) {
            let pipe = one.pipe.as_deref().unwrap();
            assert!(
                pipe.starts_with("omnigraph-studio-control-") && pipe.len() == 41,
                "{pipe}"
            );
        } else {
            assert_eq!(one.path, Path::new("/data/one/control/studio.sock"));
        }
    }

    /// The socket is its owner's alone, in a folder only its owner enters; a second listener
    /// leaves a live one alone, and a socket left by a Studio that is gone is replaced.
    #[cfg(unix)]
    #[test]
    fn the_socket_is_owner_only_and_never_taken_from_a_live_studio() {
        use std::os::unix::fs::PermissionsExt as _;
        let dir = tempfile::tempdir().unwrap();
        let place = Place::of(dir.path());
        let listener = listen(&place).unwrap();
        let mode = |path: &Path| std::fs::metadata(path).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode(&place.path), 0o600);
        assert_eq!(
            mode(place.path.parent().unwrap()),
            0o700,
            "the folder is private"
        );
        let second = listen(&place)
            .err()
            .expect("a live control socket is left alone");
        assert_eq!(second.kind(), io::ErrorKind::AddrInUse);
        assert!(connect(&place).is_ok());

        drop(listener);
        assert!(place.path.exists(), "a socket left behind");
        let again = listen(&place).expect("a gone Studio's socket is replaced");
        assert!(connect(&place).is_ok());
        release(&again, &place);
        assert!(!place.path.exists(), "released on quit");
    }

    /// Studios started at once on one data directory: exactly one holds the control socket, and the
    /// socket in place is the one it listens on.
    #[cfg(unix)]
    #[test]
    fn two_studios_starting_at_once_leave_one_control_socket() {
        use std::sync::{Arc, Barrier};
        for _ in 0..20 {
            let dir = tempfile::tempdir().unwrap();
            let place = Arc::new(Place::of(dir.path()));
            let barrier = Arc::new(Barrier::new(4));
            let starts: Vec<_> = (0..4)
                .map(|_| {
                    let (place, barrier) = (place.clone(), barrier.clone());
                    std::thread::spawn(move || {
                        barrier.wait();
                        listen(&place)
                    })
                })
                .collect();
            let listeners: Vec<_> = starts
                .into_iter()
                .map(|start| start.join().unwrap())
                .collect();
            let held: Vec<&Listener> = listeners.iter().filter_map(|l| l.as_ref().ok()).collect();
            assert_eq!(held.len(), 1, "one Studio holds the control socket");
            for refused in listeners.iter().filter_map(|l| l.as_ref().err()) {
                assert_eq!(refused.kind(), io::ErrorKind::AddrInUse, "{refused}");
            }
            // The one that holds it is the one that answers.
            let accepting = std::thread::scope(|scope| {
                let accept = scope.spawn(|| held[0].accept().is_ok());
                let caller = connect(&place);
                assert!(caller.is_ok(), "the control socket answers");
                accept.join().unwrap()
            });
            assert!(accepting);
        }
    }

    /// Something that is not a socket of this user's at the socket's path is left as it is,
    /// and the control socket does not open over it: a file, or a link to one.
    #[cfg(unix)]
    #[test]
    fn what_is_not_a_stale_socket_is_never_removed() {
        let dir = tempfile::tempdir().unwrap();
        let place = Place::of(dir.path());
        let folder = place.path.parent().unwrap();
        std::fs::create_dir_all(folder).unwrap();

        std::fs::write(&place.path, "the person's file").unwrap();
        let refused = listen(&place).err().expect("not over a file");
        assert_eq!(refused.kind(), io::ErrorKind::AlreadyExists, "{refused}");
        assert_eq!(
            std::fs::read_to_string(&place.path).unwrap(),
            "the person's file"
        );
        std::fs::remove_file(&place.path).unwrap();

        let target = dir.path().join("elsewhere.txt");
        std::fs::write(&target, "kept").unwrap();
        std::os::unix::fs::symlink(&target, &place.path).unwrap();
        let refused = listen(&place).err().expect("not over a link");
        assert_eq!(refused.kind(), io::ErrorKind::AlreadyExists, "{refused}");
        let link = std::fs::symlink_metadata(&place.path).unwrap();
        assert!(link.file_type().is_symlink(), "the link stays");
        assert_eq!(std::fs::read_to_string(&target).unwrap(), "kept");
    }

    /// The control socket's folder must be this user's and private: the listener makes it so when
    /// it is its own, and neither end uses one another user owns.
    #[cfg(unix)]
    #[test]
    fn the_control_folder_is_this_users_alone() {
        use std::os::unix::fs::PermissionsExt as _;
        let dir = tempfile::tempdir().unwrap();
        let place = Place::of(dir.path());
        let folder = place.path.parent().unwrap().to_path_buf();
        std::fs::create_dir_all(&folder).unwrap();
        std::fs::set_permissions(&folder, std::fs::Permissions::from_mode(0o755)).unwrap();
        let listener = listen(&place).expect("its own folder, made private");
        let mode = std::fs::metadata(&folder).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode, 0o700);
        drop(listener);
        // Changing a folder's owner needs root; elsewhere this part cannot be set up.
        if platform::own_uid() == 0 {
            std::os::unix::fs::chown(&folder, Some(12345), None).unwrap();
            let refused = listen(&place).err().expect("another user's folder");
            assert_eq!(refused.kind(), io::ErrorKind::PermissionDenied, "{refused}");
            assert!(connect(&place).is_err(), "the client refuses it too");
        }
    }

    /// Each end reads who is at the other: this user, on a pair of connected sockets.
    #[cfg(unix)]
    #[test]
    fn each_end_reads_the_peers_user() {
        let (one, _two) = std::os::unix::net::UnixStream::pair().unwrap();
        assert_eq!(platform::peer_uid(&one).unwrap(), platform::own_uid());
    }
}
