//! Which models each agent offers, as its program said, for the agent menu before the first
//! message: asked by [`agent_provider::ask_models`] once per scope and kept.
//!
//! A **scope** is what a launch starts the program with that can change what it offers: the
//! agent, its working folder (a project's settings) and the access it would have (Claude Code
//! loads no settings file under Ask first). The model and effort themselves, the conversation
//! it resumes and the recording are not part of it. Each scope is asked once, on the background
//! executor and only while local agents are on, as the look for agents runs (`found.rs`); its
//! answer is kept until the person asks Studio to look for agents again, which forgets every
//! answer. A program that did not say, or one not asked yet, offers its provider row's list,
//! which the menu marks as Studio's.

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::Arc;

use agent_provider::{Access, Found, Offered, PROVIDERS, ProviderId};
use gpui::{App, AppContext as _, Entity, Global};

use crate::launch::{Folder, LocalAgents};
use crate::live::{self, LiveEvent, LiveSession};

/// The most scopes kept: past it, the answers are forgotten and asked again when wanted.
const MOST_SCOPES: usize = 64;

/// How a scope's program is asked: [`agent_provider::ask_models`], or a stand-in in tests. Its
/// last argument says when to stop ([`crate::found::Probes`]).
#[derive(Clone, Copy)]
pub(crate) struct Asker(pub Ask);

/// What asks a program which models it has: the agent, its folder when made, the access, and
/// what says to stop.
pub(crate) type Ask =
    fn(ProviderId, Option<PathBuf>, Access, &dyn Fn() -> bool) -> Result<Offered, String>;

impl Global for Asker {}

impl Default for Asker {
    fn default() -> Self {
        Self(|id, folder, access, stopped| {
            agent_provider::ask_models(id, folder.as_deref(), access, stopped)
        })
    }
}

/// What a launch starts a program with that can change which models it offers.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub(crate) struct Scope {
    pub provider: ProviderId,
    /// The working folder, canonical.
    pub folder: PathBuf,
    /// Whether the folder is Studio's own, not made yet: it is asked in a temporary folder then.
    pub made: bool,
    pub access: Access,
}

/// What a scope's program said, or that it is being asked.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum Answer {
    Asking,
    Said(Arc<Offered>),
    /// It did not say: why, in Studio's words or the program's.
    NotSaid(String),
}

/// Every scope's answer, and the round of asking it belongs to: an answer from before the person
/// asked to look again is dropped.
#[derive(Default)]
pub(crate) struct ModelsFound {
    answers: HashMap<Scope, Answer>,
    round: u64,
}

impl Global for ModelsFound {}

/// Where the list the agent menu offers for an agent came from.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum Source {
    /// Its program said it.
    Program,
    /// Its program is being asked, or is about to be: the list is its row's until it answers.
    Asking,
    /// Its row's: its program was not asked (the demo, local agents off, the agent not found) or
    /// did not say, and why, when it was asked.
    Studio(Option<String>),
}

/// What the agent menu offers for one agent: its models, and where the list came from.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Shown {
    pub offered: Arc<Offered>,
    pub source: Source,
}

/// What the menus call a program's own default, model or effort.
pub(crate) const DEFAULT: &str = "Default";

/// One row of the model or the effort menu: the id passed to the program (`None`: its own
/// default), the name shown, and what is said of it under the pointer.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Choice {
    pub id: Option<String>,
    pub label: String,
    pub about: Option<String>,
}

impl Shown {
    /// The model menu's rows for this agent: the program's default, then each model it offers.
    pub(crate) fn models(&self) -> Vec<Choice> {
        let default = self
            .offered
            .default
            .as_ref()
            .map(|model| model.about.clone().unwrap_or_else(|| model.label.clone()));
        std::iter::once(Choice {
            id: None,
            label: DEFAULT.to_owned(),
            about: default,
        })
        .chain(self.offered.models.iter().map(|model| Choice {
            id: Some(model.id.clone()),
            label: model.label.clone(),
            about: model.about.clone(),
        }))
        .collect()
    }

    /// The effort menu's rows for `model` (`None`: the default): the model's default, then each
    /// effort it offers; none when the program did not say it offers any.
    pub(crate) fn efforts(&self, model: Option<&str>) -> Vec<Choice> {
        let Some(model) = self
            .offered
            .model(model)
            .filter(|model| !model.efforts.is_empty())
        else {
            return Vec::new();
        };
        std::iter::once(Choice {
            id: None,
            label: DEFAULT.to_owned(),
            about: model.default_effort.as_deref().map(capitalized),
        })
        .chain(model.efforts.iter().map(|effort| Choice {
            id: Some(effort.id.clone()),
            label: capitalized(&effort.id),
            about: effort.about.clone(),
        }))
        .collect()
    }

    /// The muted row over `agent`'s models when its program did not give them, and what it says
    /// under the pointer: that it is being asked, or that the list is Studio's, and why.
    pub(crate) fn note(&self, agent: &str) -> Option<(String, Option<String>)> {
        match &self.source {
            Source::Program => None,
            Source::Asking => Some((format!("Asking {agent} which models it has"), None)),
            Source::Studio(why) => Some((
                format!("Studio's list: {agent} did not say which models it has"),
                why.clone(),
            )),
        }
    }
}

/// A program's id for an effort as the menus show it: "high" is "High".
pub(crate) fn capitalized(id: &str) -> String {
    let mut chars = id.chars();
    chars.next().map_or_else(String::new, |first| {
        first.to_uppercase().chain(chars).collect()
    })
}

/// The scope `provider` would launch in for `session`: the session's folder, as found, and its
/// access for its own agent (another agent starts at Ask first). `None` for the demo, and while
/// local agents are off or the folder is not found: no program is asked then.
pub(crate) fn scope(session: &LiveSession, provider: ProviderId, cx: &App) -> Option<Scope> {
    if session.demo || agent_provider::live_supported().is_err() {
        return None;
    }
    let agents = cx.try_global::<LocalAgents>()?;
    if !agents.enabled {
        return None;
    }
    let Some(Folder::Ready { path, make }) = agents.found(session.folder.as_deref()) else {
        return None;
    };
    Some(Scope {
        provider,
        folder: path.clone(),
        made: !make,
        access: if provider == session.provider {
            session.access
        } else {
            Access::Ask
        },
    })
}

/// What the menu offers for `provider` in `session`: what its program said for the scope, else
/// its row's list.
pub(crate) fn shown(session: &LiveSession, provider: ProviderId, cx: &App) -> Shown {
    let fallback = || Arc::new(Offered::fallback(provider.info()));
    let Some(scope) = scope(session, provider, cx) else {
        return Shown {
            offered: fallback(),
            source: Source::Studio(None),
        };
    };
    // An agent is asked once a look has found it usable; one it did not find offers no models.
    if crate::found::of(provider, cx).is_some_and(|found| !found.usable()) {
        return Shown {
            offered: fallback(),
            source: Source::Studio(None),
        };
    }
    let answer = cx
        .try_global::<ModelsFound>()
        .and_then(|found| found.answers.get(&scope).cloned());
    match answer {
        Some(Answer::Said(offered)) => Shown {
            offered,
            source: Source::Program,
        },
        // Not asked yet: a look asks once it has found the agent, and the menu as it opens.
        Some(Answer::Asking) | None => Shown {
            offered: fallback(),
            source: Source::Asking,
        },
        Some(Answer::NotSaid(why)) => Shown {
            offered: fallback(),
            source: Source::Studio(Some(why)),
        },
    }
}

/// Asks, off the main thread, every agent's program the last look found usable and not yet
/// asked for the scope it would launch in for `session`.
pub(crate) fn want(session: &Entity<LiveSession>, cx: &mut App) {
    let session = session.read(cx);
    let scopes: Vec<Scope> = PROVIDERS
        .iter()
        .filter(|provider| crate::found::of(provider.id, cx).is_some_and(Found::usable))
        .filter_map(|provider| scope(session, provider.id, cx))
        .collect();
    for scope in scopes {
        ask(scope, cx);
    }
}

/// Asks `scope`'s program which models it offers, unless it was asked already.
fn ask(scope: Scope, cx: &mut App) {
    let state = cx.default_global::<ModelsFound>();
    if state.answers.contains_key(&scope) {
        return;
    }
    if state.answers.len() >= MOST_SCOPES {
        state.answers.retain(|_, answer| *answer == Answer::Asking);
    }
    state.answers.insert(scope.clone(), Answer::Asking);
    let round = state.round;
    let asker = cx.try_global::<Asker>().copied().unwrap_or_default().0;
    let life = crate::found::Probes::current(cx);
    let asked = cx.background_spawn({
        let scope = scope.clone();
        async move {
            asker(
                scope.provider,
                scope.made.then(|| scope.folder.clone()),
                scope.access,
                &|| life.ended(),
            )
        }
    });
    cx.spawn(async move |cx| {
        // Why it did not say is shown under the pointer, in the menu, not logged.
        let answer = match asked.await {
            Ok(offered) => Answer::Said(Arc::new(offered)),
            Err(why) => Answer::NotSaid(why),
        };
        cx.update(|cx| {
            let state = cx.default_global::<ModelsFound>();
            if state.round != round {
                return;
            }
            state.answers.insert(scope, answer);
            // Every session's view draws it again: its menus and the effort beside the model.
            for session in live::all(cx) {
                session.update(cx, |_, cx| {
                    cx.emit(LiveEvent::Named);
                    cx.notify();
                });
            }
        });
    })
    .detach();
}

/// Forgets every answer, so each scope is asked again when next wanted (Look for agents again).
pub(crate) fn forget(cx: &mut App) {
    let state = cx.default_global::<ModelsFound>();
    state.answers.clear();
    state.round += 1;
}

/// Local agents were turned off while scopes were being asked ([`crate::found::stop_probes`]):
/// their answers are not taken in, and each is asked again when next wanted. What was said
/// already is kept.
pub(crate) fn stopped(cx: &mut App) {
    let state = cx.default_global::<ModelsFound>();
    state.answers.retain(|_, answer| *answer != Answer::Asking);
    state.round += 1;
}
