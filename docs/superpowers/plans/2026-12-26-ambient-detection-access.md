# Ambient Detection and Access Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Classify every pod as sidecar, ambient or outside the mesh, and make the Access tab right for ambient pods.

**Architecture:** Pod facts are read in `src/k8s/pods.rs`. A new pure module, `src/mesh/ambient.rs`, works out which policies ztunnel and the waypoint really apply and hands them to the existing evaluation. A new reader gathers the extra evidence only when Access opens on an ambient pod, and `src/ui/ambient.rs` draws it.

**Tech Stack:** Rust 2024, ratatui, kube, serde_json, rstest.

**Spec:** `docs/superpowers/specs/2026-12-26-ambient-detection-access-design.md`

## Global Constraints

- Minimum Rust 1.89. No new dependencies.
- Existing tests of sidecar pods keep their expected output. Fixtures may only gain the new field.
- lazyistio only reads from the cluster. Every read shows in the Command log.
- What cannot be read is said to be missing, never guessed.
- `src/mesh/` has no I/O and no screen.
- Before each commit: `cargo fmt --check`, `cargo clippy --locked --all-targets -- -D warnings`, `cargo test --locked`.
- Work on the branch `ambient-access`. Commit messages end with the attribution line of the session.

## Review Focus

1. A caller matched by several policies, one of them a dropped ALLOW: the others still count, and rule numbers on screen are those of the original YAML. (Task 3)
2. A pod behind two Services with different waypoints: one section for each, never merged. (Tasks 4, 5)
3. No permission to list Gateways: "unable to tell", not "no waypoint". (Tasks 4, 6)
4. A policy with the annotation `istio.io/dry-run: "true"`: never shown as enforced on an ambient pod. (Task 3)
5. An unusual ztunnel tag, such as `1.31.6-distroless`, `1.33-alpha.abc` or `latest`: the first is read, the others are unknown. (Task 3)

## Files

| File | Change |
| --- | --- |
| `src/k8s/pods.rs`, `src/k8s/namespaces.rs` | enrolment facts and data plane |
| `src/mesh/authz.rs`, `src/mesh/access.rs` | evaluation of policies already chosen; same behaviour |
| `src/mesh/ambient.rs` (new) | what ztunnel and waypoints apply; the report |
| `src/k8s/ambient.rs` (new) | reads the evidence |
| `src/app/{mod,events,fetch,open,access,view,keys}.rs` | state, loading, cursor |
| `src/ui/ambient.rs` (new), `src/ui/{access,detail,copy,panels}.rs` | screen |
| `lab/up.sh`, `lab/ambient.yaml` (new) | the lab |
| `README.md`, `docs/guide.md`, `src/explain/help.md` | documentation |

---

### Task 0: Workspace

- [ ] **Step 1:** Create the branch: `git switch -c ambient-access`. Commit the spec and this plan: `docs: design ambient detection and access`.
- [ ] **Step 2:** Run `cargo test --locked`. Expected: all pass. If anything fails, stop and report: it is not from this work.

---

### Task 1: Data plane of a pod

**Files:** Modify `src/k8s/pods.rs`, `src/k8s/namespaces.rs`, `src/k8s/mod.rs`; test in `src/k8s/tests.rs`; add `enrolment: Default::default()` to the two fixtures in `src/ui/tests.rs` (lines 45 and 1202).

**Interfaces — Produces** (in `src/k8s/pods.rs`, exported by `k8s`):

```rust
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Redirection { #[default] No, Pending, Enabled }

/// How a pod takes part in ambient, as read from it.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Enrolment {
    pub redirection: Redirection,
    pub host_network: bool,
    /// Phase `Succeeded` or `Failed`.
    pub finished: bool,
    pub node: String,
}
// WorkloadInfo gains: pub enrolment: Enrolment

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DataPlane { Sidecar, Ambient, Pending, NotEnrolled, HostNetwork, Outside }

impl WorkloadInfo {
    pub fn data_plane(&self, ns_ambient: bool) -> DataPlane;
    /// Label `gateway.istio.io/managed` is `istio.io-mesh-controller`.
    pub fn is_waypoint(&self) -> bool;
}
```

- [ ] **Step 1: Write the failing test** in `src/k8s/tests.rs`, with a helper `ambient_pod(annotation: Option<&str>, label: Option<&str>, host_network: bool, phase: &str) -> Pod`:

```rust
#[rstest]
#[case(Some("enabled"), None, false, "Running", false, DataPlane::Ambient)]
#[case(Some("enabled"), Some("none"), false, "Running", true, DataPlane::Ambient)] // the annotation is what is in effect
#[case(Some("pending"), None, false, "Running", true, DataPlane::Pending)]
#[case(None, None, false, "Running", true, DataPlane::NotEnrolled)]
#[case(None, Some("ambient"), false, "Running", false, DataPlane::NotEnrolled)]
#[case(None, Some("none"), false, "Running", true, DataPlane::Outside)]
#[case(None, None, true, "Running", true, DataPlane::HostNetwork)]
#[case(None, None, false, "Succeeded", true, DataPlane::Outside)]
#[case(None, None, false, "Failed", true, DataPlane::Outside)]
#[case(None, None, false, "Running", false, DataPlane::Outside)]
fn data_plane_is_what_is_in_effect(
    #[case] annotation: Option<&str>, #[case] label: Option<&str>, #[case] host: bool,
    #[case] phase: &str, #[case] ns_ambient: bool, #[case] expected: DataPlane,
) {
    let w = workload_from_pod(&ambient_pod(annotation, label, host, phase));
    assert_eq!(w.data_plane(ns_ambient), expected);
}

#[test]
fn a_sidecar_wins_over_ambient() {
    // istio-proxy container, annotation "enabled", ns_ambient true
    assert_eq!(w.data_plane(true), DataPlane::Sidecar);
}

#[test]
fn waypoints_are_told_by_their_label() { /* true for istio.io-mesh-controller, false for istio.io-gateway-controller and for no label */ }
```

- [ ] **Step 2:** Run `cargo test --locked data_plane`. Expected: does not compile, `DataPlane` not found.
- [ ] **Step 3:** Implement the interface. The annotation is `ambient.istio.io/redirection`; the label is `LABEL_DATAPLANE_MODE`, where the pod's value wins over the namespace.
- [ ] **Step 4:** Run `cargo test --locked`. Expected: all pass.
- [ ] **Step 5:** Commit: `feat: tell the data plane of each pod`.

---

### Task 2: Use it in the app

**Files:** Modify `src/app/view.rs:222` (`as_peer`), `src/app/fetch.rs` (`spawn_config_dump_fetch`, `spawn_logs_fetch`), `src/ui/panels.rs:180`, `src/ui/detail.rs:515`; test in `src/ui/tests.rs`.

**Interfaces — Produces:** `impl App { pub fn data_plane(&self, w: &WorkloadInfo) -> DataPlane; pub fn is_ambient(&self, w: &WorkloadInfo) -> bool /* Ambient | Pending */ }`

- [ ] **Step 1: Write the failing tests**, with a helper `ambient_app() -> App`: `app()` with namespace `default` ambient and not injected, and every workload with no sidecar and `redirection: Enabled`, with `reviews-v1` open.

```rust
#[tokio::test]
async fn workloads_show_their_data_plane() {
    // redirection of four workloads: Enabled, Pending, No, No + host_network
    let screen = draw(&mut app, 180, 50);
    row(&screen, "ambient");
    row(&screen, "▲ ambient pending");
    row(&screen, "✗ NOT ENROLLED");
    row(&screen, "host network");
}

#[tokio::test]
async fn ambient_pods_are_not_asked_for_an_envoy() {
    let mut app = ambient_app();
    app.select_highlighted_workload();
    for tab in ["1", "2", "3", "4", "6", "7"] {
        press(&mut app, tab);
        let screen = draw(&mut app, 180, 50);
        row(&screen, "this pod has no Envoy of its own: it is in ambient mode");
        assert!(!screen.contains("port-forward"), "{screen}");
    }
    // The Inbound side does not come from the pod: it still works.
    press(&mut app, "1e");
    assert!(!draw(&mut app, 180, 50).contains("has no Envoy of its own"));
}

#[test] // on App::as_peer
fn only_enrolled_pods_are_in_the_mesh() { /* Enabled and Pending: true; No in an ambient namespace: false; sidecar: true */ }
```

- [ ] **Step 2:** Run them. Expected: FAIL, `NOT ENROLLED` is not on screen.
- [ ] **Step 3:** Implement.
  - `workload_status`: `NotEnrolled` is red and highlighted, `Pending` yellow, `Ambient` purple, `HostNetwork` gray. `Outside` and `Sidecar` keep the present code, including `highlight_missing_sidecar`.
  - `spawn_config_dump_fetch`: for an ambient pod, ask nothing and set `envoy_err` to `no Envoy: this pod is in ambient mode`, so the simulation does not wait forever. `spawn_logs_fetch`: return.
  - `detail_body`: for an ambient pod, before anything else, `this pod has no Envoy of its own: it is in ambient mode` and `its data is in ztunnel and in the waypoint, which this tab does not cover yet. Access, 5, does`.
- [ ] **Step 4:** Run `cargo test --locked`. Expected: all pass, with no edit to existing expectations.
- [ ] **Step 5:** Commit: `feat: show ambient pods for what they are`.

---

### Task 3: What ztunnel applies

**Files:** Create `src/mesh/ambient.rs` (add to `src/mesh/mod.rs`); modify `src/mesh/authz.rs`, `src/mesh/access.rs`. Tests inside `src/mesh/ambient.rs`.

**Interfaces — Produces:**

```rust
// authz.rs — `AuthzPolicy` gains `pub dry_run: bool`, from the annotation istio.io/dry-run.
// `access` keeps its signature: filters with `covers`, then calls this.
pub(super) fn access_by(policies: &[&AuthzPolicy], source: &Peer) -> Access;

// access.rs — `who_can_call` keeps its signature and calls this. `attached` is 0 here.
pub(super) fn callers_of(policies: &[&AuthzPolicy], identity: bool) -> Report;

// ambient.rs
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Note {
    /// ALLOW rule ztunnel leaves out, with the HTTP attributes in it.
    Dropped(Vec<String>),
    /// DENY rule that matches nothing in this version.
    NoEffect(Vec<String>),
    /// DENY rule that refuses more than it says.
    Wider(Vec<String>),
    /// `NoEffect` or `Wider`: the version of ztunnel is unknown.
    Unknown(Vec<String>),
}
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NotedRow { pub row: Row, pub note: Option<Note> }
#[derive(Debug, Clone, PartialEq, Default)]
pub struct Applied {
    /// DENY, then ALLOW, then what is left. Rows of rules without effect follow the
    /// rows in effect of the same action.
    pub rows: Vec<NotedRow>,
    pub allow: Vec<String>,
    /// `(namespace/name, why)` of policies ztunnel ignores: `CUSTOM`, `AUDIT`, `dry-run`.
    pub ignored: Vec<(String, String)>,
}
/// Whether a DENY match left empty matches everything. `None`: version unknown.
pub fn empty_deny_matches(version: Option<&str>) -> Option<bool>;
pub fn ztunnel(policies: &[AuthzPolicy], target: &Peer, root: &str, empty_deny: Option<bool>) -> Applied;
/// Whether ztunnel lets this caller in.
pub fn ztunnel_access(policies: &[AuthzPolicy], source: &Peer, target: &Peer, root: &str, empty_deny: Option<bool>) -> Verdict;
```

HTTP attributes: in `operation`, `hosts` `notHosts` `methods` `notMethods` `paths` `notPaths`; in `source`, `remoteIpBlocks` `notRemoteIpBlocks` `requestPrincipals` `notRequestPrincipals`; in `when`, every key but `source.ip` `source.namespace` `source.principal` `destination.ip` `destination.port`. An empty list counts as absent.

How a DENY rule is read (a clause is `from`, `to`, or one `when`): remove HTTP attributes from each entry. An entry left empty matches everything when `empty_deny` is `Some(true)`, so its whole clause is removed. With `Some(false)` that entry is removed, and if its clause has none left the rule has no effect. With `None`, a rule with any such entry is `Unknown`, and is left out when judging the other rows. A rule that lost attributes and still has effect is `Wider`.

- [ ] **Step 1: Write the failing tests.** `rows(applied)` gives `(effect, from, what, rule number, note)`.

```rust
#[rstest]
#[case("1.29.4", Some(false))]
#[case("1.30.10", Some(false))]
#[case("1.31.5", Some(false))]
#[case("1.31.6", Some(true))]
#[case("1.31.6-distroless", Some(true))]
#[case("1.32.1", Some(false))]
#[case("1.32.2", Some(true))]
#[case("1.33.0", Some(true))]
#[case("1.33-alpha.abc", None)]
#[case("1.33.0-beta.1", None)] // cut before or after the fix
#[case("latest", None)]
fn the_release_decides_what_an_empty_deny_does(#[case] v: &str, #[case] expected: Option<bool>) {
    assert_eq!(empty_deny_matches(Some(v)), expected);
}
```

  One test for each line, each asserting rows and notes in full:
  - `http_allow_is_dropped`: ALLOW `from ns=a, to methods=GET` gives `anyone else` refused and the rule `Dropped(["methods"])`.
  - `rule_numbers_survive`: ALLOW with rule 1 on `paths` and rule 2 on `namespaces=[a]`: the row for `a` says rule 2.
  - `other_allows_still_count`: a dropped ALLOW and another one for `ns=a`: `a` gets in.
  - `mixed_deny_is_wider`: DENY `from ns=a, to {methods: [GET], ports: [80]}` gives `ns a`, `ports 80`, `Wider(["methods"])`, for any version.
  - `http_only_deny_follows_the_version`: DENY `to paths=/admin`: `Some(false)` is `NoEffect` and others get in; `Some(true)` is `Wider`, refuses anyone, and an ALLOW row for `ns=a` is `Blocked::By`; `None` is `Unknown` and does not block that ALLOW.
  - `one_entry_of_two_left_empty`: DENY `to: [{methods}, {ports: [80]}]`: `Some(false)` refuses only port 80; `Some(true)` refuses anything.
  - `http_when_empties_its_clause`: DENY `from ns=a, when request.headers[x]`: `NoEffect` with `Some(false)`, `ns a` for any request with `Some(true)`.
  - `custom_audit_and_dry_run_are_ignored`: in `ignored`, and no rows.
  - `attached_policies_are_not_for_ztunnel`: with `targetRefs`: neither rows nor `ignored`.
  - `the_waypoint_is_a_caller_like_any_other`: ALLOW only `principals=[…/ns/default/sa/productpage]`: `ztunnel_access` of `sa/waypoint` is `Denied`; with its principal added, `Allowed`.
- [ ] **Step 2:** Run `cargo test --locked ambient`. Expected: does not compile.
- [ ] **Step 3:** Extract `access_by` and `callers_of` first and run `cargo test --locked`: all existing tests pass. Then implement `ambient.rs`. Rows are evaluated from the rewritten policies, with their rule numbers mapped back. Rows of rules without effect come from evaluating those rules alone. `identity` is always true: HBONE carries one whatever the PeerAuthentication says.
- [ ] **Step 4:** Run `cargo test --locked`. Expected: all pass.
- [ ] **Step 5:** Commit: `feat: work out what ztunnel applies of each policy`.

---

### Task 4: Waypoints, and the whole report

**Files:** Modify and test `src/mesh/ambient.rs`.

**Interfaces — Consumes:** Task 3. **Produces:**

```rust
pub type Labels = BTreeMap<String, String>;
#[derive(Debug, Clone, PartialEq)]
pub enum From { Same, All, Selector(Value) } // a Kubernetes LabelSelector
#[derive(Debug, Clone, PartialEq)]
pub struct WaypointGateway {
    pub id: Ref, pub class: String, pub traffic: Option<String>,
    pub has_address: bool, pub from: From,
}
impl WaypointGateway { pub fn from_manifest(m: &Value) -> Self }

#[derive(Debug, Clone, PartialEq, Default)]
pub struct Evidence {
    pub ztunnel_version: Option<String>,
    pub namespace_labels: Labels,
    /// Services that select the pod, with their labels.
    pub services: Vec<(Ref, Labels)>,
    pub gateways: Vec<WaypointGateway>,
    /// `istio.io/waypoint-for` of each GatewayClass that has it.
    pub class_traffic: BTreeMap<String, String>,
    /// Namespaces whose Gateways could not be read.
    pub unread_gateways: BTreeSet<String>,
    /// AuthorizationPolicies of the waypoints' namespaces, when not the pod's or the root.
    pub waypoint_policies: Vec<AuthzPolicy>,
    pub missing: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Unusable { Missing, NoAddress, NotAdmitted, Traffic(String), Unread }
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Choice { None, Ready(Ref), Unusable(Ref, Unusable) }
/// Where the waypoint of an object should be, from its labels or its namespace's.
pub fn wanted_waypoint(own: &Labels, ns: &str, ns_labels: &Labels) -> Option<Ref>;
/// `service`: for traffic to a Service; else to the IP of the pod.
pub fn choose(ev: &Evidence, own: &Labels, ns: &str, service: bool) -> Choice;

#[derive(Debug, Clone, PartialEq)]
pub enum Way { Waypoint { id: Ref, service: Option<Ref> }, Direct }
#[derive(Debug, Clone, PartialEq)]
pub struct Section {
    pub way: Way,
    pub applied: Applied,
    /// ztunnel's answer to the waypoint's own identity. `None` for `Direct`.
    pub waypoint_gets_in: Option<Verdict>,
}
#[derive(Debug, Clone, PartialEq, Default)]
pub struct AmbientReport {
    /// Waypoints by Service name, then by pod IP, then `Direct`, always last.
    pub sections: Vec<Section>,
    /// The waypoint can be skipped: ztunnel lets in someone else.
    pub bypass: bool,
    pub unusable: Vec<(Ref, Unusable)>,
    /// `(namespace/name, why)` of attached policies that reach no waypoint.
    pub unbound: Vec<(String, String)>,
}
pub fn report(policies: &[AuthzPolicy], pod: &Peer, ev: &Evidence, root: &str) -> AmbientReport;
```

Rules the tests pin:
- `istio.io/use-waypoint` on the object wins over the namespace; `none` on the object means no waypoint. `istio.io/use-waypoint-namespace` is read from the same object as the name, and defaults to the object's namespace.
- Traffic: label `istio.io/waypoint-for` on the Gateway, else on its class, else `service`. `all` takes both, `none` neither.
- `from` is `allowedRoutes.namespaces.from` of the listener `HBONE` on 15008; `Same` when absent.
- The waypoint's identity is the service account named after its Gateway, in its namespace.
- A waypoint applies policies with `targetRefs` (or the old `targetRef`) to: its Gateway, from its namespace; the Service, from the Service's namespace; GatewayClass `istio-waypoint`, from the root namespace. HTTP attributes are kept, and CUSTOM and AUDIT count as for a sidecar.
- `unbound` covers policies of the pod's namespace attached to one of the pod's Services that has no usable waypoint, or to a Gateway that is not there (only when Gateways of that namespace were read).
- `bypass` is false only if ztunnel has an ALLOW policy and every ALLOW row in effect is exactly the identity of a waypoint of the pod.

- [ ] **Step 1: Write the failing tests:** `labels_of_the_service_win`, `none_opts_out`, `waypoint_of_another_namespace` (admitted with `All`, `NotAdmitted` with `Same`, both with `Selector`), `traffic_decides_who_it_serves` (service, workload, all, none, from Gateway and from class), `without_address_it_is_skipped`, `unread_is_not_missing`, `two_services_two_sections`, `workload_waypoint_ignores_service_policies`, `selectors_do_not_reach_a_waypoint`, `class_policies_only_from_the_root`, `http_rules_hold_at_the_waypoint`, `waypoint_refused_by_ztunnel` (`waypoint_gets_in == Some(Denied)`), `bypass_until_only_the_waypoint_is_allowed`, `policies_that_reach_no_waypoint`. Each asserts the `Choice`, or the ways, rows and flags of `report`.
- [ ] **Step 2:** Run `cargo test --locked ambient`. Expected: does not compile.
- [ ] **Step 3:** Implement. For a waypoint use `access::callers_of` with `identity` true.
- [ ] **Step 4:** Run `cargo test --locked`. Expected: all pass.
- [ ] **Step 5:** Commit: `feat: follow callers through waypoints`.

---

### Task 5: Read the evidence

**Files:** Create `src/k8s/ambient.rs`; modify `src/k8s/mod.rs`; test in `src/k8s/tests.rs` with its offline API server.

**Interfaces — Consumes:** `Evidence`, `WaypointGateway`, `wanted_waypoint`. **Produces:** `pub async fn gather_ambient(client: Client, pod: WorkloadInfo, istiod_namespace: String, root: String) -> Evidence`

- [ ] **Step 1: Write the failing tests:**
  - `ambient_evidence_is_gathered`: two Services select the pod, a third does not and a fourth has no selector; the ztunnel image of the pod's node gives the version, not that of another node; Gateways and policies of the waypoint's namespace are read.
  - `what_is_forbidden_is_told`: 403 on `gateways`, `gatewayclasses` and `pods`: `unread_gateways` has the namespace, `ztunnel_version` is `None`, `missing` has one line for each, and the Services are still there.
  - `no_gateway_api_is_not_a_problem`: 404 on `gateways` and `gatewayclasses`: `missing` is empty, and so is `unread_gateways`.
- [ ] **Step 2:** Run `cargo test --locked ambient`. Expected: does not compile.
- [ ] **Step 3:** Implement. Namespace labels come from a list with the field selector `metadata.name`, since only `list` is granted. ztunnel is `pods_anywhere(client, "app=ztunnel", istiod_namespace)`, by `spec.nodeName`, with `proxy_version_from_image`. The rest: `list_kind_in` for Gateways, only of the namespaces `wanted_waypoint` gives, plus the pod's; policies of a waypoint's namespace only when it is neither the pod's nor the root.
- [ ] **Step 4:** Run `cargo test --locked`. Expected: all pass.
- [ ] **Step 5:** Commit: `feat: read what Access needs in ambient mode`.

---

### Task 6: Access on screen

**Files:** Create `src/ui/ambient.rs`; modify `src/app/{mod,events,fetch,open,access,keys}.rs`, `src/ui/{mod,access,copy}.rs`; test in `src/ui/tests.rs`.

**Interfaces — Consumes:** `report`, `gather_ambient`, `App::is_ambient`. **Produces:**

```rust
// App
pub ambient: Option<ambient::Evidence>,
pub ambient_for: Option<String>, // "namespace/pod"
AppEvent::Ambient { pod: String, result: Result<ambient::Evidence> }
/// Rows filtered as in `access_report`. `None` until all is loaded.
pub fn ambient_report(&self) -> Option<(AmbientReport, Accepts)>;
/// Rows of the Access tab, whatever the data plane.
pub(super) fn access_rows(&self) -> usize;
// ui/ambient.rs
pub(super) fn ambient_view(app: &App, max: usize) -> TableView;
pub(super) fn ambient_lines(app: &App, report: &AmbientReport, at: usize) -> Lines;
```

`access_cursor` counts rows through all sections.

- [ ] **Step 1: Write the failing tests**, at the three sizes of `access_tells_who_can_call`:
  - `ambient_access_has_a_section_for_each_way_in`: finds `Through waypoint default/waypoint, to Service reviews`, `Straight to the pod, by ztunnel`, `ztunnel 1.29.2 enforces L4`, and the rows of the sketch in the spec. The cursor goes from the last row of one section to the first of the next and never stops on a title.
  - `ambient_access_explains_a_dropped_rule`: `○`, and in the box `ztunnel does not read HTTP (methods): this ALLOW is dropped, and what it lists is refused`.
  - `ambient_access_explains_a_wider_deny`: `refuses more than it says: ztunnel does not read HTTP (methods)`.
  - `ambient_access_does_not_guess_the_version`: `?`, and `depends on the version of ztunnel, which could not be read: no effect, or refuses all it covers`.
  - `ambient_access_warns_when_the_waypoint_is_refused`: `▲ ztunnel refuses the waypoint: nothing below gets through`.
  - `ambient_access_warns_of_a_bypass`: `▲ the waypoint can be bypassed`.
  - `ambient_access_without_a_waypoint`: one section and `no waypoint: only L4 is enforced`. With `unread_gateways`: `unable to tell whether there is a waypoint` instead.
  - `ambient_access_tells_what_is_missing`: each line of `missing`, as `▲ incomplete result: …`.
  - `ambient_access_opens_copies_and_filters`: `Enter` on a waypoint row opens its policy, also one from `waypoint_policies`; `y` copies the box; `/` keeps the titles of sections with rows.
  - `not_enrolled_pods_enforce_nothing`: `○ NOT ENFORCED` and `not enrolled in ambient`.
  - `waypoint_pods_are_not_covered`: `this pod is a waypoint: its policies are not shown here yet`.
  - `late_evidence_of_another_pod_is_ignored`.
- [ ] **Step 2:** Run `cargo test --locked ambient_access`. Expected: does not compile.
- [ ] **Step 3:** Implement.
  - Make the column layout and the row of `access_view` functions that both views use, without changing its output.
  - Load in `fetch_what_shows` when the Access tab shows an ambient pod. Clear `ambient` and `ambient_for` in `select_highlighted_workload`, and `ambient_for` in `refresh_detail`. Command log: `kubectl get svc,gtw,ap -n <ns> -o yaml; kubectl get gatewayclass; kubectl get pods -A -l app=ztunnel`, with `missing` as the partial result.
  - mTLS line: `only mTLS is accepted (PA/…): callers outside the mesh are refused`, or `mTLS and plaintext are accepted: a caller outside the mesh has no identity`. `DISABLE` reads as the second.
  - `Pending` adds `▲ the pod is not fully enrolled yet: this is what will be enforced`.
- [ ] **Step 4:** Run `cargo test --locked`. Expected: all pass, `access_tells_who_can_call` and `access_depends_on_what_the_pod_accepts` unedited.
- [ ] **Step 5:** Commit: `feat: show who can call an ambient pod`.

---

### Task 7: Lab, and check against real requests

**Files:** Modify `lab/up.sh`; create `lab/ambient.yaml`; test in `src/k8s/tests.rs`.

- [ ] **Step 1:** `lab/up.sh --ambient` creates the cluster `lazyistio-ambient`. It applies `https://github.com/kubernetes-sigs/gateway-api/releases/download/v1.4.0/standard-install.yaml`, runs `istioctl install --set profile=ambient -y`, labels `default` with `istio.io/dataplane-mode=ambient`, applies `bookinfo.yaml`, runs `istioctl waypoint apply -n default --enroll-namespace --wait`, and applies `ambient.yaml`. Without the flag, it does what it does today. Any other argument prints the usage and exits with 2.
- [ ] **Step 2:** `lab/ambient.yaml` has: namespace `legacy` with injection and a `curl` Deployment; a `curl` Deployment in `default`; a pod in `default` with `istio.io/dataplane-mode: none`; policy `reviews-viewer` with `targetRefs` to Service `reviews`, ALLOW GET from `bookinfo-productpage`; policy `details-get` by selector, ALLOW GET; policy `ratings-no-admin` by selector, DENY `paths: [/admin*]`.
- [ ] **Step 3:** Add `live_ambient_access_agrees_with_requests`, `#[ignore = "requires live cluster: kind-lazyistio-ambient"]`. It builds the report for `reviews-v1`, `details-v1` and `ratings-v1`, runs `kubectl exec` with `curl` from both namespaces, and asserts that they agree:

| Request | Expected |
| --- | --- |
| `default/curl` GET `reviews:9080/reviews/0` | 403 by the waypoint |
| `default/curl` GET the IP of `reviews-v1` | 200: the bypass |
| `default/curl` GET the IP of `details-v1` | refused: the ALLOW is dropped |
| `default/curl` GET `/health` on the IP of `ratings-v1` | 200 before the DENY fix, refused after it |
| `legacy/curl` GET the IP of `ratings-v1` | the same as from `default` |

- [ ] **Step 4:** Run `lab/up.sh --ambient`, then `cargo test --locked live_ambient -- --ignored --nocapture`. Expected: PASS. If a request disagrees, the cluster is right: fix the model and add a unit test.
- [ ] **Step 5:** Open the app against it, and check Workloads and Access of those three pods by eye.
- [ ] **Step 6:** Commit: `test: add an ambient lab`.

---

### Task 8: Documentation

**Files:** Modify `README.md`, `docs/guide.md`, `src/explain/help.md`.

- [ ] **Step 1:** README: the ambient item in Limitations covers only what is left (Envoy tabs, simulation, waypoint pods, ServiceEntries); `gatewayclasses` `list` in the permissions, as optional; `lab/up.sh --ambient` next to the lab.
- [ ] **Step 2:** Guide: states of the Workloads panel; the sections, marks and version rule of Access.
- [ ] **Step 3:** `src/explain/help.md`: symbols `▲ ambient pending` and `✗ NOT ENROLLED` in Workloads, and `○` and `?` in Access.
- [ ] **Step 4:** Run the three checks of Global Constraints. Expected: all pass.
- [ ] **Step 5:** Commit: `docs: describe ambient mode support`.
