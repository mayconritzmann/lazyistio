//! What istiod says about itself, the services and the proxies.

use super::pods::{pod_facts, pods_anywhere, proxy_version_from_image};
use super::proxy::http_get;
use crate::app::RegistryReading;
use crate::mesh::istiod::{Metrics, Reading, Replica};
use crate::mesh::nodes::{Agent, NodeAgents, Nodes};
use crate::mesh::registry::Registry;
use crate::mesh::xds::{ProxyStatus, parse_syncz};
use anyhow::{Context, Result, bail};
use futures::StreamExt;
use k8s_openapi::api::core::v1::{Node, Pod};
use kube::Client;
use kube::api::{Api, ListParams};
use std::collections::BTreeMap;
use std::sync::Arc;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

async fn istiod_pods(client: &Client, namespace: &str) -> Result<Vec<Pod>> {
    let api: Api<Pod> = Api::namespaced(client.clone(), namespace);
    let query = ListParams::default().labels("app=istiod");
    let pods = api.list(&query).await.context("listing istiod pods")?;
    Ok(pods.items)
}

/// Read every istiod of `namespace`, all revisions included. A replica that
/// does not answer is reported as such, without hiding the others.
pub async fn fetch_control_plane(client: Client, namespace: &str, port: u16) -> Result<Reading> {
    let pods = istiod_pods(&client, namespace).await?;
    if pods.is_empty() {
        bail!("no pod labeled app=istiod in {namespace} (istiodNamespace, in :config)");
    }
    let read = pods
        .into_iter()
        .map(|pod| read_replica(client.clone(), namespace, port, pod));
    let (mut replicas, ambient) = tokio::join!(
        futures::future::join_all(read),
        fetch_nodes(&client, namespace)
    );
    replicas.sort_by(|a, b| a.name.cmp(&b.name));
    let at = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_secs() as i64);
    Ok(Reading {
        at,
        replicas,
        ambient,
    })
}

/// Of ztunnel; it cannot be changed.
const ZTUNNEL_METRICS: u16 = 15020;

/// Big clusters have a ztunnel on each of thousands of nodes.
const AT_ONCE: usize = 16;

/// The ztunnel and the istio-cni of each node.
async fn fetch_nodes(client: &Client, near: &str) -> Option<Nodes> {
    let every: Api<Node> = Api::all(client.clone());
    let query = ListParams::default().match_any();
    let (ztunnels, cnis, listed) = tokio::join!(
        pods_anywhere(client, "app=ztunnel", near),
        pods_anywhere(client, "k8s-app=istio-cni-node", near),
        every.list_metadata(&query),
    );
    let ztunnels = ztunnels.ok().filter(|z| !z.is_empty())?;
    let mut out: BTreeMap<String, NodeAgents> = BTreeMap::new();
    let mut unlisted = None;
    match listed {
        Ok(list) => {
            for name in list.items.into_iter().filter_map(|n| n.metadata.name) {
                out.entry(name).or_default();
            }
        }
        Err(e) => unlisted = Some(e.to_string()),
    }
    let ask: Vec<_> = ztunnels
        .iter()
        .map(|p| {
            let ns = p.metadata.namespace.clone();
            let name = p.metadata.name.clone().unwrap_or_default();
            carried(client.clone(), ns.unwrap_or_else(|| near.into()), name)
        })
        .collect();
    let answers: Vec<_> = futures::stream::iter(ask).buffered(AT_ONCE).collect().await;
    for (pod, answer) in ztunnels.iter().zip(answers) {
        let agent = agent_of(pod);
        // One that is not ready is told already.
        let pods = agent.ready.then_some(answer);
        let node = out.entry(node_of(pod)).or_default();
        // While one replaces another, the one that works counts.
        if node.ztunnel.as_ref().is_none_or(|known| !known.ready) {
            (node.ztunnel, node.pods) = (Some(agent), pods);
        }
    }
    for pod in cnis.iter().flatten() {
        let agent = agent_of(pod);
        let node = out.entry(node_of(pod)).or_default();
        if node.cni.as_ref().is_none_or(|known| !known.ready) {
            node.cni = Some(agent);
        }
    }
    // One that is not scheduled has no node.
    let nodes = out.into_iter().filter(|(name, _)| !name.is_empty());
    let nodes = nodes.map(|(node, agents)| NodeAgents { node, ..agents });
    Some(Nodes {
        nodes: nodes.collect(),
        unlisted,
    })
}

/// Pods whose traffic a ztunnel carries, and the ones it is waiting for.
async fn carried(client: Client, ns: String, name: String) -> Result<(u32, u32), String> {
    let get = http_get(client, &ns, &name, ZTUNNEL_METRICS, "/metrics");
    match tokio::time::timeout(Duration::from_secs(10), get).await {
        Ok(Ok(body)) => {
            let m = Metrics::parse(&String::from_utf8_lossy(&body));
            let count = |state: &str| m.sum(&format!("workload_manager_{state}_proxy_count"));
            Ok((count("active") as u32, count("pending") as u32))
        }
        Ok(Err(e)) => Err(format!("{e:#}")),
        Err(_) => Err("no answer in 10s".to_string()),
    }
}

fn node_of(pod: &Pod) -> String {
    let node = pod.spec.as_ref().and_then(|s| s.node_name.clone());
    node.unwrap_or_default()
}

fn agent_of(pod: &Pod) -> Agent {
    let containers = pod
        .status
        .iter()
        .flat_map(|s| &s.container_statuses)
        .flatten();
    let image = pod
        .spec
        .as_ref()
        .and_then(|s| s.containers.first()?.image.clone());
    Agent {
        pod: pod.metadata.name.clone().unwrap_or_default(),
        restarts: containers.map(|c| c.restart_count).sum(),
        version: proxy_version_from_image(image.as_deref()),
        ready: pod_facts(pod.clone()).is_some_and(|f| f.ready),
    }
}

async fn read_replica(client: Client, namespace: &str, port: u16, pod: Pod) -> Replica {
    let name = pod.metadata.name.unwrap_or_default();
    let status = pod.status.unwrap_or_default();
    let ready = status
        .conditions
        .iter()
        .flatten()
        .any(|c| c.type_ == "Ready" && c.status == "True");
    let restarts = status
        .container_statuses
        .iter()
        .flatten()
        .map(|c| c.restart_count)
        .sum();
    let phase = status.phase.unwrap_or_default();
    let metrics = if phase == "Running" {
        let get = http_get(client, namespace, &name, port, "/metrics");
        match tokio::time::timeout(Duration::from_secs(10), get).await {
            Ok(Ok(body)) => {
                let metrics = Metrics::parse(&String::from_utf8_lossy(&body));
                if metrics.is_empty() {
                    Err("no istiod metrics in the answer".to_string())
                } else {
                    Ok(metrics)
                }
            }
            Ok(Err(e)) => Err(format!("{e:#}")),
            Err(_) => Err("no answer in 10s".to_string()),
        }
    } else {
        Err(format!(
            "pod is {}",
            if phase.is_empty() {
                "not running"
            } else {
                &phase
            }
        ))
    };
    Replica {
        name,
        ready,
        restarts,
        metrics,
    }
}

/// Whether the proxies of `namespace` are up to date, and the replicas that did
/// not say. Each proxy is connected to one replica, so all of them are asked.
pub async fn fetch_sync(
    client: Client,
    istiod: &str,
    port: u16,
    namespace: &str,
) -> Result<(Vec<ProxyStatus>, Vec<String>)> {
    let pods = istiod_pods(&client, istiod).await?;
    let running = pods
        .into_iter()
        .filter(|p| p.status.as_ref().and_then(|s| s.phase.as_deref()) == Some("Running"))
        .filter_map(|p| p.metadata.name);
    let path = format!("/debug/syncz?namespace={namespace}");
    let read = running.map(|name| {
        let (client, path) = (client.clone(), &path);
        async move {
            let get = http_get(client, istiod, &name, port, path);
            match tokio::time::timeout(Duration::from_secs(10), get).await {
                Ok(Ok(body)) => parse_syncz(&body).map_err(|e| format!("{name}: {e}")),
                Ok(Err(e)) => Err(format!("{name}: {e:#}")),
                Err(_) => Err(format!("{name}: no answer in 10s")),
            }
        }
    });
    let answers = futures::future::join_all(read).await;
    let all = answers.len();
    let (proxies, silent): (Vec<_>, Vec<_>) = answers.into_iter().partition(Result::is_ok);
    let silent: Vec<String> = silent.into_iter().filter_map(Result::err).collect();
    if all == 0 {
        bail!("no running pod labeled app=istiod in {istiod}");
    }
    if silent.len() == all {
        bail!("{}", silent.join("; "));
    }
    Ok((proxies.into_iter().flatten().flatten().collect(), silent))
}

/// Every service of the mesh and where it runs, from the debug interface of one
/// ready istiod: all of them know the same.
pub async fn fetch_registry(client: Client, namespace: &str, port: u16) -> Result<RegistryReading> {
    let pods = istiod_pods(&client, namespace).await?;
    let ready = pods.into_iter().filter_map(pod_facts).find(|p| p.ready);
    let istiod = ready
        .with_context(|| format!("no ready pod labeled app=istiod in {namespace}"))?
        .name;
    let get = |path: &'static str| {
        let (client, istiod) = (client.clone(), istiod.clone());
        async move {
            let answer = http_get(client, namespace, &istiod, port, path);
            // Tens of megabytes in a big mesh.
            tokio::time::timeout(Duration::from_secs(120), answer)
                .await
                .with_context(|| format!("{path} did not finish within 120s"))?
                .with_context(|| format!("{path} of {istiod}"))
        }
    };
    let (services, shards) =
        tokio::try_join!(get("/debug/registryz"), get("/debug/endpointShardz"))?;
    let registry = tokio::task::spawn_blocking(move || Registry::parse(&services, &shards)).await?;
    let at = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_secs() as i64);
    Ok(RegistryReading {
        registry: Arc::new(registry.map_err(anyhow::Error::msg)?),
        at,
        istiod,
    })
}
