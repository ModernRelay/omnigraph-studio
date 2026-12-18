//! Install the `omnigraph-studio` command (spec 055, The command): put Studio's own binary where a
//! terminal finds it, so the person, and an agent they run, can use the control socket's client. As
//! Zed's "cli: install" and VS Code's "Install 'code' command in PATH" do.
//!
//! What each platform gets is one row of [`Placement`]: on macOS a link in `/usr/local/bin`, on
//! the default PATH, made with an administrator's password when the folder needs one; on Linux a
//! link in `~/.local/bin`, where systemd and most shells' profiles look; on Windows, where a link
//! needs developer mode, Studio's own folder added to the user's PATH. A file already at the
//! link's place that is not a link is someone else's program, and is left as it is.

use std::path::{Path, PathBuf};

/// The command's name, and the binary's.
pub(crate) const COMMAND: &str = "omnigraph-studio";

/// Where this platform puts the command.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum Placement {
    /// A link to the binary at `dir/omnigraph-studio`; `admin` when making it may need an
    /// administrator's password (the folder is the system's).
    Link { dir: PathBuf, admin: bool },
    /// `dir`, the binary's own folder, added to the user's PATH.
    UserPath { dir: PathBuf },
}

impl Placement {
    /// This platform's, for the binary at `exe` and a home folder `home`.
    pub(crate) fn here(exe: &Path, home: &Path) -> Self {
        if cfg!(windows) {
            Placement::UserPath {
                dir: exe.parent().unwrap_or(exe).to_path_buf(),
            }
        } else if cfg!(target_os = "macos") {
            Placement::Link {
                dir: PathBuf::from("/usr/local/bin"),
                admin: true,
            }
        } else {
            Placement::Link {
                dir: home.join(".local").join("bin"),
                admin: false,
            }
        }
    }
}

/// The folder of the binary at `exe` when the command is there too: the binary itself (an
/// installed Studio), or a copy or link of it beside another binary of Studio's (the offscreen
/// snapshot tool). `None` when there is none: a test, or a development build run another way.
pub(crate) fn folder_with_command(exe: &Path) -> Option<PathBuf> {
    let folder = exe.parent()?;
    let command = folder.join(format!("{COMMAND}{}", std::env::consts::EXE_SUFFIX));
    command.is_file().then(|| folder.to_owned())
}

/// What installing did.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum Installed {
    /// The command is at `path` now.
    Made { path: PathBuf },
    /// It was there already, to this binary.
    Already { path: PathBuf },
}

/// Why it did not.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum NotInstalled {
    /// Another program is at `path`, which is not a link: it is left as it is. Only a link has a
    /// place another program can hold.
    #[cfg_attr(windows, allow(dead_code))]
    Taken { path: PathBuf },
    /// The folder is not this user's to write: an administrator's password is needed. Only a
    /// link is made in a folder of the system's.
    #[cfg_attr(windows, allow(dead_code))]
    NeedsAdmin,
    /// Anything else, said.
    Failed(String),
}

/// Links `dir/omnigraph-studio` to `exe`, making `dir` when it is missing. An existing link is
/// pointed at `exe`; anything else there is left. The link is made beside its place and moved
/// over it, so the command is never missing while it changes.
#[cfg(unix)]
pub(crate) fn link(exe: &Path, dir: &Path) -> Result<Installed, NotInstalled> {
    use std::io::ErrorKind;
    let path = dir.join(COMMAND);
    let failed = |error: std::io::Error| match error.kind() {
        ErrorKind::PermissionDenied => NotInstalled::NeedsAdmin,
        _ => NotInstalled::Failed(format!("{}: {error}", path.display())),
    };
    match std::fs::symlink_metadata(&path) {
        Ok(meta) if meta.file_type().is_symlink() => {
            if std::fs::read_link(&path).is_ok_and(|to| to == exe) {
                return Ok(Installed::Already { path });
            }
        }
        Ok(_) => return Err(NotInstalled::Taken { path }),
        Err(error) if error.kind() == ErrorKind::NotFound => {}
        Err(error) => return Err(failed(error)),
    }
    std::fs::create_dir_all(dir).map_err(failed)?;
    let beside = dir.join(format!(".{COMMAND}.{}", std::process::id()));
    std::fs::remove_file(&beside).ok();
    std::os::unix::fs::symlink(exe, &beside).map_err(failed)?;
    std::fs::rename(&beside, &path).map_err(|error| {
        std::fs::remove_file(&beside).ok();
        failed(error)
    })?;
    Ok(Installed::Made { path })
}

/// Makes the link as an administrator, asking for the password as macOS asks for it: what
/// Zed and VS Code do for their commands. `link` checked first that the place holds no other
/// program, so `ln -sfn` replaces at most an old link.
#[cfg(target_os = "macos")]
pub(crate) fn link_as_admin(exe: &Path, dir: &Path) -> Result<Installed, NotInstalled> {
    let path = dir.join(COMMAND);
    let quote = |path: &Path| format!("'{}'", path.display().to_string().replace('\'', r"'\''"));
    let script = format!(
        "do shell script \"mkdir -p {} && ln -sfn {} {}\" with administrator privileges",
        quote(dir).replace('"', "\\\""),
        quote(exe).replace('"', "\\\""),
        quote(&path).replace('"', "\\\""),
    );
    let output = std::process::Command::new("/usr/bin/osascript")
        .args(["-e", &script])
        .output()
        .map_err(|error| NotInstalled::Failed(error.to_string()))?;
    if output.status.success() {
        Ok(Installed::Made { path })
    } else {
        let said = String::from_utf8_lossy(&output.stderr).trim().to_owned();
        Err(NotInstalled::Failed(if said.is_empty() {
            "the password was not given".to_owned()
        } else {
            said
        }))
    }
}

/// The user's PATH as Windows keeps it: its text, with `%VARIABLE%`s unexpanded, and whether
/// Windows expands them (`REG_EXPAND_SZ`, as it comes) or not (`REG_SZ`). It is written back
/// with both as they were, so an entry such as `%USERPROFILE%\bin` stays one.
#[cfg(any(windows, test))]
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct UserPath {
    pub text: String,
    pub expands: bool,
}

/// Where the user's PATH is kept: the registry on Windows ([`registry::Registry`]), a stand-in
/// in tests.
#[cfg(any(windows, test))]
pub(crate) trait UserEnvironment {
    /// The user's PATH; `None` when the user has none of their own; an error when it could not
    /// be read whole, in which case nothing is written.
    fn read(&mut self) -> Result<Option<UserPath>, String>;
    fn write(&mut self, path: &UserPath) -> Result<(), String>;
    /// `entry` with its variables expanded, to compare it with a folder.
    fn expand(&self, entry: &str) -> String;
}

/// The PATH text `path` with `dir` added at its end, or none when it holds `dir` already,
/// compared as Windows compares folders: each entry `expand`ed, without case, and with or
/// without a trailing `\`.
#[cfg(any(windows, test))]
pub(crate) fn with_dir(path: &str, dir: &str, expand: impl Fn(&str) -> String) -> Option<String> {
    let folder = |entry: &str| entry.trim_end_matches(['\\', '/']).to_lowercase();
    if path
        .split(';')
        .any(|entry| folder(&expand(entry)) == folder(dir))
    {
        return None;
    }
    let path = path.trim_end_matches(';');
    Some(if path.is_empty() {
        dir.to_owned()
    } else {
        format!("{path};{dir}")
    })
}

/// Adds `dir` to the user's PATH in `environment`, read and written whole: a PATH that could
/// not be read is never written over.
#[cfg(any(windows, test))]
pub(crate) fn add_to_user_path(
    dir: &Path,
    exe: &Path,
    environment: &mut impl UserEnvironment,
) -> Result<Installed, NotInstalled> {
    let path = environment.read().map_err(NotInstalled::Failed)?;
    let UserPath { text, expands } = path.unwrap_or(UserPath {
        text: String::new(),
        expands: true,
    });
    let dir = dir.to_str().ok_or_else(|| {
        NotInstalled::Failed(format!(
            "Studio's folder, {}, is not text PATH can hold",
            dir.display()
        ))
    })?;
    let Some(text) = with_dir(&text, dir, |entry| environment.expand(entry)) else {
        return Ok(Installed::Already {
            path: exe.to_path_buf(),
        });
    };
    environment
        .write(&UserPath { text, expands })
        .map_err(NotInstalled::Failed)?;
    Ok(Installed::Made {
        path: exe.to_path_buf(),
    })
}

/// The user's PATH in the registry (`HKEY_CURRENT_USER\Environment`, `Path`), read without
/// expanding it and as UTF-16, so nothing in it is lost, and written back with its type. Windows
/// is then told the environment changed, so a terminal opened next has it.
#[cfg(windows)]
pub(crate) mod registry {
    use windows_sys::Win32::Foundation::{ERROR_FILE_NOT_FOUND, ERROR_SUCCESS};
    use windows_sys::Win32::System::Environment::ExpandEnvironmentStringsW;
    use windows_sys::Win32::System::Registry::{
        HKEY, HKEY_CURRENT_USER, KEY_QUERY_VALUE, KEY_SET_VALUE, REG_EXPAND_SZ, REG_SZ,
        RegCloseKey, RegOpenKeyExW, RegQueryValueExW, RegSetValueExW,
    };
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        HWND_BROADCAST, SMTO_ABORTIFHUNG, SendMessageTimeoutW, WM_SETTINGCHANGE,
    };

    use super::{UserEnvironment, UserPath};

    pub(crate) struct Registry;

    fn wide(text: &str) -> Vec<u16> {
        text.encode_utf16().chain([0]).collect()
    }

    struct Key(HKEY);

    impl Drop for Key {
        fn drop(&mut self) {
            unsafe { RegCloseKey(self.0) };
        }
    }

    fn open(access: u32) -> Result<Key, String> {
        let mut key: HKEY = std::ptr::null_mut();
        let name = wide("Environment");
        let status =
            unsafe { RegOpenKeyExW(HKEY_CURRENT_USER, name.as_ptr(), 0, access, &mut key) };
        if status == ERROR_SUCCESS {
            Ok(Key(key))
        } else {
            Err(format!(
                "your environment could not be opened (error {status})"
            ))
        }
    }

    impl UserEnvironment for Registry {
        fn read(&mut self) -> Result<Option<UserPath>, String> {
            let key = open(KEY_QUERY_VALUE)?;
            let name = wide("Path");
            let (mut kind, mut size) = (0u32, 0u32);
            let status = unsafe {
                RegQueryValueExW(
                    key.0,
                    name.as_ptr(),
                    std::ptr::null(),
                    &mut kind,
                    std::ptr::null_mut(),
                    &mut size,
                )
            };
            if status == ERROR_FILE_NOT_FOUND {
                return Ok(None);
            }
            if status != ERROR_SUCCESS {
                return Err(format!("your PATH could not be read (error {status})"));
            }
            let mut data = vec![0u16; (size as usize).div_ceil(2)];
            let mut read = (data.len() * 2) as u32;
            let status = unsafe {
                RegQueryValueExW(
                    key.0,
                    name.as_ptr(),
                    std::ptr::null(),
                    &mut kind,
                    data.as_mut_ptr().cast(),
                    &mut read,
                )
            };
            if status != ERROR_SUCCESS {
                return Err(format!("your PATH could not be read (error {status})"));
            }
            if kind != REG_SZ && kind != REG_EXPAND_SZ {
                return Err("your PATH is not text; add Studio's folder to it yourself".into());
            }
            data.truncate(read as usize / 2);
            while data.last() == Some(&0) {
                data.pop();
            }
            let text = String::from_utf16(&data).map_err(|_| {
                "your PATH holds text Studio cannot read whole; add Studio's folder to it yourself"
                    .to_owned()
            })?;
            Ok(Some(UserPath {
                text,
                expands: kind == REG_EXPAND_SZ,
            }))
        }

        fn write(&mut self, path: &UserPath) -> Result<(), String> {
            let key = open(KEY_SET_VALUE)?;
            let name = wide("Path");
            let data = wide(&path.text);
            let kind = if path.expands { REG_EXPAND_SZ } else { REG_SZ };
            let status = unsafe {
                RegSetValueExW(
                    key.0,
                    name.as_ptr(),
                    0,
                    kind,
                    data.as_ptr().cast(),
                    (data.len() * 2) as u32,
                )
            };
            if status != ERROR_SUCCESS {
                return Err(format!("your PATH could not be saved (error {status})"));
            }
            let environment = wide("Environment");
            let mut result = 0usize;
            unsafe {
                SendMessageTimeoutW(
                    HWND_BROADCAST,
                    WM_SETTINGCHANGE,
                    0,
                    environment.as_ptr() as isize,
                    SMTO_ABORTIFHUNG,
                    5000,
                    &mut result,
                )
            };
            Ok(())
        }

        fn expand(&self, entry: &str) -> String {
            let source = wide(entry);
            let size =
                unsafe { ExpandEnvironmentStringsW(source.as_ptr(), std::ptr::null_mut(), 0) };
            if size == 0 {
                return entry.to_owned();
            }
            let mut expanded = vec![0u16; size as usize];
            let written =
                unsafe { ExpandEnvironmentStringsW(source.as_ptr(), expanded.as_mut_ptr(), size) };
            if written == 0 || written > size {
                return entry.to_owned();
            }
            expanded.truncate(written as usize - 1);
            String::from_utf16(&expanded).unwrap_or_else(|_| entry.to_owned())
        }
    }
}

/// Installs the command for the binary at `exe` as `placement` says.
pub(crate) fn install(exe: &Path, placement: &Placement) -> Result<Installed, NotInstalled> {
    match placement {
        #[cfg(unix)]
        Placement::Link { dir, admin } => match link(exe, dir) {
            #[cfg(target_os = "macos")]
            Err(NotInstalled::NeedsAdmin) if *admin => link_as_admin(exe, dir),
            done => {
                let _ = admin;
                done
            }
        },
        #[cfg(windows)]
        Placement::UserPath { dir } => add_to_user_path(dir, exe, &mut registry::Registry),
        #[allow(unreachable_patterns)]
        _ => Err(NotInstalled::Failed(
            "this platform puts the command elsewhere".into(),
        )),
    }
}

/// Whether `dir` is one of the folders in `path` (the PATH variable).
pub(crate) fn on_path(dir: &Path, path: &std::ffi::OsStr) -> bool {
    std::env::split_paths(path).any(|entry| entry == dir)
}

/// What the person is told: the outcome, and where the command is.
pub(crate) fn said(outcome: &Result<Installed, NotInstalled>, placement: &Placement) -> String {
    let path_now = std::env::var_os("PATH").unwrap_or_default();
    let missing_from_path = |dir: &Path| {
        if on_path(dir, &path_now) {
            String::new()
        } else {
            format!(
                " {} is not on your PATH yet: add it in your shell's profile.",
                dir.display()
            )
        }
    };
    match (outcome, placement) {
        (Ok(Installed::Made { .. } | Installed::Already { .. }), Placement::UserPath { dir }) => {
            format!(
                "{} is on your PATH: a terminal opened from now on runs {COMMAND}.",
                dir.display()
            )
        }
        (Ok(Installed::Made { path }), Placement::Link { dir, .. }) => format!(
            "{COMMAND} is installed at {}: a terminal, and an agent it runs, can reach Studio.{}",
            path.display(),
            missing_from_path(dir)
        ),
        (Ok(Installed::Already { path }), Placement::Link { dir, .. }) => format!(
            "{COMMAND} is already installed at {}.{}",
            path.display(),
            missing_from_path(dir)
        ),
        (Err(NotInstalled::Taken { path }), _) => format!(
            "{} is another program, which Studio leaves as it is. Remove it, then install the \
             command again.",
            path.display()
        ),
        (Err(NotInstalled::NeedsAdmin), Placement::Link { dir, .. }) => format!(
            "{COMMAND} was not installed: {} needs an administrator.",
            dir.display()
        ),
        (Err(NotInstalled::NeedsAdmin), Placement::UserPath { .. }) => {
            format!("{COMMAND} was not installed: it needs an administrator.")
        }
        (Err(NotInstalled::Failed(why)), _) => format!("{COMMAND} was not installed: {why}"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The variables the agent panel gives its agent (spec 056) are the ones the command reads:
    /// the window it acts in, the data directory whose control socket it calls, and who calls.
    #[test]
    fn the_agent_is_given_the_variables_the_command_reads() {
        assert_eq!(
            agent_provider::given_names().collect::<Vec<_>>(),
            [
                studio_control::client::WINDOW_VAR,
                studio_settings::DATA_VAR,
                studio_control::client::CALLER_VAR,
            ]
        );
    }

    /// The command is found where the binary is: the binary itself, or a copy beside it; a
    /// folder without one has none.
    #[test]
    fn the_command_is_found_beside_the_binary() {
        let dir = tempfile::tempdir().unwrap();
        let command = dir
            .path()
            .join(format!("{COMMAND}{}", std::env::consts::EXE_SUFFIX));
        let other = dir.path().join("snapshot");
        assert_eq!(folder_with_command(&other), None);
        std::fs::write(&command, "").unwrap();
        assert_eq!(folder_with_command(&command), Some(dir.path().to_owned()));
        assert_eq!(folder_with_command(&other), Some(dir.path().to_owned()));
    }

    /// Each platform's place for the command: a link in a folder on PATH, or Studio's folder on
    /// the user's PATH.
    #[test]
    fn each_platform_has_one_place_for_the_command() {
        let placement = Placement::here(
            Path::new("/apps/Studio/omnigraph-studio"),
            Path::new("/home/ada"),
        );
        let expected = if cfg!(windows) {
            Placement::UserPath {
                dir: PathBuf::from("/apps/Studio"),
            }
        } else if cfg!(target_os = "macos") {
            Placement::Link {
                dir: PathBuf::from("/usr/local/bin"),
                admin: true,
            }
        } else {
            Placement::Link {
                dir: PathBuf::from("/home/ada/.local/bin"),
                admin: false,
            }
        };
        assert_eq!(placement, expected);
    }

    /// The link is made, its folder too when missing; made again it is already there; an old
    /// link is pointed at this binary; another program at its place is left as it is.
    #[cfg(unix)]
    #[test]
    fn the_command_is_linked_and_never_over_another_program() {
        let root = tempfile::tempdir().unwrap();
        let exe = root.path().join("Studio").join(COMMAND);
        std::fs::create_dir_all(exe.parent().unwrap()).unwrap();
        std::fs::write(&exe, "studio").unwrap();
        let dir = root.path().join("home").join(".local").join("bin");
        let path = dir.join(COMMAND);

        assert_eq!(link(&exe, &dir), Ok(Installed::Made { path: path.clone() }));
        assert_eq!(std::fs::read_link(&path).unwrap(), exe);
        assert_eq!(
            link(&exe, &dir),
            Ok(Installed::Already { path: path.clone() })
        );

        let old = root.path().join("Old").join(COMMAND);
        std::fs::remove_file(&path).unwrap();
        std::os::unix::fs::symlink(&old, &path).unwrap();
        assert_eq!(link(&exe, &dir), Ok(Installed::Made { path: path.clone() }));
        assert_eq!(
            std::fs::read_link(&path).unwrap(),
            exe,
            "an old link is pointed here"
        );

        std::fs::remove_file(&path).unwrap();
        std::fs::write(&path, "someone else's program").unwrap();
        assert_eq!(
            link(&exe, &dir),
            Err(NotInstalled::Taken { path: path.clone() })
        );
        assert_eq!(
            std::fs::read_to_string(&path).unwrap(),
            "someone else's program"
        );
        let names: Vec<_> = std::fs::read_dir(&dir)
            .unwrap()
            .map(|entry| entry.unwrap().file_name())
            .collect();
        assert_eq!(names, [COMMAND], "nothing else is left in the folder");
    }

    /// A user's PATH as a test holds it: what reading it gives, and what was written.
    struct Held {
        read: Result<Option<UserPath>, String>,
        written: Vec<UserPath>,
    }

    impl UserEnvironment for Held {
        fn read(&mut self) -> Result<Option<UserPath>, String> {
            self.read.clone()
        }
        fn write(&mut self, path: &UserPath) -> Result<(), String> {
            self.written.push(path.clone());
            Ok(())
        }
        fn expand(&self, entry: &str) -> String {
            entry.replace("%LOCALAPPDATA%", r"C:\Users\Zoë\AppData\Local")
        }
    }

    fn held(read: Result<Option<UserPath>, String>) -> Held {
        Held {
            read,
            written: Vec::new(),
        }
    }

    /// The user's PATH gains Studio's folder once, compared as Windows compares folders, its
    /// variables expanded. It is written back as it was read, its other entries' text, variables
    /// and letters outside ASCII as they were and its type kept; a PATH that could not be read is
    /// never written over, and the person is told why.
    #[test]
    fn studios_folder_joins_the_users_path_once() {
        let dir = Path::new(r"C:\Users\Zoë\AppData\Local\Programs\Omnigraph Studio");
        let exe = dir.join("omnigraph-studio.exe");
        let path = |text: &str, expands| UserPath {
            text: text.to_owned(),
            expands,
        };

        let mut environment = held(Ok(Some(path(r"%USERPROFILE%\bin;C:\Tools\Zoë;", true))));
        assert!(matches!(
            add_to_user_path(dir, &exe, &mut environment),
            Ok(Installed::Made { .. })
        ));
        assert_eq!(
            environment.written,
            [path(
                r"%USERPROFILE%\bin;C:\Tools\Zoë;C:\Users\Zoë\AppData\Local\Programs\Omnigraph Studio",
                true
            )]
        );

        let mut environment = held(Ok(Some(path(r"C:\Tools", false))));
        add_to_user_path(dir, &exe, &mut environment).unwrap();
        assert!(!environment.written[0].expands, "a REG_SZ PATH stays one");

        let mut environment = held(Ok(None));
        add_to_user_path(dir, &exe, &mut environment).unwrap();
        assert_eq!(environment.written[0].text, dir.to_str().unwrap());

        for there in [
            r"C:\Windows;C:\USERS\ZOË\APPDATA\LOCAL\PROGRAMS\OMNIGRAPH STUDIO\",
            r"%LOCALAPPDATA%\Programs\Omnigraph Studio",
        ] {
            let mut environment = held(Ok(Some(path(there, true))));
            assert!(matches!(
                add_to_user_path(dir, &exe, &mut environment),
                Ok(Installed::Already { .. })
            ));
            assert!(environment.written.is_empty(), "{there}");
        }

        let mut environment = held(Err("your PATH could not be read (error 5)".into()));
        assert_eq!(
            add_to_user_path(dir, &exe, &mut environment),
            Err(NotInstalled::Failed(
                "your PATH could not be read (error 5)".into()
            ))
        );
        assert!(
            environment.written.is_empty(),
            "nothing replaces a PATH not read"
        );
    }

    /// The person is told where the command is, and when its folder is not on PATH.
    #[test]
    fn the_outcome_says_where_the_command_is() {
        let placement = Placement::Link {
            dir: PathBuf::from("/nowhere/on/path"),
            admin: false,
        };
        let made = Ok(Installed::Made {
            path: PathBuf::from("/nowhere/on/path/omnigraph-studio"),
        });
        let text = said(&made, &placement);
        assert!(
            text.contains("installed at /nowhere/on/path/omnigraph-studio"),
            "{text}"
        );
        assert!(
            text.contains("/nowhere/on/path is not on your PATH yet"),
            "{text}"
        );
        let taken = Err(NotInstalled::Taken {
            path: PathBuf::from("/usr/local/bin/omnigraph-studio"),
        });
        assert!(said(&taken, &placement).contains("another program"));
        assert!(
            on_path(Path::new("/usr/bin"), std::ffi::OsStr::new("/bin:/usr/bin")) || cfg!(windows)
        );
    }
}
