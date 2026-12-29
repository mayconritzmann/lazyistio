//! Output of `istioctl proxy-status` (pure).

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
}
