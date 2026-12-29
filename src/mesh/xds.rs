//! Whether the proxies are up to date, as told by istiod or by `istioctl
//! proxy-status` (pure).

use serde::Deserialize;
use std::collections::HashMap;

#[derive(Debug, Clone, PartialEq)]
pub enum SyncStatus {
    Synced,
    /// The first type whose latest configuration the proxy refused.
    Rejected(String),
    /// The first resource that is stale.
    Stale(String),
    /// Nothing is stale, but something was never sent.
    NotSent,
}

#[derive(Debug, Clone, PartialEq)]
pub struct ProxyStatus {
    pub pod: String,
    pub status: SyncStatus,
}

/// Columns are two or more spaces apart; values such as `SYNCED (24m)` have
/// single ones.
fn split_columns(line: &str) -> Vec<&str> {
    line.split("  ")
        .map(str::trim)
        .filter(|column| !column.is_empty())
        .collect()
}

/// The types a proxy reports, by the name `istioctl` gives them.
const TYPES: [&str; 5] = ["CDS", "ECDS", "EDS", "LDS", "RDS"];

#[derive(Clone, Copy, PartialEq)]
enum TypeState {
    /// Or not asked for by the proxy.
    Synced,
    Rejected,
    Stale,
    NotSent,
}

/// The worst news wins.
fn overall(types: &[(&str, TypeState)]) -> SyncStatus {
    let first = |state| types.iter().find(|(_, s)| *s == state);
    if let Some((name, _)) = first(TypeState::Rejected) {
        SyncStatus::Rejected(name.to_string())
    } else if let Some((name, _)) = first(TypeState::Stale) {
        SyncStatus::Stale(name.to_string())
    } else if first(TypeState::NotSent).is_some() {
        SyncStatus::NotSent
    } else {
        SyncStatus::Synced
    }
}

/// A proxy in the `/debug/syncz` of istiod.
#[derive(Deserialize)]
struct Connected {
    proxy: String,
    /// By type URL. Only the types the proxy asked for.
    resources: Option<HashMap<String, Exchange>>,
    /// Older versions of Istio have only this and the like.
    #[serde(default)]
    cluster_sent: String,
}

/// Nonces of the latest configuration sent and of the latest one confirmed.
#[derive(Default, Deserialize)]
#[serde(default, rename_all = "camelCase")]
struct Exchange {
    sent: String,
    acked: String,
    last_error: String,
}

impl Exchange {
    fn state(&self) -> TypeState {
        if !self.last_error.is_empty() {
            TypeState::Rejected
        } else if self.sent.is_empty() {
            TypeState::NotSent
        } else if self.sent == self.acked {
            TypeState::Synced
        } else {
            TypeState::Stale
        }
    }
}

/// Reads the `/debug/syncz` of one istiod: the proxies connected to it.
pub fn parse_syncz(json: &[u8]) -> Result<Vec<ProxyStatus>, String> {
    const URLS: [&str; 5] = [
        "envoy.config.cluster.v3.Cluster",
        "envoy.config.core.v3.TypedExtensionConfig",
        "envoy.config.endpoint.v3.ClusterLoadAssignment",
        "envoy.config.listener.v3.Listener",
        "envoy.config.route.v3.RouteConfiguration",
    ];
    let proxies: Vec<Connected> =
        serde_json::from_slice(json).map_err(|e| format!("unexpected /debug/syncz: {e}"))?;
    let read = |p: Connected| {
        if p.resources.is_none() && !p.cluster_sent.is_empty() {
            return Err("this version of istiod does not tell the state of each type".to_string());
        }
        let resources = p.resources.unwrap_or_default();
        let state = |url: &str| {
            let found = resources.get(&format!("type.googleapis.com/{url}"));
            found.map_or(TypeState::Synced, Exchange::state)
        };
        let types: Vec<_> = TYPES.into_iter().zip(URLS.map(state)).collect();
        // Just connected: nothing was asked for yet.
        let status = if resources.is_empty() {
            SyncStatus::NotSent
        } else {
            overall(&types)
        };
        Ok(ProxyStatus {
            pod: p.proxy,
            status,
        })
    };
    proxies.into_iter().map(read).collect()
}

/// Reads the table of `istioctl proxy-status -v 1`: NAME, CLUSTER, CDS, ECDS, EDS,
/// LDS, RDS, ISTIOD, VERSION.
pub fn parse_proxy_status_table(table: &str) -> Result<Vec<ProxyStatus>, String> {
    let state = |column: &str| match column.to_ascii_uppercase() {
        c if c.starts_with("ERROR") => TypeState::Rejected,
        c if c.starts_with("STALE") => TypeState::Stale,
        c if c.starts_with("NOT SENT") || c.starts_with("NOT_SENT") => TypeState::NotSent,
        _ => TypeState::Synced,
    };
    let rows = table.lines().skip(1).filter(|line| !line.trim().is_empty());
    rows.map(|line| {
        let columns = split_columns(line);
        let pod = columns.first().ok_or("malformed proxy-status row")?;
        let states = columns.iter().skip(2).map(|c| state(c));
        let types: Vec<_> = TYPES.into_iter().zip(states).collect();
        Ok(ProxyStatus {
            pod: pod.to_string(),
            status: overall(&types),
        })
    })
    .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use rstest::rstest;
    use serde_json::json;

    const TABLE: &str = "\
NAME                                       CLUSTER     CDS            ECDS     EDS            LDS            RDS            ISTIOD                    VERSION
productpage-v1-5d9d7d6c86-x5vm6.default    Kubernetes  SYNCED (23m)   IGNORED  SYNCED (23m)   SYNCED (23m)   SYNCED (23m)   istiod-5bdb4bbcc7-f2dqx  1.29.2
reviews-v2-57bbcdf465-2bzq6.default        Kubernetes  STALE (30s)    IGNORED  SYNCED (30s)   SYNCED (30s)   SYNCED (30s)   istiod-5bdb4bbcc7-f2dqx  1.29.2
ratings-v1-554f9d5d57-wnlqg.default        Kubernetes  NOT_SENT       IGNORED  NOT_SENT       SYNCED (26m)   SYNCED (26m)   istiod-5bdb4bbcc7-f2dqx  1.29.2
";

    #[test]
    fn parses_proxy_status_table() {
        let parsed = parse_proxy_status_table(TABLE).unwrap();
        assert_eq!(parsed.len(), 3);
        assert_eq!(parsed[0].pod, "productpage-v1-5d9d7d6c86-x5vm6.default");
        assert_eq!(parsed[0].status, SyncStatus::Synced);
        assert_eq!(parsed[1].status, SyncStatus::Stale("CDS".to_string()));
        assert_eq!(parsed[2].status, SyncStatus::NotSent);
    }

    #[rstest]
    #[case::stale("NOT SENT  NA  SYNCED  STALE (1m)  SYNCED", SyncStatus::Stale("LDS".into()))]
    #[case::rejected("STALE (1m)  NA  SYNCED  ERROR (1m)  SYNCED", SyncStatus::Rejected("LDS".into()))]
    #[case::not_sent("SYNCED (1m)  IGNORED  SYNCED  SYNCED  NOT SENT", SyncStatus::NotSent)]
    fn the_worst_news_wins(#[case] types: &str, #[case] expected: SyncStatus) {
        let table =
            format!("NAME  CLUSTER  CDS  ECDS  EDS  LDS  RDS\na.shop  Kubernetes  {types}\n");
        let parsed = parse_proxy_status_table(&table).unwrap();
        assert_eq!(parsed[0].status, expected);
    }

    /// The `/debug/syncz` of a proxy with this in its `resources`.
    fn syncz(resources: serde_json::Value) -> Vec<u8> {
        serde_json::to_vec(&json!([
            {"proxy": "a.shop", "cluster_sent": "1", "resources": resources},
        ]))
        .unwrap()
    }

    #[rstest]
    #[case::confirmed(json!({"sent": "2", "acked": "2"}), SyncStatus::Synced)]
    #[case::not_confirmed(json!({"sent": "2", "acked": "1"}), SyncStatus::Stale("RDS".into()))]
    #[case::refused(
        json!({"sent": "2", "acked": "1", "lastError": "bad route"}),
        SyncStatus::Rejected("RDS".into())
    )]
    #[case::nothing_sent(json!({}), SyncStatus::NotSent)]
    fn istiod_tells_the_state_of_each_type(
        #[case] routes: serde_json::Value,
        #[case] expected: SyncStatus,
    ) {
        let json = syncz(json!({
            "type.googleapis.com/envoy.config.cluster.v3.Cluster": {"sent": "1", "acked": "1"},
            "type.googleapis.com/envoy.config.route.v3.RouteConfiguration": routes,
        }));
        let pod = "a.shop".to_string();
        let status = expected;
        assert_eq!(parse_syncz(&json), Ok(vec![ProxyStatus { pod, status }]));
    }

    #[test]
    fn an_istiod_that_does_not_tell_is_not_taken_as_in_sync() {
        assert!(parse_syncz(&syncz(serde_json::Value::Null)).is_err());
        assert!(parse_syncz(b"not found").is_err());
        assert_eq!(parse_syncz(b"[]"), Ok(vec![]));
    }
}
