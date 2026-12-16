//! What a session's agent is started with, and what may start it (second review of PR #232,
//! finding 1).
//!
//! A **generation** is one run of a session's program. It is started from a [`LaunchConfig`],
//! validated once and fixed for the generation's life: the agent, its model, the demo or a
//! live program, the working folder (canonical, checked off the main thread), the access its
//! program was told, whether it is recorded, and the provider's conversation it resumes.
//! Everything the panel shows of a running agent (the folder in its footer, its access and
//! model) is read from the running generation, and from the next one's configuration only
//! when none runs, said as such.
//!
//! The settings decide what may start: local agents must be turned on and a working folder set.
//! [`LocalAgents`] holds both as Studio last read them, with the folder checked on the
//! background executor, so nothing on the main thread touches the filesystem to know it. When
//! either changes, every running session is reconciled with it ([`LiveSession::reconcile`]):
//! a generation the new settings would not start ends, now when its agent is idle, after
//! stopping its turn when it is not; and an elevated access returns to Ask first, since what
//! it was granted for is no longer what would run.

use std::path::{Path, PathBuf};

use agent_provider::{Access, ProviderId};
use gpui::{App, AppContext as _, Global};
use studio_settings::StudioSettings;

use crate::live::{self, LiveSession};

/// A generation's launch configuration: fixed from the moment its program starts.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct LaunchConfig {
    pub provider: ProviderId,
    /// The model chosen, by its place in the provider's list.
    pub model: usize,
    /// The scripted demo in place of the provider's program.
    pub demo: bool,
    /// The folder it works in, canonical.
    pub folder: PathBuf,
    pub access: Access,
    /// Whether its program's lines are recorded (`STUDIO_AGENT_RECORD_DIR`).
    pub recording: bool,
    /// The provider's own conversation it resumes, if any.
    pub resume: Option<String>,
}

impl LaunchConfig {
    /// Whether a generation started from `self` runs what `next` would: the same agent, model,
    /// program, folder, access and recording. Which conversation it resumes does not matter.
    pub fn same_scope(&self, next: &LaunchConfig) -> bool {
        (
            self.provider,
            self.model,
            self.demo,
            &self.folder,
            self.access,
            self.recording,
        ) == (
            next.provider,
            next.model,
            next.demo,
            &next.folder,
            next.access,
            next.recording,
        )
    }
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

    /// Whether a generation of `provider`, live or the demo, working in the canonical `folder`,
    /// may resume it: the same agent, live, in the same folder. Anything else would continue a
    /// conversation in a context it never ran in.
    pub fn resumable(&self, provider: ProviderId, demo: bool, folder: &Path) -> bool {
        !demo && self.provider == provider && self.folder == folder
    }
}

/// The working folder as the settings name it, and what Studio found there.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) enum Folder {
    #[default]
    Unset,
    /// Being checked on the background executor.
    Checking(PathBuf),
    /// A folder, canonical.
    Ready(PathBuf),
    /// Not a folder Studio can find.
    Missing(PathBuf),
}

/// Local agents as the settings allow them.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct LocalAgents {
    pub enabled: bool,
    pub folder: Folder,
    /// The folder setting the check is for.
    named: Option<PathBuf>,
}

impl Global for LocalAgents {}

impl LocalAgents {
    /// Where a live agent would start, or why none may.
    pub fn folder(&self) -> Result<&Path, String> {
        if !self.enabled {
            return Err(OFF.to_owned());
        }
        // A system whose agents Studio cannot contain runs none (second review, finding 5).
        agent_provider::live_supported().map_err(str::to_owned)?;
        match &self.folder {
            Folder::Ready(folder) => Ok(folder),
            Folder::Unset => Err(NO_FOLDER.to_owned()),
            Folder::Checking(_) => Err(CHECKING.to_owned()),
            Folder::Missing(folder) => Err(format!(
                "The working folder {} is not a folder Studio can find. Set another in \
                 Settings, under Agents.",
                folder.display()
            )),
        }
    }
}

pub(crate) const OFF: &str = "Local agents are off. Turn on Run local agents in Settings, under \
                              Agents, to start Claude Code or Codex on this computer, or play \
                              the demo.";
const NO_FOLDER: &str =
    "Set the folder the agent works in, in Settings under Agents, Working folder.";
const CHECKING: &str = "Studio is still checking the working folder. Send again in a moment.";

/// Reads the settings now and whenever they change.
pub(crate) fn init(cx: &mut App) {
    cx.set_global(LocalAgents::default());
    take_settings(cx);
    cx.observe_global::<StudioSettings>(take_settings).detach();
}

/// Takes the agents' settings: a folder newly named is checked off the main thread, and every
/// running session is reconciled with what changed.
fn take_settings(cx: &mut App) {
    let agents = StudioSettings::get(cx).agents.clone();
    let mut state = cx.global::<LocalAgents>().clone();
    let was = state.clone();
    state.enabled = agents.live;
    // Nothing is looked at, not even the folder, while local agents are off.
    let named = agents.folder.filter(|_| agents.live);
    if state.named != named {
        state.named = named.clone();
        state.folder = match &named {
            None => Folder::Unset,
            Some(folder) => {
                let folder = folder.clone();
                let check = cx.background_spawn({
                    let folder = folder.clone();
                    async move { checked(&folder) }
                });
                let checking = folder.clone();
                cx.spawn(async move |cx| {
                    let found = check.await;
                    cx.update(|cx| {
                        let mut state = cx.global::<LocalAgents>().clone();
                        // A later setting has its own check.
                        if state.named.as_ref() == Some(&folder) {
                            state.folder = found;
                            changed(state, cx);
                        }
                    });
                })
                .detach();
                Folder::Checking(checking)
            }
        };
    }
    if state != was {
        changed(state, cx);
    }
}

/// What a folder setting names: the folder, canonical, or missing.
fn checked(folder: &Path) -> Folder {
    match std::fs::canonicalize(folder) {
        Ok(found) if found.is_dir() => Folder::Ready(found),
        _ => Folder::Missing(folder.to_owned()),
    }
}

/// Keeps `state` and reconciles every running session with it.
fn changed(state: LocalAgents, cx: &mut App) {
    let was = cx.global::<LocalAgents>().clone();
    // An elevated access was granted for what would run then; when local agents or their
    // folder change, it is not what would run now.
    let scope_changed = was.enabled != state.enabled || was.named != state.named;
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

/// The working folder's name, for the bar under the composer, and what it says when pointed
/// at: the running generation's, else the next one's, or what keeps one from starting.
pub(crate) fn folder_label(session: &LiveSession, cx: &App) -> (String, String) {
    let name = |folder: &Path| {
        folder
            .file_name()
            .map(|name| name.to_string_lossy().into_owned())
            .unwrap_or_else(|| folder.display().to_string())
    };
    if let Some(launched) = session.launched() {
        if launched.demo {
            return ("Demo".to_owned(), "The demo runs nothing.".to_owned());
        }
        return (
            name(&launched.folder),
            format!("The agent runs in {}", launched.folder.display()),
        );
    }
    if session.demo {
        return ("Demo".to_owned(), "The demo runs nothing.".to_owned());
    }
    let agents = cx.try_global::<LocalAgents>().cloned().unwrap_or_default();
    if let (true, Err(why)) = (agents.enabled, agent_provider::live_supported()) {
        return ("Local agents unavailable".to_owned(), why.to_owned());
    }
    match (agents.enabled, &agents.folder) {
        (false, _) => ("Local agents off".to_owned(), OFF.to_owned()),
        (true, Folder::Ready(folder)) => (
            name(folder),
            format!(
                "With your next message the agent starts in {}",
                folder.display()
            ),
        ),
        (true, Folder::Checking(_)) => ("Checking folder".to_owned(), CHECKING.to_owned()),
        (true, Folder::Missing(folder)) => (
            "Folder not found".to_owned(),
            format!("{} is not a folder Studio can find.", folder.display()),
        ),
        (true, Folder::Unset) => ("No working folder".to_owned(), NO_FOLDER.to_owned()),
    }
}

/// What the agent can reach, for the empty conversation: in its provider's words for the
/// access it would run with, and what Studio gives it, which is nothing of its own.
pub(crate) fn reach(provider: ProviderId, access: Access, demo: bool) -> String {
    if demo {
        return "The demo plays a scripted conversation. Nothing runs and nothing is sent."
            .to_owned();
    }
    let info = provider.info();
    format!(
        "{} runs on this computer with its own sign-in, in the working folder set in Settings. \
         {} Studio gives it nothing of its own: no graph, no Studio token, no Studio setting; \
         only what you type.",
        info.label,
        info.policy(access).says,
    )
}
