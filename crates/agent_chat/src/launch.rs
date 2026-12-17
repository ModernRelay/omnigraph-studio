//! What a session's agent is started with, and what may start it (second review of PR #232,
//! finding 1).
//!
//! A **generation** is one run of a session's program. It is started from a [`LaunchConfig`],
//! validated once and fixed for the generation's life: the agent, its model and effort, the demo
//! or a live program, the working folder (canonical, checked off the main thread), the access
//! its program was told, whether it is recorded, and the provider's conversation it resumes.
//! Everything the panel shows of a running agent (the folder in its footer, its access and
//! model) is read from the running generation, and from the next one's configuration only
//! when none runs, said as such.
//!
//! The settings decide what may start: local agents, on by default, must be on. A session's
//! working folder is one answer, resolved at launch ([`LocalAgents::asked`]): the folder picked
//! for the session under its composer, else the setting's, else Studio's own
//! ([`studio_folder`], made when an agent first starts there). Each folder asked for is checked
//! on the background executor ([`check_folder`]), so nothing on the main thread touches the
//! filesystem to know it, and the home folder itself or the file system's root is refused. When
//! a setting changes, every running session is reconciled with it ([`LiveSession::reconcile`]):
//! a generation the new settings would not start ends, now when its agent is idle, after
//! stopping its turn when it is not; and an elevated access returns to Ask first, since what
//! it was granted for is no longer what would run.

use std::collections::HashMap;
use std::path::{Path, PathBuf};

use agent_provider::{Access, PromptContext, ProviderId, StudioControl};
use gpui::{App, AppContext as _, Global};
use studio_settings::StudioSettings;

use crate::live::{self, LiveSession};

/// A generation's launch configuration: fixed from the moment its program starts.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct LaunchConfig {
    pub provider: ProviderId,
    /// The model chosen, by the id its program gave (`None`: the program's default).
    pub model: Option<String>,
    /// The effort chosen, by the id its program gave (`None`: the model's default).
    pub effort: Option<String>,
    /// The scripted demo in place of the provider's program.
    pub demo: bool,
    /// The folder it works in, canonical: resolved once, at launch.
    pub folder: PathBuf,
    /// Whether `folder` is Studio's own, not made yet: the launch makes it.
    pub make_folder: bool,
    pub access: Access,
    /// Whether its program's lines are recorded (`STUDIO_AGENT_RECORD_DIR`).
    pub recording: bool,
    /// The provider's own conversation it resumes, if any.
    pub resume: Option<String>,
    /// What its program is told of Studio (spec 056, "The agent knows it's in Studio"):
    /// whether it may control Studio, the window its command acts in, and where that command
    /// is.
    pub context: PromptContext,
}

impl LaunchConfig {
    /// Whether a generation started from `self` runs what `next` would: the same agent, model,
    /// effort, program, folder, access and recording, and the same reach into Studio (whether
    /// it may control it, and with which command). Which conversation it resumes does not
    /// matter, nor which window it acts in: a generation keeps the window it started in, and
    /// the next one takes the window its first message comes from.
    pub fn same_scope(&self, next: &LaunchConfig) -> bool {
        (
            self.provider,
            &self.model,
            &self.effort,
            self.demo,
            &self.folder,
            self.access,
            self.recording,
            studio_reach(&self.context),
        ) == (
            next.provider,
            &next.model,
            &next.effort,
            next.demo,
            &next.folder,
            next.access,
            next.recording,
            studio_reach(&next.context),
        )
    }
}

/// What of `context` decides what an agent may do in Studio: whether it may control it, and
/// the command it is given to.
fn studio_reach(context: &PromptContext) -> Option<Option<&Path>> {
    context
        .control
        .as_ref()
        .map(|control| control.command.as_deref())
}

/// The provider's own conversation (Claude Code's session, Codex's thread) and the context it
/// ran in: which agent, and the canonical folder. Only a live program's is kept; the demo's
/// is a recording's, which no live program has (third review of PR #232, finding 10).
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct ProviderSession {
    pub id: String,
    pub provider: ProviderId,
    pub folder: PathBuf,
}

impl ProviderSession {
    /// The conversation a live generation started from `launched` named.
    pub fn of(id: String, launched: &LaunchConfig) -> Option<Self> {
        (!launched.demo).then(|| Self {
            id,
            provider: launched.provider,
            folder: launched.folder.clone(),
        })
    }

    /// It as a session keeps it.
    pub fn kept(&self) -> crate::sessions::KeptConversation {
        crate::sessions::KeptConversation {
            provider: self.provider.info().program.to_owned(),
            id: self.id.clone(),
            folder: self.folder.clone(),
        }
    }

    /// A conversation a session kept, with the agent that named it; `None` for an agent this
    /// Studio does not run.
    pub fn of_kept(kept: &crate::sessions::KeptConversation) -> Option<Self> {
        Some(Self {
            id: kept.id.clone(),
            provider: kept.provider_id()?,
            folder: kept.folder.clone(),
        })
    }

    /// Whether a generation of `provider`, live or the demo, working in the canonical `folder`,
    /// may resume it: the same agent, live, in the same folder. Anything else would continue a
    /// conversation in a context it never ran in.
    pub fn resumable(&self, provider: ProviderId, demo: bool, folder: &Path) -> bool {
        !demo && self.provider == provider && self.folder == folder
    }
}

/// What Studio found of a folder an agent may work in, checked on the background executor.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum Folder {
    Checking,
    /// A folder an agent may work in, canonical. `make`: Studio's own, not made yet; the launch
    /// that first needs it makes it.
    Ready {
        path: PathBuf,
        make: bool,
    },
    /// Not a folder Studio can find.
    Missing,
    /// A folder no agent works in, and why.
    Refused(&'static str),
}

/// Local agents as the settings allow them, and each working folder asked for, as found.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct LocalAgents {
    pub enabled: bool,
    /// Whether the person lets other programs, such as agents, control Studio
    /// (`control.enabled`, spec 055): the one gate for what an agent is told of Studio and can
    /// reach of it (spec 056).
    pub control: bool,
    /// The folder of the `omnigraph-studio` that is this Studio, put first on an agent's PATH
    /// while it may control Studio; none when this Studio has none beside it
    /// ([`crate::set_studio_command`]).
    pub command: Option<PathBuf>,
    /// The setting's folder: where a session that picked none works.
    setting: Option<PathBuf>,
    /// Studio's own folder ([`studio_folder`]), once found off the main thread.
    studio: Option<PathBuf>,
    /// Each folder asked for, as found.
    found: HashMap<PathBuf, Folder>,
}

impl Default for LocalAgents {
    fn default() -> Self {
        Self {
            enabled: true,
            control: false,
            command: None,
            setting: None,
            studio: None,
            found: HashMap::new(),
        }
    }
}

impl Global for LocalAgents {}

impl LocalAgents {
    /// The folder a session whose own is `own` works in: its own, else the setting's, else
    /// Studio's. The one place it is decided; `None` until Studio's own is found.
    pub fn asked(&self, own: Option<&Path>) -> Option<PathBuf> {
        own.or(self.setting.as_deref())
            .or(self.studio.as_deref())
            .map(Path::to_owned)
    }

    /// What Studio found of the folder a session whose own is `own` works in.
    pub fn found(&self, own: Option<&Path>) -> Option<&Folder> {
        self.found.get(&self.asked(own)?)
    }

    /// What a live agent is told of Studio when it starts with its first message from `window`
    /// ([`PromptContext`]): while the person lets programs control Studio, the window its
    /// command acts in, Studio's data directory, where its control socket is, and the folder of
    /// Studio's own command; else nothing but that it may not.
    pub fn context(&self, window: Option<gpui::AnyWindowHandle>) -> PromptContext {
        PromptContext {
            control: self.control.then(|| StudioControl {
                window: window.map(studio_workspace::workspace_snapshot::window_id),
                data_dir: studio_settings::data_dir(),
                command: self.command.clone(),
            }),
        }
    }

    /// Where a live agent of a session whose own folder is `own` would start, and whether that
    /// folder is to be made, or why none may.
    pub fn folder(&self, own: Option<&Path>) -> Result<(PathBuf, bool), String> {
        if !self.enabled {
            return Err(OFF.to_owned());
        }
        // A system whose agents Studio cannot contain runs none (second review, finding 5).
        agent_provider::live_supported().map_err(str::to_owned)?;
        let asked = self.asked(own).ok_or_else(|| CHECKING.to_owned())?;
        match self.found.get(&asked) {
            Some(Folder::Ready { path, make }) => Ok((path.clone(), *make)),
            Some(Folder::Missing) => Err(format!(
                "Studio cannot find {}. Pick another folder under the composer.",
                asked.display()
            )),
            Some(Folder::Refused(why)) => Err((*why).to_owned()),
            Some(Folder::Checking) | None => Err(CHECKING.to_owned()),
        }
    }
}

pub(crate) const OFF: &str =
    "Local agents are off. Turn on Run local agents in Settings, or play the demo.";
const CHECKING: &str = "Still checking the working folder. Send again in a moment.";
const HOME_REFUSED: &str =
    "An agent cannot work in your whole home folder. Pick a folder inside it.";
/// Why a folder whose path is not text is refused: the session keeps its folder as JSON, which
/// holds only text (fourth review of PR #232, finding 3).
pub(crate) const NOT_TEXT: &str =
    "This folder's path is not text (UTF-8), which Studio needs. Pick another, or rename it.";
const ROOT_REFUSED: &str =
    "An agent cannot work at the top of the file system. Pick a folder inside it.";

/// The name of Studio's own working folder.
const STUDIO_FOLDER: &str = "Omnigraph Studio";

/// Studio's own working folder, where an agent works when neither the session nor the setting
/// names one: Omnigraph Studio in the documents folder the platform names (`dirs`: macOS's
/// Documents, Windows' known Documents folder, XDG's on Linux), else in the home folder.
pub(crate) fn studio_folder(documents: Option<PathBuf>, home: Option<PathBuf>) -> Option<PathBuf> {
    documents.or(home).map(|folder| folder.join(STUDIO_FOLDER))
}

/// Reads the settings now and whenever they change.
pub(crate) fn init(cx: &mut App) {
    cx.set_global(LocalAgents::default());
    take_settings(cx);
    cx.observe_global::<StudioSettings>(take_settings).detach();
}

/// Takes the agents' settings, and every running session is reconciled with what changed.
/// Nothing is looked at while local agents are off, not even a folder.
fn take_settings(cx: &mut App) {
    let settings = StudioSettings::get(cx);
    let (agents, control) = (settings.agents.clone(), settings.control.enabled);
    let mut state = cx.global::<LocalAgents>().clone();
    let was = state.clone();
    state.enabled = agents.live;
    state.control = control;
    state.setting = agents.folder;
    if state != was {
        changed(state, cx);
    }
    let state = cx.global::<LocalAgents>().clone();
    if !state.enabled {
        return;
    }
    if let Some(setting) = state.setting {
        check_folder(setting, false, cx);
    }
    if state.studio.is_none() {
        let found = cx
            .background_spawn(async { studio_folder(dirs::document_dir(), std::env::home_dir()) });
        cx.spawn(async move |cx| {
            let Some(studio) = found.await else {
                return;
            };
            cx.update(|cx| {
                let mut state = cx.global::<LocalAgents>().clone();
                state.studio = Some(studio.clone());
                changed(state, cx);
                check_folder(studio, false, cx);
            });
        })
        .detach();
    }
}

/// Checks `asked` on the background executor, unless it was found already and `again` is not
/// asked for (a folder found missing, looked at again when the person sends again).
pub(crate) fn check_folder(asked: PathBuf, again: bool, cx: &mut App) {
    let Some(state) = cx.try_global::<LocalAgents>() else {
        return;
    };
    let known = state
        .found
        .get(&asked)
        .is_some_and(|found| !again || *found == Folder::Checking);
    if !state.enabled || known {
        return;
    }
    let owned = state.studio.as_ref() == Some(&asked);
    cx.global_mut::<LocalAgents>()
        .found
        .insert(asked.clone(), Folder::Checking);
    let home = std::env::home_dir();
    let check = cx.background_spawn({
        let asked = asked.clone();
        async move { checked(&asked, owned, home.as_deref()) }
    });
    cx.spawn(async move |cx| {
        let found = check.await;
        cx.update(|cx| {
            let mut state = cx.global::<LocalAgents>().clone();
            state.found.insert(asked, found);
            changed(state, cx);
        });
    })
    .detach();
}

/// What `asked` is as a working folder. Studio's own (`owned`) may not exist yet: its parent
/// must, and it is made when an agent first starts there. Any other must be a folder already.
/// Either way the home folder itself (`home`) and the file system's root are refused.
pub(crate) fn checked(asked: &Path, owned: bool, home: Option<&Path>) -> Folder {
    let (path, make) = if owned {
        let (Some(parent), Some(name)) = (asked.parent(), asked.file_name()) else {
            return Folder::Missing;
        };
        let Ok(parent) = std::fs::canonicalize(parent) else {
            return Folder::Missing;
        };
        let path = parent.join(name);
        match std::fs::metadata(&path) {
            Ok(meta) if meta.is_dir() => (std::fs::canonicalize(&path).unwrap_or(path), false),
            Ok(_) => return Folder::Missing,
            Err(_) => (path, true),
        }
    } else {
        match std::fs::canonicalize(asked) {
            Ok(path) if path.is_dir() => (path, false),
            _ => return Folder::Missing,
        }
    };
    // What a session keeps of where its agent ran must be written as it is.
    if path.to_str().is_none() {
        return Folder::Refused(NOT_TEXT);
    }
    let home = home.and_then(|home| std::fs::canonicalize(home).ok());
    if home.as_deref() == Some(path.as_path()) {
        return Folder::Refused(HOME_REFUSED);
    }
    if path.parent().is_none() {
        return Folder::Refused(ROOT_REFUSED);
    }
    Folder::Ready { path, make }
}

/// Keeps `state` and reconciles every running session with it.
pub(crate) fn changed(state: LocalAgents, cx: &mut App) {
    let was = cx.global::<LocalAgents>().clone();
    // An elevated access was granted for what would run then; when local agents, the
    // setting's folder or what an agent may reach of Studio change, it is not what would run
    // now.
    let scope_changed = was.enabled != state.enabled
        || was.setting != state.setting
        || was.control != state.control
        || was.command != state.command;
    // Turned off: no probe of local agents goes on (fourth review of PR #232, finding 4).
    if was.enabled && !state.enabled {
        crate::found::stop_probes(cx);
    }
    cx.set_global(state);
    for session in live::all(cx) {
        session.update(cx, |session, cx| {
            if scope_changed && session.access == Access::Full && !session.demo {
                session.access = Access::Ask;
            }
            session.reconcile(cx);
        });
    }
}

/// The working folder under the composer, as its chip shows it.
pub(crate) struct FolderChip {
    /// Its name: the folder's, or what keeps an agent from starting.
    pub label: String,
    /// Its tooltip's line: the folder whole, or why no agent starts there.
    pub about: String,
    /// What it is, which its icon says.
    pub kind: ChipKind,
    /// Whether clicking it picks another folder for the session.
    pub picks: bool,
}

/// What the folder chip shows, which its icon says.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum ChipKind {
    /// A folder an agent works in.
    Folder,
    /// A folder no agent may work in, or none at all.
    Refused,
    /// The demo, which works in none.
    Demo,
}

/// The demo, in one sentence: under the agent's name in its empty conversation, and on its chip.
pub(crate) const DEMO_NOTE: &str = "A recording: nothing runs or is sent.";

/// A path as a person reads it: the home folder as `~`.
fn shown(path: &Path) -> String {
    match std::env::home_dir().and_then(|home| path.strip_prefix(home).ok().map(Path::to_owned)) {
        Some(inside) if inside.as_os_str().is_empty() => "~".to_owned(),
        Some(inside) => format!("~/{}", inside.display()),
        None => path.display().to_string(),
    }
}

/// The session's working folder as its chip shows it: the running generation's, else the next
/// one's, or what keeps one from starting.
pub(crate) fn folder_chip(session: &LiveSession, cx: &App) -> FolderChip {
    let name = |folder: &Path| {
        folder
            .file_name()
            .map(|name| name.to_string_lossy().into_owned())
            .unwrap_or_else(|| folder.display().to_string())
    };
    let chip = |label: String, about: String, kind: ChipKind, picks: bool| FolderChip {
        label,
        about,
        kind,
        picks,
    };
    let demo = || {
        chip(
            "Demo".to_owned(),
            DEMO_NOTE.to_owned(),
            ChipKind::Demo,
            false,
        )
    };
    // While its agent works, the folder stays: pick another once it is done.
    let picks = session.may_switch();
    if let Some(launched) = session.launched() {
        if launched.demo {
            return demo();
        }
        return chip(
            name(&launched.folder),
            shown(&launched.folder),
            ChipKind::Folder,
            picks,
        );
    }
    if session.demo {
        return demo();
    }
    let agents = cx.try_global::<LocalAgents>().cloned().unwrap_or_default();
    if let (true, Err(why)) = (agents.enabled, agent_provider::live_supported()) {
        return chip(
            "Local agents unavailable".to_owned(),
            why.to_owned(),
            ChipKind::Refused,
            false,
        );
    }
    if !agents.enabled {
        return chip(
            "Local agents off".to_owned(),
            "Turn on Run local agents in Settings.".to_owned(),
            ChipKind::Refused,
            false,
        );
    }
    let own = session.folder.as_deref();
    match agents.found(own) {
        Some(Folder::Ready { path, make: true }) => chip(
            name(path),
            format!("{}, made when the agent first starts", shown(path)),
            ChipKind::Folder,
            picks,
        ),
        Some(Folder::Ready { path, make: false }) => {
            chip(name(path), shown(path), ChipKind::Folder, picks)
        }
        Some(Folder::Missing) => chip(
            "Folder not found".to_owned(),
            format!(
                "{} was not found",
                shown(&agents.asked(own).unwrap_or_default())
            ),
            ChipKind::Refused,
            picks,
        ),
        Some(Folder::Refused(why)) => chip(
            "Pick another folder".to_owned(),
            (*why).to_owned(),
            ChipKind::Refused,
            picks,
        ),
        Some(Folder::Checking) | None => chip(
            "Checking folder".to_owned(),
            "Checking the working folder".to_owned(),
            ChipKind::Folder,
            false,
        ),
    }
}

/// What the empty conversation says of the agent: a lead of a sentence or two, with what its
/// access leaves to the person in its provider's summary, and the rest behind Details: the
/// policy's details, when it starts, and what Studio gives it: none of its own secrets, and,
/// while the person lets programs control Studio (`control`), its window and what it shows.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Reach {
    pub lead: String,
    pub details: Option<String>,
}

/// What the agent can reach, for the empty conversation, in its provider's words for the
/// access it would run with: never more reassuring than its policy row (second review of PR
/// #232), whose summary leads and whose details are behind the disclosure.
pub(crate) fn reach(provider: ProviderId, access: Access, demo: bool, control: bool) -> Reach {
    if demo {
        return Reach {
            lead: DEMO_NOTE.to_owned(),
            details: None,
        };
    }
    let info = provider.info();
    let studio = if control {
        "Studio gives it no graph, no Studio token and no Studio setting. As other programs \
         may control Studio, it can show you things in this window with omnigraph-studio, \
         and each message tells it what the window shows, by name and id."
    } else {
        "Studio gives it no graph, no Studio token and no Studio setting, and, as other \
         programs may not control Studio, nothing of this window: only what you type."
    };
    Reach {
        lead: format!(
            "Runs on this computer in the folder below. {}",
            info.policy(access).summary
        ),
        details: Some(format!(
            "{} It starts when you send a message, with its own sign-in. {studio}",
            info.details(access, control)
        )),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A session's folder is its own, else the setting's, else Studio's own; until Studio's own is
    /// found there is none. Studio's own is Omnigraph Studio in the documents folder, else in the
    /// home folder.
    #[test]
    fn a_sessions_folder_is_its_own_else_the_settings_else_studios() {
        let mut agents = LocalAgents::default();
        assert_eq!(agents.asked(None), None, "none until Studio's own is found");
        let studio = studio_folder(Some(PathBuf::from("/docs")), Some(PathBuf::from("/home/a")));
        assert_eq!(studio, Some(PathBuf::from("/docs/Omnigraph Studio")));
        agents.studio = studio.clone();
        assert_eq!(agents.asked(None), studio, "no setting: Studio's own");
        agents.setting = Some(PathBuf::from("/work"));
        assert_eq!(agents.asked(None), Some(PathBuf::from("/work")));
        assert_eq!(
            agents.asked(Some(Path::new("/picked"))),
            Some(PathBuf::from("/picked")),
            "the session's own first"
        );
        assert_eq!(
            studio_folder(None, Some(PathBuf::from("/home/a"))),
            Some(PathBuf::from("/home/a/Omnigraph Studio"))
        );
        assert_eq!(studio_folder(None, None), None);
    }

    /// Studio's own folder is made by the launch that first needs it, never over a file; any
    /// other folder must exist; the home folder itself and the file system's root are refused.
    #[test]
    fn a_folder_is_ready_to_make_missing_or_refused() {
        let home = tempfile::tempdir().unwrap();
        let documents = home.path().join("Documents");
        std::fs::create_dir(&documents).unwrap();
        let own = documents.join(STUDIO_FOLDER);
        let made_at = std::fs::canonicalize(&documents)
            .unwrap()
            .join(STUDIO_FOLDER);
        assert_eq!(
            checked(&own, true, Some(home.path())),
            Folder::Ready {
                path: made_at.clone(),
                make: true
            }
        );
        std::fs::create_dir(&own).unwrap();
        assert_eq!(
            checked(&own, true, Some(home.path())),
            Folder::Ready {
                path: made_at,
                make: false
            }
        );
        let in_a_file = home.path().join("note");
        std::fs::write(&in_a_file, "a file").unwrap();
        assert_eq!(
            checked(&in_a_file, true, Some(home.path())),
            Folder::Missing
        );

        let project = home.path().join("project");
        std::fs::create_dir(&project).unwrap();
        assert!(matches!(
            checked(&project, false, Some(home.path())),
            Folder::Ready { make: false, .. }
        ));
        assert_eq!(
            checked(&home.path().join("gone"), false, Some(home.path())),
            Folder::Missing
        );
        assert_eq!(
            checked(home.path(), false, Some(home.path())),
            Folder::Refused(HOME_REFUSED)
        );
        let root = std::env::temp_dir().ancestors().last().unwrap().to_owned();
        assert_eq!(
            checked(&root, false, Some(home.path())),
            Folder::Refused(ROOT_REFUSED)
        );
    }

    /// Fourth review of PR #232, finding 3: a folder whose path is not text could not be kept
    /// in a session's file. It is refused before an agent runs there, even when a link with a
    /// name of text leads to it. (Linux: macOS's file systems refuse such names.)
    #[cfg(target_os = "linux")]
    #[test]
    fn a_folder_whose_path_is_not_text_is_refused() {
        use std::os::unix::ffi::OsStrExt as _;
        let home = tempfile::tempdir().unwrap();
        let bytes = home.path().join(std::ffi::OsStr::from_bytes(b"caf\xe9"));
        std::fs::create_dir(&bytes).unwrap();
        assert_eq!(
            checked(&bytes, false, Some(home.path())),
            Folder::Refused(NOT_TEXT)
        );
        let link = home.path().join("cafe");
        std::os::unix::fs::symlink(&bytes, &link).unwrap();
        assert_eq!(
            checked(&link, false, Some(home.path())),
            Folder::Refused(NOT_TEXT)
        );
    }
}
