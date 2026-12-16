//! Omnigraph Studio.

// A release build on Windows opens no console window beside the app's own.
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

use gpui::App;

fn main() {
    // A client subcommand (`omnigraph-studio do …`, spec 055) talks to the running Studio and
    // exits; it never starts the app, and neither does a mistyped command. Studio starts with no
    // arguments or with those its platforms start it with.
    let args: Vec<String> = std::env::args_os()
        .skip(1)
        .map(|arg| arg.to_string_lossy().into_owned())
        .collect();
    if studio_control::client::launch(&args, studio::launches_app)
        != studio_control::client::Launch::App
    {
        attach_console();
        let code = studio_control::client::run(&args, studio::launches_app);
        std::process::exit(code.unwrap_or(studio_control::client::EXIT_USAGE));
    }
    studio::logging::init();
    let app = gpui_platform::application().with_assets(studio_theme::Assets);
    // `omnigraph-studio://` links arrive outside the app's context, at a start or later; each
    // is passed on to the app, which opens it.
    let (links_tx, links_rx) = smol::channel::unbounded::<String>();
    // On Linux and Windows the platform starts Studio with the link as its argument (the
    // desktop entry's `%u`, the URL protocol's `"%1"`), and GPUI does not hand it on.
    for link in studio::deep_link::links_in_args(std::env::args_os().skip(1)) {
        links_tx.try_send(link).ok();
    }
    app.on_open_urls(move |urls| {
        for url in urls {
            links_tx.try_send(url).ok();
        }
    });
    // On macOS the app outlives its last window; a click on the Dock icon then reopens the
    // windows that were open, as at a start.
    app.on_reopen(|cx| {
        if cx.windows().is_empty() {
            studio::open_windows(cx);
            cx.activate(true);
        }
    });
    app.run(move |cx: &mut App| {
        studio::init(cx);
        studio::open_windows(cx);
        cx.activate(true);
        cx.spawn(async move |cx| {
            while let Ok(url) = links_rx.recv().await {
                cx.update(|cx| studio::open_link(&url, cx));
            }
        })
        .detach();
    });
}

/// A release build on Windows has no console of its own: a client subcommand run from a terminal
/// writes to that terminal's, unless its output already goes somewhere (a pipe, a file).
#[cfg(all(windows, not(debug_assertions)))]
fn attach_console() {
    use windows_sys::Win32::System::Console::{
        ATTACH_PARENT_PROCESS, AttachConsole, GetStdHandle, STD_OUTPUT_HANDLE,
    };
    // SAFETY: both take no pointers; a failure leaves the process as it was.
    unsafe {
        let output = GetStdHandle(STD_OUTPUT_HANDLE);
        if output.is_null() || output == windows_sys::Win32::Foundation::INVALID_HANDLE_VALUE {
            AttachConsole(ATTACH_PARENT_PROCESS);
        }
    }
}

#[cfg(not(all(windows, not(debug_assertions))))]
fn attach_console() {}
