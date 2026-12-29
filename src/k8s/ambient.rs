//! Gathers what [`crate::mesh::ambient`] needs about a pod in ambient mode.

use super::pods::{WorkloadInfo, pods_anywhere, proxy_container_image, proxy_version_from_image};
use super::resources::{fetch_dynamic_crd_objects, list_kind, list_kind_in, to_map};
use crate::mesh::ambient::{Evidence, Labels, WaypointGateway, wanted_waypoint};
use crate::mesh::authz::AuthzPolicy;
use crate::mesh::inbound::services_of;
use k8s_openapi::api::core::v1::{Namespace, PodSpec, Service};
use kube::Client;
use kube::api::{Api, ListParams};
use std::collections::{BTreeMap, BTreeSet};

const GATEWAY_API: &str = "gateway.networking.k8s.io";

/// Lookups are independent: one that fails is recorded, and the others still
/// count. Policies of the namespace of the pod and of `root` are not read here.
pub async fn gather_ambient(
    client: Client,
    pod: WorkloadInfo,
    istiod_namespace: String,
    root: String,
) -> Evidence {
    let ns = pod.namespace.as_str();
    let mut ev = Evidence::default();
    let (labels, services, version) = tokio::join!(
        namespace_labels(&client, ns),
        services(&client, &pod),
        ztunnel_version(&client, &pod.enrolment.node, &istiod_namespace),
    );
    let mut missing = Vec::new();
    let mut or_missing = |e: String| missing.push(e);
    ev.namespace_labels = labels.map_err(&mut or_missing).unwrap_or_default();
    ev.services = services.map_err(&mut or_missing).unwrap_or_default();
    ev.ztunnel_version = version.map_err(&mut or_missing).unwrap_or_default();

    let wanted: BTreeSet<_> = ev
        .services
        .iter()
        .map(|(_, labels)| labels)
        .chain([&pod.labels])
        .filter_map(|own| wanted_waypoint(own, ns, &ev.namespace_labels))
        .collect();
    // Those of the pod's namespace tell which policies lead nowhere.
    let places: BTreeSet<&str> = wanted
        .iter()
        .map(|(ns, _)| ns.as_str())
        .chain([ns])
        .collect();
    let others = places.iter().filter(|p| **p != ns && **p != root);
    let (gateways, policies) = tokio::join!(
        futures::future::join_all(places.iter().map(|p| list_kind(
            &client,
            p,
            GATEWAY_API,
            "Gateway",
            "gateways"
        ))),
        futures::future::join_all(others.map(|p| fetch_dynamic_crd_objects(
            client.clone(),
            p,
            "security.istio.io",
            "AuthorizationPolicy",
            "authorizationpolicies",
        ))),
    );
    for (place, list) in places.iter().zip(gateways) {
        match list {
            Ok(items) => ev
                .gateways
                .extend(items.iter().map(WaypointGateway::from_manifest)),
            // Without the Gateway API there are no waypoints.
            Err(kube::Error::Api(e)) if e.code == 404 => {}
            Err(e) => {
                ev.unread_gateways.insert(place.to_string());
                missing.push(format!("Gateways in {place}: {e}"));
            }
        }
    }
    for list in policies {
        match list {
            Ok(items) => ev
                .waypoint_policies
                .extend(items.iter().map(AuthzPolicy::from_manifest)),
            Err(e) => missing.push(format!("policies of the waypoint: {e:#}")),
        }
    }
    // Only when a waypoint leaves it to its class.
    let undecided = |g: &WaypointGateway| wanted.contains(&g.id) && g.traffic.is_none();
    if ev.gateways.iter().any(undecided) {
        match list_kind_in(&client, None, GATEWAY_API, "GatewayClass", "gatewayclasses").await {
            Ok(classes) => ev.class_traffic.extend(classes.iter().filter_map(|c| {
                let traffic = c["metadata"]["labels"]["istio.io/waypoint-for"].as_str()?;
                Some((c["metadata"]["name"].as_str()?.into(), traffic.into()))
            })),
            Err(kube::Error::Api(e)) if e.code == 404 => {}
            Err(e) => missing.push(format!(
                "GatewayClasses, so the waypoint is taken to be for Services: {e}"
            )),
        }
    }
    ev.missing = missing;
    ev
}

/// By a list, which is what is granted on namespaces.
async fn namespace_labels(client: &Client, ns: &str) -> Result<Labels, String> {
    let api: Api<Namespace> = Api::all(client.clone());
    let query = ListParams::default().fields(&format!("metadata.name={ns}"));
    let list = api.list_metadata(&query).await;
    let found = list
        .map_err(|e| format!("labels of namespace {ns}: {e}"))?
        .items
        .into_iter()
        .find(|n| n.metadata.name.as_deref() == Some(ns));
    Ok(found.and_then(|n| n.metadata.labels).unwrap_or_default())
}

async fn services(
    client: &Client,
    pod: &WorkloadInfo,
) -> Result<Vec<((String, String), Labels)>, String> {
    let ns = &pod.namespace;
    let api: Api<Service> = Api::namespaced(client.clone(), ns);
    let list = api
        .list(&ListParams::default())
        .await
        .map_err(|e| format!("Services in {ns}: {e}"))?;
    let selecting = |s: Service| {
        let name = s.metadata.name.unwrap_or_default();
        let selector = to_map(s.spec.and_then(|s| s.selector));
        let selects = !services_of(&[(name.clone(), selector)], &pod.labels).is_empty();
        selects.then(|| ((ns.clone(), name), s.metadata.labels.unwrap_or_default()))
    };
    Ok(list.items.into_iter().filter_map(selecting).collect())
}

/// Version of the ztunnel of a node. `Ok(None)` when its image does not say.
async fn ztunnel_version(
    client: &Client,
    node: &str,
    near: &str,
) -> Result<Option<String>, String> {
    ztunnel_versions(client, near)
        .await?
        .remove(node)
        .ok_or_else(|| format!("version of ztunnel: no pod of it found on node {node}"))
}

/// The same for every node that has one.
pub(super) async fn ztunnel_versions(
    client: &Client,
    near: &str,
) -> Result<BTreeMap<String, Option<String>>, String> {
    let pods = pods_anywhere(client, "app=ztunnel", near)
        .await
        .map_err(|e| format!("version of ztunnel: {e}"))?;
    let of = |spec: PodSpec| {
        let version = proxy_version_from_image(proxy_container_image(&spec));
        Some((spec.node_name?, version))
    };
    Ok(pods
        .into_iter()
        .filter_map(|p| p.spec)
        .filter_map(of)
        .collect())
}
