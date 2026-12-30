//! Settings › Connections and Settings › Storage (spec 067): what the graph picker leaves out of
//! its sight, and what Studio keeps on this computer for a graph. Three things that were one
//! "Remove" are three separate, named choices:
//!
//! - **Selecting** a graph is the picker's, and it never deletes (spec 059).
//! - **Hiding** a graph is local presentation: the picker leaves it out, whichever source
//!   offers it, until it is shown again here. It closes no window and deletes nothing.
//! - **Clearing a local workspace** is the one deletion: a graph's open tabs and unsaved
//!   drafts, after a confirmation that says what goes and what stays. It is offered only for a
//!   graph no window has open, and asked again when it runs.
//!
//! Connections also leads to the picker's own Connections view (`OpenConnections`), where
//! servers, control planes and clusters are connected, signed in to and tried again: the one
//! place for them, not a copy here.

use command_palette::graph_prefs::{self, Hidden};
use gpui::{AnyElement, Context, SharedString, Subscription};
use graph_store::ConnectionRegistry;
use graph_store::graph_list::{Address, Entry};
use studio_actions::workspace::OpenConnections;
use studio_ui::ds::{self, Dotted as _, Tipped as _, space};
use ui::prelude::*;

use crate::graph_move::{self, Places};
use crate::listed_graphs;

/// Which of the two pages is drawn.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Page {
    Connections,
    Storage,
}

/// The pages' state: the graph whose clearing the person is being asked to confirm, and what the
/// last choice said.
pub(crate) struct GraphPages {
    page: Page,
    pub(crate) places: Places,
    /// The graph, by its address's key, whose confirmation shows.
    pub(crate) clearing: Option<String>,
    /// What the last Clear or Show said, and whether it went wrong.
    pub(crate) said: Option<(SharedString, bool)>,
    _subscriptions: Vec<Subscription>,
}

impl GraphPages {
    pub(crate) fn new(page: Page, cx: &mut Context<Self>) -> Self {
        Self::with_places(page, Places::real(), cx)
    }

    pub(crate) fn with_places(page: Page, places: Places, cx: &mut Context<Self>) -> Self {
        let mut subscriptions = Vec::new();
        if let Some(registry) = ConnectionRegistry::try_global(cx) {
            subscriptions.push(cx.observe(&registry, |_, _, cx| cx.notify()));
        }
        Self {
            page,
            places,
            clearing: None,
            said: None,
            _subscriptions: subscriptions,
        }
    }

    /// Shows the hidden graph at `key` in the picker again.
    fn show_again(&mut self, hidden: &Hidden, cx: &mut Context<Self>) {
        graph_prefs::show(&hidden.key, cx);
        self.said = Some((
            format!("Showing {} in Open a graph again.", hidden.name).into(),
            false,
        ));
        cx.notify();
    }

    /// Asks the person to confirm clearing the graph at `key`: nothing is deleted yet.
    fn ask_to_clear(&mut self, key: String, cx: &mut Context<Self>) {
        self.clearing = Some(key);
        self.said = None;
        cx.notify();
    }

    fn cancel_clearing(&mut self, cx: &mut Context<Self>) {
        self.clearing = None;
        cx.notify();
    }

    /// Clears the confirmed graph's local workspace. The window check is made again here, as the
    /// graph may have been opened since the person was asked, and what goes wrong is said.
    fn clear(&mut self, address: &Address, cx: &mut Context<Self>) {
        self.clearing = None;
        self.said = Some(
            match listed_graphs::clear_local_workspace(&address.key(), &self.places, cx) {
                Ok(true) => (
                    format!("Cleared the local workspace of {}.", address.graph).into(),
                    false,
                ),
                Ok(false) => (
                    format!("{} had no local workspace saved.", address.graph).into(),
                    false,
                ),
                Err(message) => (format!("Not cleared: {message}").into(), true),
            },
        );
        cx.notify();
    }

    /// The Connections page: the way to the picker's Connections view, and the hidden graphs.
    pub(crate) fn connections(&mut self, cx: &mut Context<Self>) -> AnyElement {
        let hidden = graph_prefs::hidden(cx);
        let rows: Vec<AnyElement> = hidden
            .iter()
            .enumerate()
            .map(|(index, graph)| {
                let shown = graph.clone();
                let button = ds::button(("show-hidden", index), "Show")
                    .style(ButtonStyle::Outlined)
                    .tip(ds::tooltip(format!(
                        "Show {} in Open a graph again",
                        graph.name
                    )))
                    .on_click(cx.listener(move |this, _, _, cx| this.show_again(&shown, cx)));
                let row = ds::setting_row(
                    ("hidden-graph", index),
                    graph.name.clone(),
                    graph.place.clone(),
                    div()
                        .debug_selector(move || format!("show-hidden-{index}"))
                        .child(button),
                    None,
                );
                let row = v_flex().child(row);
                if index + 1 < hidden.len() {
                    row.border_b_1().dotted(cx).into_any_element()
                } else {
                    row.into_any_element()
                }
            })
            .collect();
        let said = self.said.clone();
        v_flex()
            .w_full()
            .gap(px(space::BETWEEN))
            .child(
                ds::card(cx).px(px(space::XL)).child(ds::setting_row(
                    "connection-sources",
                    "Connection sources",
                    "Servers, control planes and clusters that offer graphs: connect an address, \
                     sign in, try a connection again, or open a graph by its ID.",
                    div().debug_selector(|| "manage-connections".into()).child(
                        ds::button("manage-connections", "Manage connections…")
                            .style(ButtonStyle::Outlined)
                            .on_click(|_, window, cx| {
                                window.dispatch_action(Box::new(OpenConnections), cx)
                            }),
                    ),
                    None,
                )),
            )
            .child(
                v_flex()
                    .gap(px(space::SM))
                    .child(ds::text::body("Hidden graphs"))
                    .child(ds::text::muted(
                        "Hidden graphs are left out of Open a graph, however a server or cluster \
                         offers them. Hiding changes nothing on the server and deletes nothing \
                         here: no window closes and no saved work goes.",
                    ))
                    .child(if rows.is_empty() {
                        ds::card(cx)
                            .px(px(space::XL))
                            .py(px(space::LG))
                            .child(ds::text::muted("No graphs are hidden."))
                            .into_any_element()
                    } else {
                        ds::card(cx)
                            .px(px(space::XL))
                            .children(rows)
                            .into_any_element()
                    })
                    .children(said.map(|(words, error)| said_line(words, error))),
            )
            .into_any_element()
    }

    /// The Storage page: each graph of the list, with what clearing its local workspace deletes
    /// and keeps.
    pub(crate) fn storage(&mut self, cx: &mut Context<Self>) -> AnyElement {
        let registry = ConnectionRegistry::try_global(cx);
        let mut entries: Vec<Entry> = registry
            .map(|registry| registry.read(cx).entries().to_vec())
            .unwrap_or_default();
        entries.sort_by_key(|entry| {
            graph_store::graph_list::order_key(&entry.address.copy_text(), &entry.address.graph)
        });
        let count = entries.len();
        let rows: Vec<AnyElement> = entries
            .into_iter()
            .enumerate()
            .map(|(index, entry)| self.storage_row(index, count, &entry, cx))
            .collect();
        let said = self.said.clone();
        v_flex()
            .w_full()
            .gap(px(space::BETWEEN))
            .child(
                v_flex()
                    .gap(px(space::SM))
                    .child(ds::text::muted(
                        "Studio keeps each graph's open tabs and unsaved drafts on this computer. \
                         Clearing them deletes only those. Your saved queries, saved views and \
                         settings stay, and so does the graph on its server.",
                    ))
                    .child(if rows.is_empty() {
                        ds::card(cx)
                            .px(px(space::XL))
                            .py(px(space::LG))
                            .child(ds::text::muted("No graphs are in your list yet."))
                            .into_any_element()
                    } else {
                        ds::card(cx)
                            .px(px(space::XL))
                            .children(rows)
                            .into_any_element()
                    })
                    .children(said.map(|(words, error)| said_line(words, error))),
            )
            .into_any_element()
    }

    /// A graph's row: its name and address, and Clear local workspace…, which is off while a
    /// window has the graph or nothing is saved, and says why. The confirmation replaces the
    /// button, in the row, naming the graph and its address, what goes and what stays.
    fn storage_row(
        &mut self,
        index: usize,
        count: usize,
        entry: &Entry,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let address = entry.address.clone();
        let key = address.key();
        let name = entry.label.clone().unwrap_or_else(|| address.graph.clone());
        let where_it_is = address.copy_text();
        let refusal = listed_graphs::clear_refusal(&key, cx);
        let saved = graph_move::has_workspace(&self.places, &key);
        let confirming = self.clearing.as_deref() == Some(key.as_str());
        let row = if confirming {
            let confirmed = address.clone();
            let buttons = h_flex()
                .gap(px(space::SM))
                .child(
                    div()
                        .debug_selector(move || format!("clear-workspace-yes-{index}"))
                        .child(
                            ds::button(("clear-workspace-yes", index), "Clear workspace")
                                .style(ButtonStyle::Filled)
                                .on_click(
                                    cx.listener(move |this, _, _, cx| this.clear(&confirmed, cx)),
                                ),
                        ),
                )
                .child(
                    div()
                        .debug_selector(move || format!("clear-workspace-no-{index}"))
                        .child(
                            ds::button(("clear-workspace-no", index), "Cancel")
                                .style(ButtonStyle::Outlined)
                                .on_click(cx.listener(|this, _, _, cx| this.cancel_clearing(cx))),
                        ),
                );
            ds::setting_row(
                ("storage-graph", index),
                "Clear local workspace?",
                format!(
                    "{name} at {where_it_is}. This deletes the open tabs, their layout and the \
                     unsaved drafts Studio keeps for it on this computer. It keeps your saved \
                     queries and files, saved views and settings, and does not change the graph \
                     or its server."
                ),
                buttons,
                None,
            )
        } else {
            let why = match (&refusal, saved) {
                (Some(message), _) => Some(format!("{message} Its tabs are saved as it closes.")),
                (None, false) => Some("Nothing is saved for this graph.".to_owned()),
                (None, true) => None,
            };
            let key_to_ask = key.clone();
            let button = ds::button(("clear-workspace", index), "Clear local workspace…")
                .style(ButtonStyle::Outlined)
                .disabled(why.is_some())
                .when_some(why, |button, why| button.tip(ds::tooltip(why)))
                .on_click(
                    cx.listener(move |this, _, _, cx| this.ask_to_clear(key_to_ask.clone(), cx)),
                );
            let button = div()
                .debug_selector(move || format!("clear-workspace-{index}"))
                .child(button);
            // Why it is off is on the row, not only the tooltip: a window has the graph.
            let where_it_is = match &refusal {
                Some(message) => {
                    format!("{where_it_is}\n{message} Its tabs are saved as it closes.")
                }
                None => where_it_is,
            };
            ds::setting_row(("storage-graph", index), name, where_it_is, button, None)
        };
        let row = v_flex().child(row);
        if index + 1 < count {
            row.border_b_1().dotted(cx).into_any_element()
        } else {
            row.into_any_element()
        }
    }
}

fn said_line(words: SharedString, error: bool) -> AnyElement {
    if error {
        ds::text::error(words).into_any_element()
    } else {
        ds::text::meta(words).into_any_element()
    }
}

impl Render for GraphPages {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        match self.page {
            Page::Connections => self.connections(cx),
            Page::Storage => self.storage(cx),
        }
    }
}
