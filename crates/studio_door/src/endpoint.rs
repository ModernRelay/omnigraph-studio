//! Where the door listens (spec 055, The door): a Unix socket at `<data dir>/studio.sock` that
//! only its owner may open, on macOS and Linux, and on Windows a named pipe whose name comes
//! from the data directory and that only its owner may open. Both follow Studio's data
//! directory (`OMNIGRAPH_STUDIO_DATA`, else the installed or the development one), so a
//! development build never answers for the installed app, and the client finds the Studio that
//! keeps its data where it does.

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
}

/// Where the door of the Studio with the data directory `data_dir` listens.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Place {
    /// The socket's path; on Windows, the data directory it is named from.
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
                path: data_dir.join("studio.sock"),
                pipe: None,
            }
        }
    }

    /// What the client says when it cannot reach the door.
    pub fn describe(&self) -> String {
        match &self.pipe {
            Some(pipe) => format!(r"\\.\pipe\{pipe}"),
            None => self.path.display().to_string(),
        }
    }
}

/// `omnigraph-studio-<16 hex digits>`, from the data directory's path, which is the person's
/// own (`%APPDATA%`), so the name is the person's and the data directory's.
fn pipe_name(data_dir: &Path) -> String {
    use sha2::Digest as _;
    let path = data_dir.to_string_lossy().to_lowercase();
    let digest = sha2::Sha256::digest(path.as_bytes());
    let hex: String = digest[..8].iter().map(|b| format!("{b:02x}")).collect();
    format!("omnigraph-studio-{hex}")
}

/// Opens a connection to the door at `place`, as the client does.
pub fn connect(place: &Place) -> io::Result<Connection> {
    platform::connect(place)
}

/// The door's listener, which accepts one connection at a time.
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
    use std::io;
    use std::os::unix::fs::{MetadataExt as _, PermissionsExt as _};
    use std::os::unix::net::{UnixListener, UnixStream};

    use super::{Connection, Place};

    pub struct Listener {
        listener: UnixListener,
        /// The socket file's device and inode once it was in place, to tell it from another's.
        file: Option<(u64, u64)>,
    }

    impl Listener {
        pub fn accept(&self) -> io::Result<Connection> {
            let (stream, _) = self.listener.accept()?;
            halves(stream)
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
        Ok(Connection {
            reader: Box::new(stream.try_clone()?),
            writer: Box::new(Writer(stream)),
            duplex: true,
        })
    }

    pub fn connect(place: &Place) -> io::Result<Connection> {
        halves(UnixStream::connect(&place.path)?)
    }

    pub fn listen(place: &Place) -> io::Result<Listener> {
        let path = &place.path;
        let dir = path
            .parent()
            .ok_or_else(|| io::Error::other("the socket has no folder"))?;
        std::fs::create_dir_all(dir)?;
        if path.exists() {
            if UnixStream::connect(path).is_ok() {
                return Err(io::Error::new(
                    io::ErrorKind::AddrInUse,
                    format!("another Studio answers at {}", path.display()),
                ));
            }
            std::fs::remove_file(path)?;
        }
        // Bound under a name of its own, made owner-only, and only then put in place, so no
        // one else can open it between the bind and the change of mode.
        let made = dir.join(format!(".studio.sock.{}", std::process::id()));
        std::fs::remove_file(&made).ok();
        let listener = UnixListener::bind(&made)?;
        let placed = std::fs::set_permissions(&made, std::fs::Permissions::from_mode(0o600))
            .and_then(|()| std::fs::rename(&made, path));
        if let Err(error) = placed {
            std::fs::remove_file(&made).ok();
            return Err(error);
        }
        let file = std::fs::metadata(path)
            .ok()
            .map(|meta| (meta.dev(), meta.ino()));
        Ok(Listener { listener, file })
    }

    pub fn release(listener: &Listener, place: &Place) {
        let now = std::fs::metadata(&place.path)
            .ok()
            .map(|meta| (meta.dev(), meta.ino()));
        if now.is_some() && now == listener.file {
            std::fs::remove_file(&place.path).ok();
        }
    }
}

#[cfg(windows)]
mod platform {
    use std::io;

    use interprocess::local_socket::traits::{Listener as _, Stream as _};
    use interprocess::local_socket::{GenericNamespaced, ListenerOptions, Stream, ToNsName as _};
    use interprocess::os::windows::local_socket::ListenerOptionsExt as _;
    use interprocess::os::windows::security_descriptor::SecurityDescriptor;

    use super::{Connection, Place};

    /// Full access for the pipe's owner, and none for anyone else, protected from inheriting
    /// any other entry.
    const OWNER_ONLY: &str = "D:P(A;;GA;;;OW)";

    pub struct Listener(interprocess::local_socket::Listener);

    impl Listener {
        pub fn accept(&self) -> io::Result<Connection> {
            Ok(halves(self.0.accept()?))
        }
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
        Connection {
            reader: Box::new(Half(stream.clone())),
            writer: Box::new(Half(stream)),
            duplex: false,
        }
    }

    fn name(place: &Place) -> io::Result<interprocess::local_socket::Name<'static>> {
        let pipe = place
            .pipe
            .clone()
            .ok_or_else(|| io::Error::other("no pipe name"))?;
        pipe.to_ns_name::<GenericNamespaced>()
    }

    pub fn connect(place: &Place) -> io::Result<Connection> {
        Ok(halves(Stream::connect(name(place)?)?))
    }

    pub fn listen(place: &Place) -> io::Result<Listener> {
        if Stream::connect(name(place)?).is_ok() {
            return Err(io::Error::new(
                io::ErrorKind::AddrInUse,
                format!("another Studio answers at {}", place.describe()),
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

    /// The place follows the data directory, so two data directories never share a door.
    #[test]
    fn the_place_follows_the_data_directory() {
        let one = Place::of(Path::new("/data/one"));
        let two = Place::of(Path::new("/data/two"));
        assert_ne!(one, two);
        if cfg!(windows) {
            let pipe = one.pipe.as_deref().unwrap();
            assert!(
                pipe.starts_with("omnigraph-studio-") && pipe.len() == 33,
                "{pipe}"
            );
        } else {
            assert_eq!(one.path, Path::new("/data/one/studio.sock"));
        }
    }

    /// The socket is its owner's alone, a second listener leaves a live one alone, and a
    /// socket left by a Studio that is gone is replaced.
    #[cfg(unix)]
    #[test]
    fn the_socket_is_owner_only_and_never_taken_from_a_live_studio() {
        use std::os::unix::fs::PermissionsExt as _;
        let dir = tempfile::tempdir().unwrap();
        let place = Place::of(dir.path());
        let listener = listen(&place).unwrap();
        let mode = std::fs::metadata(&place.path).unwrap().permissions().mode();
        assert_eq!(mode & 0o777, 0o600, "{mode:o}");
        let second = listen(&place).err().expect("a live door is left alone");
        assert_eq!(second.kind(), io::ErrorKind::AddrInUse);
        assert!(connect(&place).is_ok());

        drop(listener);
        assert!(place.path.exists(), "a socket left behind");
        let again = listen(&place).expect("a gone Studio's socket is replaced");
        assert!(connect(&place).is_ok());
        release(&again, &place);
        assert!(!place.path.exists(), "released on quit");
        assert!(
            std::fs::read_dir(dir.path()).unwrap().next().is_none(),
            "nothing else is left in the data directory"
        );
    }
}
