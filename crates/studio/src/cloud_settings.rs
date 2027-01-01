//! Settings › Omnigraph Cloud (spec 021, The settings pages): under its address, the sign-in
//! Studio holds there, with Sign out. Each control plane's organizations and clusters are in
//! Open a graph (the palette's Graphs scope, its Clusters view).

use gpui::{AnyElement, Context, Entity, Subscription};
use graph_store::sign_in::{Kept, SignIn, keychain_words};
use graph_store::{ConnectionRegistry, ControlPlane};
use studio_ui::ds::Tipped as _;
use studio_ui::ds::{self, space};
use ui::prelude::*;

use command_palette::organizations;

/// The page: Omnigraph Cloud's control plane, as the registry holds it, followed while the tab
/// lives.
pub struct CloudPage {
    planes: Vec<Entity<ControlPlane>>,
    _subscriptions: Vec<Subscription>,
}

impl CloudPage {
    pub fn new(cx: &mut Context<Self>) -> Self {
        let mut this = Self {
            planes: Vec::new(),
            _subscriptions: Vec::new(),
        };
        if let Some(registry) = ConnectionRegistry::try_global(cx) {
            this._subscriptions
                .push(cx.observe(&registry, |this, registry, cx| this.follow(&registry, cx)));
            this.follow(&registry, cx);
        }
        this
    }

    /// Follows the registry's control planes, drawing again when they or their sign-ins change.
    fn follow(&mut self, registry: &Entity<ConnectionRegistry>, cx: &mut Context<Self>) {
        let planes = registry.read(cx).control_planes.clone();
        let same = planes.len() == self.planes.len()
            && planes
                .iter()
                .zip(&self.planes)
                .all(|(a, b)| a.entity_id() == b.entity_id());
        if same {
            return;
        }
        for plane in &planes {
            self._subscriptions
                .push(cx.observe(plane, |_, _, cx| cx.notify()));
        }
        self.planes = planes;
        cx.notify();
    }
}

impl Render for CloudPage {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let page = v_flex().w_full().gap(px(space::BETWEEN));
        let cloud = self
            .planes
            .iter()
            .find(|plane| plane.read(cx).is_default())
            .cloned();
        match cloud {
            Some(plane) => page.child(
                ds::card(cx)
                    .px(px(space::XL))
                    .child(account_row(&plane, "Account", cx)),
            ),
            None => page.child(ds::text::muted(
                "Omnigraph Cloud is off. Set its address above to sign in.",
            )),
        }
    }
}

fn signed_in_line(account: Option<&str>, service: &str, kept: &Kept) -> String {
    let who = account
        .map(|name| format!(" as {name}"))
        .unwrap_or_default();
    let line =
        format!("Signed in{who} at {service}. One sign-in reaches every organization's clusters.");
    with_keychain(line, kept, true)
}

/// `line`, followed by what the keychain holds when the next launch would find other than the
/// person assumes ([`keychain_words`]).
fn with_keychain(line: String, kept: &Kept, signed_in: bool) -> String {
    match keychain_words(kept, signed_in) {
        Some(words) => format!("{line} {words}"),
        None => line,
    }
}

fn account_row(
    plane: &Entity<ControlPlane>,
    title: &'static str,
    cx: &mut Context<CloudPage>,
) -> AnyElement {
    let id = plane.entity_id().as_u64();
    let (description, control) = account(plane, true, cx);
    ds::setting_row(("cloud-account", id), title, description, control, None).into_any_element()
}

/// What a control plane's sign-in says and the buttons that act on it: Sign in, Cancel, Try
/// again, Refresh and Sign out. Settings › Omnigraph Cloud and Settings › Connections show it
/// alike.
///
/// With `promote` off (Connections) the line is only what the row cannot say itself: a
/// keychain that did not keep the sign-in, or why a sign-in could not start; the waitlist and
/// the preview notice stay with Omnigraph Cloud's own settings.
pub(crate) fn account<T: 'static>(
    plane: &Entity<ControlPlane>,
    promote: bool,
    cx: &mut Context<T>,
) -> (String, AnyElement) {
    let (route, cloud, state, account, kept) = {
        let p = plane.read(cx);
        (
            p.route.clone(),
            p.is_default(),
            p.sign_in_state().clone(),
            p.account_name(),
            p.keychain(),
        )
    };
    let state = &state;
    let id = plane.entity_id().as_u64();
    let host = organizations::oauth_host(&route);
    let p = plane.clone();
    let (description, control): (String, AnyElement) = match state {
        SignIn::SignedIn { service, .. } => {
            let refresh = plane.clone();
            (
                if promote {
                    signed_in_line(account.as_deref(), service, &kept)
                } else {
                    keychain_words(&kept, true).unwrap_or_default()
                },
                h_flex()
                    .gap(px(space::SM))
                    .child(
                        ds::icon_button(("cloud-refresh", id), IconName::RotateCw)
                            .tip(ds::tooltip("Read the organizations and clusters again"))
                            .on_click(cx.listener(move |_, _, _, cx| {
                                refresh.update(cx, |p, cx| p.read_clusters(cx))
                            })),
                    )
                    .child(
                        ds::button(("cloud-sign-out", id), "Sign out")
                            .style(ButtonStyle::Outlined)
                            .tip(ds::tooltip(
                                "Forgets this sign-in for every organization, and its clusters' \
                                 tokens with it",
                            ))
                            .on_click(
                                cx.listener(move |_, _, _, cx| {
                                    p.update(cx, |p, cx| p.sign_out(cx))
                                }),
                            ),
                    )
                    .into_any_element(),
            )
        }
        SignIn::Waiting { service } => (
            format!("Finish signing in at {service} in your browser."),
            ds::button(("cloud-cancel", id), "Cancel")
                .style(ButtonStyle::Outlined)
                .on_click(
                    cx.listener(move |_, _, _, cx| p.update(cx, |p, cx| p.cancel_sign_in(cx))),
                )
                .into_any_element(),
        ),
        SignIn::Finishing { .. } => (
            "Keeping the sign-in in your keychain…".to_owned(),
            div().into_any_element(),
        ),
        SignIn::Reading => (
            "Reading the control plane's sign-in…".to_owned(),
            div().into_any_element(),
        ),
        // What failed may have passed: Try again reads the sign-in details again, as the Open
        // dialog's does (spec 047).
        SignIn::Unavailable(refusal) => (
            organizations::plane_words(&refusal.why, cloud),
            div()
                .debug_selector(|| "cloud-sign-in-again".into())
                .child(
                    ds::button(("cloud-sign-in-again", id), "Try again")
                        .style(ButtonStyle::Outlined)
                        .on_click(
                            cx.listener(move |_, _, _, cx| p.update(cx, |p, cx| p.sign_in(cx))),
                        ),
                )
                .into_any_element(),
        ),
        SignIn::Offered { why, .. } => {
            // Omnigraph Cloud, signed out: what it is today, and the waitlist beside Sign in,
            // which stays the primary button (spec 047).
            let waitlist = promote && command_palette::waitlist::offered(plane.read(cx));
            let line = why.as_ref().map(|why| why.to_string()).unwrap_or_else(|| {
                if !promote {
                    String::new()
                } else if waitlist {
                    format!("Not signed in. {}", command_palette::waitlist::PREVIEW)
                } else {
                    "Not signed in. One sign-in lists every organization you are a member of, \
                     with its clusters."
                        .to_owned()
                }
            });
            (
                if line.is_empty() {
                    keychain_words(&kept, false).unwrap_or_default()
                } else {
                    with_keychain(line, &kept, false)
                },
                h_flex()
                    .gap(px(space::SM))
                    .when(waitlist, |row| {
                        row.child(div().debug_selector(|| "waitlist-settings".into()).child(
                            command_palette::waitlist::link(
                                ("cloud-waitlist", id),
                                command_palette::waitlist::Surface::Settings,
                                false,
                            ),
                        ))
                    })
                    .child(
                        div()
                            .debug_selector(move || format!("cloud-sign-in-{id}"))
                            .child(
                                ds::action_button(("cloud-sign-in", id), "Sign in")
                                    // Connections has no primary action: its rows' buttons are
                                    // all secondary.
                                    .when(!promote, |button| button.style(ButtonStyle::Outlined))
                                    .tip(ds::tooltip(format!("Opens {host} in your browser")))
                                    .on_click(cx.listener(move |_, _, _, cx| {
                                        p.update(cx, |p, cx| p.sign_in(cx))
                                    })),
                            ),
                    )
                    .into_any_element(),
            )
        }
        SignIn::NotOffered => (
            format!("{host} offers no sign-in Studio can use."),
            div().into_any_element(),
        ),
    };
    (description, control)
}

#[cfg(test)]
mod tests {
    use gpui::{TestAppContext, VisualTestContext};

    use super::*;

    /// Signed in, the account row names the person when the sign-in does, never by an id.
    #[test]
    fn the_account_row_names_who_is_signed_in() {
        assert_eq!(
            super::signed_in_line(
                Some("ada@example.com"),
                "login.platform.omnigraph.dev",
                &Kept::This
            ),
            "Signed in as ada@example.com at login.platform.omnigraph.dev. One sign-in reaches \
             every organization's clusters."
        );
        assert!(
            super::signed_in_line(None, "login.test", &Kept::This)
                .starts_with("Signed in at login.test.")
        );
    }

    /// The account row says when the next launch will find other than the person assumes: a
    /// sign-in the keychain did not keep lasts until Studio quits, and an item it would not
    /// delete, signed in or out, may be read back. Before, the row said "Signed in" alone, and
    /// the next launch asked for a sign-in, or signed in again after a sign-out, unannounced.
    #[test]
    fn the_account_row_says_what_the_keychain_did_not_keep() {
        let line = |kept: &Kept| super::signed_in_line(None, "login.test", kept);
        assert!(!line(&Kept::This).contains("keychain"));
        assert!(
            line(&Kept::Nothing).ends_with(
                "The keychain did not keep the sign-in, so it lasts until Studio quits."
            ),
            "{}",
            line(&Kept::Nothing)
        );
        let left = Kept::Left("locked".into());
        assert!(line(&left).contains("lasts until Studio quits"));
        assert!(line(&left).contains("would not delete (locked)"));
        let signed_out = super::with_keychain("Not signed in.".into(), &left, false);
        assert!(
            signed_out
                .starts_with("Not signed in. The keychain kept a sign-in it would not delete"),
            "{signed_out}"
        );
        assert_eq!(
            super::with_keychain("Not signed in.".into(), &Kept::Nothing, false),
            "Not signed in."
        );
    }

    /// Omnigraph Cloud's plane, as the `default_control_plane` setting makes it.
    fn cloud_plane(cx: &mut VisualTestContext) -> Entity<ControlPlane> {
        cx.new(|cx| {
            let mut plane = ControlPlane::new(studio_settings::OMNIGRAPH_CLOUD.into(), None, cx);
            plane.set_default_for_test(true, cx);
            plane
        })
    }

    /// Signed out of Omnigraph Cloud, its Account row says it is in private preview and offers
    /// the waitlist beside Sign in; not at another address, nor once in an organization.
    #[gpui::test]
    fn the_account_row_offers_the_waitlist_signed_out(cx: &mut TestAppContext) {
        cx.update(studio_theme::init_test);
        let (page, cx): (_, &mut VisualTestContext) =
            cx.add_window_view(|_, cx| CloudPage::new(cx));
        let plane = cloud_plane(cx);
        page.update(cx, |page, cx| {
            page.planes = vec![plane.clone()];
            cx.notify();
        });
        cx.run_until_parked();
        let link = cx
            .debug_bounds("waitlist-settings")
            .expect("Join the waitlist");
        cx.simulate_click(link.center(), gpui::Modifiers::none());
        assert_eq!(
            cx.opened_url().as_deref(),
            Some(
                command_palette::waitlist::url(command_palette::waitlist::Surface::Settings)
                    .as_str()
            )
        );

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
        cx.run_until_parked();
        assert!(cx.debug_bounds("waitlist-settings").is_none());

        let elsewhere = cx.new(|cx| {
            let mut plane = ControlPlane::new("http://127.0.0.1:8874".into(), None, cx);
            plane.set_default_for_test(true, cx);
            plane
        });
        page.update(cx, |page, cx| {
            page.planes = vec![elsewhere];
            cx.notify();
        });
        cx.run_until_parked();
        assert!(cx.debug_bounds("waitlist-settings").is_none());
    }

    /// A sign-in whose details could not be read offers Try again on Omnigraph Cloud's page, as
    /// the Open dialog does, and calls the service by its name (spec 047).
    #[gpui::test]
    fn sign_in_unavailable_offers_try_again(cx: &mut TestAppContext) {
        cx.update(studio_theme::init_test);
        let (page, cx): (_, &mut VisualTestContext) =
            cx.add_window_view(|_, cx| CloudPage::new(cx));
        let plane = cloud_plane(cx);
        plane.update(cx, |plane, cx| {
            plane.unavailable_for_test(
                "The server's sign-in details could not be read: the connection was refused.",
                cx,
            )
        });
        page.update(cx, |page, cx| {
            page.planes = vec![plane.clone()];
            cx.notify();
        });
        cx.run_until_parked();
        assert!(
            cx.debug_bounds("cloud-sign-in-again").is_some(),
            "Try again"
        );
        // Without a sign-in context there is nothing to read again with: it stays as it was,
        // and nothing is sent.
        let again = cx.debug_bounds("cloud-sign-in-again").unwrap();
        cx.simulate_click(again.center(), gpui::Modifiers::none());
        assert!(plane.read_with(cx, |plane, _| matches!(
            plane.sign_in_state(),
            SignIn::Unavailable(_)
        )));
    }
}
