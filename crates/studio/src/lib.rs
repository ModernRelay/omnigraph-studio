//! Omnigraph Studio's composition root: every crate is initialised here, in layer order
//! (`docs/architecture.md`). `main.rs` runs it; the snapshot example renders it offscreen.

mod about;
mod activity;
mod add_connection;
mod cloud_settings;
mod connection_prompt;
mod connections_page;
pub mod deep_link;
#[cfg(debug_assertions)]
mod design_gallery;
// Unused until startup, Remove and Update call it (spec 053).
#[allow(dead_code)]
mod graph_move;
mod graph_pages;
mod graph_windows;
#[cfg(test)]
mod joint_tests;
mod keymaps;
mod listed_graphs;
use command_palette::{organizations, waitlist};
pub mod logging;
mod menus;
mod reduce_motion;
mod settings_view;
mod update_status;

use std::collections::HashSet;
use std::time::Duration;

use deep_link::DeepLink;
use gpui::{
    App, AppContext as _, Context, Entity, Focusable as _, Global, Window, WindowBounds,
    WindowHandle, WindowOptions, px, size,
};
use graph_store::ConnectionRegistry;
use graph_store::graph_list::{At, Entry, Origin};
use studio_actions::registry;
use studio_actions::update::{CheckForUpdates, DownloadUpdate, RestartToUpdate, ViewReleaseNotes};
use studio_actions::workspace::{
    About, DecreaseFontSize, IncreaseFontSize, NewWindow, OpenLink, OpenSettings, Quit,
    ResetFontSize, RevealLog, SignInToOmnigraphCloud,
};
use studio_update::{UpdateState, Updater};
use studio_workspace::{SavedGraph, SavedWindow, ToastKind, Workspace};

/// Sets up settings, themes, the editor, keymaps, the server registry and every feature.
pub fn init(cx: &mut App) {
    // Once, before the settings and the graph list are read: what an earlier Studio saved under
    // its CLI targets' names moves to the graph list's addresses (spec 053). A later start finds
    // `graphs.json` and moves nothing.
    let places = graph_move::Places::real();
    graph_move::move_once(&places);
    // At every start, and before the settings are read too: a saved view that an earlier
    // release's move left naming its query file's old place names the file where it is.
    graph_move::repair_view_files(&places);
    studio_theme::init_settings_store(cx);
    studio_settings::init(cx);
    // Before anything draws, so nothing moves that the person asked to keep still.
    reduce_motion::init(cx);
    studio_theme::init_themes(cx);
    editor::init(cx);
    graph_store::init(cx);
    // After `graph_store`, whose HTTP client it sends through (spec 019).
    studio_workspace::models::Models::init(cx);
    // After `graph_store`, whose HTTP client it sends through (spec 017).
    studio_update::init(cx);
    forget_telemetry(cx);
    keymaps::load(cx);

    command_palette::init(cx);
    listed_graphs::init(cx);
    type_table::init(cx);
    relationship_tree::init(cx);
    graph_canvas::init(cx);
    query_editor::init(cx);
    review::init(cx);
    history::init(cx);

    #[cfg(debug_assertions)]
    studio_workspace::register_item_kind(cx, "design-system", |_, workspace, window, cx| {
        open_design_system(workspace, window, cx);
    });
    studio_workspace::register_item_kind(cx, "settings", |_, workspace, window, cx| {
        open_settings(workspace, window, cx);
    });
    // A write still running keeps Studio open: quitting would lose its outcome (spec 002), and
    // unsaved tabs are asked about first. Deferred, as `OpenLink` is below: the window the
    // action came from is held for dispatch, and could not be asked.
    cx.on_action(|_: &Quit, cx| cx.defer(|cx| studio_workspace::quit(false, cx)));
    // The text-size keys (spec 002, "Text sizes"): app-wide, so they act whatever window, tab
    // or field has the keyboard, and every window follows.
    cx.on_action(|_: &IncreaseFontSize, cx| studio_settings::step_font_sizes(1., cx));
    cx.on_action(|_: &DecreaseFontSize, cx| studio_settings::step_font_sizes(-1., cx));
    cx.on_action(|_: &ResetFontSize, cx| studio_settings::reset_font_sizes(cx));
    // The file when it exists; a run from a terminal logs to its output, so then the folder.
    // A folder that cannot be made is said, with its path and why: the menu item would
    // otherwise do nothing at all. Looked for and made off the main thread; the window the
    // action came from is no longer held for dispatch when the answer comes.
    cx.on_action(|_: &RevealLog, cx| {
        let file = logging::log_file();
        cx.spawn(async move |cx| {
            let place = cx
                .background_spawn(async move { log_to_reveal(&file) })
                .await;
            cx.update(|cx| match place {
                Ok(LogPlace::File(file)) => cx.reveal_path(&file),
                Ok(LogPlace::Folder(dir)) => cx.open_with_system(&dir),
                Err(message) => tell(cx, ToastKind::Error, message),
            });
        })
        .detach();
    });
    // Deferred: an action reaches here while its window is held for dispatch, and opening the
    // link updates that window.
    cx.on_action(|action: &OpenLink, cx| {
        let url = action.url.clone();
        cx.defer(move |cx| open_link(&url, cx));
    });
    cx.on_action(|_: &NewWindow, cx| open_graphless_window(ask_for_graph, cx));
    cx.on_action(|_: &About, cx| about::open_about(cx));
    // App-wide, so the app menu reaches them with no Studio window in front, and each available
    // only where it applies, under the condition its registry entry declares (spec 017, "What
    // the person sees"; spec 055; constitution VIII).
    cx.on_action(|_: &CheckForUpdates, cx| {
        if let Some(updater) = Updater::global(cx) {
            updater.update(cx, |updater, cx| updater.check(cx));
        }
    });
    registry::when::<CheckForUpdates>(
        |cx| {
            update_is(cx, |state| {
                matches!(
                    state,
                    UpdateState::Idle
                        | UpdateState::UpToDate { .. }
                        | UpdateState::NothingSigned
                        | UpdateState::Failed { .. }
                        | UpdateState::Off
                )
            })
        },
        cx,
    );
    // Deferred, as Quit is: the window the action came from is held while it dispatches, and
    // restarting may ask in it.
    cx.on_action(|_: &RestartToUpdate, cx| {
        if update_is(cx, |state| matches!(state, UpdateState::Ready { .. })) {
            cx.defer(|cx| studio_workspace::restart(false, cx));
        }
    });
    registry::when::<RestartToUpdate>(
        |cx| update_is(cx, |state| matches!(state, UpdateState::Ready { .. })),
        cx,
    );
    cx.on_action(|_: &DownloadUpdate, cx| {
        if let Some(updater) = Updater::global(cx) {
            let url = updater.read(cx).download_url();
            cx.open_url(&url);
        }
    });
    registry::when::<DownloadUpdate>(
        |cx| update_is(cx, |state| matches!(state, UpdateState::Available { .. })),
        cx,
    );
    register_cloud_sign_in(cx);
    cx.on_action(|_: &ViewReleaseNotes, cx| {
        if let Some(updater) = Updater::global(cx) {
            let url = updater.read(cx).release_notes_url();
            cx.open_url(&url);
        }
    });
    menus::set(cx);
    // The app menu offers Restart to Update once an update is ready.
    if let Some(updater) = Updater::global(cx) {
        let mut ready = false;
        cx.observe(&updater, move |updater, cx| {
            let now = matches!(updater.read(cx).state(), UpdateState::Ready { .. });
            if now != ready {
                ready = now;
                menus::set(cx);
            }
        })
        .detach();
    }
    cx.observe_new(|workspace: &mut Workspace, window, cx| {
        let Some(window) = window else { return };
        let handle = cx.entity().downgrade();
        let session = workspace.session().cloned();
        let activity = cx.new(|cx| activity::ActivityLog::new(handle, session, window, cx));
        workspace.set_activity_view(activity.into(), cx);
        // The gallery is for working on Studio: a release build offers no such action, and a tab
        // saved by a debug build does not open in one.
        #[cfg(debug_assertions)]
        workspace.register_action(
            |workspace, _: &studio_actions::workspace::OpenDesignSystem, window, cx| {
                open_design_system(workspace, window, cx);
            },
        );
        workspace.register_action(|workspace, _: &OpenSettings, window, cx| {
            open_settings(workspace, window, cx);
        });
        workspace.register_action(
            |workspace, action: &studio_actions::workspace::OpenConnections, window, cx| {
                open_connections(workspace, action.plane.clone(), window, cx);
            },
        );
        workspace.register_action(
            |workspace, action: &studio_actions::workspace::ConnectWithToken, window, cx| {
                prompt_connection(
                    workspace,
                    connection_prompt::Ask::Token,
                    &action.server,
                    window,
                    cx,
                );
            },
        );
        workspace.register_action(
            |workspace, action: &studio_actions::workspace::OpenGraphById, window, cx| {
                prompt_connection(
                    workspace,
                    connection_prompt::Ask::GraphId,
                    &action.server,
                    window,
                    cx,
                );
            },
        );
        workspace.register_action(
            |workspace, action: &studio_actions::workspace::AddConnection, window, cx| {
                open_connections(workspace, None, window, cx);
                let address = action.address.clone();
                workspace.toggle_modal(window, cx, move |window, cx| {
                    add_connection::AddConnectionModal::new(address, window, cx)
                });
            },
        );
        workspace.register_action_when(
            |workspace, _| workspace.session().is_some(),
            |workspace, _: &studio_actions::workspace::CopyLink, _, cx| copy_link(workspace, cx),
        );
        // Offered by the waitlist's one rule: otherwise disabled in the Help menu and not in the
        // palette (spec 047).
        workspace.register_action_when(
            |_, cx| waitlist::offered_now(cx),
            |_, action: &studio_actions::workspace::JoinCloudWaitlist, _, cx| {
                cx.open_url(&waitlist::url(waitlist::Surface::named(
                    action.from.as_deref(),
                )))
            },
        );
        if let Some(updater) = Updater::global(cx) {
            let status = cx.new(|cx| update_status::UpdateStatus::new(updater.clone(), cx));
            workspace.add_status_item(
                status.into(),
                move |cx| update_status::says_something(updater.read(cx)),
                cx,
            );
        }
        // GPUI's frame-time overlay exists only with its `profiler` feature, which the `perf`
        // feature turns on: frame times, then their distribution, then hidden again. Another
        // build offers no such action, in the palette or on its key.
        #[cfg(feature = "perf")]
        workspace.register_action(
            |_, _: &studio_actions::workspace::ToggleFrameOverlay, window, _| {
                window.cycle_debug_frame_overlay_mode();
            },
        );
    })
    .detach();
}

/// Omnigraph Cloud's sign-in, one action for every place that offers it (the palette, the first
/// Open dialog, the empty window): it starts the control plane's own sign-in, the one Settings
/// shows, and is offered while [`cloud_to_sign_in`] holds. App-wide, so it runs with no graph and
/// with one.
fn register_cloud_sign_in(cx: &mut App) {
    cx.on_action(|_: &SignInToOmnigraphCloud, cx| {
        if let Some(plane) = cloud_to_sign_in(cx) {
            plane.update(cx, |plane, cx| plane.sign_in(cx));
        }
    });
    registry::when::<SignInToOmnigraphCloud>(|cx| cloud_to_sign_in(cx).is_some(), cx);
}

/// Omnigraph Cloud's control plane, when signing in to it is what the person can do: it is the
/// plane at the `default_control_plane` address, that address is Omnigraph Cloud's own, and the
/// plane has read what the keychain kept and is signed out (its sign-in offered, or one that could not start, which asking again
/// retries). Not one signed in, even to no organization (that is the waitlist's, spec 047), one
/// under way (its own surfaces say so and cancel it), a custom or off plane, or one whose
/// server offers no sign-in.
pub(crate) fn cloud_to_sign_in(cx: &App) -> Option<Entity<graph_store::ControlPlane>> {
    use graph_store::sign_in::SignIn;
    let registry = ConnectionRegistry::try_global(cx)?;
    registry
        .read(cx)
        .control_planes
        .iter()
        .find(|plane| {
            let plane = plane.read(cx);
            plane.is_default()
                && waitlist::is_cloud_address(&plane.route)
                // A sign-in the keychain kept is still being read at launch, and the plane is
                // "offered" until it is: asking now would drop it for a new sign-in.
                && plane.kept_read()
                && matches!(
                    plane.sign_in_state(),
                    SignIn::Offered { .. } | SignIn::Unavailable(_)
                )
        })
        .cloned()
}

/// Whether the updater's state is one `test` accepts.
fn update_is(cx: &App, test: impl Fn(&UpdateState) -> bool) -> bool {
    Updater::global(cx).is_some_and(|updater| test(updater.read(cx).state()))
}

/// Opens the design system's gallery tab, or shows the one open.
#[cfg(debug_assertions)]
fn open_design_system(workspace: &mut Workspace, window: &mut Window, cx: &mut Context<Workspace>) {
    workspace.open_item(
        "design-system",
        window,
        cx,
        design_gallery::DesignGallery::new,
    );
}

/// Copy Link: what the active tab shows, or else the window's graph and branch, as a link
/// that opens it again ([`deep_link::link_to`]).
fn copy_link(workspace: &mut Workspace, cx: &mut Context<Workspace>) {
    let Some(session) = workspace.session() else {
        return;
    };
    let session = session.read(cx);
    let target = deep_link::Target {
        address: session.address.clone(),
        // Named even when it is main: a link without one keeps a window already showing the
        // graph on its own branch (`graph_windows::GraphSlot::show`), so it would open somewhere
        // else there.
        branch: Some(session.branch.clone()),
    };
    let server = session.connection.read(cx).server.url.clone();
    // Every tab says what it is a link to; one that shows no thing links to the graph.
    let link = workspace.active_item().and_then(|item| item.link(cx));
    let link = deep_link::link_to(&target, link.as_ref());
    cx.write_to_clipboard(gpui::ClipboardItem::new_string(link));
    // A copy is silent, unless the link reaches no one else: a server on this computer.
    if let Some((message, waitlist)) = copied_link_note(&server, cx) {
        match waitlist {
            Some(follow_up) => workspace.show_toast_with_action(
                ToastKind::Info,
                message,
                waitlist::JOIN,
                Box::new(follow_up),
                cx,
            ),
            None => workspace.show_toast(ToastKind::Info, message, cx),
        }
    }
}

/// What a copied link to `server` says (spec 047): nothing for a server others reach; for one
/// on this computer, that the link opens only here, with the waitlist while Studio offers it.
fn copied_link_note(
    server: &str,
    cx: &App,
) -> Option<(String, Option<studio_actions::workspace::JoinCloudWaitlist>)> {
    if !graph_client::is_loopback(server) {
        return None;
    }
    let here = if cfg!(target_os = "macos") {
        "This link opens only on this Mac."
    } else {
        "This link opens only on this computer."
    };
    Some(if waitlist::offered_now(cx) {
        (
            format!("{here} {}.", waitlist::PREVIEW_SHORT),
            Some(studio_actions::workspace::JoinCloudWaitlist {
                from: Some(waitlist::Surface::CopyLink.content().to_owned()),
            }),
        )
    } else {
        (here.to_owned(), None)
    })
}

/// Opens the settings tab, offering the workspace's graph as a scope. The tab says a file it
/// could not write as Studio says what did not happen ([`tell`]).
fn open_settings(
    workspace: &mut Workspace,
    window: &mut Window,
    cx: &mut Context<Workspace>,
) -> Option<Entity<settings_view::SettingsView>> {
    let session = workspace.session().cloned();
    let graph = session
        .as_ref()
        .map(|session| settings_view::graph_scope(session, cx));
    let made = graph.clone();
    let view = workspace.open_item("settings", window, cx, move |window, cx| {
        settings_view::SettingsView::new(made, tell, window, cx)
    });
    // A tab open from before offers the graph shown now, and its types for "Node names"; and
    // it follows the window's graph from now on.
    if let Some(view) = view {
        let workspace = cx.entity();
        view.update(cx, |view, cx| {
            view.set_graph(graph, window, cx);
            view.set_session(session.map(|session| session.downgrade()), cx);
            view.follow(&workspace, window, cx);
        });
        return Some(view);
    }
    None
}

/// Asks, in a dialog, what the server at `server` wants of the person: its token, or a graph's ID.
/// A server no longer held asks nothing.
fn prompt_connection(
    workspace: &mut Workspace,
    ask: connection_prompt::Ask,
    server: &str,
    window: &mut Window,
    cx: &mut Context<Workspace>,
) {
    let Some(registry) = graph_store::ConnectionRegistry::try_global(cx) else {
        return;
    };
    let connection = registry
        .read(cx)
        .connections
        .iter()
        .find(|connection| connection.read(cx).server.url == server)
        .cloned();
    if let Some(connection) = connection {
        workspace.toggle_modal(window, cx, move |window, cx| {
            connection_prompt::ConnectionPrompt::new(ask, connection, window, cx)
        });
    }
}

/// Opens the settings tab on Connections: every source of graphs, with what each needs. The
/// graph picker, a status mark and a link that asks for a sign-in all lead here.
fn open_connections(
    workspace: &mut Workspace,
    plane: Option<String>,
    window: &mut Window,
    cx: &mut Context<Workspace>,
) {
    workspace.hide_modal(window, cx);
    if let Some(view) = open_settings(workspace, window, cx) {
        view.update(cx, |view, cx| view.show_connections(plane, window, cx));
    }
}

/// A window's options, at `bounds` or else where the last moved window was.
pub fn window_options(bounds: Option<gpui::Bounds<gpui::Pixels>>, cx: &App) -> WindowOptions {
    let bounds = bounds
        .or_else(|| studio_workspace::saved_window_bounds(cx))
        .unwrap_or_else(|| {
            gpui::Bounds::centered(
                None,
                size(
                    px(studio_ui::ds::size::WINDOW_WIDTH),
                    px(studio_ui::ds::size::WINDOW_HEIGHT),
                ),
                cx,
            )
        });
    WindowOptions {
        window_bounds: Some(WindowBounds::Windowed(bounds)),
        titlebar: Some(gpui::TitlebarOptions {
            title: Some("Omnigraph Studio".into()),
            appears_transparent: true,
            traffic_light_position: Some(studio_workspace::traffic_light_position()),
        }),
        app_id: Some("com.modernrelay.omnigraph-studio".into()),
        // As Zed's windows: the header strips sit where a title bar would be and move the
        // window themselves (`Window::start_window_move`), so AppKit must not drag it from
        // that band, which would move the window from a tab being dragged.
        app_owns_titlebar_drag: true,
        ..Default::default()
    }
}

/// How long a start, or a link, waits for a control plane to take up the sign-in its keychain
/// item kept before going on without it: the read is asked of the keychain, which may ask the
/// person, and then of the network. Past it a cluster's window still reopens, and takes the
/// plane's token when the sign-in is held.
const KEPT_SIGN_IN_PATIENCE: Duration = Duration::from_secs(5);

/// Deletes what telemetry kept on this machine while Studio had it (0.4.5, spec 018): the
/// reports waiting to be sent, the list of those sent and its crash reports. Studio sends none
/// of it now, so nothing would ever read it. Off the main thread, and at every start: an older
/// Studio run again writes them again.
fn forget_telemetry(cx: &App) {
    let data = studio_settings::data_dir();
    cx.background_spawn(async move { remove_telemetry_files(&data) })
        .detach();
}

/// The one file of the `telemetry` folder that stays: the install ID of a person who chose to
/// be counted across runs. The reports already sent under it are found by it alone, so it is
/// theirs to quote when they ask for those reports or their deletion (`docs/privacy.md`).
/// Studio no longer reads it.
const INSTALL_ID_FILE: &str = "install-id";

/// Removes all that is in the `telemetry` folder of Studio's data folder but
/// [`INSTALL_ID_FILE`], then the folder when it is empty, and nothing beside it. No folder is
/// not a failure; what cannot be removed is logged, since Studio uses none of it.
fn remove_telemetry_files(data_dir: &std::path::Path) {
    let dir = data_dir.join("telemetry");
    let Ok(entries) = std::fs::read_dir(&dir) else {
        return;
    };
    let mut removed = 0;
    for entry in entries.flatten() {
        if entry.file_name() == INSTALL_ID_FILE {
            continue;
        }
        let path = entry.path();
        // A link is removed as a file, never followed.
        let is_dir = entry.file_type().is_ok_and(|kind| kind.is_dir());
        let result = if is_dir {
            std::fs::remove_dir_all(&path)
        } else {
            std::fs::remove_file(&path)
        };
        match result {
            Ok(()) => removed += 1,
            Err(error) => log::warn!("{} could not be removed: {error}", path.display()),
        }
    }
    // Gone when nothing is left in it; with an install ID in it, it stays.
    std::fs::remove_dir(&dir).ok();
    if removed > 0 {
        log::info!("removed the telemetry files an earlier Studio kept");
    }
}

/// Opens Studio's windows: one for `OMNIGRAPH_STUDIO_GRAPH` when it is set, else every window
/// the last run had open with a graph still in the graph list, each where it was, else one
/// window asking for a graph. A managed graph's window waits, briefly, for its control plane's
/// kept sign-in. Each window opens with its graphs, given as it is built, so none shows "No graph
/// open" first (spec 053, Correction 14). Links that come meanwhile, by argument or by the
/// platform's open-URL event, wait for the windows and open after them ([`WindowsOpening`]), so
/// a reopened window never takes or closes a link's.
pub fn open_windows(cx: &mut App) {
    if cx.default_global::<WindowsOpening>().pending > 0 {
        return;
    }
    // The start is opening windows from now, through the wait for control planes, until it has
    // asked for each ([`reopen_saved`]).
    begin_opening(cx);
    if let Some((connection, graph)) = environment_graph(cx) {
        // A run for the environment's graph opens that alone, and keeps the windows the last
        // ordinary run saved for the next one.
        studio_workspace::keep_saved_windows(cx);
        let graph = environment_window(connection, graph);
        return open_start_windows(vec![(None, graph)], cx);
    }
    let saved = studio_workspace::load_windows();
    let reading = planes_reading(&saved, cx);
    if reading.is_empty() {
        reopen_saved(saved, cx);
        return;
    }
    cx.spawn(async move |cx| {
        // The control planes the saved clusters name take up the sign-in their keychain items
        // kept before a cluster of theirs is asked for anything.
        let patience = cx.background_executor().timer(KEPT_SIGN_IN_PATIENCE);
        let read = async {
            for plane in reading {
                plane.await;
            }
        };
        smol::future::or(read, patience).await;
        cx.update(|cx| reopen_saved(saved, cx));
    })
    .detach();
}

/// Reopens the saved windows, each with the graphs it had that are in the graph list, each on
/// the connection its address names ([`ConnectionRegistry::connection_for`]), a graph listed by
/// two windows in the first alone. A window left with none is not opened; when none is left,
/// one window opens asking for a graph ([`ask_for_graph`]), once the links that came meanwhile
/// are opened and only if they leave it without a graph. Ends the start's opening, begun by
/// [`open_windows`].
fn reopen_saved(saved: Vec<SavedWindow>, cx: &mut App) {
    let registry = ConnectionRegistry::global(cx);
    let mut taken = HashSet::new();
    let windows = saved
        .into_iter()
        .filter_map(|saved| {
            let bounds = saved.bounds(cx);
            let server_of = |graph: &SavedGraph| {
                registry.update(cx, |registry, cx| {
                    if !registry.lists(&graph.address) {
                        return None;
                    }
                    registry.connection_for(&graph.address, cx)
                })
            };
            let (saved, servers) = reopenable(saved, server_of, &mut taken)?;
            Some((bounds, saved_graphs(&saved, servers)))
        })
        .collect();
    open_start_windows(windows, cx);
}

/// A saved window's graphs, each on its connection of `servers` ([`reopenable`]).
fn saved_graphs(
    saved: &SavedWindow,
    servers: Vec<Entity<graph_store::Connection>>,
) -> Vec<graph_windows::WithGraph> {
    saved
        .session
        .graphs
        .iter()
        .zip(servers)
        .enumerate()
        .map(|(index, (graph, connection))| graph_windows::WithGraph {
            connection,
            graph: graph.address.graph.clone(),
            branch: graph.branch.clone(),
            shown: index == saved.session.shown,
        })
        .collect()
}

/// Opens the start's windows, each at its bounds with its graphs, or one window asking for a
/// graph when none opens; then the start's opening ends, and what waited for it runs once those
/// windows are open ([`WindowsOpening`]).
fn open_start_windows(
    windows: Vec<(
        Option<gpui::Bounds<gpui::Pixels>>,
        Vec<graph_windows::WithGraph>,
    )>,
    cx: &mut App,
) {
    let mut opened = false;
    for (bounds, graphs) in windows {
        opened |= graph_windows::open_window_with(graphs, bounds, cx);
    }
    if !opened {
        open_graphless_window(ask_for_graph, cx);
    }
    end_opening(cx);
}

/// A window being opened: GPUI opens it on a later turn of the main thread.
type Opening<V> = gpui::Task<gpui::Result<WindowHandle<V>>>;

/// Windows Studio is opening, and what waits to choose a window until they are open. A window
/// being opened is not yet among the app's windows, so what would choose one meanwhile (a link,
/// a message, About) waits ([`when_windows_open`]) and chooses once every window being opened is
/// open: a link would otherwise open a second window beside one opening without a graph, or
/// one that a reopened window then takes, and About a second About. Which window a graph is
/// open in, or opening in, is [`graph_windows`]'s.
#[derive(Default)]
struct WindowsOpening {
    /// The windows being opened, and the start while it opens its windows.
    pending: usize,
    waiting: std::collections::VecDeque<Waiting>,
}

/// What waits for the windows being opened: it chooses a window once they are open.
type Waiting = Box<dyn FnOnce(&mut App)>;

impl Global for WindowsOpening {}

/// Runs `then` now, or once the windows being opened are open.
pub(crate) fn when_windows_open(cx: &mut App, then: impl FnOnce(&mut App) + 'static) {
    let opening = cx.default_global::<WindowsOpening>();
    if opening.pending > 0 {
        opening.waiting.push_back(Box::new(then));
    } else {
        then(cx);
    }
}

/// A window, or the start, begins opening: what chooses a window waits ([`when_windows_open`]).
fn begin_opening(cx: &mut App) {
    cx.default_global::<WindowsOpening>().pending += 1;
}

/// A window, or the start, has finished opening. When none is opening any more, what waited
/// runs, in order, each choosing among the windows open (a link opens in the window that has its
/// graph, or a new one: [`open_link_graph`]). One that opens a window again leaves the rest
/// waiting for that one.
fn end_opening(cx: &mut App) {
    let opening = cx.default_global::<WindowsOpening>();
    opening.pending -= 1;
    loop {
        let opening = cx.default_global::<WindowsOpening>();
        if opening.pending > 0 {
            return;
        }
        let Some(then) = opening.waiting.pop_front() else {
            return;
        };
        then(cx);
    }
}

/// Waits for `window` to open and runs `then` with it, or with `None` when it did not open,
/// which is logged; then what waited for the windows being opened runs ([`end_opening`]).
pub(crate) fn after_opening<V: 'static>(
    window: Opening<V>,
    then: impl FnOnce(Option<WindowHandle<V>>, &mut App) + 'static,
    cx: &mut App,
) {
    begin_opening(cx);
    cx.spawn(async move |cx| {
        let window = window
            .await
            .inspect_err(|error| log::error!("A window did not open: {error:#}"))
            .ok();
        cx.update(|cx| {
            then(window, cx);
            end_opening(cx);
        });
    })
    .detach();
}

/// Opens a window with no graph, and does `work` in it as it is built: one asking for a graph,
/// or one for a message or a question when no window is open to take it. What would choose a
/// window meanwhile waits for it ([`WindowsOpening`]).
fn open_graphless_window(
    work: impl FnOnce(&Entity<Workspace>, &mut Window, &mut App) + 'static,
    cx: &mut App,
) {
    let window = cx.open_window(window_options(None, cx), move |window, cx| {
        let workspace = new_workspace(window, cx);
        work(&workspace, window, cx);
        workspace
    });
    after_opening(window, |_, _| {}, cx);
}

/// What a start waits for before it reopens windows on managed clusters: each control plane
/// those clusters name still reading the sign-in its keychain item kept
/// ([`ControlPlane::when_kept_read`]). Empty when none is, so a start with no such window waits
/// for nothing.
///
/// [`ControlPlane::when_kept_read`]: graph_store::ControlPlane::when_kept_read
fn planes_reading(saved: &[SavedWindow], cx: &mut App) -> Vec<impl Future<Output = ()> + use<>> {
    let registry = ConnectionRegistry::global(cx);
    let mut planes = Vec::new();
    for graph in saved.iter().flat_map(|saved| &saved.session.graphs) {
        let Some(route) = graph.address.at.route() else {
            continue;
        };
        if let Some(plane) = registry.read(cx).plane_at(route, cx)
            && !plane.read(cx).kept_read()
            && !planes.contains(&plane)
        {
            planes.push(plane);
        }
    }
    planes
        .into_iter()
        .map(|plane| plane.update(cx, |plane, _| plane.when_kept_read()))
        .collect()
}

/// Builds the root view of a window opened outside Studio's start (the offscreen snapshot's)
/// and opens its graph: the environment's ([`environment_window`]), else none, asking for one.
/// Studio's own windows are opened by [`open_windows`].
pub fn build_workspace(window: &mut Window, cx: &mut App) -> Entity<Workspace> {
    let workspace = new_workspace(window, cx);
    match environment_graph(cx) {
        Some((connection, graph)) => {
            let graphs = environment_window(connection, graph);
            graph_windows::open_in_new_window(&workspace, graphs, window, cx);
        }
        None => ask_for_graph(&workspace, window, cx),
    }
    workspace
}

fn new_workspace(window: &mut Window, cx: &mut App) -> Entity<Workspace> {
    let workspace = cx.new(|cx| Workspace::new(window, cx));
    // Actions dispatch along the focus path; until something inside the workspace has focus they
    // stop at the window root and never reach the workspace's handlers.
    let focus = workspace.read(cx).focus_handle(cx);
    window.focus(&focus, cx);
    workspace
}

/// `window` with only its graphs whose connection `server_of` finds (a graph in the list) and
/// not `taken` by a window before it, each with its connection, or `None` when it is left with
/// none. A graph is open in one window at a time, since its tabs and drafts are saved by graph,
/// so two windows holding it would each write over the other's. One listed by two windows from
/// an earlier session reopens in the first.
fn reopenable<S>(
    mut window: SavedWindow,
    mut server_of: impl FnMut(&SavedGraph) -> Option<S>,
    taken: &mut HashSet<graph_store::graph_list::Address>,
) -> Option<(SavedWindow, Vec<S>)> {
    let shown = window.session.graphs.get(window.session.shown).cloned();
    let mut servers = Vec::new();
    window.session.graphs.retain(|graph| {
        if taken.contains(&graph.address) {
            return false;
        }
        let Some(server) = server_of(graph) else {
            return false;
        };
        taken.insert(graph.address.clone());
        servers.push(server);
        true
    });
    window.session.shown = shown
        .and_then(|shown| window.session.graphs.iter().position(|g| *g == shown))
        .unwrap_or(0);
    (!window.session.graphs.is_empty()).then_some((window, servers))
}

/// The environment server and `OMNIGRAPH_STUDIO_GRAPH`, when both are set.
fn environment_graph(cx: &App) -> Option<(Entity<graph_store::Connection>, String)> {
    let graph = std::env::var("OMNIGRAPH_STUDIO_GRAPH").ok()?;
    let connection = ConnectionRegistry::global(cx)
        .read(cx)
        .find("environment", cx)?;
    Some((connection, graph))
}

/// The window the environment's graph opens in: that graph alone, on `OMNIGRAPH_STUDIO_BRANCH`
/// (main when it is not set).
fn environment_window(
    connection: Entity<graph_store::Connection>,
    graph: String,
) -> Vec<graph_windows::WithGraph> {
    let branch = std::env::var("OMNIGRAPH_STUDIO_BRANCH").unwrap_or_else(|_| "main".into());
    vec![graph_windows::WithGraph {
        connection,
        graph,
        branch,
        shown: true,
    }]
}

/// Links that came while the operator file was not yet read, still to open, and the windows
/// that would have asked for a graph meanwhile: a link opens one, so they wait for the links,
/// and ask once the last is opened, if they still have none ([`link_opened`]).
#[derive(Default)]
struct LinksWaiting {
    count: usize,
    asking: Vec<gpui::AnyWindowHandle>,
}

impl Global for LinksWaiting {}

/// Shows "Open a graph" in `workspace`'s window, once the operator file is read: at a start it
/// is read off the main thread. It is not shown over a graph or a dialog the window has by then.
/// While links that came meanwhile wait to open, it waits for them: one opens a graph. One that
/// does not open leaves the window without a graph, which then asks.
fn ask_for_graph(workspace: &Entity<Workspace>, window: &mut Window, cx: &mut App) {
    let registry = ConnectionRegistry::global(cx);
    if registry.read(cx).sources_read() {
        ask_unless_busy(workspace, window, cx);
        return;
    }
    let read = registry.update(cx, |registry, _| registry.when_sources_read());
    let workspace = workspace.downgrade();
    window
        .spawn(cx, async move |cx| {
            read.await;
            cx.update(|window, cx| {
                if let Some(workspace) = workspace.upgrade() {
                    ask_unless_busy(&workspace, window, cx);
                }
            })
            .ok();
        })
        .detach();
}

/// [`ask_for_graph`] once the operator file is read: the dialog, unless the window has a graph
/// or a dialog, or links still wait to open.
fn ask_unless_busy(workspace: &Entity<Workspace>, window: &mut Window, cx: &mut App) {
    let busy = {
        let workspace = workspace.read(cx);
        workspace.session().is_some() || workspace.has_modal()
    };
    if busy {
        return;
    }
    let waiting = cx.default_global::<LinksWaiting>();
    if waiting.count > 0 {
        waiting.asking.push(window.window_handle());
        return;
    }
    show_open_dialog(workspace, window, cx);
}

/// A link that waited has been opened, or refused: once it is the last, each window that waited
/// to ask for a graph asks now if it still has none, so a refused link leaves the dialog rather
/// than an empty window.
fn link_opened(cx: &mut App) {
    let waiting = cx.default_global::<LinksWaiting>();
    waiting.count -= 1;
    if waiting.count > 0 {
        return;
    }
    for handle in std::mem::take(&mut waiting.asking) {
        cx.update_window(handle, |root, window, cx| {
            if let Ok(workspace) = root.downcast::<Workspace>() {
                ask_unless_busy(&workspace, window, cx);
            }
        })
        .ok();
    }
}

/// Opens "Open a graph", the palette's Graphs scope, which checks the servers it lists.
fn show_open_dialog(workspace: &Entity<Workspace>, window: &mut Window, cx: &mut App) {
    workspace.update(cx, |workspace, cx| {
        command_palette::open_graphs(workspace, window, cx)
    });
}

/// Opens an `omnigraph-studio://` link (`deep_link`), as spec 053 resolves it: a graph in the
/// list opens; a managed graph under a control plane Studio holds is read from that control
/// plane, then offered to the list; a server's graph is offered only when a source on this
/// computer offers that server; anything else is refused, never added. What the link names is
/// shown, never run. A link that comes at a start, before the operator file is read, opens once
/// it is. A window that waited for it to ask for a graph asks then, if the link left it with
/// none ([`link_opened`]).
pub fn open_link(link: &str, cx: &mut App) {
    if cx.default_global::<WindowsOpening>().pending > 0 {
        cx.default_global::<LinksWaiting>().count += 1;
        let link = link.to_owned();
        return when_windows_open(cx, move |cx| {
            open_link(&link, cx);
            link_opened(cx);
        });
    }
    let registry = ConnectionRegistry::global(cx);
    if !registry.read(cx).sources_read() {
        cx.default_global::<LinksWaiting>().count += 1;
        let read = registry.update(cx, |registry, _| registry.when_sources_read());
        let link = link.to_owned();
        cx.spawn(async move |cx| {
            read.await;
            cx.update(|cx| {
                open_link(&link, cx);
                link_opened(cx);
            });
        })
        .detach();
        return;
    }
    match deep_link::parse(link) {
        Ok(link) => open_parsed(link, cx),
        Err(message) => tell(cx, ToastKind::Error, message),
    }
}

/// What a link opens in its graph: its page, as the tab of that thing would.
fn link_action(link: &DeepLink) -> Option<Box<dyn gpui::Action>> {
    match link {
        // The one way to go to a thing: its tab if it is open, else the preview slot.
        DeepLink::Thing {
            thing,
            view,
            at_commit,
            rows,
            ..
        } => Some(
            studio_actions::Link::Thing {
                thing: thing.clone(),
                view: *view,
                at_commit: at_commit.clone(),
                rows: rows.clone(),
            }
            .go_to(false),
        ),
        DeepLink::Query { text, .. } => {
            Some(studio_actions::Link::Query { text: text.clone() }.go_to(false))
        }
        DeepLink::Graph(_) | DeepLink::Connect => None,
    }
}

/// Resolves a parsed link (spec 053, Resolving a link): rule 1 for a graph in the list (and the
/// environment's development server), rule 2 for a cluster's graph, rule 3 for a server's.
fn open_parsed(link: DeepLink, cx: &mut App) {
    let Some(target) = link.target().cloned() else {
        return tell(
            cx,
            ToastKind::Info,
            "This link has a shape no `omnigraph studio` sends. Open the graph from “Open a \
             graph” instead."
                .into(),
        );
    };
    let action = link_action(&link);
    let registry = ConnectionRegistry::global(cx);
    if let Some(connection) = listed_connection(&target.address, cx) {
        return open_link_graph(connection, target.address.graph, target.branch, action, cx);
    }
    if registry.read(cx).lists(&target.address) {
        let route = target.address.at.route().unwrap_or_default().to_owned();
        return tell(
            cx,
            ToastKind::Error,
            format!(
                "Studio cannot reach {} now: it holds no control plane at {route}.",
                target.address.graph
            ),
        );
    }
    match target.address.at.clone() {
        At::Server(url) => {
            let known = registry.read(cx).offers_server(&url);
            let ask_or_refuse = move |cx: &mut App| {
                if !ConnectionRegistry::global(cx).read(cx).offers_server(&url) {
                    return tell(
                        cx,
                        ToastKind::Error,
                        format!(
                            "This link names {url}, which Studio doesn't know. Add it with Add \
                             by address if you trust it."
                        ),
                    );
                }
                let name = graph_store::graph_list::server_name(&url);
                let question = format!("Add {} from {name} to your graphs?", target.address.graph);
                let entry = Entry::new(target.address.clone(), Origin::Link);
                ask_to_add(question, entry, target, action, cx);
            };
            if known {
                return ask_or_refuse(cx);
            }
            // The operator file may have just gained it (`omnigraph target add`, then
            // `omnigraph studio`): read it as it is now before refusing.
            let reread = registry.update(cx, |registry, cx| registry.read_sources_again(cx));
            cx.default_global::<LinksWaiting>().count += 1;
            cx.spawn(async move |cx| {
                reread.await;
                cx.update(|cx| {
                    ask_or_refuse(cx);
                    link_opened(cx);
                });
            })
            .detach();
        }
        At::Cluster(cluster) => open_cluster_link(target, cluster, action, cx),
    }
}

/// The connection a link's graph opens on without asking: a graph in the list, or one on the
/// environment's development server.
fn listed_connection(
    address: &graph_store::graph_list::Address,
    cx: &mut App,
) -> Option<Entity<graph_store::Connection>> {
    let registry = ConnectionRegistry::global(cx);
    if let At::Server(url) = &address.at
        && let Some(environment) = registry.read(cx).connections.iter().find(|connection| {
            let server = &connection.read(cx).server;
            server.source == graph_store::ServerSource::Environment && server.url == *url
        })
    {
        return Some(environment.clone());
    }
    if !registry.read(cx).lists(address) {
        return None;
    }
    registry.update(cx, |registry, cx| registry.connection_for(address, cx))
}

/// Asks the link question, "Add … to your graphs?" · Add and open · Cancel, in the window the
/// link opens in; on Add and open, adds `entry` and opens the link's page.
fn ask_to_add(
    question: String,
    entry: Entry,
    target: deep_link::Target,
    action: Option<Box<dyn gpui::Action>>,
    cx: &mut App,
) {
    let ask = move |window: &mut Window, cx: &mut App| {
        studio_workspace::confirm(
            window,
            cx,
            question,
            "It opens with your own access: the link grants nothing.",
            "Add and open",
            move |_, cx| {
                let registry = ConnectionRegistry::global(cx);
                let address = entry.address.clone();
                registry.update(cx, |registry, cx| registry.add_entry(entry, cx));
                let connection =
                    registry.update(cx, |registry, cx| registry.connection_for(&address, cx));
                match connection {
                    Some(connection) => {
                        // Deferred: the question's window is held while it answers.
                        cx.defer(move |cx| {
                            open_link_graph(connection, address.graph, target.branch, action, cx)
                        });
                    }
                    None => tell(
                        cx,
                        ToastKind::Error,
                        format!("Studio cannot reach {} now.", address.graph),
                    ),
                }
            },
        );
        window.activate_window();
    };
    when_windows_open(cx, move |cx| {
        match link_window(cx) {
            Some(handle) => {
                cx.update_window(handle, |_, window, cx| ask(window, cx))
                    .ok();
            }
            None => open_graphless_window(move |_, window, cx| ask(window, cx), cx),
        }
        cx.activate(true);
    });
}

/// How long a link waits for the person to sign in to the control plane it names.
const LINK_SIGN_IN_WAIT: Duration = Duration::from_secs(10 * 60);

/// How often a link that waits for a control plane's sign-in checks whether it is held.
const SIGN_IN_CHECK_EVERY: Duration = Duration::from_secs(2);

/// Rule 2: a managed graph not in the list. Its control plane must be one Studio holds; signed
/// in (asking for the sign-in first), Studio reads the cluster from it (`GET
/// /v1/clusters/{id}`, which checks the person may see it), then asks to add the graph.
fn open_cluster_link(
    target: deep_link::Target,
    cluster: graph_store::ClusterIdentity,
    action: Option<Box<dyn gpui::Action>>,
    cx: &mut App,
) {
    let registry = ConnectionRegistry::global(cx);
    let Some(plane) = registry.read(cx).plane_at(&cluster.route, cx) else {
        return tell(
            cx,
            ToastKind::Error,
            format!(
                "This link names the control plane {}, which Studio doesn't know. Add it with Add \
                 by address if you trust it.",
                cluster.route
            ),
        );
    };
    cx.default_global::<LinksWaiting>().count += 1;
    let kept = plane.update(cx, |plane, _| plane.when_kept_read());
    cx.spawn(async move |cx| {
        let patience = cx.background_executor().timer(KEPT_SIGN_IN_PATIENCE);
        smol::future::or(kept, patience).await;
        if !cx.update(|cx| plane.read(cx).holds_sign_in()) {
            cx.update(|cx| ask_for_sign_in(&plane, cx));
            let mut waited = Duration::ZERO;
            while !cx.update(|cx| plane.read(cx).holds_sign_in()) && waited < LINK_SIGN_IN_WAIT {
                cx.background_executor().timer(SIGN_IN_CHECK_EVERY).await;
                waited += SIGN_IN_CHECK_EVERY;
            }
        }
        let reading = cx.update(|cx| {
            plane
                .read(cx)
                .read_cluster(&cluster.organization, &cluster.cluster_id, cx)
        });
        let answer = match reading {
            Some(reading) => Some(reading.await),
            None => None,
        };
        // The organization as the person knows it, when the control plane names it.
        let naming = cx.update(|cx| {
            plane
                .read(cx)
                .read_organization_name(&cluster.organization, cx)
        });
        let organization = match naming {
            Some(naming) => naming.await,
            None => None,
        };
        cx.update(|cx| {
            let answer = answer.and_then(|read| read.into_current(plane.read(cx)));
            let organization = organization.unwrap_or_else(|| cluster.organization.clone());
            match link_cluster(&target.address, &cluster, &plane, &organization, answer, cx) {
                Ok((question, entry)) => ask_to_add(question, entry, target, action, cx),
                Err(message) => tell(cx, ToastKind::Error, message),
            }
            link_opened(cx);
        });
    })
    .detach();
}

/// Shows Settings › Connections at `plane`'s sign-in: what a link to one of its clusters asks for
/// first.
fn ask_for_sign_in(plane: &Entity<graph_store::ControlPlane>, cx: &mut App) {
    let key = plane.read(cx).key();
    let show = move |workspace: &Entity<Workspace>, window: &mut Window, cx: &mut App| {
        workspace.update(cx, |workspace, cx| {
            open_connections(workspace, Some(key.clone()), window, cx)
        });
        window.activate_window();
    };
    when_windows_open(cx, move |cx| {
        match link_window(cx) {
            Some(handle) => {
                cx.update_window(handle, |root, window, cx| {
                    if let Ok(workspace) = root.downcast::<Workspace>() {
                        show(&workspace, window, cx);
                    }
                })
                .ok();
            }
            None => open_graphless_window(show, cx),
        }
        cx.activate(true);
    });
}

/// The question a cluster link asks, and the entry it adds, from what the control plane
/// `answer`ed for the cluster (`None` without a sign-in held): otherwise why not.
fn link_cluster(
    address: &graph_store::graph_list::Address,
    cluster: &graph_store::ClusterIdentity,
    plane: &Entity<graph_store::ControlPlane>,
    organization: &str,
    answer: Option<
        Result<
            control_client::Envelope<control_client::ClusterDetail>,
            control_client::ControlError,
        >,
    >,
    cx: &mut App,
) -> Result<(String, Entry), String> {
    let plane_name = organizations::plane_name(&cluster.route, plane.read(cx).is_default());
    let detail = match answer {
        None => {
            return Err(format!(
                "Sign in to {plane_name} in Settings › Connections, then open the link again."
            ));
        }
        Some(Err(
            control_client::ControlError::Forbidden(_) | control_client::ControlError::NotFound(_),
        )) => {
            return Err(format!(
                "You don't have access to this cluster in {organization}. Ask someone in the \
                 organization to add you."
            ));
        }
        Some(Err(error)) => {
            return Err(format!(
                "{plane_name} did not answer for the link's cluster: {error}"
            ));
        }
        Some(Ok(answer)) => answer.data.cluster,
    };
    if detail.cluster_id != cluster.cluster_id {
        return Err(format!(
            "{plane_name} answered for a different cluster. Open the link again."
        ));
    }
    if detail.incarnation != cluster.incarnation {
        return Err(format!(
            "{} was deleted and made again since the link was made: it is another cluster now. \
             Ask for a new link.",
            detail.name
        ));
    }
    let Some(endpoint) = detail.data_endpoint.clone() else {
        return Err(format!(
            "{} has no data endpoint to open yet: it is {}.",
            detail.name,
            detail.state.replace('_', " ")
        ));
    };
    let mut entry = Entry::new(address.clone(), Origin::Link);
    entry.endpoint = Some(endpoint);
    entry.cluster_name = Some(detail.name.clone());
    let question = format!(
        "Add {} from {organization} / {} to your graphs?",
        address.graph, detail.name
    );
    Ok((question, entry))
}

/// Delivers a resolved link: the graph on `connection`, in the window that has it open or is
/// opening with it, else a window with no graph, else a new one; then its page
/// ([`graph_windows::with_graph_window`]). A link never takes a window that has another graph
/// open: that window's graph and tabs are the person's work.
fn open_link_graph(
    connection: Entity<graph_store::Connection>,
    graph: String,
    named_branch: Option<String>,
    action: Option<Box<dyn gpui::Action>>,
    cx: &mut App,
) {
    // The windows it chooses among include one being opened without a graph.
    when_windows_open(cx, move |cx| {
        let name = graph.clone();
        graph_windows::with_graph_window(
            connection,
            graph,
            graphless_window,
            |message, cx| tell(cx, ToastKind::Error, message),
            move |slot, window, cx| {
                let workspace = slot.workspace().clone();
                // The link is what the person asked for now: a dialog in the window ("Open a
                // graph", shown at a start with no graph) gives way to it. One that cannot close
                // yet (a write running) keeps the focus, with the link opened under it.
                let dialog_stays =
                    !workspace.update(cx, |workspace, cx| workspace.hide_modal(window, cx));
                // The branch the graph is open on, when the link names another: every tab of it
                // reads, and writes to, the link's from now on, which the window says.
                let moved_from = named_branch.as_ref().and_then(|named| {
                    let now = slot.session(cx)?.read(cx).branch.clone();
                    (now != *named).then_some(now)
                });
                // The graph, if the window has it open, moved to the branch the link names; else
                // opened here.
                slot.show(named_branch.clone(), window, cx);
                if !dialog_stays {
                    let focus = workspace.read(cx).focus_handle(cx);
                    window.focus(&focus, cx);
                }
                if let (Some(from), Some(to)) = (moved_from, &named_branch) {
                    let message =
                        format!("{name} moved from {from} to {to}, the branch the link names");
                    workspace.update(cx, |workspace, cx| {
                        workspace.show_toast(ToastKind::Info, message, cx)
                    });
                }
                if let Some(action) = action {
                    window.dispatch_action(action, cx);
                }
                window.activate_window();
            },
            cx,
        );
        cx.activate(true);
    });
}

/// A workspace window with no graph open, the active one first: where a link's graph opens when
/// no window has it.
fn graphless_window(cx: &App) -> Option<gpui::AnyWindowHandle> {
    let active = cx.active_window();
    let mut empty: Vec<_> = studio_workspace::workspaces(cx)
        .into_iter()
        .filter(|(workspace, _)| workspace.read(cx).open_graphs().is_empty())
        .map(|(_, window)| window)
        .collect();
    empty.sort_by_key(|window| Some(*window) != active);
    empty.into_iter().next()
}

/// The workspace window a link's question or message shows in: the active one, else any.
fn link_window(cx: &App) -> Option<gpui::AnyWindowHandle> {
    let is_workspace = |window: &gpui::AnyWindowHandle| window.downcast::<Workspace>().is_some();
    cx.active_window()
        .filter(is_workspace)
        .or_else(|| cx.windows().into_iter().find(is_workspace))
}

/// Where Reveal Log File goes.
#[derive(Debug, PartialEq, Eq)]
enum LogPlace {
    File(std::path::PathBuf),
    /// A run from a terminal logs to its output: the folder the file would be in, made.
    Folder(std::path::PathBuf),
}

/// The log `file` when it exists, else its folder, made first; or why the folder could not be
/// made, naming it.
fn log_to_reveal(file: &std::path::Path) -> Result<LogPlace, String> {
    if file.exists() {
        return Ok(LogPlace::File(file.to_owned()));
    }
    let dir = file.parent().unwrap_or(file);
    match std::fs::create_dir_all(dir) {
        Ok(()) => Ok(LogPlace::Folder(dir.to_owned())),
        Err(error) => Err(format!(
            "The log folder could not be made at {}: {error}",
            dir.display()
        )),
    }
}

/// Says what did not happen (a link that did not open, a file not written), in a window if
/// there is one. Deferred by a caller in a window's dispatch, which holds that window.
pub(crate) fn tell(cx: &mut App, kind: ToastKind, message: String) {
    when_windows_open(cx, move |cx| match link_window(cx) {
        Some(handle) => {
            cx.update_window(handle, |root, _, cx| {
                if let Ok(workspace) = root.downcast::<Workspace>() {
                    workspace.update(cx, |workspace, cx| workspace.show_toast(kind, message, cx));
                }
            })
            .ok();
        }
        // A window opened to say it asks for a graph, as an empty one does: the message may
        // point at "Open a graph".
        None => open_graphless_window(
            move |workspace, window, cx| {
                workspace.update(cx, |workspace, cx| workspace.show_toast(kind, message, cx));
                ask_for_graph(workspace, window, cx);
            },
            cx,
        ),
    });
}

#[cfg(test)]
mod reopen_tests {
    use super::*;
    use graph_store::graph_list::Address;

    /// A graph two saved windows listed reopens in the first alone; the second shows what is
    /// left, and a window left with nothing is not reopened. A graph is taken by its address,
    /// while it is in the graph list: one no longer in it is not reopened.
    #[test]
    fn a_graph_two_windows_listed_reopens_in_the_first() {
        let saved = |graphs: &[&str], url: &str, shown: usize| -> SavedWindow {
            serde_json::from_value(serde_json::json!({
                "graphs": graphs
                    .iter()
                    .map(|graph| serde_json::json!({
                        "address": {"server": url, "graph": graph},
                        "branch": "main",
                    }))
                    .collect::<Vec<_>>(),
                "shown": shown,
            }))
            .unwrap()
        };
        let window = |graphs: &[&str], shown: usize| saved(graphs, "https://studio.test", shown);
        let listed = |graph: &SavedGraph| {
            (graph.address == Address::server("https://studio.test", &graph.address.graph).unwrap())
                .then_some(())
        };
        let mut taken = HashSet::new();
        let windows: Vec<SavedWindow> = [
            window(&["crm", "notes"], 0),
            window(&["notes", "ops"], 1),
            window(&["crm"], 0),
            saved(&["people"], "https://gone.test", 0),
        ]
        .into_iter()
        .filter_map(|window| reopenable(window, listed, &mut taken))
        .map(|(window, servers)| {
            assert_eq!(servers.len(), window.session.graphs.len(), "a server each");
            window
        })
        .collect();
        let graphs: Vec<Vec<&str>> = windows
            .iter()
            .map(|window| {
                window
                    .session
                    .graphs
                    .iter()
                    .map(|g| g.address.graph.as_str())
                    .collect()
            })
            .collect();
        assert_eq!(graphs, vec![vec!["crm", "notes"], vec!["ops"]]);
        assert_eq!(windows[1].session.shown, 0, "ops, the graph it showed");
    }
}

#[cfg(test)]
mod start_tests {
    use std::sync::{Arc, Mutex};

    use gpui::TestAppContext;
    use graph_store::graph_list::{Address, GraphList};
    use graph_store::operator_file::OperatorFile;
    use graph_store::{Connection, ConnectionState, ServerSource};

    use super::*;

    /// The host of every request sent, in order.
    type Asked = Arc<Mutex<Vec<String>>>;

    /// Studio with development servers `a`, `b` and `c`, none connected yet; and the host of
    /// every request sent.
    fn studio_with_servers(
        cx: &mut TestAppContext,
    ) -> (Entity<ConnectionRegistry>, Vec<Entity<Connection>>, Asked) {
        cx.update(|cx| {
            studio_theme::init_test(cx);
            studio_settings::init_test(cx);
            editor::init(cx);
        });
        let (registry, asked) = cx.update(ConnectionRegistry::init_for_tests);
        let servers = registry.update(cx, |registry, cx| {
            ["a", "b", "c"]
                .map(|name| {
                    registry.add_server_for_tests(name, &format!("https://{name}.test"), None, cx)
                })
                .to_vec()
        });
        (registry, servers, asked)
    }

    /// Whether each server has been connected.
    fn connected(servers: &[Entity<Connection>], cx: &TestAppContext) -> Vec<bool> {
        cx.read(|cx| {
            servers
                .iter()
                .map(|server| server.read(cx).state != ConnectionState::Idle)
                .collect()
        })
    }

    /// A link that opens Studio connects the server it names alone, once the operator file is
    /// read: the start's window does not ask for a graph, so the other servers are not
    /// connected.
    #[gpui::test]
    fn a_link_at_a_start_connects_its_server_alone(cx: &mut TestAppContext) {
        let (registry, servers, asked) = studio_with_servers(cx);
        registry.update(cx, |registry, cx| {
            registry.set_sources_read_for_tests(false, cx)
        });
        let (workspace, cx) = cx.add_window_view(Workspace::new);
        cx.update(|window, cx| ask_for_graph(&workspace, window, cx));
        cx.update(|_, cx| open_link("omnigraph-studio://graph?server=https://c.test&graph=g", cx));
        cx.run_until_parked();
        assert_eq!(
            connected(&servers, cx),
            [false, false, false],
            "waiting for the sources"
        );
        assert!(asked.lock().unwrap().is_empty());

        registry.update(cx, |registry, cx| {
            registry.set_sources_read_for_tests(true, cx)
        });
        cx.run_until_parked();
        assert_eq!(connected(&servers, cx), [false, false, true]);
        let hosts = std::mem::take(&mut *asked.lock().unwrap());
        assert!(hosts.iter().all(|host| host == "c.test"), "{hosts:?}");
        workspace.read_with(cx, |workspace, cx| {
            assert!(!workspace.has_modal(), "no dialog over the link's graph");
            let session = workspace.session().unwrap().read(cx);
            assert_eq!(session.graph_id, "g");
            assert_eq!(session.connection, servers[2]);
        });
    }

    /// A reopened window connects its own graphs' servers and no other; the Open dialog,
    /// listing every server, connects the rest.
    #[gpui::test]
    fn a_reopened_window_connects_its_own_servers(cx: &mut TestAppContext) {
        let (_registry, servers, asked) = studio_with_servers(cx);
        let saved: SavedWindow = serde_json::from_value(serde_json::json!({
            "graphs": [
                {"address": {"server": "https://a.test", "graph": "notes"}, "branch": "main"},
                {"address": {"server": "https://b.test", "graph": "people"}, "branch": "main"},
            ],
            "shown": 1,
        }))
        .unwrap();
        let graphs = saved_graphs(&saved, servers[..2].to_vec());
        assert!(cx.update(|cx| graph_windows::open_window_with(graphs, None, cx)));
        cx.run_until_parked();
        assert_eq!(connected(&servers, cx), [true, true, false]);
        let hosts = std::mem::take(&mut *asked.lock().unwrap());
        assert!(!hosts.iter().any(|host| host == "c.test"), "{hosts:?}");

        let (workspace, window) = cx.read(studio_workspace::workspaces).remove(0);
        cx.update_window(window, |_, window, cx| {
            show_open_dialog(&workspace, window, cx)
        })
        .unwrap();
        cx.run_until_parked();
        assert_eq!(connected(&servers, cx), [true, true, true]);
        workspace.read_with(cx, |workspace, _| assert!(workspace.has_modal()));
    }

    const CLOUD: &str = "https://control.test";

    fn cluster_identity(incarnation: &str) -> graph_store::ClusterIdentity {
        graph_store::ClusterIdentity {
            route: CLOUD.into(),
            organization: "org_1".into(),
            cluster_id: "01C".into(),
            incarnation: incarnation.into(),
        }
    }

    /// The control plane's answer for the cluster `01C`, named acme, in `incarnation`, with a
    /// data endpoint or still without one.
    fn cluster_detail(
        incarnation: &str,
        endpoint: Option<&str>,
    ) -> control_client::Envelope<control_client::ClusterDetail> {
        serde_json::from_value(serde_json::json!({
            "data": {
                "cluster_id": "01C", "name": "acme", "incarnation": incarnation,
                "canonical_root": "s3://b/c", "binding": {"mode": "github", "repository": "a/g"},
                "state": "provisioning", "cell": {"namespace": "ns", "cluster": "cell"},
                "created_by": "u", "created_at": "2026-11-01T00:00:00Z",
                "data_endpoint": endpoint,
                "service_observation": {
                    "cluster_id": "01C", "incarnation": incarnation,
                    "lifecycle_provenance": "service_db", "lifecycle_state": "ready",
                    "latest_operation_id": null, "latest_operation_kind": null,
                    "latest_operation_state": null, "latest_operation_created_at": null,
                    "deletion_id": null, "undo_deadline": null,
                    "cleanup_requires_zero_retention": null, "health_provenance": "telemetry",
                    "observed_at": null, "freshness": "fresh", "serving_health": "ready",
                    "backup": null, "observability_url": null,
                },
            },
            "meta": {"provenance": "service_db", "assurance": "observed", "stale": false,
                     "observed_at": "2026-11-05T00:00:00Z"},
        }))
        .unwrap()
    }

    /// Studio over `list` and the operator file `operator`, holding the default control plane at
    /// [`CLOUD`], with no sign-in kept.
    fn studio_with_list(
        list: GraphList,
        operator: &str,
        cx: &mut TestAppContext,
    ) -> Entity<ConnectionRegistry> {
        // A file of its own, absolute as the reader requires, holding what the test gives: Studio
        // reads it again from disk before refusing a link.
        let path = tempfile::tempdir().unwrap().keep().join("config.yaml");
        std::fs::write(&path, operator).unwrap();
        studio_with_list_at(list, path, operator, cx)
    }

    /// [`studio_with_list`], its operator file read from `path`.
    fn studio_with_list_at(
        list: GraphList,
        path: std::path::PathBuf,
        operator: &str,
        cx: &mut TestAppContext,
    ) -> Entity<ConnectionRegistry> {
        cx.update(|cx| {
            studio_theme::init_test(cx);
            studio_settings::init_test(cx);
            editor::init(cx);
        });
        let (scratch, _) = cx.update(ConnectionRegistry::init_for_tests);
        let http = scratch.read_with(cx, |_, _| {
            http_client::FakeHttpClient::create(|_| async {
                Ok(http_client::Response::builder()
                    .status(200)
                    .header(graph_client::CONTRACT_HEADER, graph_client::CONTRACT)
                    .body(http_client::AsyncBody::from(
                        r#"{"status":"ok","version":"0.17.1","internal_schema_version":18}"#,
                    ))
                    .unwrap())
            })
        });
        let operator = OperatorFile::parse(path, operator);
        let registry = cx.update(|cx| {
            ConnectionRegistry::init_with_for_tests(
                http,
                Arc::new(graph_store::sign_in::MemoryKeychain::default()),
                list,
                operator,
                cx,
            )
        });
        registry.update(cx, |registry, cx| {
            registry.hold_cloud_for_tests(CLOUD, cx);
        });
        registry
    }

    /// A window that had a managed graph of the list open reopens it at the next start on the
    /// endpoint the list keeps, without the network, and saves it by its address again; a graph
    /// no longer in the list is not reopened (spec 053).
    #[gpui::test]
    fn a_window_on_a_cluster_reopens_from_the_list(cx: &mut TestAppContext) {
        let managed = Address::new(At::Cluster(cluster_identity("01I")), "notes");
        let mut list = GraphList::new();
        let mut entry = Entry::new(managed.clone(), Origin::ControlPlane);
        entry.endpoint = Some("https://acme.graphs.test".into());
        entry.label = Some("acme".into());
        list.add(entry);
        let registry = studio_with_list(list, "version: 1\n", cx);
        let saved = |address: &Address| -> SavedWindow {
            serde_json::from_value(serde_json::json!({
                "graphs": [{"address": address, "branch": "main"}],
                "shown": 0,
            }))
            .unwrap()
        };
        let removed = Address::new(At::Cluster(cluster_identity("01I")), "gone");
        cx.update(|cx| {
            begin_opening(cx);
            reopen_saved(vec![saved(&managed), saved(&removed)], cx)
        });
        cx.run_until_parked();
        let windows = cx.read(|cx| cx.windows());
        assert_eq!(
            windows.len(),
            1,
            "a window left with no graph is not opened"
        );
        let kept = windows[0].downcast::<Workspace>().unwrap();
        let connection = kept
            .read_with(cx, |workspace, cx| {
                let session = workspace.session().expect("reopened").read(cx);
                assert_eq!(session.graph_id, "notes");
                session.connection.clone()
            })
            .unwrap();
        connection.read_with(cx, |connection, _| {
            assert_eq!(connection.server.url, "https://acme.graphs.test");
            assert_eq!(connection.server.source, ServerSource::ControlPlane);
            assert_eq!(connection.server.cluster, Some(cluster_identity("01I")));
        });
        let saved_again = kept
            .read_with(cx, |workspace, cx| workspace.session_snapshot(cx))
            .unwrap();
        assert_eq!(saved_again, saved(&managed).session);
        assert!(registry.read_with(cx, |registry, _| registry.lists(&managed)));
    }

    /// The graphs each workspace window has open, the shown one first, by window.
    fn windows_graphs(cx: &mut TestAppContext) -> Vec<Vec<String>> {
        cx.read(|cx| {
            studio_workspace::workspaces(cx)
                .into_iter()
                .map(|(workspace, _)| {
                    let workspace = workspace.read(cx);
                    let mut graphs: Vec<(bool, String)> = workspace
                        .open_graphs()
                        .into_iter()
                        .map(|(session, shown)| (!shown, session.read(cx).graph_id.clone()))
                        .collect();
                    graphs.sort();
                    graphs.into_iter().map(|(_, graph)| graph).collect()
                })
                .filter(|graphs: &Vec<String>| !graphs.is_empty())
                .collect()
        })
    }

    /// A list with `strategy` and `knowledge` on the server at 127.0.0.1:8787, and a saved window
    /// that had `strategy` open.
    fn two_graphs(cx: &mut TestAppContext) -> (Entity<ConnectionRegistry>, SavedWindow) {
        let mut list = GraphList::new();
        for graph in ["strategy", "knowledge"] {
            list.add(Entry::new(
                Address::server("http://127.0.0.1:8787", graph).unwrap(),
                Origin::Manual,
            ));
        }
        let registry = studio_with_list(list, "version: 1\n", cx);
        let saved: SavedWindow = serde_json::from_value(serde_json::json!({
            "graphs": [{"address": {"server": "http://127.0.0.1:8787", "graph": "strategy"}, "branch": "main"}],
            "shown": 0,
        }))
        .unwrap();
        (registry, saved)
    }

    const KNOWLEDGE_LINK: &str =
        "omnigraph-studio://graph?server=http://127.0.0.1:8787&graph=knowledge";

    /// A link that starts Studio, by its argument or the platform's open-URL event, comes while
    /// the saved windows reopen: it waits for them, then opens in a window of its own, which the
    /// reopened window neither takes nor closes. No window shows before the reopened ones.
    #[gpui::test]
    fn a_link_that_starts_studio_survives_the_reopened_windows(cx: &mut TestAppContext) {
        let (_registry, saved) = two_graphs(cx);
        cx.update(begin_opening);
        cx.update(|cx| open_link(KNOWLEDGE_LINK, cx));
        cx.run_until_parked();
        assert!(
            cx.read(|cx| cx.windows().is_empty()),
            "no blank window first"
        );
        cx.update(|cx| reopen_saved(vec![saved], cx));
        cx.run_until_parked();
        assert_eq!(
            windows_graphs(cx),
            [vec!["strategy".to_owned()], vec!["knowledge".to_owned()]]
        );
        assert_eq!(cx.read(|cx| cx.global::<WindowsOpening>().pending), 0);
    }

    /// Links that come together with no window open (the platform hands over several at once)
    /// choose their windows one after another: GPUI opens a window on a later turn, and a link
    /// that did not wait for the one opening would open another beside it. Two links to one
    /// graph show it in one window; a link to another graph still takes a window of its own.
    #[gpui::test]
    fn links_that_come_together_wait_for_the_window_the_first_opens(cx: &mut TestAppContext) {
        let (_registry, _) = two_graphs(cx);
        let strategy = "omnigraph-studio://graph?server=http://127.0.0.1:8787&graph=strategy";
        cx.update(|cx| {
            open_link(KNOWLEDGE_LINK, cx);
            open_link(KNOWLEDGE_LINK, cx);
            open_link(strategy, cx);
        });
        cx.run_until_parked();
        assert_eq!(
            windows_graphs(cx),
            [vec!["knowledge".to_owned()], vec!["strategy".to_owned()]]
        );
        assert_eq!(cx.read(|cx| cx.windows().len()), 2, "no window left empty");
        assert_eq!(cx.read(|cx| cx.global::<WindowsOpening>().pending), 0);
    }

    /// Every way of asking for a graph's window finds the one opening with it: the list's Open
    /// in a new window, asked twice, and the graph's link, all before GPUI has opened the first
    /// window (it does so on a later turn). The graph gets one window and one session; a second
    /// would save its tabs and drafts under the same key as the first (spec 002, Links).
    #[gpui::test]
    fn a_graph_asked_for_while_its_window_opens_gets_that_window(cx: &mut TestAppContext) {
        let (_registry, _) = two_graphs(cx);
        cx.update(listed_graphs::init);
        let address = |graph| Address::server("http://127.0.0.1:8787", graph).unwrap();
        let open = |graph, new_window| studio_actions::workspace::OpenListedGraph {
            key: address(graph).key(),
            new_window,
        };
        // A window showing another graph, where the person asks.
        let (workspace, cx) = cx.add_window_view(Workspace::new);
        cx.update(|window, cx| {
            let focus = workspace.read(cx).focus_handle(cx);
            window.focus(&focus, cx);
        });
        cx.dispatch_action(open("strategy", false));
        assert_eq!(windows_graphs(cx), [vec!["strategy".to_owned()]]);

        cx.update(|window, cx| {
            window.dispatch_action(Box::new(open("knowledge", true)), cx);
            window.dispatch_action(Box::new(open("knowledge", true)), cx);
            // After the list's two, as the platform's open-URL event would come.
            cx.defer(|cx| cx.defer(|cx| open_link(KNOWLEDGE_LINK, cx)));
        });
        cx.run_until_parked();
        assert_eq!(
            windows_graphs(cx),
            [vec!["strategy".to_owned()], vec!["knowledge".to_owned()]]
        );
        let sessions = cx.read(|cx| {
            studio_workspace::workspaces(cx)
                .into_iter()
                .flat_map(|(workspace, _)| workspace.read(cx).open_graphs())
                .filter(|(session, _)| session.read(cx).address == address("knowledge"))
                .count()
        });
        assert_eq!(sessions, 1, "one session for the graph's key");
        assert_eq!(cx.read(|cx| cx.windows().len()), 2);
    }

    /// A window in front with the focus on its workspace, where the person asks; the list's
    /// actions registered.
    fn window_to_ask_in(
        cx: &mut TestAppContext,
    ) -> (Entity<Workspace>, &mut gpui::VisualTestContext) {
        cx.update(listed_graphs::init);
        let (workspace, cx) = cx.add_window_view(Workspace::new);
        cx.update(|window, cx| {
            let focus = workspace.read(cx).focus_handle(cx);
            window.focus(&focus, cx);
        });
        (workspace, cx)
    }

    /// The list's Open of `address`, in a new window with `new_window`.
    fn open_listed(address: &Address, new_window: bool) -> Box<dyn gpui::Action> {
        Box::new(studio_actions::workspace::OpenListedGraph {
            key: address.key(),
            new_window,
        })
    }

    /// Places to keep a graph's saved state in, in a folder of their own.
    fn places_in_a_folder() -> graph_move::Places {
        let data_dir = tempfile::tempdir().unwrap().keep();
        graph_move::Places {
            settings_file: data_dir.join("settings.json"),
            operator_file: None,
            data_dir,
        }
    }

    /// Tabs saved for the graph at `address`, in `places`.
    fn save_tabs(places: &graph_move::Places, address: &Address) {
        let file = studio_workspace::workspace_file(&places.data_dir, &address.key());
        std::fs::create_dir_all(file.parent().unwrap()).unwrap();
        std::fs::write(file, "{}").unwrap();
    }

    /// Clearing a local workspace, asked in the turn its graph's window is asked for, before GPUI
    /// has built that window: the window is opening with the graph, and its session will save its
    /// tabs under the graph's address, so clearing is refused as for an open window and what
    /// Studio saved stays (spec 053, Correction 16; spec 067).
    #[gpui::test]
    fn clearing_waits_for_a_window_opening_with_the_graph(cx: &mut TestAppContext) {
        let (registry, _) = two_graphs(cx);
        let knowledge = Address::server("http://127.0.0.1:8787", "knowledge").unwrap();
        let places = places_in_a_folder();
        save_tabs(&places, &knowledge);
        let (_workspace, cx) = window_to_ask_in(cx);
        // Asked in the turn after the open, as a click is, before GPUI has built the window.
        let refusal = std::rc::Rc::new(std::cell::RefCell::new(None));
        cx.update(|window, cx| {
            window.dispatch_action(open_listed(&knowledge, true), cx);
            let (key, places, refusal) = (knowledge.key(), places.clone(), refusal.clone());
            // The dispatch is itself queued, and the open defers once more: asked after both.
            window.defer(cx, move |window, cx| {
                window.defer(cx, move |_, cx| {
                    *refusal.borrow_mut() = Some((
                        listed_graphs::clear_refusal(&key, cx),
                        listed_graphs::clear_local_workspace(&key, &places, cx),
                    ));
                })
            });
        });
        cx.run_until_parked();
        assert_eq!(
            refusal.take(),
            Some((
                Some("Close knowledge in its window first.".to_owned()),
                Err("Close knowledge in its window first.".to_owned())
            ))
        );
        assert!(graph_move::has_workspace(&places, &knowledge.key()));
        cx.run_until_parked();
        assert!(registry.read_with(cx, |registry, _| registry.lists(&knowledge)));
        assert!(graph_move::has_workspace(&places, &knowledge.key()));
        assert_eq!(windows_graphs(cx), [vec!["knowledge".to_owned()]]);
    }

    /// The list's Update, asked in the turn its graph's window is asked for: refused, as clearing
    /// is, so the window opening at the old address does not save under an address the list no
    /// longer holds.
    #[gpui::test]
    fn update_waits_for_a_window_opening_with_the_graph(cx: &mut TestAppContext) {
        let operator = |port: u16| {
            format!(
                "version: 1\ntargets:\n  local:\n    kind: server\n    endpoint: \
                 http://127.0.0.1:{port}\n    auth: {{provider: anonymous}}\n"
            )
        };
        let path = tempfile::tempdir().unwrap().keep().join("config.yaml");
        std::fs::write(&path, operator(8787)).unwrap();
        let before = Address::server("http://127.0.0.1:8787", "knowledge").unwrap();
        let mut list = GraphList::new();
        list.add(Entry::new(
            before.clone(),
            Origin::Config {
                key: "local".into(),
                file: path.clone(),
            },
        ));
        let registry = studio_with_list_at(list, path.clone(), &operator(8787), cx);
        registry.update(cx, |registry, cx| {
            registry.set_operator_for_tests(OperatorFile::parse(path, &operator(9797)), cx)
        });
        let (workspace, cx) = window_to_ask_in(cx);
        cx.update(|window, cx| {
            window.dispatch_action(open_listed(&before, true), cx);
            window.dispatch_action(
                Box::new(studio_actions::workspace::UpdateListedGraph { key: before.key() }),
                cx,
            );
        });
        cx.run_until_parked();
        assert!(
            registry.read_with(cx, |registry, _| registry.lists(&before)),
            "still at the address its window saves under"
        );
        assert_eq!(
            last_toast(&workspace, cx),
            "Close knowledge in its window first."
        );
        assert_eq!(windows_graphs(cx), [vec!["knowledge".to_owned()]]);
    }

    /// A managed cluster's graph and the same graph listed by hand at the cluster's data
    /// endpoint are one graph to the server. Both asked for in new windows in one turn, before
    /// GPUI has built the first: the second waits for the window opening at that endpoint, and
    /// is then refused, since the graph is open there on another connection. One window and one
    /// session; two would each keep drafts and writes of their own.
    #[gpui::test]
    fn one_endpoint_gets_one_window_whichever_address_asks(cx: &mut TestAppContext) {
        let endpoint = "https://acme.graphs.test";
        let managed = Address::new(At::Cluster(cluster_identity("01I")), "notes");
        let by_hand = Address::server(endpoint, "notes").unwrap();
        let mut list = GraphList::new();
        let mut entry = Entry::new(managed.clone(), Origin::ControlPlane);
        entry.endpoint = Some(endpoint.into());
        entry.label = Some("acme".into());
        list.add(entry);
        list.add(Entry::new(by_hand.clone(), Origin::Manual));
        studio_with_list(list, "version: 1\n", cx);
        let (workspace, cx) = window_to_ask_in(cx);
        cx.update(|window, cx| {
            window.dispatch_action(open_listed(&managed, true), cx);
            window.dispatch_action(open_listed(&by_hand, true), cx);
        });
        cx.run_until_parked();
        assert_eq!(windows_graphs(cx), [vec!["notes".to_owned()]]);
        let sessions: Vec<Address> = cx.read(|cx| {
            studio_workspace::workspaces(cx)
                .into_iter()
                .flat_map(|(workspace, _)| workspace.read(cx).open_graphs())
                .map(|(session, _)| session.read(cx).address.clone())
                .collect()
        });
        assert_eq!(sessions, [managed], "one session, the first asked for");
        assert!(
            last_toast(&workspace, cx).starts_with("notes is open on another connection (acme)"),
            "{}",
            last_toast(&workspace, cx)
        );
    }

    /// A window reopened with a graph whose saved state shows Branches in the sidebar shows
    /// Branches: its graph is restored as GPUI builds the window, before the features add their
    /// panels, so the choice waits for its panel. Nothing saves the panel that was first over it
    /// meanwhile.
    #[gpui::test]
    fn a_reopened_window_keeps_its_saved_panel(cx: &mut TestAppContext) {
        let address = Address::server("http://127.0.0.1:8788", "docks").unwrap();
        let mut list = GraphList::new();
        list.add(Entry::new(address.clone(), Origin::Manual));
        studio_with_list(list, "version: 1\n", cx);
        cx.update(|cx| {
            type_table::init(cx);
            query_editor::init(cx);
            review::init(cx);
        });
        let file = studio_workspace::workspace_file(&studio_settings::data_dir(), &address.key());
        let saved_panel = |file: &std::path::Path| -> Option<String> {
            studio_settings::writes_done();
            let text = std::fs::read_to_string(file).ok()?;
            serde_json::from_str::<studio_workspace::SavedWorkspace>(&text)
                .ok()?
                .left_panel
        };
        let saved = studio_workspace::SavedWorkspace {
            sidebar_open: true,
            left_panel: Some("branches".into()),
            ..Default::default()
        };
        std::fs::create_dir_all(file.parent().unwrap()).unwrap();
        std::fs::write(&file, serde_json::to_string(&saved).unwrap()).unwrap();
        let window: SavedWindow = serde_json::from_value(serde_json::json!({
            "graphs": [{"address": address, "branch": "main"}],
            "shown": 0,
        }))
        .unwrap();
        cx.update(|cx| {
            begin_opening(cx);
            reopen_saved(vec![window], cx)
        });
        cx.run_until_parked();
        // Past the delay a change is saved after.
        cx.executor().advance_clock(Duration::from_secs(2));
        cx.run_until_parked();
        let (workspace, _) = cx.read(studio_workspace::workspaces).remove(0);
        workspace.read_with(cx, |workspace, _| {
            assert_eq!(
                workspace
                    .active_panel(studio_workspace::PanelPosition::Left)
                    .as_deref(),
                Some("branches")
            );
        });
        assert_eq!(saved_panel(&file).as_deref(), Some("branches"));
        // The person's own choice is saved.
        workspace.update(cx, |workspace, cx| workspace.activate_panel("types", cx));
        cx.executor().advance_clock(Duration::from_secs(2));
        cx.run_until_parked();
        assert_eq!(saved_panel(&file).as_deref(), Some("types"));
    }

    /// A start's windows show their graphs from the turn they exist: each is given its graphs
    /// as it is built, so none shows "No graph open" first (spec 053, Correction 14).
    #[gpui::test]
    fn a_reopened_window_is_never_without_its_graph(cx: &mut TestAppContext) {
        let (_registry, strategy) = two_graphs(cx);
        let knowledge: SavedWindow = serde_json::from_value(serde_json::json!({
            "graphs": [{"address": {"server": "http://127.0.0.1:8787", "graph": "knowledge"}, "branch": "main"}],
            "shown": 0,
        }))
        .unwrap();
        cx.update(|cx| {
            begin_opening(cx);
            reopen_saved(vec![strategy, knowledge], cx)
        });
        let graphless = |cx: &mut TestAppContext| {
            cx.read(|cx| {
                cx.windows()
                    .into_iter()
                    .filter_map(|window| window.downcast::<Workspace>())
                    .filter(|window| {
                        window
                            .read_with(cx, |workspace, _| workspace.session().is_none())
                            .unwrap_or(false)
                    })
                    .count()
            })
        };
        let mut turns = 0;
        while cx.executor().tick() {
            turns += 1;
            assert_eq!(
                graphless(cx),
                0,
                "a window without its graph after turn {turns}"
            );
        }
        assert_eq!(
            windows_graphs(cx),
            [vec!["strategy".to_owned()], vec!["knowledge".to_owned()]]
        );
    }

    /// A link to a graph no window has opens it in a new window: the window the person works in
    /// keeps its graph and tabs. A link to a graph a window has open shows it there.
    #[gpui::test]
    fn a_link_never_takes_a_window_with_another_graph(cx: &mut TestAppContext) {
        let (_registry, saved) = two_graphs(cx);
        cx.update(|cx| {
            begin_opening(cx);
            reopen_saved(vec![saved], cx)
        });
        cx.run_until_parked();
        cx.update(|cx| open_link(KNOWLEDGE_LINK, cx));
        cx.run_until_parked();
        assert_eq!(
            windows_graphs(cx),
            [vec!["strategy".to_owned()], vec!["knowledge".to_owned()]]
        );
        cx.update(|cx| open_link(KNOWLEDGE_LINK, cx));
        cx.run_until_parked();
        assert_eq!(windows_graphs(cx).len(), 2, "shown where it is open");
    }

    /// A cluster's graph restored from the graph list, its control plane signed out, ends at the
    /// page that asks for that control plane's sign-in, not at a token question: every path that
    /// opens a cluster address reaches its credential the same way (spec 053, Credentials).
    #[gpui::test]
    fn a_restored_cluster_graph_asks_for_its_control_planes_sign_in(cx: &mut TestAppContext) {
        let managed = Address::new(At::Cluster(cluster_identity("01I")), "gtm");
        let mut list = GraphList::new();
        let mut entry = Entry::new(managed.clone(), Origin::ControlPlane);
        entry.endpoint = Some("https://acme.graphs.test".into());
        list.add(entry);
        let _registry = studio_with_list(list, "version: 1\n", cx);
        let saved: SavedWindow = serde_json::from_value(serde_json::json!({
            "graphs": [{"address": managed, "branch": "main"}],
            "shown": 0,
        }))
        .unwrap();
        cx.update(|cx| {
            begin_opening(cx);
            reopen_saved(vec![saved], cx)
        });
        cx.run_until_parked();
        let window = cx.read(|cx| cx.windows())[0]
            .downcast::<Workspace>()
            .unwrap();
        let page = window
            .read_with(cx, |workspace, cx| {
                let session = workspace.session().expect("reopened").read(cx);
                let failure = studio_workspace::open_failure::open_failure_of(session, cx)
                    .expect("it cannot be read yet");
                assert_eq!(
                    failure,
                    studio_workspace::open_failure::OpenFailure::PlaneSignedOut
                );
                studio_workspace::open_failure::page(
                    &failure,
                    &studio_workspace::open_failure::graph_name(session, cx),
                    &studio_workspace::open_failure::place_of(session, cx),
                )
            })
            .unwrap();
        assert_eq!(page.title, "Sign in to Omnigraph Cloud to open gtm");
        assert_eq!(
            page.offers,
            [
                studio_workspace::open_failure::Offer::SignInToPlane,
                studio_workspace::open_failure::Offer::OpenGraph
            ]
        );
    }

    /// The last toast `workspace` said.
    fn last_toast(workspace: &Entity<Workspace>, cx: &mut gpui::VisualTestContext) -> String {
        workspace.read_with(cx, |workspace, _| {
            workspace
                .toast_messages()
                .last()
                .map(|toast| toast.to_string())
                .unwrap_or_default()
        })
    }

    /// A link resolves as spec 053 says: a graph in the list opens; a server a source on this
    /// computer offers is asked about, then added and opened; any other server, and a control
    /// plane Studio does not hold, is refused with the words to trust it, and nothing is added.
    #[gpui::test]
    fn a_link_opens_a_listed_graph_and_asks_before_adding_one(cx: &mut TestAppContext) {
        let listed = Address::server("https://listed.test", "crm").unwrap();
        let mut list = GraphList::new();
        list.add(Entry::new(listed.clone(), Origin::Manual));
        let registry = studio_with_list(
            list,
            "version: 1\ntargets:\n  local:\n    kind: server\n    endpoint: http://127.0.0.1:8787\n    auth: {provider: anonymous}\n",
            cx,
        );
        let (workspace, cx) = cx.add_window_view(Workspace::new);

        // Rule 1: in the list.
        cx.cx.update(|cx| {
            open_link(
                "omnigraph-studio://node?server=https%3A%2F%2FLISTED.test%2F&graph=crm&type=Person&id=p-17",
                cx,
            )
        });
        cx.run_until_parked();
        workspace.read_with(cx, |workspace, cx| {
            let session = workspace.session().expect("opened").read(cx);
            assert_eq!(session.graph_id, "crm");
            assert_eq!(session.address, listed);
        });

        // Rule 3: a server no source offers is refused.
        cx.cx.update(|cx| {
            open_link(
                "omnigraph-studio://graph?server=https://elsewhere.test&graph=g",
                cx,
            )
        });
        cx.run_until_parked();
        assert_eq!(
            last_toast(&workspace, cx),
            "This link names https://elsewhere.test, which Studio doesn't know. Add it with Add by \
             address if you trust it."
        );
        // Rule 2: a control plane Studio does not hold is refused.
        cx.cx.update(|cx| {
            open_link(
                "omnigraph-studio://graph?api=https://other.test&organization=org_1&cluster=01C\
                 &incarnation=01I&graph=notes",
                cx,
            )
        });
        cx.run_until_parked();
        assert_eq!(
            last_toast(&workspace, cx),
            "This link names the control plane https://other.test, which Studio doesn't know. Add \
             it with Add by address if you trust it."
        );
        assert_eq!(
            registry.read_with(cx, |registry, _| registry.entries().len()),
            1,
            "nothing added"
        );

        // Rule 3: the operator file offers this server, so the link asks; Add and open adds it,
        // from a link, and opens it.
        cx.cx.update(|cx| {
            open_link(
                "omnigraph-studio://graph?server=http%3A%2F%2F127.0.0.1%3A8787&graph=knowledge",
                cx,
            )
        });
        cx.run_until_parked();
        workspace.read_with(cx, |workspace, _| {
            assert!(
                workspace
                    .active_modal::<studio_workspace::Confirm>()
                    .is_some(),
                "the question"
            );
        });
        cx.dispatch_action(menu::Confirm);
        cx.run_until_parked();
        let added = Address::server("http://127.0.0.1:8787", "knowledge").unwrap();
        registry.read_with(cx, |registry, _| {
            assert_eq!(registry.entry(&added).unwrap().origin, Origin::Link);
        });
        // In a window of its own: the window that answered keeps its graph.
        workspace.read_with(cx, |workspace, cx| {
            assert_eq!(workspace.session().unwrap().read(cx).graph_id, "crm");
        });
        let window = cx
            .cx
            .read(|cx| studio_workspace::graph_windows::window_saving(&added, cx));
        let studio_workspace::graph_windows::GraphWindow::Open(window, _) = window else {
            panic!("opened");
        };
        assert_ne!(window, gpui::VisualContext::window_handle(cx));
    }

    /// A link to a server the operator file gained a moment ago (`omnigraph target add`, then
    /// `omnigraph studio`, as the onboarding guide ends) is asked about, not refused: Studio
    /// reads the file as it is before refusing a server no source offers.
    #[gpui::test]
    fn a_link_to_a_server_just_added_to_the_operator_file_is_asked_about(cx: &mut TestAppContext) {
        let home = tempfile::tempdir().unwrap();
        let path = home.path().join("config.yaml");
        std::fs::write(&path, "version: 1\n").unwrap();
        studio_with_list_at(GraphList::new(), path.clone(), "version: 1\n", cx);
        let (workspace, cx) = cx.add_window_view(Workspace::new);
        cx.run_until_parked();
        std::fs::write(
            &path,
            "version: 1\ntargets:\n  local:\n    kind: server\n    endpoint: http://127.0.0.1:8080\n    auth: {provider: anonymous}\n",
        )
        .unwrap();
        cx.cx.update(|cx| {
            open_link(
                "omnigraph-studio://graph?server=http%3A%2F%2F127.0.0.1%3A8080&graph=knowledge",
                cx,
            )
        });
        cx.run_until_parked();
        workspace.read_with(cx, |workspace, _| {
            assert!(
                workspace
                    .active_modal::<studio_workspace::Confirm>()
                    .is_some(),
                "asked to add it, not refused"
            );
        });
    }

    /// A managed graph not in the list is read from its control plane, which decides: another
    /// cluster, the cluster made again, one with no data endpoint yet and one the person may not
    /// see are refused with what to do; one it answers for is asked about, with the
    /// organization's and the cluster's names, and added with its endpoint.
    #[gpui::test]
    fn a_cluster_link_asks_its_control_plane_first(cx: &mut TestAppContext) {
        let registry = studio_with_list(GraphList::new(), "version: 1\n", cx);
        let plane = registry
            .read_with(cx, |registry, cx| registry.plane_at(CLOUD, cx))
            .unwrap();
        plane.update(cx, |plane, cx| {
            plane.signed_in_for_test(
                vec![control_client::OrganizationSummary {
                    organization_id: "org_1".into(),
                    name: Some("Acme".into()),
                }],
                Vec::new(),
                cx,
            )
        });
        let address = Address::new(At::Cluster(cluster_identity("01I")), "notes");
        let answered = |answer, cx: &mut TestAppContext| {
            cx.update(|cx| {
                link_cluster(
                    &address,
                    &cluster_identity("01I"),
                    &plane,
                    "Acme",
                    Some(answer),
                    cx,
                )
            })
        };
        let mut wrong_id = cluster_detail("01I", Some("https://acme.graphs.test"));
        wrong_id.data.cluster.cluster_id = "other".into();
        assert!(
            answered(Ok(wrong_id), cx)
                .unwrap_err()
                .contains("different cluster")
        );
        let remade = answered(
            Ok(cluster_detail("02I", Some("https://acme.graphs.test"))),
            cx,
        );
        assert!(remade.unwrap_err().contains("deleted and made again"));
        let provisioning = answered(Ok(cluster_detail("01I", None)), cx);
        assert!(
            provisioning
                .unwrap_err()
                .contains("no data endpoint to open yet: it is provisioning")
        );
        for refused in [
            control_client::ControlError::NotFound(None),
            control_client::ControlError::Forbidden(None),
        ] {
            assert_eq!(
                answered(Err(refused), cx).unwrap_err(),
                "You don't have access to this cluster in Acme. Ask someone in the organization \
                 to add you."
            );
        }
        let (question, entry) = answered(
            Ok(cluster_detail("01I", Some("https://acme.graphs.test/"))),
            cx,
        )
        .unwrap();
        assert_eq!(question, "Add notes from Acme / acme to your graphs?");
        assert_eq!(entry.address, address);
        assert_eq!(entry.cluster_name.as_deref(), Some("acme"));
        assert_eq!(entry.origin, Origin::Link);
        assert_eq!(entry.endpoint.as_deref(), Some("https://acme.graphs.test/"));
        let unsigned = cx.update(|cx| {
            link_cluster(&address, &cluster_identity("01I"), &plane, "Acme", None, cx)
        });
        assert_eq!(
            unsigned.unwrap_err(),
            "Sign in to Omnigraph Cloud in Settings › Connections, then open the link again."
        );
    }

    /// A link that opens Studio and cannot be opened leaves its window asking for a graph: the
    /// window waited for the link rather than ask, and asks once it is refused. The refusal is
    /// said too.
    #[gpui::test]
    fn a_link_refused_at_a_start_leaves_the_open_dialog(cx: &mut TestAppContext) {
        refused_at_a_start("omnigraph-studio://connect?code=abc", cx);
    }

    #[gpui::test]
    fn a_link_to_an_unknown_server_at_a_start_leaves_the_open_dialog(cx: &mut TestAppContext) {
        refused_at_a_start(
            "omnigraph-studio://graph?server=https://unknown.test&graph=g",
            cx,
        );
    }

    /// A link refused while no window is open (on macOS Studio runs on with none) opens a window
    /// that says why and asks for a graph.
    #[gpui::test]
    fn a_link_refused_with_no_window_asks_for_a_graph(cx: &mut TestAppContext) {
        let _studio = studio_with_servers(cx);
        cx.update(|cx| open_link("omnigraph-studio://connect?code=abc", cx));
        cx.run_until_parked();
        let windows = cx.update(|cx| cx.windows());
        assert_eq!(windows.len(), 1);
        let workspace = windows[0].downcast::<Workspace>().unwrap();
        workspace
            .update(cx, |workspace, _, _| {
                assert!(workspace.has_modal(), "the dialog");
                assert_eq!(workspace.toast_messages().len(), 1, "the refusal is said");
            })
            .unwrap();
    }

    /// `link` opens Studio, whose one window would ask for a graph, and is refused.
    fn refused_at_a_start(link: &str, cx: &mut TestAppContext) {
        let (registry, servers, _asked) = studio_with_servers(cx);
        registry.update(cx, |registry, cx| {
            registry.set_sources_read_for_tests(false, cx)
        });
        let (workspace, cx) = cx.add_window_view(Workspace::new);
        cx.update(|window, cx| ask_for_graph(&workspace, window, cx));
        cx.update(|_, cx| open_link(link, cx));
        registry.update(cx, |registry, cx| {
            registry.set_sources_read_for_tests(true, cx)
        });
        cx.run_until_parked();
        workspace.read_with(cx, |workspace, _| {
            assert!(workspace.session().is_none());
            assert!(workspace.has_modal(), "the dialog");
            assert_eq!(workspace.toast_messages().len(), 1, "the refusal is said");
        });
        assert_eq!(
            connected(&servers, cx),
            [true, true, true],
            "as the dialog does"
        );
    }

    /// A start that reopens no window asks for a graph only after the links that came while the
    /// operator file was read: one that opens its graph keeps the dialog away, and with it every
    /// server but its own unconnected.
    #[gpui::test]
    fn a_link_at_a_reopened_start_keeps_the_dialog_away(cx: &mut TestAppContext) {
        let (registry, servers, asked) = studio_with_servers(cx);
        registry.update(cx, |registry, cx| {
            registry.set_sources_read_for_tests(false, cx)
        });
        let gone: SavedWindow = serde_json::from_value(serde_json::json!({
            "graphs": [{"address": {"server": "https://gone.test", "graph": "g"}, "branch": "main"}],
            "shown": 0,
        }))
        .unwrap();
        cx.update(|cx| {
            begin_opening(cx);
            open_link("omnigraph-studio://graph?server=https://c.test&graph=g", cx);
            reopen_saved(vec![gone], cx);
        });
        registry.update(cx, |registry, cx| {
            registry.set_sources_read_for_tests(true, cx)
        });
        assert_eq!(
            connected(&servers, cx),
            [false, false, false],
            "no dialog yet"
        );
        cx.run_until_parked();
        let windows = cx.read(|cx| cx.windows());
        assert_eq!(
            windows.len(),
            1,
            "the window that asks takes the link's graph"
        );
        let workspace = windows[0]
            .downcast::<Workspace>()
            .unwrap()
            .entity(cx)
            .unwrap();
        assert_eq!(connected(&servers, cx), [false, false, true]);
        let hosts = std::mem::take(&mut *asked.lock().unwrap());
        assert!(hosts.iter().all(|host| host == "c.test"), "{hosts:?}");
        workspace.read_with(cx, |workspace, cx| {
            assert!(!workspace.has_modal(), "no dialog over the link's graph");
            assert_eq!(workspace.session().unwrap().read(cx).graph_id, "g");
        });
    }

    /// Copy Link stays silent for a server others reach. For one on this computer it says the
    /// link opens only here, with the waitlist while Studio offers it, by the waitlist's one rule
    /// (spec 047).
    #[gpui::test]
    fn a_copied_link_to_this_computer_says_so(cx: &mut TestAppContext) {
        let (registry, _servers, _asked) = studio_with_servers(cx);
        let here = if cfg!(target_os = "macos") {
            "This link opens only on this Mac."
        } else {
            "This link opens only on this computer."
        };
        let note = |server: &str, cx: &mut TestAppContext| {
            let server = server.to_owned();
            cx.read(|cx| copied_link_note(&server, cx))
        };
        let cloud = cx.new(|cx| {
            let mut plane =
                graph_store::ControlPlane::new(studio_settings::OMNIGRAPH_CLOUD.into(), None, cx);
            plane.set_default_for_test(true, cx);
            plane
        });
        registry.update(cx, |registry, _| {
            registry.control_planes = vec![cloud.clone()]
        });
        assert_eq!(note("https://graph.example.com", cx), None);
        assert_eq!(note("https://a.test", cx), None);
        for loopback in [
            "http://127.0.0.1:8787",
            "http://localhost:8787",
            "http://[::1]:8787",
        ] {
            assert_eq!(
                note(loopback, cx),
                Some((
                    format!("{here} Omnigraph Cloud: private preview."),
                    Some(studio_actions::workspace::JoinCloudWaitlist {
                        from: Some("copy-link".into())
                    })
                )),
                "{loopback}"
            );
        }
        assert_eq!(
            waitlist::url(waitlist::Surface::named(Some("copy-link"))),
            waitlist::url(waitlist::Surface::CopyLink)
        );
        // The Help menu's action, with no place named, opens the Help address.
        assert_eq!(
            waitlist::url(waitlist::Surface::named(
                studio_actions::workspace::JoinCloudWaitlist::default()
                    .from
                    .as_deref()
            )),
            waitlist::url(waitlist::Surface::Help)
        );

        // In an organization, or with Cloud off: the note alone.
        cloud.update(cx, |plane, cx| {
            plane.signed_in_for_test(
                vec![control_client::OrganizationSummary {
                    organization_id: "org_1".into(),
                    name: Some("Acme".into()),
                }],
                Vec::new(),
                cx,
            )
        });
        assert_eq!(
            note("http://127.0.0.1:8787", cx),
            Some((here.to_owned(), None))
        );
        assert!(
            !cx.read(waitlist::offered_now),
            "Help's action is not offered"
        );
        registry.update(cx, |registry, _| registry.control_planes.clear());
        assert_eq!(
            note("http://127.0.0.1:8787", cx),
            Some((here.to_owned(), None))
        );
    }

    /// Copy Link puts a link to the window's graph and branch on the clipboard, which opens
    /// the same place again. One copied on main names main too: opened in a window already on
    /// another branch of the graph, a link without a branch keeps that branch.
    #[gpui::test]
    fn copy_link_copies_where_the_window_is(cx: &mut TestAppContext) {
        let (_registry, servers, _asked) = studio_with_servers(cx);
        let on_main = cx.new(|cx| {
            graph_store::GraphSession::new(
                servers[0].clone(),
                "knowledge".into(),
                "main".into(),
                cx,
            )
        });
        let (main_window, main_cx) = cx.add_window_view(Workspace::new);
        main_window.update_in(main_cx, |workspace, window, cx| {
            workspace.set_session(on_main.clone(), window, cx)
        });
        main_window.update(main_cx, copy_link);
        let copied = main_cx.read_from_clipboard().and_then(|item| item.text());
        assert_eq!(
            deep_link::parse(&copied.unwrap()),
            Ok(deep_link::DeepLink::Graph(deep_link::Target {
                address: Address::server("https://a.test", "knowledge").unwrap(),
                branch: Some("main".into()),
            }))
        );

        let session = cx.new(|cx| {
            graph_store::GraphSession::new(
                servers[0].clone(),
                "knowledge".into(),
                "review".into(),
                cx,
            )
        });
        let (workspace, cx) = cx.add_window_view(Workspace::new);
        workspace.update_in(cx, |workspace, window, cx| {
            workspace.set_session(session.clone(), window, cx)
        });
        workspace.update(cx, copy_link);
        let copied = cx.read_from_clipboard().and_then(|item| item.text());
        assert_eq!(
            deep_link::parse(&copied.unwrap()),
            Ok(deep_link::DeepLink::Graph(deep_link::Target {
                address: Address::server("https://a.test", "knowledge").unwrap(),
                branch: Some("review".into()),
            }))
        );
    }

    /// A window opens with every feature's part of the workspace made and drawn. Each feature
    /// makes its part while the workspace is being made (`observe_new`), when reading the
    /// workspace panics: a panel's read of the shown tab there aborted every
    /// launch before a window showed.
    #[gpui::test]
    fn a_window_opens_with_every_feature(cx: &mut TestAppContext) {
        studio_with_servers(cx);
        cx.update(|cx| {
            command_palette::init(cx);
            type_table::init(cx);
            relationship_tree::init(cx);
            graph_canvas::init(cx);
            query_editor::init(cx);
            review::init(cx);
            history::init(cx);
        });
        let (_workspace, cx) = cx.add_window_view(Workspace::new);
        cx.update(|window, _| window.refresh());
        cx.run_until_parked();
    }

    /// `graph` on `server`, put in the list by hand.
    fn listed(server: &Entity<Connection>, graph: &str, cx: &mut TestAppContext) -> Address {
        let registry = cx.update(|cx| ConnectionRegistry::global(cx));
        registry.update(cx, |registry, cx| {
            let address = Address::new(server.read(cx).server.at(), graph);
            let entry = graph_store::graph_list::Entry::new(
                address.clone(),
                graph_store::graph_list::Origin::Manual,
            );
            registry.add_entry(entry, cx);
            address
        })
    }

    /// The list's actions run from a window, as the palette dispatches them: each reads every
    /// window's workspace, the one dispatching included, so none may run inside its update.
    /// Opening a graph no window holds, and refusing to clear the one shown.
    #[gpui::test]
    fn the_lists_actions_run_from_a_window(cx: &mut TestAppContext) {
        let (registry, servers, _asked) = studio_with_servers(cx);
        cx.update(listed_graphs::init);
        let shown = listed(&servers[0], "notes", cx);
        let other = listed(&servers[1], "people", cx);
        let (workspace, cx) = cx.add_window_view(Workspace::new);
        cx.update(|window, cx| {
            let focus = workspace.read(cx).focus_handle(cx);
            window.focus(&focus, cx);
        });
        let open = |address: &Address| studio_actions::workspace::OpenListedGraph {
            key: address.key(),
            new_window: false,
        };

        cx.dispatch_action(open(&shown));
        cx.run_until_parked();
        workspace.read_with(cx, |workspace, cx| {
            assert_eq!(workspace.session().unwrap().read(cx).graph_id, "notes");
        });

        // Clearing the local workspace of the graph shown is refused, of the other it is not.
        let places = places_in_a_folder();
        save_tabs(&places, &shown);
        save_tabs(&places, &other);
        let (refused, cleared) = cx.update(|_, cx| {
            (
                listed_graphs::clear_local_workspace(&shown.key(), &places, cx),
                listed_graphs::clear_local_workspace(&other.key(), &places, cx),
            )
        });
        assert_eq!(refused, Err("Close notes in its window first.".to_owned()));
        assert_eq!(cleared, Ok(true));
        assert!(graph_move::has_workspace(&places, &shown.key()));
        assert!(!graph_move::has_workspace(&places, &other.key()));
        assert_eq!(
            registry.read_with(cx, |registry, _| registry.entries().len()),
            2,
            "nothing leaves the list"
        );
    }

    /// The Storage page over `places`, in a window.
    fn storage_page(
        places: graph_move::Places,
        cx: &mut TestAppContext,
    ) -> (
        Entity<graph_pages::GraphPages>,
        &mut gpui::VisualTestContext,
    ) {
        let (pages, cx) = cx.add_window_view(|_, cx| {
            graph_pages::GraphPages::with_places(graph_pages::Page::Storage, places, cx)
        });
        cx.run_until_parked();
        (pages, cx)
    }

    fn click(selector: &'static str, cx: &mut gpui::VisualTestContext) {
        let bounds = cx
            .debug_bounds(selector)
            .unwrap_or_else(|| panic!("{selector} was not drawn"));
        cx.simulate_click(bounds.center(), gpui::Modifiers::none());
        cx.run_until_parked();
    }

    /// Clear local workspace… asks first, naming what goes and what stays; confirmed, it deletes
    /// the graph's tabs and drafts and nothing else: its saved query, its settings, its place in
    /// the list. Cancelled, nothing is deleted.
    #[gpui::test]
    fn clearing_a_local_workspace_asks_and_deletes_only_tabs(cx: &mut TestAppContext) {
        let (registry, servers, _asked) = studio_with_servers(cx);
        let notes = listed(&servers[0], "notes", cx);
        let places = places_in_a_folder();
        save_tabs(&places, &notes);
        let queries = places.data_dir.join("queries");
        std::fs::create_dir_all(&queries).unwrap();
        let (pages, cx) = storage_page(places, cx);
        let data = pages.read_with(cx, |pages, _| pages.places.data_dir.clone());
        let saved_query = studio_settings::queries_dir_in(&data, &notes.key()).join("keep.gq");
        std::fs::create_dir_all(saved_query.parent().unwrap()).unwrap();
        std::fs::write(
            &saved_query,
            "query q() { match { $p: Person } return { $p.slug } }",
        )
        .unwrap();

        // Asking deletes nothing; cancelling leaves it all.
        click("clear-workspace-0", cx);
        assert_eq!(
            pages.read_with(cx, |p, _| p.clearing.clone()),
            Some(notes.key())
        );
        assert!(pages.read_with(cx, |p, _| graph_move::has_workspace(
            &p.places,
            &notes.key()
        )));
        click("clear-workspace-no-0", cx);
        assert_eq!(pages.read_with(cx, |p, _| p.clearing.clone()), None);
        assert!(studio_workspace::workspace_file(&data, &notes.key()).exists());

        // Confirmed: the tabs go, the queries and the list stay.
        click("clear-workspace-0", cx);
        click("clear-workspace-yes-0", cx);
        assert!(!studio_workspace::workspace_file(&data, &notes.key()).exists());
        assert!(saved_query.exists(), "a saved query is the person's");
        assert!(registry.read_with(cx, |registry, _| registry.lists(&notes)));
        let said = pages.read_with(cx, |p, _| p.said.clone()).unwrap();
        assert_eq!(said, ("Cleared notes.".into(), false));
        // With nothing left saved the button is off.
        assert!(pages.read_with(cx, |p, _| p.clearing.is_none()));
    }

    /// A graph open in a window cannot have its workspace cleared, and the page says why; one
    /// opened after the person was asked is refused when they confirm, and nothing is deleted.
    #[gpui::test]
    fn clearing_is_refused_for_an_open_graph_and_checked_again_at_the_end(cx: &mut TestAppContext) {
        let (_registry, servers, _asked) = studio_with_servers(cx);
        cx.update(listed_graphs::init);
        let notes = listed(&servers[0], "notes", cx);
        let places = places_in_a_folder();
        save_tabs(&places, &notes);
        let (pages, cx) = storage_page(places, cx);
        // Asked while nothing has it open.
        click("clear-workspace-0", cx);
        assert_eq!(
            pages.read_with(cx, |p, _| p.clearing.clone()),
            Some(notes.key())
        );
        // A window opens the graph before the person confirms.
        let (workspace, window) = cx.add_window_view(Workspace::new);
        window.update(|window, cx| {
            let focus = workspace.read(cx).focus_handle(cx);
            window.focus(&focus, cx);
        });
        window.dispatch_action(studio_actions::workspace::OpenListedGraph {
            key: notes.key(),
            new_window: false,
        });
        window.run_until_parked();
        click("clear-workspace-yes-0", cx);
        let said = pages.read_with(cx, |p, _| p.said.clone()).unwrap();
        assert_eq!(
            said,
            ("Not cleared: Close notes in its window first.".into(), true)
        );
        assert!(pages.read_with(cx, |p, _| graph_move::has_workspace(
            &p.places,
            &notes.key()
        )));
        // Offered again, the button is off and says why; a click asks nothing.
        click("clear-workspace-0", cx);
        assert_eq!(pages.read_with(cx, |p, _| p.clearing.clone()), None);
    }

    /// A workspace that cannot be removed is said, not hidden, and the page stays usable.
    #[cfg(unix)]
    #[gpui::test]
    fn a_clearing_that_fails_says_so(cx: &mut TestAppContext) {
        let (_registry, servers, _asked) = studio_with_servers(cx);
        let notes = listed(&servers[0], "notes", cx);
        let places = places_in_a_folder();
        // A directory where the file should be.
        std::fs::create_dir_all(studio_workspace::workspace_file(
            &places.data_dir,
            &notes.key(),
        ))
        .unwrap();
        let (pages, cx) = storage_page(places, cx);
        click("clear-workspace-0", cx);
        click("clear-workspace-yes-0", cx);
        let (words, error) = pages.read_with(cx, |p, _| p.said.clone()).unwrap();
        assert!(
            error && words.starts_with("Not cleared:") && words.contains("could not be removed"),
            "{words}"
        );
    }

    /// Hidden graphs are listed on the Connections page with no source offering them, and Show
    /// puts one back in the picker without touching anything else.
    #[gpui::test]
    fn hidden_graphs_are_shown_again_from_connections(cx: &mut TestAppContext) {
        let (_registry, _servers, _asked) = studio_with_servers(cx);
        cx.update(|cx| {
            command_palette::graph_prefs::hide(
                command_palette::graph_prefs::Hidden {
                    key: "server:https://gone.test/ghost".into(),
                    name: "ghost".into(),
                    place: "gone.test".into(),
                },
                cx,
            )
        });
        let (pages, cx) = cx.add_window_view(|_, cx| {
            graph_pages::GraphPages::with_places(
                graph_pages::Page::Connections,
                places_in_a_folder(),
                cx,
            )
        });
        cx.run_until_parked();
        click("show-hidden-0", cx);
        assert!(
            cx.update(|_, cx| command_palette::graph_prefs::hidden(cx))
                .is_empty()
        );
        assert!(cx.debug_bounds("show-hidden-0").is_none());
        let said = pages.read_with(cx, |p, _| p.said.clone()).unwrap();
        assert!(!said.1 && said.0.contains("ghost"));
    }

    /// The picker, a status mark and a link lead to Settings › Connections: the tab opens on it.
    /// A pasted address goes to the Add connection dialog over it, with the address in its field
    /// and the keyboard there.
    #[gpui::test]
    fn the_picker_and_links_open_settings_on_connections(cx: &mut TestAppContext) {
        let (_registry, _servers, _asked) = studio_with_servers(cx);
        cx.update(|cx| {
            cx.bind_keys([gpui::KeyBinding::new("enter", menu::Confirm, None)]);
        });
        let (workspace, cx) = cx.add_window_view(Workspace::new);
        workspace.update_in(cx, |workspace, window, cx| {
            open_connections(workspace, None, window, cx)
        });
        cx.run_until_parked();
        let view = workspace.read_with(cx, |workspace, _| {
            workspace
                .all_items()
                .find_map(|item| item.to_any().downcast::<settings_view::SettingsView>().ok())
                .expect("the settings tab is open")
        });
        assert_eq!(
            view.read_with(cx, |view, _| view.section()),
            Some("Connections")
        );
        workspace.update_in(cx, |workspace, window, cx| {
            workspace.toggle_modal(window, cx, |window, cx| {
                add_connection::AddConnectionModal::new(
                    Some("https://typed.test".into()),
                    window,
                    cx,
                )
            });
        });
        let modal = workspace
            .read_with(cx, |workspace, _| {
                workspace.active_modal::<add_connection::AddConnectionModal>()
            })
            .expect("the dialog is open");
        let (typed, error, looking) = modal.read_with(cx, |modal, cx| modal.state(cx));
        assert_eq!(
            (typed.as_str(), error, looking),
            ("https://typed.test", None, false)
        );
        assert!(
            cx.update(|window, cx| modal.read(cx).focus_handle(cx).contains_focused(window, cx))
        );
    }

    /// Omnigraph Cloud's sign-in is offered only while it is what can be done: Cloud on at its own
    /// address, signed out (or a sign-in that could not start, which asking again retries). Not
    /// signed in, even to no organization; not under way; not off, not another plane; and it
    /// starts the plane's own sign-in, the one Settings offers, with no second mechanism.
    #[gpui::test]
    fn cloud_sign_in_is_offered_only_while_it_is_what_can_be_done(cx: &mut TestAppContext) {
        let (registry, _servers, _asked) = studio_with_servers(cx);
        cx.update(register_cloud_sign_in);
        let offered = |cx: &mut TestAppContext| {
            cx.update(|cx| {
                studio_actions::registry::is_available(&SignInToOmnigraphCloud, cx)
                    && cloud_to_sign_in(cx).is_some()
            })
        };
        assert!(!offered(cx), "Cloud is off: no plane");
        let plane = registry.update(cx, |registry, cx| {
            registry.hold_cloud_for_tests(studio_settings::OMNIGRAPH_CLOUD, cx)
        });
        // At launch a plane is "offered" until the keychain's read of a kept sign-in is over:
        // asking then would drop the kept one for a new sign-in.
        assert!(!offered(cx), "the kept sign-in is still being read");
        cx.run_until_parked();
        assert!(offered(cx), "signed out");
        plane.update(cx, |plane, cx| plane.unavailable_for_test("no network", cx));
        assert!(offered(cx), "a sign-in that could not start is asked again");
        plane.update(cx, |plane, cx| plane.waiting_for_test(cx));
        assert!(
            !offered(cx),
            "under way: its own surfaces say so and cancel it"
        );
        plane.update(cx, |plane, cx| {
            plane.signed_in_for_test(Vec::new(), Vec::new(), cx)
        });
        assert!(
            !offered(cx),
            "signed in to no organization is the waitlist's"
        );
        plane.update(cx, |plane, cx| {
            plane.signed_in_for_test(
                vec![control_client::OrganizationSummary {
                    organization_id: "org_1".into(),
                    name: None,
                }],
                Vec::new(),
                cx,
            )
        });
        assert!(!offered(cx), "signed in");
        // A custom plane, or Cloud's address when it is not the default, is not Cloud.
        let custom = registry.update(cx, |registry, cx| {
            registry.hold_cloud_for_tests("https://plane.example.test", cx)
        });
        assert!(
            !offered(cx),
            "the default plane is custom now, and Cloud is not it"
        );
        let _ = custom;
    }

    /// The two actions that name a server cannot be built without one, so the palette, which
    /// builds what it lists from an empty object, offers neither; a row's button builds them.
    #[gpui::test]
    fn actions_that_need_a_server_are_not_offered_by_the_palette(cx: &mut TestAppContext) {
        cx.update(|cx| {
            for name in ["studio::ConnectWithToken", "studio::OpenGraphById"] {
                assert!(
                    cx.build_action(name, None).is_err(),
                    "{name} built with no server"
                );
                assert!(
                    cx.build_action(name, Some(serde_json::json!({"server": "https://a.test"})))
                        .is_ok(),
                    "{name} builds with one"
                );
            }
        });
    }

    /// The action starts the plane's own sign-in: its state leaves "offered" at once (no browser,
    /// no network here: the plane's fake transport answers nothing), and nothing starts when it
    /// is not offered.
    #[gpui::test]
    fn the_action_starts_the_planes_own_sign_in(cx: &mut TestAppContext) {
        let (registry, _servers, _asked) = studio_with_servers(cx);
        cx.update(register_cloud_sign_in);
        let (_workspace, cx) = cx.add_window_view(Workspace::new);
        cx.dispatch_action(SignInToOmnigraphCloud);
        let plane = registry.update(cx, |registry, cx| {
            registry.hold_cloud_for_tests(studio_settings::OMNIGRAPH_CLOUD, cx)
        });
        // Once the launch's read of what the keychain kept is over.
        cx.run_until_parked();
        let state = |cx: &mut gpui::VisualTestContext| {
            plane.read_with(cx, |plane, _| {
                matches!(
                    plane.sign_in_state(),
                    graph_store::sign_in::SignIn::Offered { .. }
                )
            })
        };
        assert!(state(cx));
        cx.dispatch_action(SignInToOmnigraphCloud);
        assert!(
            !state(cx),
            "the sign-in began: Settings' Cancel is the way out"
        );
    }

    /// A row's "Connect…" and "Open by ID…" ask in a dialog over the page, for the server they
    /// name; a server no longer held asks nothing.
    #[gpui::test]
    fn a_row_asks_in_a_dialog_for_the_server_it_names(cx: &mut TestAppContext) {
        let (_registry, servers, _asked) = studio_with_servers(cx);
        let url = servers[0].read_with(cx, |c, _| c.server.url.clone());
        let (workspace, cx) = cx.add_window_view(Workspace::new);
        workspace.update_in(cx, |workspace, window, cx| {
            prompt_connection(
                workspace,
                connection_prompt::Ask::Token,
                "https://gone.test",
                window,
                cx,
            )
        });
        assert!(
            workspace
                .read_with(cx, |w, _| w
                    .active_modal::<connection_prompt::ConnectionPrompt>())
                .is_none()
        );
        workspace.update_in(cx, |workspace, window, cx| {
            prompt_connection(workspace, connection_prompt::Ask::Token, &url, window, cx)
        });
        assert!(
            workspace
                .read_with(cx, |w, _| w
                    .active_modal::<connection_prompt::ConnectionPrompt>())
                .is_some()
        );
    }

    /// A graph Studio's environment server serves that no list holds (one other than the graph
    /// `OMNIGRAPH_STUDIO_GRAPH` named, say) opens by its key, as the Open dialog's row for it
    /// asks, and is not added to the list (spec 053, rule 6). Before, the key was refused, so the
    /// person had no way to the server's other graphs.
    #[gpui::test]
    fn a_graph_the_environment_server_serves_opens_and_is_not_listed(cx: &mut TestAppContext) {
        let (registry, servers, _asked) = studio_with_servers(cx);
        cx.update(listed_graphs::init);
        servers[0].update(cx, |server, _| {
            server.server.known_graphs.push("served".into())
        });
        let address = cx.update(|cx| Address::new(servers[0].read(cx).server.at(), "served"));
        let (workspace, cx) = cx.add_window_view(Workspace::new);
        cx.update(|window, cx| {
            let focus = workspace.read(cx).focus_handle(cx);
            window.focus(&focus, cx);
        });
        cx.dispatch_action(studio_actions::workspace::OpenListedGraph {
            key: address.key(),
            new_window: false,
        });
        cx.run_until_parked();
        workspace.read_with(cx, |workspace, cx| {
            let shown = workspace
                .session()
                .map(|session| session.read(cx).graph_id.clone());
            assert_eq!(shown.as_deref(), Some("served"));
        });
        let entries = registry.read_with(cx, |registry, _| registry.entries().len());
        assert_eq!(entries, 0, "nothing is added to the list");
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Reveal Log File shows the file, else its folder made first; a folder that cannot be made
    /// is said with its path and why, rather than nothing happening.
    #[test]
    fn a_log_folder_that_cannot_be_made_is_said() {
        let root = std::env::temp_dir().join(format!("studio-reveal-log-{}", std::process::id()));
        std::fs::remove_dir_all(&root).ok();
        std::fs::create_dir_all(&root).unwrap();
        let file = root.join("logs").join("Studio.log");
        assert_eq!(
            log_to_reveal(&file),
            Ok(LogPlace::Folder(root.join("logs"))),
            "the folder, made"
        );
        std::fs::write(&file, "").unwrap();
        assert_eq!(log_to_reveal(&file), Ok(LogPlace::File(file.clone())));
        // A file where the folder would be.
        let blocker = root.join("blocker");
        std::fs::write(&blocker, "").unwrap();
        let blocked = blocker.join("logs").join("Studio.log");
        let said = log_to_reveal(&blocked).unwrap_err();
        let folder = blocker.join("logs");
        assert!(
            said.starts_with(&format!(
                "The log folder could not be made at {}: ",
                folder.display()
            )),
            "{said}"
        );
        std::fs::remove_dir_all(&root).ok();
    }

    /// What 0.4.5's telemetry kept is removed (spec 018, removed): its queue, its list of
    /// reports sent, its markers and a crash report, and the folder with them. What is beside
    /// the folder stays, and a data folder that never had one is left as it is.
    #[test]
    fn the_telemetry_files_an_earlier_studio_kept_are_removed() {
        let data = std::env::temp_dir().join(format!("studio-no-telemetry-{}", std::process::id()));
        std::fs::remove_dir_all(&data).ok();
        let telemetry = data.join("telemetry");
        std::fs::create_dir_all(telemetry.join("crashes")).unwrap();
        for file in [
            "pending.jsonl",
            "sent.jsonl",
            "last-start",
            "crashes/one.json",
        ] {
            std::fs::write(telemetry.join(file), "{}").unwrap();
        }
        std::fs::write(data.join("settings.json"), "{}").unwrap();

        remove_telemetry_files(&data);
        assert!(!telemetry.exists(), "the folder and all in it");
        assert!(data.join("settings.json").is_file(), "nothing beside it");

        // Again, with no folder: nothing to do, and nothing made.
        remove_telemetry_files(&data);
        assert!(!telemetry.exists());
        std::fs::remove_dir_all(&data).ok();
    }

    /// An install ID is the one thing that stays, with its folder: the person chose it, and it
    /// is what finds the reports sent under it, should they ask for them.
    #[test]
    fn an_install_id_stays_where_the_person_can_find_it() {
        let data = std::env::temp_dir().join(format!("studio-install-id-{}", std::process::id()));
        std::fs::remove_dir_all(&data).ok();
        let telemetry = data.join("telemetry");
        std::fs::create_dir_all(telemetry.join("crashes")).unwrap();
        let id = "0b9f6c1e-3f0a-4c58-9d0e-1c2b3a4d5e6f";
        std::fs::write(telemetry.join(INSTALL_ID_FILE), id).unwrap();
        for file in [
            "pending.jsonl",
            "sent.jsonl",
            "log.json",
            "crashes/one.json",
        ] {
            std::fs::write(telemetry.join(file), "{}").unwrap();
        }

        remove_telemetry_files(&data);
        let left: Vec<_> = std::fs::read_dir(&telemetry)
            .unwrap()
            .flatten()
            .map(|entry| entry.file_name())
            .collect();
        assert_eq!(left, [INSTALL_ID_FILE], "the ID alone");
        assert_eq!(
            std::fs::read_to_string(telemetry.join(INSTALL_ID_FILE)).unwrap(),
            id,
            "as it was written"
        );
        std::fs::remove_dir_all(&data).ok();
    }

    /// Studio's header strips are where a title bar would be, and the workspace moves the window
    /// from them itself. Were AppKit to own that band, a press on a tab would drag the window.
    #[gpui::test]
    fn windows_leave_the_titlebar_drag_to_the_app(cx: &mut gpui::TestAppContext) {
        let bounds = gpui::Bounds::new(gpui::point(px(0.), px(0.)), size(px(1440.), px(900.)));
        let options = cx.update(|cx| window_options(Some(bounds), cx));
        assert!(options.app_owns_titlebar_drag);
        assert!(options.is_movable, "moved from its header strips");
    }
}
