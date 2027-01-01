//! "Add connection…" (spec 068): the standard dialog that looks at an address and adds what
//! answers there, a server or a control plane. It is the one way in: the picker's pasted address
//! and Settings › Connections' button open it alike.
//!
//! Enter looks, Esc cancels, the keyboard starts in the field, and what goes wrong is said in
//! the dialog with the text kept. Nothing is saved but what answers.

use editor::{Editor, EditorEvent};
use gpui::{
    App, Context, DismissEvent, Entity, EventEmitter, FocusHandle, Focusable, Render, SharedString,
    Subscription, Task, Window,
};
use graph_store::{ConnectionRegistry, Found};
use studio_ui::ds::{
    self, ModalHeader, action_button, cancel_button, modal, modal_body, modal_footer,
};
use studio_workspace::ModalView;
use ui::prelude::*;

pub(crate) struct AddConnectionModal {
    address: Entity<Editor>,
    /// What went wrong with the last look, in words; it goes when the text changes.
    error: Option<SharedString>,
    probing: Option<Task<()>>,
    _subscription: Subscription,
}

impl EventEmitter<DismissEvent> for AddConnectionModal {}

impl ModalView for AddConnectionModal {}

impl Focusable for AddConnectionModal {
    fn focus_handle(&self, cx: &App) -> FocusHandle {
        self.address.focus_handle(cx)
    }
}

impl AddConnectionModal {
    /// With `address` in the field when one was pasted where it was asked for.
    pub(crate) fn new(
        address: Option<String>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let field = cx.new(|cx| {
            let mut editor = Editor::single_line(window, cx);
            editor.set_placeholder_text("https://graphs.example.com", window, cx);
            editor
        });
        if let Some(address) = address {
            field.update(cx, |editor, cx| editor.set_text(address, window, cx));
        }
        let subscription = cx.subscribe(&field, |this, _, event: &EditorEvent, cx| {
            if let EditorEvent::BufferEdited = event {
                this.error = None;
                cx.notify();
            }
        });
        Self {
            address: field,
            error: None,
            probing: None,
            _subscription: subscription,
        }
    }

    /// The address typed, and the error shown, for a test.
    #[cfg(test)]
    pub(crate) fn state(&self, cx: &App) -> (String, Option<String>, bool) {
        (
            self.address.read(cx).text(cx),
            self.error.as_ref().map(|error| error.to_string()),
            self.probing.is_some(),
        )
    }

    fn look(&mut self, cx: &mut Context<Self>) {
        if self.probing.is_some() {
            return;
        }
        let text = self.address.read(cx).text(cx).trim().to_owned();
        if text.is_empty() {
            self.error = Some("Enter an address.".into());
            cx.notify();
            return;
        }
        let registry = ConnectionRegistry::global(cx);
        let probing = registry.read(cx).probe_address(&text, cx);
        self.probing = Some(cx.spawn(async move |this, cx| {
            let found = probing.await;
            this.update(cx, |this, cx| {
                this.probing = None;
                let registry = ConnectionRegistry::global(cx);
                match found {
                    Ok(Found::Server(url)) => {
                        let connection =
                            registry.update(cx, |registry, cx| registry.add_server(&url, cx));
                        if let Some(connection) = connection {
                            connection.update(cx, |c, cx| c.connect_if_idle(cx));
                        }
                        cx.emit(DismissEvent);
                    }
                    Ok(Found::ControlPlane(route)) => {
                        registry.update(cx, |registry, cx| registry.add_control_plane(&route, cx));
                        cx.emit(DismissEvent);
                    }
                    Err(error) => {
                        this.error = Some(error.into());
                        cx.notify();
                    }
                }
            })
            .ok();
        }));
        cx.notify();
    }
}

impl Render for AddConnectionModal {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let looking = self.probing.is_some();
        modal(cx)
            .key_context("AddConnectionModal")
            .on_action(cx.listener(|this, _: &menu::Confirm, _, cx| this.look(cx)))
            .on_action(cx.listener(|_, _: &menu::Cancel, _, cx| cx.emit(DismissEvent)))
            .child(
                ModalHeader::new("Add connection")
                    .description(SharedString::from(
                        "A server or a control plane, by its address. Studio looks at what \
                         answers there and keeps nothing else.",
                    ))
                    .on_close(cx.listener(|_, _, _, cx| cx.emit(DismissEvent))),
            )
            .child(
                modal_body()
                    .child(
                        ds::field_frame(self.error.is_some(), cx)
                            .child(ds::field_input(self.address.clone())),
                    )
                    .when_some(self.error.clone(), |body, error| {
                        body.child(ds::text::body(error).color(Color::Error))
                    }),
            )
            .child(
                modal_footer(cx)
                    .child(
                        cancel_button("cancel-connection")
                            .on_click(cx.listener(|_, _, _, cx| cx.emit(DismissEvent))),
                    )
                    .child(
                        action_button(
                            "add-connection-confirm",
                            if looking { "Looking…" } else { "Add" },
                        )
                        .disabled(looking)
                        .on_click(cx.listener(|this, _, _, cx| this.look(cx))),
                    ),
            )
    }
}

#[cfg(test)]
mod tests {
    use std::rc::Rc;
    use std::sync::Arc;

    use gpui::{TestAppContext, VisualTestContext};
    use graph_store::graph_list::GraphList;
    use graph_store::operator_file::OperatorFile;
    use http_client::{AsyncBody, FakeHttpClient, Response};
    use serde_json::json;

    use super::*;

    /// A registry whose `new.test` is an Omnigraph server and whose every other host answers
    /// nothing.
    fn registry(cx: &mut TestAppContext) -> Entity<ConnectionRegistry> {
        cx.update(|cx| {
            studio_theme::init_test(cx);
            studio_settings::init_test(cx);
            editor::init(cx);
        });
        let http = FakeHttpClient::create(move |request| {
            let host = request.uri().host().unwrap_or_default().to_owned();
            let path = request.uri().path().to_owned();
            async move {
                if host != "new.test" {
                    return Err(std::io::Error::other("connection refused").into());
                }
                let body = if path.ends_with("/healthz") {
                    json!({"status": "ok", "version": "0.14.0", "internal_schema_version": 16})
                } else {
                    json!({"graphs": []})
                };
                Ok(Response::builder()
                    .status(200)
                    .header(graph_client::CONTRACT_HEADER, graph_client::CONTRACT)
                    .body(AsyncBody::from(body.to_string()))
                    .unwrap())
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
        address: Option<&str>,
        cx: &'a mut TestAppContext,
    ) -> (Entity<AddConnectionModal>, &'a mut VisualTestContext) {
        cx.update(|cx| {
            cx.bind_keys([
                gpui::KeyBinding::new("enter", menu::Confirm, Some("AddConnectionModal")),
                gpui::KeyBinding::new("escape", menu::Cancel, Some("AddConnectionModal")),
            ])
        });
        let address = address.map(str::to_owned);
        let (modal, cx) = cx.add_window_view(|window, cx| {
            let modal = AddConnectionModal::new(address, window, cx);
            window.focus(&modal.focus_handle(cx), cx);
            modal
        });
        (modal, cx)
    }

    /// The dialog starts with the keyboard in its field, a pasted address in it; ↵ looks, and a
    /// server that answers is added and the dialog goes.
    #[gpui::test]
    fn enter_adds_the_server_that_answers_and_closes(cx: &mut TestAppContext) {
        let registry = registry(cx);
        let (modal, cx) = open(Some("https://new.test"), cx);
        let dismissed = Rc::new(std::cell::Cell::new(false));
        let seen = dismissed.clone();
        let _keep =
            cx.update(|_, cx| cx.subscribe(&modal, move |_, _: &DismissEvent, _| seen.set(true)));
        assert!(
            cx.update(|window, cx| modal.read(cx).focus_handle(cx).contains_focused(window, cx))
        );
        assert_eq!(
            modal.read_with(cx, |modal, cx| modal.state(cx)),
            ("https://new.test".to_owned(), None, false)
        );
        cx.simulate_keystrokes("enter");
        cx.run_until_parked();
        assert!(dismissed.get(), "the dialog closes");
        let held = registry.read_with(cx, |registry, _| registry.connections.len());
        assert_eq!(held, 1, "the server joined the registry");
    }

    /// Nothing typed, or an address that answers nothing, is said in the dialog with the text
    /// kept and the dialog open; typing clears it; Esc cancels and adds nothing.
    #[gpui::test]
    fn an_error_is_said_in_the_dialog_and_escape_cancels(cx: &mut TestAppContext) {
        let registry = registry(cx);
        let (modal, cx) = open(None, cx);
        let dismissed = Rc::new(std::cell::Cell::new(false));
        let seen = dismissed.clone();
        let _keep =
            cx.update(|_, cx| cx.subscribe(&modal, move |_, _: &DismissEvent, _| seen.set(true)));
        cx.simulate_keystrokes("enter");
        assert_eq!(
            modal
                .read_with(cx, |modal, cx| modal.state(cx))
                .1
                .as_deref(),
            Some("Enter an address.")
        );
        modal.update_in(cx, |modal, window, cx| {
            modal.address.update(cx, |editor, cx| {
                editor.set_text("https://nothing.test", window, cx)
            })
        });
        assert_eq!(modal.read_with(cx, |modal, cx| modal.state(cx)).1, None);
        cx.simulate_keystrokes("enter");
        cx.run_until_parked();
        let (typed, error, looking) = modal.read_with(cx, |modal, cx| modal.state(cx));
        assert_eq!(typed, "https://nothing.test", "the text is kept");
        assert!(error.is_some_and(|error| error.contains("nothing.test")));
        assert!(!looking && !dismissed.get());
        cx.simulate_keystrokes("escape");
        assert!(dismissed.get());
        assert_eq!(
            registry.read_with(cx, |registry, _| registry.connections.len()),
            0
        );
    }
}
