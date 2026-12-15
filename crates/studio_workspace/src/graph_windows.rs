//! Which window each graph is in: the one registry of graphs open in a window and graphs a
//! window is opening with, which every question of whether a graph is in a window asks (spec
//! 002, Links; spec 053, Correction 16). A graph is in one window at a time, by the graph its
//! session connects to ([`GraphEndpoint`]): its tabs and drafts are saved under its address,
//! and two sessions on it would each keep drafts and writes of their own.
//!
//! A graph is [`GraphWindow::Open`] in a window whose workspace has a session on it, read from
//! the workspaces themselves, so the window handling an event counts too. It is
//! [`GraphWindow::Opening`] from when a window is asked for with it ([`reserve`]) until that
//! window is built or did not open ([`release`]): GPUI builds a window on a later turn of the
//! main thread, so until then it is not among the workspaces. Opening a window, and giving it
//! its graphs, is `studio::graph_windows`'s.

use std::collections::HashMap;

use gpui::{AnyWindowHandle, App, Entity, Global};
use graph_store::graph_list::Address;
use graph_store::{GraphEndpoint, GraphSession};

use crate::workspaces;

/// Where a graph is.
pub enum GraphWindow {
    /// A window has it open, with this session.
    Open(AnyWindowHandle, Entity<GraphSession>),
    /// A window is opening with it.
    Opening,
    /// No window has it open or is opening with it.
    Free,
}

impl GraphWindow {
    /// Whether a window has the graph open or is opening with it.
    pub fn is_held(&self) -> bool {
        !matches!(self, Self::Free)
    }
}

/// What waits for the window a graph is opening in, to ask again once it is built.
pub type Waiter = Box<dyn FnOnce(&mut App)>;

/// A graph a window is opening with: the address its session will save under, and what waits
/// for the window.
struct Reserved {
    address: Address,
    waiting: Vec<Waiter>,
}

/// The graphs windows are opening with, by the graph their sessions will connect to.
#[derive(Default)]
struct Opening(HashMap<GraphEndpoint, Reserved>);

impl Global for Opening {}

/// Where the graph at `endpoint` is.
pub fn graph_window(endpoint: &GraphEndpoint, cx: &App) -> GraphWindow {
    let open = workspaces(cx).into_iter().find_map(|(workspace, window)| {
        let session = workspace.read(cx).open_session_for(endpoint, cx)?;
        Some((window, session))
    });
    if let Some((window, session)) = open {
        return GraphWindow::Open(window, session);
    }
    let opening = cx
        .try_global::<Opening>()
        .is_some_and(|opening| opening.0.contains_key(endpoint));
    if opening {
        GraphWindow::Opening
    } else {
        GraphWindow::Free
    }
}

/// Where the graph saved under `address` is: what decides whether that address may be removed
/// or moved (spec 053, Correction 16), since an open or opening window's session saves its tabs
/// under it. The same records as [`graph_window`], read by the address each session saves under.
pub fn window_saving(address: &Address, cx: &App) -> GraphWindow {
    let open = workspaces(cx).into_iter().find_map(|(workspace, window)| {
        let session = workspace
            .read(cx)
            .open_graphs()
            .into_iter()
            .map(|(session, _)| session)
            .find(|session| session.read(cx).address == *address)?;
        Some((window, session))
    });
    if let Some((window, session)) = open {
        return GraphWindow::Open(window, session);
    }
    let opening = cx.try_global::<Opening>().is_some_and(|opening| {
        opening
            .0
            .values()
            .any(|reserved| reserved.address == *address)
    });
    if opening {
        GraphWindow::Opening
    } else {
        GraphWindow::Free
    }
}

/// Records that a window is opening with the graph at `endpoint`, whose session will save under
/// `address`. Called before GPUI is asked for the window, for a graph that is free.
pub fn reserve(endpoint: GraphEndpoint, address: Address, cx: &mut App) {
    debug_assert!(
        !graph_window(&endpoint, cx).is_held(),
        "a graph is reserved only while it is in no window"
    );
    cx.default_global::<Opening>().0.insert(
        endpoint,
        Reserved {
            address,
            waiting: Vec::new(),
        },
    );
}

/// Keeps `waiter` until the window opening with the graph at `endpoint` is built; run at once
/// when no window is opening with it, since it then asks again and finds the graph as it is.
pub fn wait_for(endpoint: &GraphEndpoint, waiter: Waiter, cx: &mut App) {
    match cx.default_global::<Opening>().0.get_mut(endpoint) {
        Some(reserved) => reserved.waiting.push(waiter),
        None => waiter(cx),
    }
}

/// The window opening with the graphs at `endpoints` is built, or did not open: they are no
/// longer reserved, and what waited for them asks again, in order.
pub fn release(endpoints: &[GraphEndpoint], cx: &mut App) {
    let opening = cx.default_global::<Opening>();
    let waiting: Vec<Waiter> = endpoints
        .iter()
        .filter_map(|endpoint| opening.0.remove(endpoint))
        .flat_map(|reserved| reserved.waiting)
        .collect();
    for waiter in waiting {
        waiter(cx);
    }
}
