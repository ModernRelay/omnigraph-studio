//! A managed control plane (spec 021): the default one (Omnigraph Cloud), or another Studio
//! holds (spec 053). Studio signs
//! in once, as its own OAuth client with the control plane as the resource, and lists every
//! organization the person is a member of, each with its clusters, while something shows them.
//!
//! One per route. The provider binds a person's consent for Studio's client to one organization
//! at a time, and every token of the client follows it, so one sign-in serves every organization:
//! each request names the one it acts in (`Omnigraph-Organization`). Nothing is sent to the route
//! until a sign-in is held; lists are read when asked, never on a timer, and held only until they
//! are let go.

use std::collections::BTreeMap;
use std::sync::Arc;
use std::sync::atomic::AtomicBool;

use control_client::{
    ClusterDetail, ClusterList, ClusterStatus, ControlClient, ControlError, Envelope,
    OrganizationSummary,
};
use futures::channel::oneshot;
use gpui::{App, AppContext as _, Context, Entity, Task};
use http_client::HttpClient;
use oauth_client::{Clients, Refusal};
use serde::{Deserialize, Serialize};

use crate::control_token::PlaneHandle;
use crate::sign_in::{self, End, Kept, OAuthSource, Service, SignIn, SignInContext};
use crate::token::TokenSource as _;

/// A managed cluster as its control plane names it: the plane's route, the organization the
/// cluster is in, and the cluster's id and incarnation. With a graph id it is a managed graph's
/// address (spec 053, `graph_list::At::Cluster`), which a window, the graph list and a link name.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct ClusterIdentity {
    /// The control plane's route ([`ControlPlane::route`]), in canonical form.
    pub route: String,
    pub organization: String,
    pub cluster_id: String,
    pub incarnation: String,
}

impl ClusterIdentity {
    /// Whether `other` names the same incarnation of the same cluster, in the same organization
    /// of the same control plane, its route compared in canonical form.
    pub fn is(&self, other: &ClusterIdentity) -> bool {
        same_route(&self.route, &other.route)
            && self.organization == other.organization
            && self.cluster_id == other.cluster_id
            && self.incarnation == other.incarnation
    }
}

/// Whether two control-plane routes are one, compared in canonical form
/// ([`crate::graph_list::canonical`]): `https://Platform.omnigraph.dev/` is
/// `https://platform.omnigraph.dev`.
pub fn same_route(a: &str, b: &str) -> bool {
    match (
        crate::graph_list::canonical(a),
        crate::graph_list::canonical(b),
    ) {
        (Some(a), Some(b)) => a == b,
        _ => a.trim_end_matches('/') == b.trim_end_matches('/'),
    }
}

/// What Studio calls the control plane at `route`: Omnigraph Cloud for the default one
/// (`default_control_plane`), else its host.
pub fn plane_name(route: &str, is_default: bool) -> String {
    if is_default {
        "Omnigraph Cloud".to_owned()
    } else {
        url::Url::parse(route)
            .ok()
            .and_then(|url| url.host_str().map(str::to_owned))
            .unwrap_or_else(|| route.to_owned())
    }
}

/// What the control plane last answered for an organization's clusters.
#[derive(Debug, Clone, PartialEq)]
pub enum Listing {
    /// Being read.
    Reading,
    Listed(Envelope<ClusterList>),
    Failed(ControlError),
}

/// What the control plane last answered for the person's organizations.
#[derive(Debug, Clone, PartialEq)]
pub enum Organizations {
    Reading,
    Listed(Vec<OrganizationSummary>),
    Failed(ControlError),
}

/// One cluster lookup and the Studio sign-in that made it. The UI consumes the answer in
/// the same turn in which it selects the connection.
pub struct ClusterRead {
    source: OAuthSource,
    result: Result<Envelope<ClusterDetail>, ControlError>,
}

impl ClusterRead {
    /// Discards an answer delivered after sign-out or a change of account.
    pub fn into_current(
        self,
        plane: &ControlPlane,
    ) -> Option<Result<Envelope<ClusterDetail>, ControlError>> {
        plane
            .oauth
            .as_ref()
            .filter(|held| held.same_sign_in(&self.source) && !held.has_ended())?;
        Some(self.result)
    }
}

/// The sign-in that authorizes a plane's data connections changed.
pub(crate) struct PlaneSignInChanged;
impl gpui::EventEmitter<PlaneSignInChanged> for ControlPlane {}

pub struct ControlPlane {
    /// Its route, in canonical form: the `default_control_plane` setting's, a profile's `api` in
    /// the operator file, a graph's in the list, or one added by its address (spec 053).
    pub route: String,
    /// The default control plane (`default_control_plane`), shown as Omnigraph Cloud at its
    /// default address.
    is_default: bool,
    context: Option<SignInContext>,
    service: Option<Service>,
    sign_in: SignIn,
    oauth: Option<OAuthSource>,
    /// What the keychain holds for it while no sign-in is held: what the last one's ending left
    /// (an item it would not delete, which the next launch reads back), else nothing.
    left: Kept,
    /// The sign-in, or a launch's read of its keychain item, under way.
    signing_in: Option<Task<()>>,
    /// Whether the launch's read of its keychain item is over ([`Self::when_kept_read`]), and
    /// what waits for that.
    kept_read: bool,
    kept_waiters: Vec<oneshot::Sender<()>>,
    organizations: Option<Organizations>,
    /// Each organization's clusters, by its id.
    listings: BTreeMap<String, Listing>,
    reading: Option<Task<()>>,
    /// What its clusters' token sources read its sign-in through.
    handle: Option<PlaneHandle>,
}

impl ControlPlane {
    /// The control plane at `route`, signing in with `context`. A sign-in the keychain kept is
    /// taken up at once; nothing is sent to the route before one is held.
    pub fn new(route: String, context: Option<SignInContext>, cx: &mut Context<Self>) -> Self {
        let mut this = Self {
            sign_in: SignIn::Offered {
                service: oauth_client::host_of(&route),
                why: None,
            },
            route,
            is_default: false,
            context,
            service: None,
            oauth: None,
            left: Kept::Nothing,
            signing_in: None,
            kept_read: false,
            kept_waiters: Vec::new(),
            organizations: None,
            listings: BTreeMap::new(),
            reading: None,
            handle: None,
        };
        this.handle = this
            .context
            .as_ref()
            .map(|context| PlaneHandle::new(this.route.clone(), context.elsewhere.clone()));
        this.take_up_kept(cx);
        this
    }

    /// Signed in, with `organizations` listed and each one's clusters as `listings` says: what
    /// a view over a control plane is tested with, without a sign-in service.
    #[cfg(any(test, feature = "test-support"))]
    pub fn signed_in_for_test(
        &mut self,
        organizations: Vec<OrganizationSummary>,
        listings: Vec<(String, Listing)>,
        cx: &mut Context<Self>,
    ) {
        self.sign_in = SignIn::SignedIn {
            service: oauth_client::host_of(&self.route),
            account: "user_test".into(),
        };
        self.organizations = Some(Organizations::Listed(organizations));
        self.listings = listings.into_iter().collect();
        cx.notify();
    }

    /// Makes it the default control plane, or not, as the `default_control_plane` setting would: what a
    /// view that words Omnigraph Cloud apart from other planes is tested with, without a registry.
    #[cfg(any(test, feature = "test-support"))]
    pub fn set_default_for_test(&mut self, is_default: bool, cx: &mut Context<Self>) {
        self.set_default(is_default, cx);
    }

    /// Its sign-in is under way, waiting for the browser: what a view of "Signing in…" is tested
    /// with, without a sign-in service.
    #[cfg(any(test, feature = "test-support"))]
    pub fn waiting_for_test(&mut self, cx: &mut Context<Self>) {
        self.sign_in = SignIn::Waiting {
            service: oauth_client::host_of(&self.route),
        };
        cx.notify();
    }

    /// Its sign-in details could not be read, for `why`: what a view of "Sign-in unavailable" is
    /// tested with, without a sign-in service.
    #[cfg(any(test, feature = "test-support"))]
    pub fn unavailable_for_test(&mut self, why: &str, cx: &mut Context<Self>) {
        self.sign_in = SignIn::Unavailable(oauth_client::Refusal::passing(why));
        cx.notify();
    }

    /// What a cluster's data token source reads its sign-in through ([`ControlTokenSource`]):
    /// `None` without a sign-in context, as in tests of other crates.
    ///
    /// [`ControlTokenSource`]: crate::control_token::ControlTokenSource
    pub fn handle(&self) -> Option<PlaneHandle> {
        self.handle.clone()
    }

    /// Holds `source` as its sign-in, for itself and its clusters' token sources.
    fn hold(&mut self, source: Option<OAuthSource>, cx: &mut Context<Self>) {
        if self.oauth.is_none() && source.is_none() {
            return;
        }
        if let Some(handle) = &self.handle {
            handle.hold(source.clone());
        }
        // A sign-in held answers for the item itself.
        if source.is_some() {
            self.left = Kept::Nothing;
        }
        self.oauth = source;
        cx.emit(PlaneSignInChanged);
    }

    /// What Studio calls it ([`plane_name`]).
    pub fn name(&self) -> String {
        plane_name(&self.route, self.is_default)
    }

    /// Whether it is Omnigraph Cloud's default.
    pub fn is_default(&self) -> bool {
        self.is_default
    }

    pub(crate) fn set_default(&mut self, is_default: bool, cx: &mut Context<Self>) {
        if self.is_default != is_default {
            self.is_default = is_default;
            cx.notify();
        }
    }

    /// The keychain item of its sign-in: one per route (spec 021, Signing in).
    pub fn key(&self) -> String {
        key(&self.route)
    }

    pub fn sign_in_state(&self) -> &SignIn {
        &self.sign_in
    }

    pub fn holds_sign_in(&self) -> bool {
        self.oauth.is_some()
    }

    /// The person's organizations as last read, while something shows them.
    pub fn organizations(&self) -> Option<&Organizations> {
        self.organizations.as_ref()
    }

    /// What the person calls `organization`: its name, as this control plane last listed it,
    /// else its id.
    pub fn organization_name(&self, organization: &str) -> String {
        match &self.organizations {
            Some(Organizations::Listed(listed)) => listed
                .iter()
                .find(|summary| summary.organization_id == organization)
                .and_then(|summary| summary.name.clone()),
            _ => None,
        }
        .unwrap_or_else(|| organization.to_owned())
    }

    /// What the person signed in is called, when the sign-in says ([`OAuthSource::name`]).
    pub fn account_name(&self) -> Option<String> {
        self.oauth.as_ref().and_then(OAuthSource::name)
    }

    /// An organization's clusters as last read, while something shows them.
    pub fn listing(&self, organization: &str) -> Option<&Listing> {
        self.listings.get(organization)
    }

    /// What the keychain holds for it, which the next launch reads (spec 016, Custody): the
    /// sign-in held answers for it; with none held, what the last one's ending left.
    pub fn keychain(&self) -> Kept {
        self.oauth
            .as_ref()
            .map_or_else(|| self.left.clone(), OAuthSource::kept_in_keychain)
    }

    /// Resolves once the launch's read of the keychain item is over, at once when it is: the
    /// sign-in it kept is held by then, or there is none to take up. A window reopened on one of
    /// its clusters waits for this, so the cluster is asked for the plane's token first and
    /// never for a sign-in of its own while the item is still being read.
    pub fn when_kept_read(&mut self) -> impl Future<Output = ()> + use<> {
        let waiting = (!self.kept_read).then(|| {
            let (read, waiting) = oneshot::channel();
            self.kept_waiters.push(read);
            waiting
        });
        async move {
            if let Some(waiting) = waiting {
                waiting.await.ok();
            }
        }
    }

    /// Whether the launch's read of the keychain item is over ([`Self::when_kept_read`]).
    pub fn kept_read(&self) -> bool {
        self.kept_read
    }

    /// The launch's read of the keychain item is over, or a sign-in or sign-out took its place.
    fn kept_was_read(&mut self) {
        self.kept_read = true;
        for read in self.kept_waiters.drain(..) {
            read.send(()).ok();
        }
    }

    /// Reads the item a sign-in left at launch, in its keychain turn, and holds it: the details
    /// it needs are read only once there is one.
    fn take_up_kept(&mut self, cx: &mut Context<Self>) {
        let Some(context) = self.context.clone() else {
            self.kept_was_read();
            return;
        };
        let key = self.key();
        let route = self.route.clone();
        self.signing_in = Some(cx.spawn(async move |this, cx| {
            let kept = async {
                let (before, done) = context.turns.next(&key);
                if let Some(before) = before {
                    before.await;
                }
                let item = context.keychain.read(key.clone()).await.ok().flatten();
                done.send(()).ok();
                let (subject, secret) = item?;
                let refresh = String::from_utf8(secret).ok()?;
                Some((subject, refresh, discover(&context, &route).await))
            }
            .await;
            this.update(cx, |this, cx| {
                this.kept_was_read();
                let Some((subject, refresh, found)) = kept else {
                    // Nothing kept: the plane stays signed out, and what waited on the read (a
                    // sign-in offered only once it is over) is drawn again.
                    cx.notify();
                    return;
                };
                this.signing_in = None;
                match found {
                    Ok(service) => {
                        let source = OAuthSource::kept_at(
                            service.clone(),
                            key,
                            context.keychain.clone(),
                            subject.clone(),
                            refresh,
                        );
                        this.sign_in = SignIn::SignedIn {
                            service: service.host(),
                            account: subject,
                        };
                        this.service = Some(service);
                        this.hold(Some(source), cx);
                    }
                    Err(refusal) => {
                        this.sign_in = SignIn::Offered {
                            service: oauth_client::host_of(&this.route),
                            why: Some(refusal.why),
                        };
                    }
                }
                cx.notify();
            })
            .ok();
        }));
    }

    /// Signs in through the person's browser, as they asked (Sign in on its row):
    /// reads the control plane's sign-in details first when none are held.
    pub fn sign_in(&mut self, cx: &mut Context<Self>) {
        if matches!(
            self.sign_in,
            SignIn::Reading | SignIn::Waiting { .. } | SignIn::Finishing { .. }
        ) {
            return;
        }
        let Some(context) = self.context.clone() else {
            return;
        };
        // A sign-in the person asked for takes the place of the launch's read of the item.
        self.kept_was_read();
        let Some(service) = self.service.clone() else {
            self.sign_in = SignIn::Reading;
            cx.notify();
            let route = self.route.clone();
            self.signing_in = Some(cx.spawn(async move |this, cx| {
                let found = discover(&context, &route).await;
                this.update(cx, |this, cx| {
                    this.signing_in = None;
                    match found {
                        Ok(service) => {
                            this.service = Some(service);
                            this.sign_in = SignIn::Offered {
                                service: oauth_client::host_of(&this.route),
                                why: None,
                            };
                            this.sign_in(cx);
                        }
                        Err(refusal) => {
                            this.sign_in = SignIn::Unavailable(refusal);
                            cx.notify();
                        }
                    }
                })
                .ok();
            }));
            return;
        };
        let browser = match sign_in::browser(
            &service,
            oauth_client::host_of(&self.route),
            cx.background_executor(),
        ) {
            Ok(browser) => browser,
            Err(why) => {
                self.sign_in = SignIn::Offered {
                    service: service.host(),
                    why: Some(why),
                };
                cx.notify();
                return;
            }
        };
        cx.open_url(browser.page.as_str());
        self.sign_in = SignIn::Waiting {
            service: service.host(),
        };
        cx.notify();
        let key = self.key();
        self.signing_in = Some(cx.spawn(async move |this, cx| {
            let tokens = browser.tokens.await;
            let (tokens, unclaimed) = match tokens {
                Ok(taken) => taken,
                Err(why) => {
                    this.update(cx, |this, cx| {
                        this.signing_in = None;
                        // What the details named may be what failed: the next sign-in reads them
                        // again.
                        this.service = None;
                        this.sign_in = SignIn::Offered {
                            service: service.host(),
                            why: Some(why),
                        };
                        cx.notify();
                    })
                    .ok();
                    return;
                }
            };
            // Finishing from here, not to be cancelled: the sign-in it replaces ends, and the
            // keychain keeps this one, in the item's turn.
            let Ok((before, done, previous)) = this.update(cx, |this, cx| {
                this.sign_in = SignIn::Finishing {
                    service: service.host(),
                };
                cx.notify();
                let (before, done) = context.turns.next(&key);
                let previous = this.oauth.clone();
                this.hold(None, cx);
                (before, done, previous)
            }) else {
                return;
            };
            if let Some(before) = before {
                before.await;
            }
            let (source, let_go) = sign_in::keep(
                context.keychain.clone(),
                key,
                previous,
                service.clone(),
                tokens,
                unclaimed,
            )
            .await;
            done.send(()).ok();
            if let Some(token) = let_go {
                source.revoke(token);
            }
            let account = source.account();
            let taken = this.update(cx, |this, cx| {
                this.signing_in = None;
                this.sign_in = SignIn::SignedIn {
                    service: service.host(),
                    account,
                };
                this.hold(Some(source.clone()), cx);
                // What was listed was another account's.
                this.organizations = None;
                this.listings.clear();
                cx.notify();
            });
            // Gone before it took the sign-in: nothing holds it, so it ends as a drop.
            if taken.is_err() {
                drop(source.end(End::Dropped, None));
            }
        }));
    }

    /// Stops a sign-in waiting for the browser; one finishing runs to its end.
    pub fn cancel_sign_in(&mut self, cx: &mut Context<Self>) {
        if !matches!(self.sign_in, SignIn::Waiting { .. } | SignIn::Reading) {
            return;
        }
        self.signing_in = None;
        self.sign_in = SignIn::Offered {
            service: oauth_client::host_of(&self.route),
            why: None,
        };
        cx.notify();
    }

    /// Signs out: the keychain item is deleted and the refresh token revoked where the service
    /// publishes a revocation endpoint (spec 016, Custody), in the item's turn.
    pub fn sign_out(&mut self, cx: &mut Context<Self>) {
        self.end(End::SignOut, cx);
    }

    /// The CLI no longer names it: its sign-in stays in the keychain for the next launch.
    pub(crate) fn retire(&mut self, cx: &mut Context<Self>) {
        self.end(End::Dropped, cx);
    }

    /// The sign-in held ended at the service, which forgot it already: its lists go, and a
    /// sign-in is offered, saying why.
    fn sign_in_ended(&mut self, cx: &mut Context<Self>) {
        self.reading = None;
        self.organizations = None;
        self.listings.clear();
        // Its ending forgot the item already: one the keychain would not delete stays said.
        let left = self.keychain();
        self.hold(None, cx);
        self.left = left;
        let service = oauth_client::host_of(&self.route);
        self.sign_in = SignIn::Offered {
            why: Some(format!("Your sign-in at {service} ended. Sign in again.")),
            service,
        };
        cx.notify();
    }

    fn end(&mut self, how: End, cx: &mut Context<Self>) {
        self.signing_in = None;
        self.kept_was_read();
        self.reading = None;
        self.organizations = None;
        self.listings.clear();
        let held = self.oauth.clone();
        self.hold(None, cx);
        if let Some(source) = held {
            let before = self
                .context
                .as_ref()
                .and_then(|context| context.turns.next(&self.key()).0);
            // What the ending left is said once it is known, unless a sign-in is held by then,
            // which answers for the item itself.
            let ending = source.end(how, before);
            cx.spawn(async move |this, cx| {
                let kept = ending.await;
                this.update(cx, |this, cx| {
                    if this.oauth.is_none() && this.left != kept {
                        this.left = kept;
                        cx.notify();
                    }
                })
                .ok();
            })
            .detach();
        }
        self.sign_in = SignIn::Offered {
            service: oauth_client::host_of(&self.route),
            why: None,
        };
        cx.notify();
    }

    /// Reads the person's organizations, then each one's clusters (the Open dialog opening, or
    /// Refresh): once, with one silent refresh of the access token after a 401 (spec 021, Errors).
    /// Without a sign-in held nothing is sent.
    pub fn read_clusters(&mut self, cx: &mut Context<Self>) {
        let (Some(source), Some(context)) = (self.oauth.clone(), self.context.clone()) else {
            return;
        };
        self.organizations = Some(Organizations::Reading);
        self.listings.clear();
        cx.notify();
        let route = self.route.clone();
        let http = context.elsewhere.clone();
        self.reading = Some(cx.spawn(async move |this, cx| {
            let organizations = with_access(&http, &route, &source, None, |client| async move {
                client.organizations().await
            })
            .await;
            let organizations = match organizations {
                Ok(listed) => listed.data.organizations,
                // A control plane from before it listed organizations: the one the token's
                // consent names is the one Studio can read.
                Err(ControlError::NotFound(_)) => source
                    .organization()
                    .map(|organization_id| {
                        vec![OrganizationSummary {
                            organization_id,
                            name: None,
                        }]
                    })
                    .unwrap_or_default(),
                // The service ended the grant (a kept sign-in it no longer honours): the plane
                // is signed out, and offers a sign-in, rather than saying "Signed in" (spec 029).
                Err(ControlError::Unauthenticated(_)) if source.has_ended() => {
                    this.update(cx, |this, cx| this.sign_in_ended(cx)).ok();
                    return;
                }
                Err(error) => {
                    this.update(cx, |this, cx| {
                        this.reading = None;
                        this.organizations = Some(Organizations::Failed(error));
                        cx.notify();
                    })
                    .ok();
                    return;
                }
            };
            let ids: Vec<String> = organizations
                .iter()
                .map(|organization| organization.organization_id.clone())
                .collect();
            let shown = this.update(cx, |this, cx| {
                this.organizations = Some(Organizations::Listed(organizations));
                for id in &ids {
                    this.listings.insert(id.clone(), Listing::Reading);
                }
                cx.notify();
            });
            if shown.is_err() {
                return;
            }
            for id in ids {
                let answer = with_access(&http, &route, &source, Some(&id), |client| async move {
                    client.clusters().await
                })
                .await;
                let gone = this
                    .update(cx, |this, cx| {
                        this.listings.insert(
                            id,
                            match answer {
                                Ok(listed) => Listing::Listed(listed),
                                Err(error) => Listing::Failed(error),
                            },
                        );
                        cx.notify();
                    })
                    .is_err();
                if gone {
                    return;
                }
            }
            this.update(cx, |this, _| this.reading = None).ok();
        }));
    }

    /// Lets the lists go: nothing shows them any more (spec 021, Listing clusters).
    pub fn forget_clusters(&mut self, cx: &mut Context<Self>) {
        if self.organizations.take().is_some() || !self.listings.is_empty() {
            self.listings.clear();
            self.reading = None;
            cx.notify();
        }
    }
}

/// How often a cluster's status is read while its card shows (spec 021, Limits).
const STATUS_EVERY: std::time::Duration = std::time::Duration::from_secs(30);

/// A cluster's state and latest delivery, read while the connection chip's card shows it: once,
/// then every 30 seconds, until the card closes and lets this go (spec 021, A cluster's state).
pub struct ClusterCard {
    pub cluster_id: String,
    detail: Option<Result<Envelope<ClusterDetail>, ControlError>>,
    status: Option<Result<Envelope<ClusterStatus>, ControlError>>,
    _reading: Task<()>,
}

impl ClusterCard {
    /// The card's lines, as the person reads them: the cluster's state, then its latest
    /// delivery and when the control plane observed it ("as of …" when its answer is stale).
    pub fn lines(&self) -> Vec<String> {
        let mut lines = Vec::new();
        match &self.detail {
            Some(Ok(detail)) => lines.push(format!(
                "{} · {}",
                detail.data.cluster.name,
                sentence_case(&detail.data.cluster.state)
            )),
            Some(Err(error)) => lines.push(error.to_string()),
            None => lines.push("Reading the cluster's state…".to_owned()),
        }
        match &self.status {
            Some(Ok(status)) => {
                let observed = ago(&status.meta.observed_at);
                let line = match &status.data.delivery {
                    Some(delivery) => format!(
                        "Latest deployment {} · observed {observed}",
                        delivery.delivery.replace('_', " ")
                    ),
                    None => format!("No deployment yet · observed {observed}"),
                };
                lines.push(if status.meta.stale {
                    format!("{line} (as of {})", status.meta.observed_at)
                } else {
                    line
                });
            }
            Some(Err(error)) if self.detail.as_ref().is_some_and(Result::is_ok) => {
                lines.push(error.to_string())
            }
            _ => {}
        }
        lines
    }
}

impl ClusterCard {
    /// The source revision the control plane last took for the cluster, once its status is read:
    /// what a push expects and a plan reads.
    pub fn revision(&self) -> Option<&str> {
        match &self.status {
            Some(Ok(status)) => status
                .data
                .requested
                .as_ref()
                .map(|requested| requested.revision.as_str()),
            _ => None,
        }
    }
}

impl ControlPlane {
    /// A card reading the cluster `cluster_id`'s state while it is held; `None` without a
    /// sign-in, so nothing is sent.
    pub fn card(
        plane: &Entity<Self>,
        organization: Option<String>,
        cluster_id: String,
        cx: &mut App,
    ) -> Option<Entity<ClusterCard>> {
        let (source, route, http) = {
            let plane = plane.read(cx);
            (
                plane.oauth.clone()?,
                plane.route.clone(),
                plane.context.as_ref()?.elsewhere.clone(),
            )
        };
        Some(cx.new(|cx: &mut Context<ClusterCard>| {
            let id = cluster_id.clone();
            let reading = cx.spawn(async move |card, cx| {
                let detail =
                    with_access(&http, &route, &source, organization.as_deref(), |client| {
                        let id = id.clone();
                        async move { client.cluster(&id).await }
                    })
                    .await;
                if card
                    .update(cx, |card, cx| {
                        card.detail = Some(detail);
                        cx.notify();
                    })
                    .is_err()
                {
                    return;
                }
                loop {
                    let status =
                        with_access(&http, &route, &source, organization.as_deref(), |client| {
                            let id = id.clone();
                            async move { client.status(&id).await }
                        })
                        .await;
                    if card
                        .update(cx, |card, cx| {
                            card.status = Some(status);
                            cx.notify();
                        })
                        .is_err()
                    {
                        return;
                    }
                    cx.background_executor().timer(STATUS_EVERY).await;
                }
            });
            ClusterCard {
                cluster_id,
                detail: None,
                status: None,
                _reading: reading,
            }
        }))
    }
}

impl ControlPlane {
    /// Reads the cluster `cluster_id` of `organization`, for a link that names it (spec 021,
    /// Reopening a cluster): one request, with one silent refresh of the access token after a
    /// 401, and nothing kept of the answer here. `None` without a sign-in held, so nothing is
    /// sent.
    pub fn read_cluster(
        &self,
        organization: &str,
        cluster_id: &str,
        cx: &App,
    ) -> Option<Task<ClusterRead>> {
        let source = self.oauth.clone()?;
        let http = self.context.as_ref()?.elsewhere.clone();
        let route = self.route.clone();
        let organization = organization.to_owned();
        let id = cluster_id.to_owned();
        Some(cx.background_executor().spawn(async move {
            let result = with_access(&http, &route, &source, Some(&organization), |client| {
                let id = id.clone();
                async move { client.cluster(&id).await }
            })
            .await;
            ClusterRead { source, result }
        }))
    }
}

impl ControlPlane {
    /// What the person calls `organization`, read from the control plane when its list of the
    /// person's organizations is not held: a question that names the organization names it as
    /// the person knows it. `None` without a sign-in held, so nothing is sent; the task answers
    /// `None` when the control plane gives no name.
    pub fn read_organization_name(
        &self,
        organization: &str,
        cx: &App,
    ) -> Option<Task<Option<String>>> {
        if let Some(Organizations::Listed(listed)) = &self.organizations {
            let name = listed
                .iter()
                .find(|summary| summary.organization_id == organization)
                .and_then(|summary| summary.name.clone());
            return Some(Task::ready(name));
        }
        let source = self.oauth.clone()?;
        let http = self.context.as_ref()?.elsewhere.clone();
        let route = self.route.clone();
        let organization = organization.to_owned();
        Some(cx.background_executor().spawn(async move {
            let listed = with_access(&http, &route, &source, None, |client| async move {
                client.organizations().await
            })
            .await
            .ok()?;
            listed
                .data
                .organizations
                .into_iter()
                .find(|summary| summary.organization_id == organization)
                .and_then(|summary| summary.name)
        }))
    }
}

/// One request with the sign-in's access token, and one silent refresh after a 401. A 401 to
/// the refreshed token is the sign-in refused ([`ControlError::SignInRefused`]), not its age.
async fn with_access<T, F, Fut>(
    http: &Arc<dyn HttpClient>,
    route: &str,
    source: &OAuthSource,
    organization: Option<&str>,
    request: F,
) -> Result<T, ControlError>
where
    F: Fn(ControlClient) -> Fut,
    Fut: std::future::Future<Output = Result<T, ControlError>>,
{
    let mut refreshed = false;
    loop {
        let token = source
            .token(Arc::new(AtomicBool::new(false)))
            .await
            .map_err(|no| {
                if no.passing {
                    ControlError::Unavailable {
                        status: None,
                        why: no.why,
                    }
                } else {
                    ControlError::Unauthenticated(None)
                }
            })?;
        let mut client = ControlClient::new(http.clone(), route, token.secret().to_owned())?;
        if let Some(organization) = organization {
            client = client.in_organization(organization);
        }
        let answer = request(client).await;
        match answer {
            Err(ControlError::Unauthenticated(_)) if !refreshed => {
                refreshed = true;
                source.note_refused(token.secret());
            }
            Err(ControlError::Unauthenticated(problem)) => {
                return Err(ControlError::SignInRefused(problem));
            }
            answer => return answer,
        }
    }
}

/// `state` as the person reads it: the first letter up, `_` as a space.
fn sentence_case(state: &str) -> String {
    let words = state.replace('_', " ");
    let mut chars = words.chars();
    match chars.next() {
        Some(first) => first.to_uppercase().chain(chars).collect(),
        None => "Unknown state".to_owned(),
    }
}

/// How long ago the RFC 3339 time `at` was, in words: "just now", "12 min ago", "3 h ago", or
/// the time as given when it does not parse.
fn ago(at: &str) -> String {
    let Ok(then) = chrono::DateTime::parse_from_rfc3339(at) else {
        return at.to_owned();
    };
    let seconds = (chrono::Utc::now() - then.with_timezone(&chrono::Utc)).num_seconds();
    match seconds {
        s if s < 60 => "just now".to_owned(),
        s if s < 3600 => format!("{} min ago", s / 60),
        s if s < 86_400 => format!("{} h ago", s / 3600),
        s => format!("{} d ago", s / 86_400),
    }
}

/// The keychain item of the sign-in to the control plane at `route`: one per route, as one
/// sign-in serves every organization of the person.
pub fn key(route: &str) -> String {
    format!("omnigraph-control:{route}")
}

/// Where the control plane at `route` describes itself (CP1.1: RFC 9728 metadata naming `route`
/// as its resource), at RFC 9728's place for it: the well-known path between the host and
/// `route`'s own path.
fn metadata_of(route: &url::Url) -> String {
    oauth_client::protected_resource_metadata(route).to_string()
}

/// Whether `resource`, as a control plane's metadata writes it, is `route` itself.
fn names_itself(resource: &str, route: &str) -> bool {
    resource.trim_end_matches('/') == route.trim_end_matches('/')
}

/// Whether the address `route` is a control plane by its own word: its protected-resource
/// metadata names `route` as the resource. Nothing else makes an address one: a server that is
/// down, or a site that is not Omnigraph's, says no such thing.
pub(crate) async fn is_control_plane(http: Arc<dyn HttpClient>, route: &str) -> bool {
    let Ok(at) = url::Url::parse(route) else {
        return false;
    };
    let metadata = metadata_of(&at);
    let clients = Clients::new(at, http.clone(), http);
    oauth_client::protected_resource(&clients, &metadata)
        .await
        .is_ok_and(|found| names_itself(&found.resource, route))
}

/// Reads the control plane's sign-in details (CP1.1: its protected-resource metadata, which names
/// itself as the resource) and its sign-in service's, through Studio's own client.
async fn discover(context: &SignInContext, route: &str) -> Result<Service, Refusal> {
    let at = url::Url::parse(route).map_err(|error| Refusal::lasting(error.to_string()))?;
    let metadata = metadata_of(&at);
    let clients = Clients::new(at, context.elsewhere.clone(), context.elsewhere.clone());
    let service = sign_in::discover(
        clients,
        metadata,
        context.identities.clone(),
        // Each request names its organization, so no token's must be any one.
        None,
    )
    .await?;
    if !names_itself(&service.resource.resource, route) {
        return Err(Refusal::lasting(format!(
            "The control plane at {} names another resource ({}), so Studio does not sign in there.",
            oauth_client::host_of(route),
            oauth_client::shown(&service.resource.resource)
        )));
    }
    Ok(service)
}

#[cfg(test)]
mod tests {
    use std::collections::{HashMap, HashSet};
    use std::sync::Mutex;
    use std::time::Duration;

    use base64::Engine as _;
    use base64::engine::general_purpose::URL_SAFE_NO_PAD;
    use futures::AsyncReadExt as _;
    use gpui::{Entity, TestAppContext};
    use http_client::http::Response;
    use http_client::{AsyncBody, FakeHttpClient};
    use oauth_client::ClientIdentities;
    use serde_json::{Value, json};

    use super::*;
    use crate::sign_in::{KeychainTurns, MemoryKeychain};

    const ROUTE: &str = "https://control.test";
    const ISSUER: &str = "https://id.test";
    const CLIENT: &str = "https://studio.test/client.json";
    /// The organization the person's consent names; they are a member of `OTHER` too.
    const ORG: &str = "org_1";
    const OTHER: &str = "org_2";

    /// The control plane and its sign-in service: codes and refresh tokens are single-use, and
    /// each refresh rotates. Its API scopes a request to the organization it names
    /// (`Omnigraph-Organization`), else the token's.
    #[derive(Default)]
    struct Served {
        codes: HashSet<String>,
        refresh: HashSet<String>,
        accepted: HashSet<String>,
        issued: u32,
        /// The resource the control plane's metadata names (`ROUTE` when empty).
        resource: String,
        /// The control plane predates `GET /v1/organizations`.
        no_organizations: bool,
        /// The API refuses every token of the sign-in, however fresh (an application it does not
        /// accept).
        refuses_sign_in: bool,
        /// The `type` of the 403 a data token request is refused with.
        token_refusal: Option<&'static str>,
        requests: Vec<String>,
        log: Vec<String>,
    }

    fn now() -> u64 {
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_secs()
    }

    fn jwt(claims: Value) -> String {
        format!(
            "{}.{}.sig",
            URL_SAFE_NO_PAD.encode(br#"{"alg":"RS256"}"#),
            URL_SAFE_NO_PAD.encode(claims.to_string())
        )
    }

    fn issue(served: &mut Served) -> Value {
        served.issued += 1;
        let access = jwt(json!({
            "iss": ISSUER, "aud": ROUTE, "client_id": CLIENT, "sub": "user_1",
            "org_id": ORG, "iat": now(), "exp": now() + 300, "n": served.issued,
        }));
        served.accepted.insert(access.clone());
        let refresh = format!("r{}", served.issued);
        served.refresh.insert(refresh.clone());
        json!({"token_type": "Bearer", "access_token": access, "expires_in": 300, "refresh_token": refresh})
    }

    fn meta() -> Value {
        json!({"provenance": "service_db", "assurance": "observed", "stale": false, "observed_at": "2026-11-05T00:00:00Z"})
    }

    /// The one cluster of `organization`.
    fn cluster(organization: &str) -> Value {
        let (id, name) = if organization == ORG {
            ("01C", "acme")
        } else {
            ("02C", "beta")
        };
        json!({
            "cluster_id": id, "name": name, "incarnation": "01I",
            "canonical_root": "s3://b/c", "binding": {"mode": "github", "repository": "acme/g"},
            "state": "ready", "cell": {"namespace": "ns", "cluster": "cell"},
            "created_by": "user_1", "created_at": "2026-11-01T00:00:00Z",
            "data_endpoint": format!("https://{name}.graphs.test"),
        })
    }

    fn answer(
        served: &mut Served,
        method: &str,
        url: &str,
        bearer: Option<String>,
        named: Option<String>,
        body: String,
    ) -> (u16, Value) {
        let form: HashMap<String, String> = url::form_urlencoded::parse(body.as_bytes())
            .map(|(k, v)| (k.into_owned(), v.into_owned()))
            .collect();
        let refused = json!({"type": "unauthenticated", "title": "Unauthenticated", "status": 401});
        let signed = bearer.is_some_and(|token| served.accepted.contains(&token));
        let organization = named.clone().unwrap_or_else(|| ORG.to_owned());
        match (method, url) {
            ("GET", u) if u == format!("{ROUTE}/.well-known/oauth-protected-resource") => {
                let resource = if served.resource.is_empty() {
                    ROUTE.to_owned()
                } else {
                    served.resource.clone()
                };
                (
                    200,
                    json!({"resource": resource, "authorization_servers": [ISSUER], "bearer_methods_supported": ["header"]}),
                )
            }
            ("GET", u) if u == format!("{ISSUER}/.well-known/oauth-authorization-server") => (
                200,
                json!({
                    "issuer": ISSUER, "authorization_endpoint": format!("{ISSUER}/authorize"),
                    "token_endpoint": format!("{ISSUER}/token"),
                    "code_challenge_methods_supported": ["S256"], "client_id_metadata_document_supported": true,
                }),
            ),
            ("POST", u) if u == format!("{ISSUER}/token") => {
                served.log.push(format!(
                    "token {} resource={}",
                    form["grant_type"],
                    form.get("resource").map_or("-", String::as_str)
                ));
                let granted = match form["grant_type"].as_str() {
                    "authorization_code" => served.codes.remove(&form["code"]),
                    _ => served.refresh.remove(&form["refresh_token"]),
                };
                if granted
                    && form.get("resource").map(String::as_str) == Some(ROUTE)
                    && form["client_id"] == CLIENT
                {
                    (200, issue(served))
                } else {
                    (400, json!({"error": "invalid_grant"}))
                }
            }
            _ if !signed => (401, refused),
            (_, u) if served.refuses_sign_in && u.starts_with(&format!("{ROUTE}/v1/")) => {
                served.log.push(format!("refused {u}"));
                (401, refused)
            }
            ("POST", u)
                if served.token_refusal.is_some()
                    && u.starts_with(&format!("{ROUTE}/v1/clusters/"))
                    && u.ends_with("/tokens") =>
            {
                let kind = served.token_refusal.unwrap_or_default();
                (403, json!({"type": kind, "title": kind, "status": 403}))
            }
            ("GET", u) if u == format!("{ROUTE}/v1/organizations") && served.no_organizations => (
                404,
                json!({"type": "not_found", "title": "Not Found", "status": 404}),
            ),
            ("GET", u) if u == format!("{ROUTE}/v1/organizations") => (
                200,
                json!({
                    "data": {"organizations": [
                        {"organization_id": ORG, "name": "Acme"},
                        {"organization_id": OTHER, "name": "Beta"},
                    ]},
                    "meta": meta(),
                }),
            ),
            ("GET", u) if u == format!("{ROUTE}/v1/clusters") => {
                served.log.push(format!("clusters in {organization}"));
                (
                    200,
                    json!({"data": {"clusters": [cluster(&organization)]}, "meta": meta()}),
                )
            }
            ("POST", u)
                if u.starts_with(&format!("{ROUTE}/v1/clusters/")) && u.ends_with("/tokens") =>
            {
                served
                    .log
                    .push(format!("data token in {organization} {body}"));
                let expires = (chrono::Utc::now() + chrono::Duration::seconds(900)).to_rfc3339();
                let cluster = cluster(&organization);
                // As the control plane answers: the token's cluster and incarnation in `meta`.
                let mut meta = meta();
                meta["cluster_id"] = cluster["cluster_id"].clone();
                meta["incarnation"] = cluster["incarnation"].clone();
                (
                    200,
                    json!({
                        "data": {"version": 2, "token": "data-token", "endpoint": cluster["data_endpoint"],
                                 "expires_at": expires, "kid": "k", "actor": "user_1"},
                        "meta": meta,
                    }),
                )
            }
            ("GET", u)
                if u.starts_with(&format!("{ROUTE}/v1/clusters/")) && u.ends_with("/status") =>
            {
                served.log.push(format!("status in {organization}"));
                (
                    200,
                    json!({
                        "data": {"cluster_id": "02C", "incarnation": "01I", "source": {}, "requested": null, "observed": null,
                                 "delivery": {"deployment_id": "d", "native_deployment_id": "n", "preview_id": "p",
                                              "delivery": "converged", "archive": "a", "first_attempt_deadline": "2026-11-05T00:00:00Z", "observation": {}}},
                        "meta": json!({"provenance": "service_db", "assurance": "observed", "stale": true, "observed_at": "2026-11-05T00:00:00Z"}),
                    }),
                )
            }
            ("GET", u) if u.starts_with(&format!("{ROUTE}/v1/clusters/")) => {
                served.log.push(format!("detail in {organization}"));
                let mut detail = cluster(&organization);
                detail["service_observation"] = json!({
                    "cluster_id": detail["cluster_id"], "incarnation": "01I", "lifecycle_provenance": "service_db",
                    "lifecycle_state": "ready", "latest_operation_id": null, "latest_operation_kind": null,
                    "latest_operation_state": null, "latest_operation_created_at": null, "deletion_id": null,
                    "undo_deadline": null, "cleanup_requires_zero_retention": null,
                    "health_provenance": "telemetry", "observed_at": null, "freshness": "fresh",
                    "serving_health": "ready", "backup": null, "observability_url": null,
                });
                (200, json!({"data": detail, "meta": meta()}))
            }
            _ => (404, json!({})),
        }
    }

    fn fake(served: Arc<Mutex<Served>>) -> Arc<dyn HttpClient> {
        FakeHttpClient::create(move |request| {
            let served = served.clone();
            async move {
                let method = request.method().to_string();
                let url = request.uri().to_string();
                let header = |name: &str| {
                    request
                        .headers()
                        .get(name)
                        .and_then(|v| v.to_str().ok())
                        .map(str::to_owned)
                };
                let bearer = header("authorization")
                    .and_then(|v| v.strip_prefix("Bearer ").map(str::to_owned));
                let named = header(control_client::ORGANIZATION_HEADER);
                let mut body = String::new();
                request.into_body().read_to_string(&mut body).await?;
                let (status, page) = {
                    let mut served = served.lock().unwrap();
                    served.requests.push(format!("{method} {url}"));
                    answer(&mut served, &method, &url, bearer, named, body)
                };
                Ok(Response::builder()
                    .status(status)
                    .body(AsyncBody::from(page.to_string()))?)
            }
        })
    }

    fn context(served: &Arc<Mutex<Served>>, keychain: Arc<MemoryKeychain>) -> SignInContext {
        SignInContext {
            elsewhere: fake(served.clone()),
            keychain,
            turns: KeychainTurns::default(),
            identities: ClientIdentities {
                metadata_document: Some(CLIENT.into()),
                registered: Vec::new(),
                development: None,
            },
        }
    }

    fn plane(context: SignInContext, cx: &mut TestAppContext) -> Entity<ControlPlane> {
        cx.new(|cx| ControlPlane::new(ROUTE.into(), Some(context), cx))
    }

    /// A plane whose keychain holds a sign-in that `served` honours: launch takes it up.
    fn kept(
        served: &Arc<Mutex<Served>>,
        cx: &mut TestAppContext,
    ) -> (Entity<ControlPlane>, Arc<MemoryKeychain>) {
        served.lock().unwrap().refresh.insert("kept".into());
        let keychain = Arc::new(MemoryKeychain::default());
        keychain
            .items
            .lock()
            .unwrap()
            .insert(key(ROUTE), ("user_1".into(), b"kept".to_vec()));
        let plane = plane(context(served, keychain.clone()), cx);
        until(cx, "the kept sign-in", |cx| signed_in(&plane, cx));
        (plane, keychain)
    }

    fn until(cx: &mut TestAppContext, what: &str, done: impl Fn(&mut TestAppContext) -> bool) {
        for _ in 0..400 {
            cx.run_until_parked();
            if done(cx) {
                return;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        panic!("timed out waiting for {what}");
    }

    /// Plays the browser: checks what Studio asked for, and returns to its listener.
    fn approve(served: &Arc<Mutex<Served>>, opened: &str) -> std::thread::JoinHandle<()> {
        let opened = url::Url::parse(opened).unwrap();
        let query: HashMap<String, String> = opened.query_pairs().into_owned().collect();
        assert_eq!(query["client_id"], CLIENT);
        assert_eq!(query["resource"], ROUTE);
        assert_eq!(query["code_challenge_method"], "S256");
        // No organization is asked for: every request names its own.
        assert!(!query.contains_key("prompt"));
        served.lock().unwrap().codes.insert("c1".into());
        let callback = url::Url::parse(&query["redirect_uri"]).unwrap();
        let path = format!("/callback?code=c1&state={}&iss={ISSUER}", query["state"]);
        let port = callback.port().unwrap();
        std::thread::spawn(move || {
            use std::io::{Read as _, Write as _};
            let mut stream = std::net::TcpStream::connect(("127.0.0.1", port)).unwrap();
            write!(stream, "GET {path} HTTP/1.1\r\nhost: 127.0.0.1\r\n\r\n").unwrap();
            let mut page = String::new();
            stream.read_to_string(&mut page).ok();
        })
    }

    fn signed_in(plane: &Entity<ControlPlane>, cx: &mut TestAppContext) -> bool {
        plane.read_with(cx, |p, _| {
            matches!(p.sign_in_state(), SignIn::SignedIn { .. })
        })
    }

    fn listed(plane: &Entity<ControlPlane>, cx: &mut TestAppContext) -> bool {
        plane.read_with(cx, |p, _| {
            [ORG, OTHER]
                .iter()
                .all(|org| matches!(p.listing(org), Some(Listing::Listed(_))))
        })
    }

    #[gpui::test]
    fn nothing_is_sent_to_the_control_plane_before_a_sign_in(cx: &mut TestAppContext) {
        cx.executor().allow_parking();
        let served = Arc::new(Mutex::new(Served::default()));
        let plane = plane(context(&served, Arc::new(MemoryKeychain::default())), cx);
        cx.run_until_parked();
        plane.update(cx, |p, cx| p.read_clusters(cx));
        cx.run_until_parked();
        assert!(served.lock().unwrap().requests.is_empty());
        plane.read_with(cx, |p, _| {
            assert!(matches!(
                p.sign_in_state(),
                SignIn::Offered { why: None, .. }
            ));
            assert_eq!(p.organizations(), None);
        });
    }

    /// One sign-in lists every organization of the person, each with its own clusters: the
    /// token's consent names one, and each request names the organization it reads.
    #[gpui::test]
    fn one_sign_in_lists_every_organization_and_its_clusters(cx: &mut TestAppContext) {
        cx.executor().allow_parking();
        let served = Arc::new(Mutex::new(Served::default()));
        let keychain = Arc::new(MemoryKeychain::default());
        let plane = plane(context(&served, keychain.clone()), cx);
        plane.update(cx, |p, cx| p.sign_in(cx));
        until(cx, "the browser", |cx| cx.opened_url().is_some());
        let browser = approve(&served, &cx.opened_url().unwrap());
        until(cx, "the sign-in", |cx| signed_in(&plane, cx));
        browser.join().unwrap();
        let item = keychain.items.lock().unwrap().get(&key(ROUTE)).cloned();
        assert_eq!(item, Some(("user_1".into(), b"r1".to_vec())));

        plane.update(cx, |p, cx| p.read_clusters(cx));
        until(cx, "both lists", |cx| listed(&plane, cx));
        plane.read_with(cx, |p, _| {
            let Some(Organizations::Listed(organizations)) = p.organizations() else {
                unreachable!()
            };
            let names: Vec<_> = organizations.iter().map(|o| o.name.clone()).collect();
            assert_eq!(names, [Some("Acme".into()), Some("Beta".into())]);
            let name_in = |org: &str| {
                let Some(Listing::Listed(listed)) = p.listing(org) else {
                    unreachable!()
                };
                listed.data.clusters[0].name.clone()
            };
            assert_eq!(name_in(ORG), "acme");
            assert_eq!(name_in(OTHER), "beta");
        });
        let log = served.lock().unwrap().log.clone();
        assert!(log.contains(&format!("clusters in {ORG}")));
        assert!(log.contains(&format!("clusters in {OTHER}")));

        plane.update(cx, |p, cx| p.forget_clusters(cx));
        plane.read_with(cx, |p, _| {
            assert_eq!(p.organizations(), None);
            assert_eq!(p.listing(ORG), None);
        });
    }

    /// Against a control plane that does not list organizations yet, the one the token's
    /// consent names is listed, as before.
    #[gpui::test]
    fn an_older_control_plane_lists_the_tokens_organization(cx: &mut TestAppContext) {
        cx.executor().allow_parking();
        let served = Arc::new(Mutex::new(Served {
            no_organizations: true,
            ..Default::default()
        }));
        let (plane, _) = kept(&served, cx);
        plane.update(cx, |p, cx| p.read_clusters(cx));
        until(cx, "the list", |cx| {
            plane.read_with(cx, |p, _| {
                matches!(p.listing(ORG), Some(Listing::Listed(_)))
            })
        });
        plane.read_with(cx, |p, _| {
            let Some(Organizations::Listed(organizations)) = p.organizations() else {
                unreachable!()
            };
            assert_eq!(organizations.len(), 1);
            assert_eq!(organizations[0].organization_id, ORG);
            assert_eq!(organizations[0].name, None);
        });
    }

    #[gpui::test]
    fn a_control_plane_naming_another_resource_is_not_signed_in_to(cx: &mut TestAppContext) {
        cx.executor().allow_parking();
        let served = Arc::new(Mutex::new(Served {
            resource: "https://elsewhere.test".into(),
            ..Default::default()
        }));
        let plane = plane(context(&served, Arc::new(MemoryKeychain::default())), cx);
        plane.update(cx, |p, cx| p.sign_in(cx));
        until(cx, "the refusal", |cx| {
            plane.read_with(cx, |p, _| {
                matches!(p.sign_in_state(), SignIn::Unavailable(_))
            })
        });
        assert!(cx.opened_url().is_none());
    }

    /// What reopens a window on one of its clusters waits for the launch's read of the keychain
    /// item, so the cluster is asked for the plane's token and not for a sign-in of its own:
    /// the wait ends with the sign-in held when one was kept, and at once when the read is over,
    /// when nothing was kept, and for a plane that cannot sign in here.
    #[gpui::test]
    fn the_read_of_a_kept_sign_in_can_be_waited_for(cx: &mut TestAppContext) {
        cx.executor().allow_parking();
        let served = Arc::new(Mutex::new(Served::default()));
        // Whether a wait for `plane`'s read, begun now, has ended.
        let waited = |plane: &Entity<ControlPlane>, cx: &mut TestAppContext| {
            let ended = Arc::new(AtomicBool::new(false));
            let read = plane.update(cx, |p, _| p.when_kept_read());
            let flag = ended.clone();
            cx.foreground_executor()
                .spawn(async move {
                    read.await;
                    flag.store(true, std::sync::atomic::Ordering::SeqCst);
                })
                .detach();
            ended
        };
        let over = |ended: &Arc<AtomicBool>| ended.load(std::sync::atomic::Ordering::SeqCst);

        let keychain = Arc::new(MemoryKeychain::default());
        keychain
            .items
            .lock()
            .unwrap()
            .insert(key(ROUTE), ("user_1".into(), b"kept".to_vec()));
        let held = plane(context(&served, keychain), cx);
        assert!(!held.read_with(cx, |p, _| p.kept_read()));
        let ended = waited(&held, cx);
        until(cx, "the read of the kept item", |_| over(&ended));
        assert!(held.read_with(cx, |p, _| p.kept_read() && p.holds_sign_in()));
        // Over: a later wait does not wait.
        let again = waited(&held, cx);
        cx.run_until_parked();
        assert!(over(&again));

        // Nothing kept: the wait ends with no sign-in held.
        let empty = plane(context(&served, Arc::new(MemoryKeychain::default())), cx);
        let ended = waited(&empty, cx);
        until(cx, "the read of no item", |_| over(&ended));
        assert!(empty.read_with(cx, |p, _| p.kept_read() && !p.holds_sign_in()));
        // A plane that cannot sign in here reads nothing.
        let unable = cx.new(|cx| ControlPlane::new(ROUTE.into(), None, cx));
        assert!(unable.read_with(cx, |p, _| p.kept_read()));
    }

    #[gpui::test]
    fn a_kept_sign_in_lists_after_a_silent_refresh(cx: &mut TestAppContext) {
        cx.executor().allow_parking();
        let served = Arc::new(Mutex::new(Served::default()));
        let (plane, keychain) = kept(&served, cx);
        plane.update(cx, |p, cx| p.read_clusters(cx));
        until(cx, "both lists", |cx| listed(&plane, cx));
        // The kept token was rotated, and the keychain holds the new one.
        let item = keychain.items.lock().unwrap().get(&key(ROUTE)).cloned();
        assert_eq!(item, Some(("user_1".into(), b"r1".to_vec())));
    }

    /// A kept sign-in the service no longer honours (its refresh refused) signs the plane out,
    /// offering a sign-in that says why, rather than keeping "Signed in" over a list that cannot
    /// be read (spec 029).
    #[gpui::test]
    fn a_kept_sign_in_the_service_ended_offers_a_sign_in(cx: &mut TestAppContext) {
        cx.executor().allow_parking();
        let served = Arc::new(Mutex::new(Served::default()));
        let (plane, _) = kept(&served, cx);
        // The service forgot the grant.
        served.lock().unwrap().refresh.clear();
        plane.update(cx, |p, cx| p.read_clusters(cx));
        until(cx, "the sign-in to end", |cx| {
            plane.read_with(cx, |p, _| {
                matches!(p.sign_in_state(), SignIn::Offered { .. })
            })
        });
        plane.read_with(cx, |p, _| {
            assert!(!p.holds_sign_in());
            assert_eq!(p.organizations(), None);
            let SignIn::Offered { why, .. } = p.sign_in_state() else {
                unreachable!()
            };
            assert!(
                why.as_deref()
                    .is_some_and(|why| why.ends_with("ended. Sign in again."))
            );
        });
    }

    /// A sign-in whose fresh token the control plane still refuses is a refusal, not an expiry:
    /// the plane keeps the sign-in and says it was refused, rather than offering the same
    /// sign-in, which would end the same way. One silent refresh, never a loop.
    #[gpui::test]
    fn a_sign_in_the_control_plane_refuses_is_said_to_be_refused(cx: &mut TestAppContext) {
        cx.executor().allow_parking();
        let served = Arc::new(Mutex::new(Served::default()));
        let (plane, _) = kept(&served, cx);
        served.lock().unwrap().refuses_sign_in = true;
        plane.update(cx, |p, cx| p.read_clusters(cx));
        until(cx, "the list to fail", |cx| {
            plane.read_with(cx, |p, _| {
                matches!(p.organizations(), Some(Organizations::Failed(_)))
            })
        });
        plane.read_with(cx, |p, _| {
            let Some(Organizations::Failed(error)) = p.organizations() else {
                unreachable!()
            };
            assert!(matches!(error, ControlError::SignInRefused(_)), "{error:?}");
            assert_eq!(error.remedy(), control_client::Remedy::AnotherAccount);
            assert!(p.holds_sign_in());
        });
        // Asked once, and once more with the refreshed token: then it stops. The 401 names the
        // token the plane sent, so it is that token the sign-in drops and refreshes.
        let served = served.lock().unwrap();
        let asked = served
            .log
            .iter()
            .filter(|line| line.starts_with("refused"))
            .count();
        assert_eq!(asked, 2, "{:?}", served.log);
        let first = served
            .log
            .iter()
            .position(|l| l.starts_with("refused"))
            .unwrap();
        let refreshes = served.log[first..]
            .iter()
            .filter(|l| l.starts_with("token refresh_token"))
            .count();
        assert_eq!(refreshes, 1, "refreshed between the two: {:?}", served.log);
    }

    /// The control plane's refusal of a data token reaches the connection as it came, with who
    /// can end it: an operator's setting is not said to be the organization's admin's.
    #[gpui::test]
    fn a_refused_data_token_keeps_the_control_planes_reason(cx: &mut TestAppContext) {
        use crate::control_token::ControlTokenSource;
        cx.executor().allow_parking();
        let served = Arc::new(Mutex::new(Served::default()));
        let (plane, _) = kept(&served, cx);
        served.lock().unwrap().token_refusal = Some("cluster_admission_missing");
        let handle = plane.read_with(cx, |p, _| p.handle()).unwrap();
        let source = ControlTokenSource::of_plane(
            ORG.into(),
            handle,
            "01C".into(),
            "01I".into(),
            "https://acme.graphs.test".into(),
        );
        let refused = smol::block_on(source.token(Arc::default())).unwrap_err();
        let refusal = refused.refusal.expect("the control plane's refusal");
        assert_eq!(refusal.remedy(), control_client::Remedy::PlaneOperator);
        assert!(!refused.passing);
    }

    /// A sign-in that ends while a cluster asks for its token says so, with the remedy that
    /// ends it (sign in), never a refusal left for the page to guess at.
    #[gpui::test]
    fn a_sign_in_that_ends_asks_for_a_sign_in(cx: &mut TestAppContext) {
        use crate::control_token::ControlTokenSource;
        cx.executor().allow_parking();
        let served = Arc::new(Mutex::new(Served::default()));
        let (plane, _) = kept(&served, cx);
        served.lock().unwrap().refresh.clear();
        let handle = plane.read_with(cx, |p, _| p.handle()).unwrap();
        let source = ControlTokenSource::of_plane(
            ORG.into(),
            handle,
            "01C".into(),
            "01I".into(),
            "https://acme.graphs.test".into(),
        );
        let refused = smol::block_on(source.token(Arc::default())).unwrap_err();
        let cause = refused
            .refusal
            .expect("the cause, as the control plane's error");
        assert_eq!(cause.remedy(), control_client::Remedy::SignIn);
        assert!(!refused.passing);
    }

    /// A cluster in another organization than the consent's gets its data token there: the
    /// request names the cluster's organization.
    #[gpui::test]
    fn a_data_token_is_asked_for_in_the_targets_organization(cx: &mut TestAppContext) {
        use crate::control_token::ControlTokenSource;
        cx.executor().allow_parking();
        let served = Arc::new(Mutex::new(Served::default()));
        let (plane, _) = kept(&served, cx);
        let handle = plane.read_with(cx, |p, _| p.handle()).unwrap();
        let source = ControlTokenSource::of_plane(
            OTHER.into(),
            handle.clone(),
            "02C".into(),
            "01I".into(),
            "https://beta.graphs.test".into(),
        );
        // Signed in, the plane's token is not held back for the cluster's own sign-in.
        assert!(!source.waits_for_server_sign_in());
        let token = smol::block_on(source.token(Arc::default())).unwrap();
        assert_eq!(token.lease().unwrap().holder, "user_1");
        assert_eq!(token.into_string(), "data-token");
        assert!(
            served
                .lock()
                .unwrap()
                .log
                .contains(&format!(r#"data token in {OTHER} {{"version":2}}"#))
        );

        // A token for another endpoint than the cluster's is dropped.
        let elsewhere = ControlTokenSource::of_plane(
            OTHER.into(),
            handle.clone(),
            "02C".into(),
            "01I".into(),
            "https://other.graphs.test".into(),
        );
        let refused = smol::block_on(elsewhere.token(Arc::default())).unwrap_err();
        assert!(refused.why.contains("another address"), "{}", refused.why);

        // A shared endpoint cannot distinguish two clusters that name the same incarnation.
        let other_cluster = ControlTokenSource::of_plane(
            OTHER.into(),
            handle.clone(),
            "another".into(),
            "01I".into(),
            "https://beta.graphs.test".into(),
        );
        let refused = smol::block_on(other_cluster.token(Arc::default())).unwrap_err();
        assert!(refused.why.contains("different cluster"), "{}", refused.why);

        // So is a token for another incarnation: the cluster deleted and made again under its
        // id is not the one a saved window or the graph list named. Without the check the
        // source hands out its token.
        let remade = ControlTokenSource::of_plane(
            OTHER.into(),
            handle.clone(),
            "02C".into(),
            "00I".into(),
            "https://beta.graphs.test".into(),
        );
        let refused = smol::block_on(remade.token(Arc::default())).unwrap_err();
        assert!(refused.why.contains("made again"), "{}", refused.why);
        assert!(!refused.passing);

        // Refused by the cluster, the next is not asked for within the minute.
        source.note_refused("data-token");
        let paused = smol::block_on(source.token(Arc::default())).unwrap_err();
        assert!(paused.passing);

        // Signed out, the control plane gives no token, and nothing is held back for the
        // cluster's own sign-in.
        plane.update(cx, |p, cx| p.sign_out(cx));
        cx.run_until_parked();
        let refused = smol::block_on(source.token(Arc::default())).unwrap_err();
        assert!(refused.why.contains("Sign in"), "{}", refused.why);
        assert!(!source.waits_for_server_sign_in());
    }

    /// The data connection and any link response it may still receive belong to the same
    /// Studio sign-in. A different sign-in on the plane invalidates both, even on one route.
    #[gpui::test]
    async fn a_plane_connection_and_link_follow_the_sign_in_that_opened_them(
        cx: &mut TestAppContext,
    ) {
        cx.executor().allow_parking();
        let served = Arc::new(Mutex::new(Served::default()));
        let (plane, _) = kept(&served, cx);
        let read = |cx: &mut TestAppContext| {
            plane
                .read_with(cx, |p, cx| p.read_cluster(OTHER, "02C", cx))
                .unwrap()
        };
        let first = read(cx).await;
        let detail = plane
            .read_with(cx, |p, _| first.into_current(p))
            .unwrap()
            .unwrap();
        let (registry, _) = cx.update(crate::ConnectionRegistry::init_for_tests);
        let data = registry
            .update(cx, |r, cx| {
                r.open_cluster(&plane, OTHER, &detail.data.cluster, cx)
            })
            .unwrap();
        data.update(cx, |c, cx| c.connect(cx));
        until(cx, "the plane's data token", |cx| {
            data.read_with(cx, |c, _| c.has_token())
        });

        let stale = read(cx).await;
        let (other, _) = kept(&served, cx);
        let other_source = other.read_with(cx, |p, _| p.oauth.clone()).unwrap();
        plane.update(cx, |p, cx| p.hold(Some(other_source), cx));
        assert!(plane.read_with(cx, |p, _| stale.into_current(p)).is_none());
        cx.run_until_parked();
        plane.update(cx, |p, cx| p.sign_out(cx));
        cx.run_until_parked();
        data.update(cx, |c, cx| {
            assert!(
                !c.has_token(),
                "the previous account's bearer survived sign-out"
            );
            assert!(
                !c.asks_token(),
                "a managed link must use the plane for sign-in"
            );
            c.set_token(Some("typed".into()), cx);
            assert!(!c.has_token());
        });
    }

    #[gpui::test]
    fn a_clusters_card_reads_its_state_in_its_organization(cx: &mut TestAppContext) {
        cx.executor().allow_parking();
        let served = Arc::new(Mutex::new(Served::default()));
        let unsigned = plane(context(&served, Arc::new(MemoryKeychain::default())), cx);
        cx.run_until_parked();
        assert!(
            cx.update(|cx| ControlPlane::card(&unsigned, Some(OTHER.into()), "02C".into(), cx))
                .is_none()
        );
        assert!(served.lock().unwrap().requests.is_empty());

        let (plane, _) = kept(&served, cx);
        let card = cx
            .update(|cx| ControlPlane::card(&plane, Some(OTHER.into()), "02C".into(), cx))
            .unwrap();
        until(cx, "the card", |cx| {
            card.read_with(cx, |card, _| card.lines().len() == 2)
        });
        let lines = card.read_with(cx, |card, _| card.lines());
        assert_eq!(lines[0], "beta · Ready");
        assert!(
            lines[1].starts_with("Latest deployment converged · observed "),
            "{}",
            lines[1]
        );
        assert!(
            lines[1].ends_with("(as of 2026-11-05T00:00:00Z)"),
            "{}",
            lines[1]
        );
        let log = served.lock().unwrap().log.clone();
        assert!(log.contains(&format!("detail in {OTHER}")));
        assert!(log.contains(&format!("status in {OTHER}")));
    }

    #[gpui::test]
    fn signing_out_forgets_the_sign_in_and_the_lists(cx: &mut TestAppContext) {
        cx.executor().allow_parking();
        let served = Arc::new(Mutex::new(Served::default()));
        let (plane, keychain) = kept(&served, cx);
        plane.update(cx, |p, cx| p.read_clusters(cx));
        until(cx, "both lists", |cx| listed(&plane, cx));
        plane.update(cx, |p, cx| p.sign_out(cx));
        until(cx, "the item deleted", |_| {
            keychain.items.lock().unwrap().is_empty()
        });
        plane.read_with(cx, |p, _| {
            assert!(!p.holds_sign_in());
            assert_eq!(p.organizations(), None);
            assert_eq!(p.listing(ORG), None);
        });
        let before = served.lock().unwrap().requests.len();
        plane.update(cx, |p, cx| p.read_clusters(cx));
        cx.run_until_parked();
        assert_eq!(served.lock().unwrap().requests.len(), before);
        assert_eq!(plane.read_with(cx, |p, _| p.keychain()), Kept::Nothing);
    }

    /// A sign-out the keychain would not delete is said once the ending knows, as the next
    /// launch reads the item back; a sign-in taken after answers for the item itself. Before,
    /// the plane dropped what its ending learned, and said nothing of the item.
    #[gpui::test]
    fn a_sign_out_the_keychain_would_not_delete_is_said(cx: &mut TestAppContext) {
        cx.executor().allow_parking();
        let served = Arc::new(Mutex::new(Served::default()));
        let (plane, keychain) = kept(&served, cx);
        assert_eq!(plane.read_with(cx, |p, _| p.keychain()), Kept::This);
        keychain
            .refuses_deletes
            .store(true, std::sync::atomic::Ordering::SeqCst);
        plane.update(cx, |p, cx| p.sign_out(cx));
        until(cx, "the ending's answer", |cx| {
            matches!(plane.read_with(cx, |p, _| p.keychain()), Kept::Left(_))
        });
        assert_eq!(
            plane.read_with(cx, |p, _| p.keychain()),
            Kept::Left("the keychain refused".into())
        );
        assert!(!plane.read_with(cx, |p, _| p.holds_sign_in()));
    }
}
