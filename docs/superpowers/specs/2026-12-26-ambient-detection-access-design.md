# Ambient mode, step 1: detection and Access

Status: approved on 2026-12-26. Corrected afterwards: the release where the DENY rule
changed, checked in the release tags of ztunnel.

## Intent

lazyistio should handle sidecar and ambient workloads equally well, including in
the same cluster, without changing what sidecar users see today. This step makes
it tell the two apart pod by pod, and makes Access right for ambient pods.
Access comes first because it can be wrong today: it applies sidecar rules to
ambient pods and ignores the policies of waypoints.

Later steps, each with its own design:

- Step 2: data of ztunnel and waypoints in the other tabs.
- Step 3: simulation and diagnosis through ztunnel and waypoints.

## Goals

- Each pod is classified by what is really in effect, not only by its namespace.
- Access on an ambient pod tells what ztunnel enforces, what the waypoint
  enforces, and which policies have no effect.
- A lab with ambient, sidecar and waypoint workloads to check it against.

## Non-goals

- ztunnel's config or log, and routes of waypoints (step 2).
- Any change to the simulation (step 3). It keeps its documented limitation.
- Access of a waypoint pod itself. It says that this is not covered.
- Waypoints of ServiceEntries, and waypoints in other clusters.

## Anti-goals

- A sidecar pod whose screen changes.
- A guess shown as a fact. What cannot be read is said to be missing.

## Approaches

- **A. Same seven tabs, filled according to the pod's mode.** Same keys and
  commands; a tab can mean something slightly different in each mode. **Chosen
  by the user.**
- **B. A separate set of tabs for ambient pods.** Closer to how ambient works,
  but two layouts to learn, and commands such as `:routes` without a target.
- Converting ztunnel data into the Envoy model was ruled out: it would show
  routes and clusters that do not exist.

## Detection

`WorkloadInfo` gets a data plane, decided in this order:

| Pod | Data plane | Workloads panel |
| --- | --- | --- |
| has an `istio-proxy` container | sidecar | as today |
| annotation `ambient.istio.io/redirection: enabled` | ambient | `ambient` |
| the same annotation, `pending` | ambient, not ready | `▲ ambient pending` |
| no annotation, but its labels ask for ambient | outside the mesh | `✗ NOT ENROLLED` |
| the same, with `hostNetwork` | outside the mesh | `host network` |
| anything else | outside the mesh | as today |

"Its labels ask for ambient" is `istio.io/dataplane-mode` on the pod, or else on
the namespace; `none` on the pod opts out. The annotation is written by
istio-cni once redirection works, so it is what is in effect; the labels are only
the intent. A pod that finished is never `NOT ENROLLED`.

## What Access must follow

Checked in the source of Istio and ztunnel, release branches 1.29 to 1.32.

**ztunnel**, for every connection to the pod:

- Applies policies without `targetRefs`, by selector, in the pod's namespace and
  the root one.
- Supports ALLOW and DENY only. CUSTOM, AUDIT and dry-run policies are ignored.
- Knows only L4: identities, namespaces, service accounts, `ipBlocks`, ports, and
  `when` on `source.ip`, `source.namespace`, `source.principal`,
  `destination.ip` and `destination.port`.
- An ALLOW rule with any HTTP attribute is dropped. The policy still counts, so
  what it meant to allow is refused.
- A DENY rule keeps only its L4 part, so it can refuse more than was written.
- In a DENY rule, a clause (`from`, `to` or one `when`) left with nothing but
  HTTP attributes depends on the version. In 1.31.6 and later 1.31, 1.32.2 and
  later 1.32, and 1.33 on, it matches everything. In all others, 1.29 and 1.30
  included, it matches nothing, so the rule has no effect.
- Callers that come through ztunnel or a sidecar over HBONE have an identity even
  with a PeerAuthentication of `DISABLE`. STRICT refuses plaintext.

**Waypoint**, only for traffic that goes through it:

- Chosen by `istio.io/use-waypoint` on the Service, or else on its namespace, with
  `istio.io/use-waypoint-namespace`; `none` opts out. For traffic sent to the pod
  IP, the label is looked for on the pod instead of the Service.
- `istio.io/waypoint-for` on the Gateway, or else on its GatewayClass, says which
  of the two it takes: `service` (default), `workload`, `all`, `none`.
- One that is missing, has no address, or does not admit the namespace
  (`allowedRoutes` of its HBONE listener, `Same` by default) is skipped, and its
  policies with it.
- Applies only policies with `targetRefs`: the Gateway, the Service, or the
  `istio-waypoint` GatewayClass from the root namespace. Selectors are ignored.
- It then calls the pod with **its own identity**. A ztunnel policy that names the
  original callers and not the waypoint refuses everything sent through it.
- By default the pod can still be reached without it.

## Access on an ambient pod

Same tab, keys, filter and `Enter` as today, with one section for each way in.
Each uses the current table; the box explains the selected row.

```
ztunnel 1.29.2 enforces L4 · waypoint default/waypoint enforces HTTP
mTLS and plaintext are accepted: a caller outside the mesh has no identity
▲ the waypoint can be bypassed: no policy on the pod limits callers to it

Through waypoint default/waypoint, to Service reviews
  FROM                      REQUEST        POLICY
✓ default/productpage       GET            AP/reviews-viewer
✗ anyone else               any request

Straight to the pod, by ztunnel
  FROM                      REQUEST        POLICY
✗ ns legacy                 any request    AP/no-legacy
○ anyone                    GET            AP/old-viewer
✗ anyone else               any request
```

- `○` marks a rule without effect, and the box says why: "ztunnel does not read
  HTTP: this ALLOW is dropped, and what it lists is refused".
- A DENY that is wider than written is marked too: "refuses every request, not
  only GET: ztunnel does not read HTTP".
- If ztunnel refuses the waypoint's identity, the waypoint section starts with a
  warning, since nothing in it gets through.
- Without a waypoint there is one section, and a line says so.
- One section for each Service of the pod that has a waypoint.
- When the ztunnel version is unknown, a DENY that depends on it is marked `?`
  and the box gives both outcomes.
- Policies with `targetRefs` to a missing object, or to a Service without a
  waypoint, are listed as without effect.

## How it is built

- Existing evaluation (`who_can_call`, `access`, `decide`) stays as it is and
  keeps serving sidecars. A new pure module, `src/mesh/ambient.rs`, turns the
  policies into the ones each enforcer really applies, with a note on every rule
  that was dropped or widened, and passes those to the existing evaluation.
- Finding the waypoint is pure too: from labels of the pod, Services and
  namespaces, and the Gateways.
- New reads happen only when Access opens on an ambient pod: Services of the
  namespace, the Gateways involved and their class, policies in the namespace of
  the waypoint, and the ztunnel pod of the node, for its version. Each one that
  fails becomes a "missing" line; the rest still shows. They appear in the
  Command log like the others.
- `gatewayclasses` (`list`) is a new, optional permission, added to the README.
- An ambient pod has no Envoy to ask, so the app stops trying. Its other tabs say
  that the data is in ztunnel or the waypoint and is not covered yet, in place of
  a port-forward error.

## Tests

- **Existing screen tests of sidecar pods pass without edits to what they
  expect.** Fixtures may only gain the new field.
- Unit tests for each row of the detection table and each rule above, including
  the DENY case on 1.31.5, 1.31.6, 1.32.1, 1.32.2 and an unknown version.
- New screen tests for Access: with a waypoint, without one, bypass, waypoint
  refused by ztunnel, missing permissions; at the three sizes used today.
- `lab/up.sh --ambient` creates a second cluster, `lazyistio-ambient`, with an
  ambient namespace, a waypoint, a pod that opts out and a namespace with
  sidecars. The current lab does not change. Real requests there must agree with
  what Access says; tests against it are `#[ignore]`d like the current ones.

## Documentation

README limitations and requirements, the Access and Workloads parts of the
guide, and the in-app help.

## Decided here, not by the user

- `NOT ENROLLED` in red: the pod is meant to be in the mesh and is not.
- A separate lab cluster, so that the current one keeps working.
- Waypoint pods and ServiceEntries are left out.

## Left to the builder

Names of types and functions, exact wording, and how sections share the width.
