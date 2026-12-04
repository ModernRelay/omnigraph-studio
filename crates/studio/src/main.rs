//! Omnigraph Studio.

// A release build on Windows opens no console window beside the app's own.
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

use gpui::App;

fn main() {
    let mut args = std::env::args_os().skip(1);
    let command = args.next();
    // On Windows the agent starts through this executable, which runs it without Omnigraph's
    // credentials in its environment (spec 013).
    if command.as_deref() == Some(std::ffi::OsStr::new(agent_panel::LAUNCH_COMMAND)) {
        std::process::exit(agent_panel::launch_agent(args));
    }
    // `omnigraph-studio token set|forget <server-url>`: hands Studio a server's token from
    // another program, on standard input (spec 053, Credentials).
    if command.as_deref() == Some(std::ffi::OsStr::new("token")) {
        token(args.map(|arg| arg.to_string_lossy().into_owned()).collect());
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

/// Runs `omnigraph-studio token …` and exits: keeps the token standard input gives in Studio's
/// own keychain item for the server, or forgets it. It opens no window; the keychain is reached
/// through GPUI's headless platform, as Studio reaches it. Nothing it prints holds the token.
fn token(args: Vec<String>) -> ! {
    use graph_store::server_token::{self, TokenCommand};
    use std::io::{IsTerminal as _, Read as _};

    let command = match server_token::parse_token_command(&args) {
        Ok(command) => command,
        Err(message) => {
            eprintln!("{message}");
            std::process::exit(2);
        }
    };
    // Read before anything else, so a refusal comes before the keychain is touched.
    let input = match command {
        TokenCommand::Set { .. } => {
            let stdin = std::io::stdin();
            let terminal = stdin.is_terminal();
            let mut bytes = Vec::new();
            if !terminal && let Err(error) = stdin.lock().read_to_end(&mut bytes) {
                eprintln!("Standard input could not be read: {error}");
                std::process::exit(1);
            }
            match server_token::token_from_input(&bytes, terminal) {
                Ok(token) => Some(token),
                Err(message) => {
                    eprintln!("{message}");
                    std::process::exit(2);
                }
            }
        }
        TokenCommand::Forget { .. } => None,
    };
    gpui_platform::headless().run(move |cx: &mut App| {
        let keychain = graph_store::sign_in::PlatformKeychain::start(cx);
        cx.spawn(async move |_| {
            let input = move || input.ok_or_else(|| "No token was given.".to_owned());
            match server_token::run_token_command(&command, input, keychain.as_ref()).await {
                Ok(said) => {
                    println!("{said}");
                    std::process::exit(0);
                }
                Err(message) => {
                    eprintln!("{message}");
                    std::process::exit(1);
                }
            }
        })
        .detach();
    });
    std::process::exit(0);
}
