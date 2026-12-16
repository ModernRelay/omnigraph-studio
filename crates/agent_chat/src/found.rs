//! Which agents Studio found on this computer, as the agent menu shows them before one is picked:
//! each provider row's program, found by [`agent_provider::detect`] the way a launch finds it.
//!
//! One look covers every provider row, on the background executor, and only while local agents
//! are on. It is kept, and taken again when the agent menu opens and the last is older than
//! [`LOOK_AGAIN_AFTER`], when the panel is first shown, and when the person asks (which also reads
//! the login shell's PATH again, for an agent installed since). A launch reads the same answer:
//! an agent the look found unusable is not started, and the conversation says why. Each agent a
//! look finds is then asked which models it has (`models.rs`); a look the person asks for
//! forgets what they said, so they are asked again.

use std::collections::HashMap;
use std::time::{Duration, Instant};

use agent_provider::{Found, PROVIDERS, ProviderId};
use gpui::{App, AppContext as _, Global};

use crate::launch::LocalAgents;
use crate::live::{self, LiveEvent};

/// How old a look may be before the agent menu, opening, looks again.
pub(crate) const LOOK_AGAIN_AFTER: Duration = Duration::from_secs(30);

/// How a look finds a provider's program: [`agent_provider::detect`], or a stand-in in tests.
#[derive(Clone, Copy)]
pub(crate) struct Detector(pub fn(ProviderId, bool) -> Found);

impl Global for Detector {}

impl Default for Detector {
    fn default() -> Self {
        Self(agent_provider::detect)
    }
}

/// What the last look found, and whether one is under way.
#[derive(Default)]
pub(crate) struct AgentsFound {
    pub found: HashMap<ProviderId, Found>,
    pub at: Option<Instant>,
    pub looking: bool,
}

impl Global for AgentsFound {}

/// Looks for every provider's program, off the main thread, unless one is under way or the last
/// is recent; `fresh` always looks, and reads the login shell's PATH again. Nothing while local
/// agents are off, or where they cannot run.
pub(crate) fn look(fresh: bool, cx: &mut App) {
    let enabled = cx
        .try_global::<LocalAgents>()
        .is_some_and(|agents| agents.enabled);
    if !enabled || agent_provider::live_supported().is_err() {
        return;
    }
    let state = cx.default_global::<AgentsFound>();
    let recent = state.at.is_some_and(|at| at.elapsed() < LOOK_AGAIN_AFTER);
    if state.looking || (recent && !fresh) {
        return;
    }
    state.looking = true;
    // Asked again, each program says again which models it has: one installed since may offer
    // others.
    if fresh {
        crate::models::forget(cx);
    }
    let detect = cx.try_global::<Detector>().copied().unwrap_or_default().0;
    let look = cx.background_spawn(async move {
        PROVIDERS
            .iter()
            .map(|provider| (provider.id, detect(provider.id, fresh)))
            .collect::<HashMap<_, _>>()
    });
    cx.spawn(async move |cx| {
        let found = look.await;
        cx.update(|cx| {
            let state = cx.default_global::<AgentsFound>();
            state.found = found;
            state.at = Some(Instant::now());
            state.looking = false;
            for session in live::all(cx) {
                // Each agent found is asked which models it has before the menu is opened.
                crate::models::want(&session, cx);
                session.update(cx, |_, cx| {
                    cx.emit(LiveEvent::Named);
                    cx.notify();
                });
            }
        });
    })
    .detach();
}

/// What the last look found of `id`'s program, if a look has finished.
pub(crate) fn of(id: ProviderId, cx: &App) -> Option<&Found> {
    cx.try_global::<AgentsFound>()?.found.get(&id)
}

/// Why `id`'s program cannot be started, from the last look, or `None` when it can or no look
/// has finished: the launch then says what is wrong, if anything.
pub(crate) fn why_not(id: ProviderId, cx: &App) -> Option<String> {
    of(id, cx)?.why_not(id.info())
}

/// Whether a look has finished and found no provider's program usable.
pub(crate) fn none_usable(cx: &App) -> bool {
    cx.try_global::<AgentsFound>().is_some_and(|state| {
        state.at.is_some()
            && PROVIDERS
                .iter()
                .all(|provider| !state.found.get(&provider.id).is_some_and(Found::usable))
    })
}

/// Whether a look is under way.
pub(crate) fn looking(cx: &App) -> bool {
    cx.try_global::<AgentsFound>()
        .is_some_and(|state| state.looking)
}

/// Whether the person may ask for a look: local agents are on, and can run here.
pub(crate) fn can_look(cx: &App) -> bool {
    cx.try_global::<LocalAgents>()
        .is_some_and(|agents| agents.enabled)
        && agent_provider::live_supported().is_ok()
}
