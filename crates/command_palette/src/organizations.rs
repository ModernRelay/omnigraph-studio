//! The control planes' organizations and clusters in Studio's words (spec 021): Omnigraph
//! Cloud, and any other Studio holds (spec 053). One sign-in each serves every organization the
//! person is a member of. What a cluster's row shows, what a plane's sign-in and a failed read
//! say, and the CLI commands offered beside them, which the Graphs scope's By cluster shows and
//! Settings › Omnigraph Cloud words its sign-in with. Nothing here draws them.

use control_client::{ClusterView, ControlError};
use graph_store::ControlPlane;
use graph_store::operator_file::ManagedTarget;

/// How a cluster of the list is shown (spec 021, Listing clusters).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ClusterRow {
    pub name: String,
    pub meta: String,
    /// Shown dimmed: it has no data endpoint, so there is nothing to open.
    pub dimmed: bool,
    /// Clicking it opens the cluster from its control plane: it has a data endpoint.
    pub opens: bool,
    /// The operator file's managed target that names it: the same cluster, one candidate.
    pub target: Option<String>,
}

/// The CLI command that makes `cluster` a target, for using it from the CLI too (constitution
/// VI). Studio needs none to open it or to reopen it.
fn add_command(cluster: &ClusterView) -> String {
    format!(
        "omnigraph target add {} --cluster {}",
        cluster.name, cluster.cluster_id
    )
}

/// The row for `cluster`, listed in `organization` of the control plane at `route`, given the
/// operator file's managed targets: one names it when it names that whole identity.
pub fn cluster_row(
    cluster: &ClusterView,
    managed: &[ManagedTarget],
    route: &str,
    organization: &str,
) -> ClusterRow {
    let target = managed.iter().find(|target| {
        graph_store::control_plane::same_route(&target.cluster.route, route)
            && target.cluster.organization == organization
            && target.cluster.cluster_id == cluster.cluster_id
            && target.cluster.incarnation == cluster.incarnation
    });
    let state = state_label(&cluster.state);
    let opens = cluster.data_endpoint.is_some();
    let meta = match (target, opens) {
        (Some(target), _) => format!("Operator file target {} · {state}", target.name),
        (None, true) => state.to_owned(),
        (None, false) if cluster.state == "provisioning" => "Provisioning".to_owned(),
        (None, false) => format!("No data endpoint · {state}"),
    };
    ClusterRow {
        name: cluster.name.clone(),
        meta,
        dimmed: !opens,
        opens,
        target: target.map(|target| target.name.clone()),
    }
}

/// The CLI command that creates a cluster, for an organization with none (constitution VI):
/// Studio creates none itself (spec 022). `<NAME>` is the person's to fill, and so is the
/// `--profile` that picks the organization, which the CLI would otherwise take from its default.
pub fn create_command() -> String {
    "omnigraph cluster create <NAME> --profile <PROFILE>".to_owned()
}

/// What a sign-in that could not start says, with the control plane called by its name: the
/// reason is worded for any server (`oauth_client`), and here the server is Omnigraph Cloud, or
/// another control plane.
pub fn plane_words(why: &str, cloud: bool) -> String {
    let (capital, lower) = if cloud {
        ("Omnigraph Cloud", "Omnigraph Cloud")
    } else {
        ("The control plane", "the control plane")
    };
    why.replace("The server", capital)
        .replace("the server", lower)
}

/// What "No clusters" says: how a cluster is made, beside the command that makes it. Cloud's copy
/// states the fact and the action, never a pitch (spec 047, Copy).
pub const NO_CLUSTERS: &str = "This organization has no clusters. A member whose role \
     allows it creates one with the Omnigraph CLI. Then Refresh.";

/// What a sign-in in no organization says: where the waitlist is offered (`waitlist::offered`,
/// the same rule as its links), that Omnigraph Cloud is in private preview and how invitations
/// are given (spec 047); on any other plane or address, to ask an owner.
pub fn no_organizations(plane: &ControlPlane, account: &str) -> String {
    if crate::waitlist::offered(plane) {
        format!(
            "Signed in as {account}. No organization has you as a member yet. Omnigraph Cloud is \
             in private preview. An owner of an organization can invite you, and invitations go \
             out from the waitlist."
        )
    } else {
        format!(
            "You are signed in as {account}, but no organization has you as a member. Ask an \
             owner of one to invite you, then Refresh."
        )
    }
}

/// A cluster's `state` as the person reads it: the first letter up, `_` as a space.
fn state_label(state: &str) -> String {
    let words = state.replace('_', " ");
    let mut chars = words.chars();
    match chars.next() {
        Some(first) => first.to_uppercase().chain(chars).collect(),
        None => "Unknown state".to_owned(),
    }
}

/// What a failed read says, in the organization's words (spec 021, Errors).
pub fn failure(error: &ControlError, organization: &str) -> String {
    match error {
        ControlError::Unauthenticated(_) => "Sign in needed".to_owned(),
        ControlError::Forbidden(problem) => {
            let detail = problem
                .as_ref()
                .and_then(|problem| problem.detail.as_deref())
                .map(|detail| format!(": {detail}"))
                .unwrap_or_default();
            format!("Your role in {organization} does not allow this{detail}")
        }
        ControlError::Unavailable { .. } => "Control plane unreachable".to_owned(),
        other => other.to_string(),
    }
}

/// What a control plane is called in the sidebar: Omnigraph Cloud, or its host.
pub fn plane_name(route: &str, cloud: bool) -> String {
    graph_store::control_plane::plane_name(route, cloud)
}

/// "1 purged cluster not shown", "5 purged clusters not shown".
pub fn purged_note(purged: usize) -> String {
    match purged {
        1 => "1 purged cluster not shown".to_owned(),
        n => format!("{n} purged clusters not shown"),
    }
}

/// Whether `cluster` was purged: deleted for good, with nothing to open or undo.
pub fn is_purged(cluster: &ClusterView) -> bool {
    cluster.state == "purged"
}

pub fn oauth_host(route: &str) -> String {
    url::Url::parse(route)
        .ok()
        .and_then(|url| url.host_str().map(str::to_owned))
        .unwrap_or_else(|| route.to_owned())
}

/// The CLI commands that manage `cluster`, each with its label and key (constitution VI): through
/// the operator file's target that names it, or, without one, the target `add_command` keeps it
/// as, by its name. Placeholders in angle brackets are the person's to fill.
///
/// `revision`, the source revision the control plane last took for the cluster, when Studio has
/// read it: push expects it and plan reads it, in place of the placeholder.
pub fn commands(
    cluster: &ClusterView,
    target: Option<&str>,
    revision: Option<&str>,
) -> Vec<(&'static str, &'static str, String)> {
    let named = target.unwrap_or(&cluster.name);
    let revision = revision.unwrap_or("<REVISION>");
    let mut commands = Vec::new();
    if target.is_none() {
        commands.push(("Keep as target", "add", add_command(cluster)));
    }
    let cli = |rest: String| format!("omnigraph cluster {rest} --target {named}");
    commands.extend([
        ("Status", "status", cli("status".to_owned())),
        ("History", "history", cli("history".to_owned())),
        (
            "Push",
            "push",
            cli(format!(
                "push --config <DIR> --expected-revision {revision} --message \"<MESSAGE>\""
            )),
        ),
        ("Plan", "plan", cli(format!("plan --rev {revision}"))),
        ("Apply", "apply", cli("apply --plan <PLAN>".to_owned())),
        (
            "Delete",
            "delete",
            cli(format!("delete --incarnation {}", cluster.incarnation)),
        ),
    ]);
    commands
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    fn cluster(state: &str, endpoint: Option<&str>) -> ClusterView {
        let mut value = json!({
            "cluster_id": "01C", "name": "acme", "incarnation": "01I",
            "canonical_root": "s3://b/c", "binding": {"mode": "github", "repository": "a/g"},
            "state": state, "cell": {"namespace": "ns", "cluster": "cell"},
            "created_by": "u", "created_at": "2026-11-01T00:00:00Z",
        });
        if let Some(endpoint) = endpoint {
            value["data_endpoint"] = json!(endpoint);
        }
        serde_json::from_value(value).unwrap()
    }

    fn target(name: &str, profile: &str, cluster: &str, incarnation: &str) -> ManagedTarget {
        ManagedTarget {
            name: name.into(),
            profile: profile.into(),
            cluster: graph_store::ClusterIdentity {
                route: "https://control.test".into(),
                organization: "org_1".into(),
                cluster_id: cluster.into(),
                incarnation: incarnation.into(),
            },
            endpoint: None,
            default_graph: None,
        }
    }

    #[test]
    fn each_cluster_is_shown_as_the_spec_says() {
        let ready = cluster("ready", Some("https://acme.test"));
        let targets = [target("prod", "work", "01C", "01I")];
        assert_eq!(
            cluster_row(&ready, &targets, "https://control.test", "org_1"),
            ClusterRow {
                name: "acme".into(),
                meta: "Operator file target prod · Ready".into(),
                dimmed: false,
                opens: true,
                target: Some("prod".into()),
            }
        );
        // The same cluster id in another organization is another cluster.
        let mut elsewhere = target("prod", "work", "01C", "01I");
        elsewhere.cluster.organization = "org_2".into();
        assert_eq!(
            cluster_row(&ready, &[elsewhere], "https://control.test", "org_1").meta,
            "Ready"
        );
        // Another incarnation of the same cluster is not the target's.
        let other = [target("prod", "work", "01C", "01OLD")];
        assert_eq!(
            cluster_row(&ready, &other, "https://control.test", "org_1").meta,
            "Ready"
        );
        assert!(cluster_row(&ready, &other, "https://control.test", "org_1").opens);
        assert_eq!(
            add_command(&ready),
            "omnigraph target add acme --cluster 01C"
        );
        assert_eq!(
            cluster_row(
                &cluster("provisioning", None),
                &[],
                "https://control.test",
                "org_1"
            ),
            ClusterRow {
                name: "acme".into(),
                meta: "Provisioning".into(),
                dimmed: true,
                opens: false,
                target: None,
            }
        );
        let off = cluster_row(
            &cluster("data_access_off", None),
            &[],
            "https://control.test",
            "org_1",
        );
        assert_eq!(off.meta, "No data endpoint · Data access off");
        assert!(off.dimmed);
    }

    #[test]
    fn a_purged_cluster_is_counted_not_listed() {
        assert!(is_purged(&cluster("purged", None)));
        assert!(!is_purged(&cluster("ready", Some("https://acme.test"))));
    }

    #[test]
    fn a_failure_is_said_in_the_organizations_words() {
        let forbidden = ControlError::Forbidden(Some(control_client::Problem {
            r#type: "scope_missing".into(),
            title: "Forbidden".into(),
            status: 403,
            detail: Some("needs cluster_read".into()),
            details_withheld: None,
        }));
        assert_eq!(
            failure(&forbidden, "org_1"),
            "Your role in org_1 does not allow this: needs cluster_read"
        );
        assert_eq!(
            failure(&ControlError::Unauthenticated(None), "org_1"),
            "Sign in needed"
        );
        assert_eq!(
            failure(
                &ControlError::Unavailable {
                    status: Some(503),
                    why: "x".into()
                },
                "org_1"
            ),
            "Control plane unreachable"
        );
    }

    /// A cluster a target names is managed through that target; one no target names first gets
    /// the command that keeps it as one.
    #[test]
    fn each_command_names_the_clusters_target() {
        let cluster: ClusterView = serde_json::from_value(serde_json::json!({
            "cluster_id": "01C", "name": "acme", "incarnation": "01I",
            "canonical_root": "s3://b/c", "binding": {"mode": "github", "repository": "a/g"},
            "state": "ready", "cell": {"namespace": "ns", "cluster": "cell"},
            "created_by": "u", "created_at": "2026-11-01T00:00:00Z",
        }))
        .unwrap();
        let targeted = commands(&cluster, Some("prod"), None);
        assert_eq!(
            targeted.iter().map(|(_, key, _)| *key).collect::<Vec<_>>(),
            ["status", "history", "push", "plan", "apply", "delete"]
        );
        assert_eq!(
            targeted[5].2,
            "omnigraph cluster delete --incarnation 01I --target prod"
        );
        let untargeted = commands(&cluster, None, None);
        let read = commands(&cluster, Some("prod"), Some("r7"));
        assert_eq!(read[3].2, "omnigraph cluster plan --rev r7 --target prod");
        assert!(
            read[2].2.contains("--expected-revision r7 "),
            "{}",
            read[2].2
        );
        assert_eq!(untargeted[0].2, "omnigraph target add acme --cluster 01C");
        assert_eq!(untargeted[1].2, "omnigraph cluster status --target acme");
    }
}
