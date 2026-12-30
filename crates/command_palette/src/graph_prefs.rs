//! What the person keeps of the graph picker (spec 059): the graphs they pinned, and the graphs
//! they opened last that opened. Each is an address's key (`Address::key`, which holds a managed
//! cluster's incarnation), so the same name on two servers, or a cluster made again, is never
//! one graph. Neither list holds a graph: the picker derives its rows from the registry and
//! only looks a key up, so a key whose graph is gone from every source shows nothing.
//!
//! A third list is the graphs the person hid: a presentation choice, never a deletion. A hidden
//! graph is left out of the picker whichever source offers it, and stays out across refreshes,
//! discovery, pins and recents, until the person shows it again (Settings › Connections). Each
//! is kept with the words that name it, so that list can show it with no source offering it.
//!
//! Kept in Studio's data directory (`graph-picker.json`), read once at startup and written after
//! each change, both off the main thread (`write_atomic_in_turn`). Pins and recents of the
//! environment's server are never kept: its graphs are in no list, and the next start may serve
//! others (spec 053, rule 6).

use std::path::PathBuf;

use gpui::{App, AppContext as _, Global};
use serde::{Deserialize, Serialize};

use crate::matching::remember;

/// How many graphs the recent list holds: a place to start again, not a history.
pub const RECENT_CAP: usize = 8;

/// The most graphs hidden. A person hides graphs a source keeps offering; past this, a hidden
/// graph is no longer a choice but a list to manage.
pub const HIDE_CAP: usize = 512;

/// The most graphs pinned: a pinned section longer than this is no shortcut.
pub const PIN_CAP: usize = 64;

/// A graph the person hid, with the words that name it where no source offers it any more.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Hidden {
    /// The graph's address key (`Address::key`).
    pub key: String,
    /// The name the picker showed it by.
    pub name: String,
    /// Where it lives: a server's host or a cluster's place, as the picker's rows say it.
    pub place: String,
}

#[derive(Default, Clone, Debug, PartialEq, Serialize, Deserialize)]
struct Saved {
    /// In the order hidden.
    #[serde(default)]
    hidden: Vec<Hidden>,
    /// In the order the person pinned them.
    #[serde(default)]
    pinned: Vec<String>,
    /// Most recent first.
    #[serde(default)]
    recent: Vec<String>,
}

#[derive(Default)]
struct Prefs {
    saved: Saved,
    /// The file has arrived: a change made before it did is written over it, not lost.
    read: bool,
}

impl Global for Prefs {}

fn path() -> PathBuf {
    studio_settings::data_dir().join("graph-picker.json")
}

/// Starts reading the saved lists. The picker lists without them until they arrive; what was
/// pinned or opened before they did stays in front.
pub fn load(cx: &mut App) {
    cx.set_global(Prefs::default());
    cx.spawn(async move |cx| {
        let saved = cx
            .background_spawn(async move {
                std::fs::read_to_string(path())
                    .ok()
                    .and_then(|text| serde_json::from_str::<Saved>(&text).ok())
                    .unwrap_or_default()
            })
            .await;
        cx.update(|cx| {
            let prefs = cx.default_global::<Prefs>();
            let changed_first = prefs.saved != Saved::default();
            merge(&mut prefs.saved, saved);
            prefs.read = true;
            if changed_first {
                save(cx);
            }
        });
    })
    .detach();
}

/// Adds what was saved after what was changed before it arrived, each key once, to the caps.
fn merge(held: &mut Saved, saved: Saved) {
    for hidden in saved.hidden {
        if !held.hidden.iter().any(|h| h.key == hidden.key) && held.hidden.len() < HIDE_CAP {
            held.hidden.push(hidden);
        }
    }
    for key in saved.pinned {
        if !held.pinned.contains(&key) && held.pinned.len() < PIN_CAP {
            held.pinned.push(key);
        }
    }
    for key in saved.recent {
        if !held.recent.contains(&key) && held.recent.len() < RECENT_CAP {
            held.recent.push(key);
        }
    }
}

fn save(cx: &mut App) {
    let prefs = cx.default_global::<Prefs>();
    // A change made before the file was read is written once it is: the read merges first.
    if !prefs.read {
        return;
    }
    if let Ok(text) = serde_json::to_string_pretty(&prefs.saved) {
        studio_settings::write_atomic_in_turn(
            path(),
            text.into_bytes(),
            studio_settings::Access::Private,
        );
    }
}

/// The pinned graphs' keys, in the order pinned.
pub fn pinned(cx: &App) -> Vec<String> {
    cx.try_global::<Prefs>()
        .map(|prefs| prefs.saved.pinned.clone())
        .unwrap_or_default()
}

/// The keys of the graphs opened last, most recent first.
pub fn recent(cx: &App) -> Vec<String> {
    cx.try_global::<Prefs>()
        .map(|prefs| prefs.saved.recent.clone())
        .unwrap_or_default()
}

/// The graphs the person hid, in the order they hid them.
pub fn hidden(cx: &App) -> Vec<Hidden> {
    cx.try_global::<Prefs>()
        .map(|prefs| prefs.saved.hidden.clone())
        .unwrap_or_default()
}

/// Whether the graph at `key` is hidden.
pub fn is_hidden(key: &str, cx: &App) -> bool {
    cx.try_global::<Prefs>()
        .is_some_and(|prefs| prefs.saved.hidden.iter().any(|hidden| hidden.key == key))
}

/// What [`hide`] did.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Hiding {
    Hidden,
    /// Not hidden: [`HIDE_CAP`] graphs are.
    Full,
}

/// Hides the graph at `hidden.key` from the picker. Only the picker's list changes: the graph,
/// its connection, its windows, its pin and its saved work stay as they are.
pub fn hide(hidden: Hidden, cx: &mut App) -> Hiding {
    let prefs = cx.default_global::<Prefs>();
    if prefs.saved.hidden.iter().any(|held| held.key == hidden.key) {
        return Hiding::Hidden;
    }
    if prefs.saved.hidden.len() >= HIDE_CAP {
        return Hiding::Full;
    }
    prefs.saved.hidden.push(hidden);
    save(cx);
    Hiding::Hidden
}

/// Shows the graph at `key` in the picker again, where a source still offers it.
pub fn show(key: &str, cx: &mut App) {
    let prefs = cx.default_global::<Prefs>();
    let before = prefs.saved.hidden.len();
    prefs.saved.hidden.retain(|held| held.key != key);
    if before != prefs.saved.hidden.len() {
        save(cx);
    }
}

/// What [`toggle_pin`] did.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Pinning {
    Pinned,
    Unpinned,
    /// Not pinned: [`PIN_CAP`] graphs are, whether or not a source still offers each.
    Full,
}

/// Pins `key`, or unpins it when it is pinned. Nothing else changes: a pin is a place in the
/// picker, never a claim on the graph.
pub fn toggle_pin(key: &str, cx: &mut App) -> Pinning {
    let prefs = cx.default_global::<Prefs>();
    let pinned = &mut prefs.saved.pinned;
    let now = if let Some(at) = pinned.iter().position(|held| held == key) {
        pinned.remove(at);
        Pinning::Unpinned
    } else if pinned.len() < PIN_CAP {
        pinned.push(key.to_owned());
        Pinning::Pinned
    } else {
        Pinning::Full
    };
    if now != Pinning::Full {
        save(cx);
    }
    now
}

/// Moves what is kept for the graph at `from` to `to`, its place in each list unchanged: the
/// graph is the same one at another address, as when the operator file's target for it moved
/// (spec 053). A `to` already held keeps its own place and `from` leaves.
pub fn rekey(from: &str, to: &str, cx: &mut App) {
    if from == to {
        return;
    }
    let prefs = cx.default_global::<Prefs>();
    let mut moved =
        rekeyed(&mut prefs.saved.pinned, from, to) | rekeyed(&mut prefs.saved.recent, from, to);
    if let Some(at) = prefs.saved.hidden.iter().position(|held| held.key == from) {
        if prefs.saved.hidden.iter().any(|held| held.key == to) {
            prefs.saved.hidden.remove(at);
        } else {
            prefs.saved.hidden[at].key = to.to_owned();
        }
        moved = true;
    }
    if moved {
        save(cx);
    }
}

fn rekeyed(keys: &mut Vec<String>, from: &str, to: &str) -> bool {
    let Some(at) = keys.iter().position(|held| held == from) else {
        return false;
    };
    if keys.iter().any(|held| held == to) {
        keys.remove(at);
    } else {
        keys[at] = to.to_owned();
    }
    true
}

/// Records that the graph at `key` opened: it leads the recent list, which keeps the last
/// [`RECENT_CAP`].
pub fn record_open(key: &str, cx: &mut App) {
    let prefs = cx.default_global::<Prefs>();
    remember(&mut prefs.saved.recent, key, RECENT_CAP);
    save(cx);
}

#[cfg(test)]
mod tests {
    use super::*;

    fn keys(names: &[&str]) -> Vec<String> {
        names.iter().map(|name| (*name).to_owned()).collect()
    }

    /// What was changed before the file arrived stays in front of what it holds, each key once.
    #[test]
    fn the_saved_lists_follow_what_changed_before_they_arrived() {
        let mut held = Saved {
            hidden: Vec::new(),
            pinned: keys(&["a"]),
            recent: keys(&["x"]),
        };
        merge(
            &mut held,
            Saved {
                hidden: Vec::new(),
                pinned: keys(&["b", "a"]),
                recent: keys(&["y", "x"]),
            },
        );
        assert_eq!(held.pinned, keys(&["a", "b"]));
        assert_eq!(held.recent, keys(&["x", "y"]));
    }

    /// The caps hold however much is saved.
    #[test]
    fn the_lists_are_bounded() {
        let many = |n| (0..n).map(|n| format!("server:http://h/{n}")).collect();
        let mut held = Saved::default();
        merge(
            &mut held,
            Saved {
                hidden: Vec::new(),
                pinned: many(PIN_CAP + 10),
                recent: many(RECENT_CAP + 10),
            },
        );
        assert_eq!(held.pinned.len(), PIN_CAP);
        assert_eq!(held.recent.len(), RECENT_CAP);
    }

    /// A moved graph keeps its place in each list; a key already held keeps its own.
    #[test]
    fn a_moved_graph_keeps_its_place() {
        let mut keys_ = keys(&["a", "old", "b"]);
        assert!(rekeyed(&mut keys_, "old", "new"));
        assert_eq!(keys_, ["a", "new", "b"]);
        let mut keys_ = keys(&["old", "new"]);
        assert!(rekeyed(&mut keys_, "old", "new"));
        assert_eq!(keys_, ["new"]);
        assert!(!rekeyed(&mut keys_, "gone", "x"));
    }

    /// A file written by a later Studio with more fields still reads.
    #[test]
    fn a_file_with_other_fields_reads() {
        let saved: Saved =
            serde_json::from_str(r#"{"pinned": ["a"], "recent": [], "later": 1}"#).unwrap();
        assert_eq!(saved.pinned, keys(&["a"]));
    }

    fn hidden_graph(key: &str) -> Hidden {
        Hidden {
            key: key.to_owned(),
            name: "notes".into(),
            place: "server.test".into(),
        }
    }

    /// A file written before graphs could be hidden reads, with none hidden.
    #[test]
    fn a_file_from_before_hiding_reads() {
        let saved: Saved = serde_json::from_str(r#"{"pinned": ["a"], "recent": ["b"]}"#).unwrap();
        assert!(saved.hidden.is_empty());
    }

    /// Hiding is kept in the file, and reads back as it was written.
    #[test]
    fn hidden_graphs_survive_a_restart() {
        let saved = Saved {
            hidden: vec![hidden_graph("server:https://h.test/g")],
            ..Saved::default()
        };
        let text = serde_json::to_string_pretty(&saved).unwrap();
        let back: Saved = serde_json::from_str(&text).unwrap();
        assert_eq!(back, saved);
    }

    /// What was hidden before the file arrived stays hidden with what it holds, each key once,
    /// to the cap.
    #[test]
    fn hidden_graphs_merge_once_and_are_bounded() {
        let mut held = Saved {
            hidden: vec![hidden_graph("a")],
            ..Saved::default()
        };
        merge(
            &mut held,
            Saved {
                hidden: vec![hidden_graph("a"), hidden_graph("b")],
                ..Saved::default()
            },
        );
        assert_eq!(held.hidden.len(), 2);
        let mut held = Saved::default();
        merge(
            &mut held,
            Saved {
                hidden: (0..HIDE_CAP + 5)
                    .map(|n| hidden_graph(&format!("k{n}")))
                    .collect(),
                ..Saved::default()
            },
        );
        assert_eq!(held.hidden.len(), HIDE_CAP);
    }

    /// Hide and show change nothing but the hidden list: a pin and a recent place stay, so the
    /// graph is where it was when it is shown again.
    #[gpui::test]
    fn hiding_leaves_pins_and_recents_and_showing_restores_the_graph(
        cx: &mut gpui::TestAppContext,
    ) {
        cx.update(|cx| {
            cx.set_global(Prefs {
                saved: Saved::default(),
                read: false,
            });
            toggle_pin("g", cx);
            record_open("g", cx);
            assert_eq!(hide(hidden_graph("g"), cx), Hiding::Hidden);
            assert_eq!(hide(hidden_graph("g"), cx), Hiding::Hidden, "once");
            assert_eq!(hidden(cx).len(), 1);
            assert!(is_hidden("g", cx));
            assert_eq!(pinned(cx), ["g"]);
            assert_eq!(recent(cx), ["g"]);
            show("g", cx);
            assert!(!is_hidden("g", cx));
            assert_eq!((pinned(cx), recent(cx)), (keys(&["g"]), keys(&["g"])));
        });
    }

    /// A graph that moved to the address its target names keeps its hiding.
    #[gpui::test]
    fn a_moved_graph_stays_hidden(cx: &mut gpui::TestAppContext) {
        cx.update(|cx| {
            cx.set_global(Prefs::default());
            hide(hidden_graph("old"), cx);
            rekey("old", "new", cx);
            assert!(is_hidden("new", cx) && !is_hidden("old", cx));
        });
    }
}
