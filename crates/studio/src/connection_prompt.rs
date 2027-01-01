//! What a connection asks of the person in a dialog, so a row carries a button and no form
//! (spec 068): its **token** ("Connect…"), or the **ID of a graph** it does not list to them
//! ("Open by ID…"). The same standard dialog as Add connection: guidance, one field with the
//! keyboard in it, Cancel and a confirm, ↵ and Esc, and what goes wrong said inline with the
//! text kept.
//!
//! A token is typed into a masked field, handed to the registry's one token store
//! ([`ConnectionRegistry::keep_token`]) and cleared from the field at once; the dialog holds it
//! nowhere else and says nothing of it.

use editor::{Editor, EditorEvent};
use gpui::{
    App, Context, DismissEvent, Entity, EventEmitter, FocusHandle, Focusable, Render, SharedString,
    Subscription, Task, Window,
};
use graph_store::{Connection, ConnectionRegistry};
use studio_actions::workspace::OpenListedGraph;
use studio_ui::ds::{
    self, ModalHeader, action_button, cancel_button, modal, modal_body, modal_footer,
};
use studio_workspace::ModalView;
use ui::prelude::*;

/// What the dialog asks for.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Ask {
    Token,
    GraphId,
}

pub(crate) struct ConnectionPrompt {
    ask: Ask,
    connection: Entity<Connection>,
    /// What the server is called in the dialog's words.
    name: SharedString,
    field: Entity<Editor>,
    error: Option<SharedString>,
    /// The token is in use, and a word about the keychain is shown: Enter and Esc then close.
    applied: bool,
    working: Option<Task<()>>,
    _subscription: Subscription,
}

impl EventEmitter<DismissEvent> for ConnectionPrompt {}

impl ModalView for ConnectionPrompt {}

impl Focusable for ConnectionPrompt {
    fn focus_handle(&self, cx: &App) -> FocusHandle {
        self.field.focus_handle(cx)
    }
}

impl ConnectionPrompt {
    pub(crate) fn new(
        ask: Ask,
        connection: Entity<Connection>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let name: SharedString =
            graph_store::graph_list::server_name(&connection.read(cx).server.url).into();
        let field = cx.new(|cx| {
            let mut editor = Editor::single_line(window, cx);
            match ask {
                Ask::Token => {
                    editor.set_placeholder_text("Token", window, cx);
                    editor.set_masked(true, cx);
                }
                Ask::GraphId => editor.set_placeholder_text("Graph ID", window, cx),
            }
            editor
        });
        let subscription = cx.subscribe(&field, |this, _, event: &EditorEvent, cx| {
            if let EditorEvent::BufferEdited = event {
                if !this.applied {
                    this.error = None;
                }
                cx.notify();
            }
        });
        Self {
            ask,
            connection,
            name,
            field,
            error: None,
            applied: false,
            working: None,
            _subscription: subscription,
        }
    }

    /// What is shown, for a test: the text in the field (never a token: it is masked and
    /// cleared when kept), the error, and whether work is under way.
    #[cfg(test)]
    pub(crate) fn state(&self, cx: &App) -> (String, Option<String>, bool) {
        (
            self.field.read(cx).text(cx),
            self.error.as_ref().map(|error| error.to_string()),
            self.working.is_some(),
        )
    }

    fn confirm(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.applied {
            cx.emit(DismissEvent);
            return;
        }
        if self.working.is_some() {
            return;
        }
        let text = self.field.read(cx).text(cx).trim().to_owned();
        match self.ask {
            Ask::Token if text.is_empty() => {
                self.error = Some("Enter the token.".into());
                cx.notify();
            }
            Ask::Token => {
                // Out of the field at once: it is kept where tokens are kept, and nowhere here.
                self.field
                    .update(cx, |field, cx| field.set_text("", window, cx));
                let connection = self.connection.clone();
                let kept = ConnectionRegistry::global(cx).update(cx, |registry, cx| {
                    registry.keep_token(&connection, text, cx)
                });
                self.working = Some(cx.spawn(async move |this, cx| {
                    let kept = kept.await;
                    this.update(cx, |this, cx| {
                        this.working = None;
                        match kept {
                            Ok(()) => cx.emit(DismissEvent),
                            Err(note) => {
                                this.error = Some(note.into());
                                this.applied = true;
                                cx.notify();
                            }
                        }
                    })
                    .ok();
                }));
                cx.notify();
            }
            Ask::GraphId if text.is_empty() || text.contains(char::is_whitespace) => {
                self.error = Some("Enter the graph's ID.".into());
                cx.notify();
            }
            Ask::GraphId => {
                // Only tried: the list takes the graph once its window has read its schema, so
                // a mistyped ID saves nothing (spec 059).
                let connection = self.connection.clone();
                let address = ConnectionRegistry::global(cx).update(cx, |registry, cx| {
                    registry.try_graph(&connection, &text, cx)
                });
                cx.emit(DismissEvent);
                window.dispatch_action(
                    Box::new(OpenListedGraph {
                        key: address.key(),
                        new_window: false,
                    }),
                    cx,
                );
            }
        }
    }
}

impl Render for ConnectionPrompt {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let (title, description, confirm) = match self.ask {
            Ask::Token => (
                format!("Connect to {}", self.name),
                "Its operator gives you a token. Studio keeps it in your keychain, for this \
                 address only."
                    .to_owned(),
                "Connect",
            ),
            Ask::GraphId => (
                format!("Open a graph on {}", self.name),
                format!(
                    "{} does not list its graphs to you. Enter the ID of one to open it.",
                    self.name
                ),
                "Open",
            ),
        };
        let working = self.working.is_some();
        let note = self.applied;
        modal(cx)
            .key_context("ConnectionPrompt")
            .on_action(cx.listener(|this, _: &menu::Confirm, window, cx| this.confirm(window, cx)))
            .on_action(cx.listener(|_, _: &menu::Cancel, _, cx| cx.emit(DismissEvent)))
            .child(
                ModalHeader::new(title)
                    .description(SharedString::from(description))
                    .on_close(cx.listener(|_, _, _, cx| cx.emit(DismissEvent))),
            )
            .child(
                modal_body()
                    .child(
                        ds::field_frame(self.error.is_some() && !note, cx)
                            .child(ds::field_input(self.field.clone())),
                    )
                    .when_some(self.error.clone(), |body, error| {
                        body.child(ds::text::body(error).color(if note {
                            Color::Warning
                        } else {
                            Color::Error
                        }))
                    }),
            )
            .child(
                modal_footer(cx)
                    .child(
                        cancel_button("cancel-prompt")
                            .on_click(cx.listener(|_, _, _, cx| cx.emit(DismissEvent))),
                    )
                    .child(
                        action_button(
                            "confirm-prompt",
                            if note {
                                "Close"
                            } else if working {
                                "Connecting…"
                            } else {
                                confirm
                            },
                        )
                        .disabled(working)
                        .on_click(cx.listener(|this, _, window, cx| this.confirm(window, cx))),
                    ),
            )
    }
}

#[cfg(test)]
mod tests {
    use std::cell::{Cell, RefCell};
    use std::rc::Rc;
    use std::sync::Arc;

    use gpui::{TestAppContext, VisualTestContext};
    use graph_store::ConnectionState;
    use graph_store::graph_list::GraphList;
    use graph_store::operator_file::OperatorFile;
    use http_client::{AsyncBody, FakeHttpClient, Response};
    use serde_json::json;

    use super::*;

    /// `token.test` asks for a token until one is sent; `denied.test` lists no graphs.
    fn registry(cx: &mut TestAppContext) -> Entity<ConnectionRegistry> {
        cx.update(|cx| {
            studio_theme::init_test(cx);
            studio_settings::init_test(cx);
            editor::init(cx);
            cx.bind_keys([
                gpui::KeyBinding::new("enter", menu::Confirm, Some("ConnectionPrompt")),
                gpui::KeyBinding::new("escape", menu::Cancel, Some("ConnectionPrompt")),
            ]);
        });
        let http = FakeHttpClient::create(move |request| {
            let host = request.uri().host().unwrap_or_default().to_owned();
            let path = request.uri().path().to_owned();
            let sent = request.headers().contains_key("authorization");
            async move {
                let respond = |status: u16, body: serde_json::Value| {
                    Ok(Response::builder()
                        .status(status)
                        .header(graph_client::CONTRACT_HEADER, graph_client::CONTRACT)
                        .body(AsyncBody::from(body.to_string()))
                        .unwrap())
                };
                if path.ends_with("/healthz") {
                    return respond(
                        200,
                        json!({"status": "ok", "version": "0.14.0", "internal_schema_version": 16}),
                    );
                }
                if host == "token.test" && !sent {
                    return respond(
                        401,
                        json!({"error": "unauthorized", "code": "unauthorized"}),
                    );
                }
                if host == "denied.test" {
                    return respond(403, json!({"error": "forbidden", "code": "forbidden"}));
                }
                respond(200, json!({"graphs": []}))
            }
        });
        cx.update(|cx| {
            ConnectionRegistry::init_with_for_tests(
                http,
                Arc::new(graph_store::sign_in::MemoryKeychain::default()),
                GraphList::new(),
                OperatorFile::default(),
                cx,
            )
        })
    }

    fn open<'a>(
        ask: Ask,
        url: &str,
        registry: &Entity<ConnectionRegistry>,
        cx: &'a mut TestAppContext,
    ) -> (
        Entity<ConnectionPrompt>,
        Entity<Connection>,
        &'a mut VisualTestContext,
    ) {
        let connection = registry.update(cx, |registry, cx| {
            registry.add_server(url, cx).expect("a usable address")
        });
        connection.update(cx, |c, cx| c.connect_if_idle(cx));
        cx.run_until_parked();
        let target = connection.clone();
        let (prompt, cx) = cx.add_window_view(move |window, cx| {
            let prompt = ConnectionPrompt::new(ask, target, window, cx);
            window.focus(&prompt.focus_handle(cx), cx);
            prompt
        });
        (prompt, connection, cx)
    }

    fn type_in(prompt: &Entity<ConnectionPrompt>, text: &str, cx: &mut VisualTestContext) {
        prompt.update_in(cx, |prompt, window, cx| {
            prompt
                .field
                .update(cx, |field, cx| field.set_text(text, window, cx))
        });
    }

    /// The token dialog has the keyboard in a masked field; ↵ with nothing says so; ↵ with a token
    /// keeps it, clears the field (the token is in no text the dialog holds), connects the
    /// server and closes.
    #[gpui::test]
    fn a_token_is_entered_masked_kept_and_cleared(cx: &mut TestAppContext) {
        let registry = registry(cx);
        let (prompt, server, cx) = open(Ask::Token, "https://token.test", &registry, cx);
        let dismissed = Rc::new(Cell::new(false));
        let seen = dismissed.clone();
        let _keep =
            cx.update(|_, cx| cx.subscribe(&prompt, move |_, _: &DismissEvent, _| seen.set(true)));
        assert!(cx.update(|window, cx| {
            prompt
                .read(cx)
                .focus_handle(cx)
                .contains_focused(window, cx)
        }));
        assert_eq!(
            server.read_with(cx, |c, _| c.state.clone()),
            ConnectionState::Unauthorized
        );
        cx.simulate_keystrokes("enter");
        assert_eq!(
            prompt
                .read_with(cx, |prompt, cx| prompt.state(cx))
                .1
                .as_deref(),
            Some("Enter the token.")
        );
        type_in(&prompt, "secret-token", cx);
        cx.simulate_keystrokes("enter");
        cx.run_until_parked();
        assert!(dismissed.get(), "the dialog closes");
        assert_eq!(
            prompt.read_with(cx, |prompt, cx| prompt.state(cx)).0,
            "",
            "the token is not left in the dialog"
        );
        assert_eq!(
            server.read_with(cx, |c, _| c.state.clone()),
            ConnectionState::Ready
        );
    }

    /// Esc cancels and sends no token.
    #[gpui::test]
    fn escape_cancels_a_token_unsent(cx: &mut TestAppContext) {
        let registry = registry(cx);
        let (prompt, server, cx) = open(Ask::Token, "https://token.test", &registry, cx);
        let dismissed = Rc::new(Cell::new(false));
        let seen = dismissed.clone();
        let _keep =
            cx.update(|_, cx| cx.subscribe(&prompt, move |_, _: &DismissEvent, _| seen.set(true)));
        type_in(&prompt, "typed-not-sent", cx);
        cx.simulate_keystrokes("escape");
        assert!(dismissed.get());
        assert_eq!(
            server.read_with(cx, |c, _| c.state.clone()),
            ConnectionState::Unauthorized,
            "nothing was kept or sent"
        );
    }

    /// Open by ID: a blank or spaced ID is said in the dialog; a good one is only tried (nothing
    /// is listed), the list's open action runs for it, and the dialog closes.
    #[gpui::test]
    fn a_graph_id_is_tried_not_listed(cx: &mut TestAppContext) {
        let registry = registry(cx);
        let (prompt, _server, cx) = open(Ask::GraphId, "https://denied.test", &registry, cx);
        let opened = Rc::new(RefCell::new(Vec::new()));
        cx.update(|_, cx| {
            let opened = opened.clone();
            cx.on_action(move |action: &OpenListedGraph, _| {
                opened.borrow_mut().push(action.key.clone())
            });
        });
        cx.simulate_keystrokes("enter");
        assert_eq!(
            prompt
                .read_with(cx, |prompt, cx| prompt.state(cx))
                .1
                .as_deref(),
            Some("Enter the graph's ID.")
        );
        type_in(&prompt, "two words", cx);
        cx.simulate_keystrokes("enter");
        assert!(
            prompt
                .read_with(cx, |prompt, cx| prompt.state(cx))
                .1
                .is_some()
        );
        type_in(&prompt, "secret-graph", cx);
        cx.simulate_keystrokes("enter");
        cx.run_until_parked();
        assert_eq!(
            *opened.borrow(),
            ["server:https://denied.test/secret-graph"]
        );
        let (entries, tried) = registry.read_with(cx, |registry, _| {
            (
                registry.entries().len(),
                registry
                    .tried("server:https://denied.test/secret-graph")
                    .is_some(),
            )
        });
        assert_eq!((entries, tried), (0, true));
    }
}
