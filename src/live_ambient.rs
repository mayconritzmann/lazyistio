//! The whole app against a real mesh in ambient mode.
//!
//! They need `lab/up.sh --ambient`, and run with
//! `cargo test live_ambient -- --ignored`. The current context has to be that
//! cluster. They only read, and send GETs between the pods of the lab.

use crate::e2e::Lazyistio;
use std::process::Command;

const CONTEXT: &str = "kind-lazyistio-ambient";

fn kubectl(args: &[&str]) -> String {
    let run = Command::new("kubectl")
        .args(["--context", CONTEXT])
        .args(args)
        .output()
        .expect("kubectl");
    String::from_utf8_lossy(&run.stdout).trim().to_string()
}

/// HTTP status that a GET from the curl of `ns` gets.
fn get(ns: &str, url: &str) -> String {
    let curl = [
        "exec",
        "-n",
        ns,
        "deploy/curl",
        "-c",
        "curl",
        "--",
        "curl",
        "-s",
        "-m",
        "10",
        "-o",
        "/dev/null",
        "-w",
        "%{http_code}",
        url,
    ];
    kubectl(&curl)
}

fn pod(ns: &str, app: &str) -> String {
    let labels = format!("app={app}");
    let name = "jsonpath={.items[0].metadata.name}";
    kubectl(&["get", "pods", "-n", ns, "-l", &labels, "-o", name])
}

async fn on(ns: &str, app: &str) -> Lazyistio {
    let mut lazyistio = Lazyistio::start_in(CONTEXT).await;
    if ns != "default" {
        lazyistio.press(&format!(":ns {ns}\n"));
        lazyistio.see(&[app]).await;
    }
    lazyistio.press(&format!(":pods {}\n", pod(ns, app)));
    lazyistio
}

#[tokio::test]
#[ignore = "requires live cluster: kind-lazyistio-ambient"]
async fn tabs_come_from_ztunnel() {
    get("legacy", "http://details.default:9080/details/0");
    let mut app = on("default", "details").await;
    app.press("1");
    app.see(&["ztunnel does not route HTTP", "waypoint default/waypoint"])
        .await;
    app.press("2");
    app.see(&["reviews", "3/3"]).await;
    app.press("3");
    app.see(&["HBONE", "● HEALTHY"]).await;
    app.press("4");
    let screen = app.see(&["← legacy/curl", "✗ policy rejection"]).await;
    println!("{screen}");
    app.press("6");
    app.see(&[
        "spiffe://cluster.local/ns/default/sa/bookinfo-details",
        "● 2",
    ])
    .await;
    app.press("7");
    // Its only rule is about HTTP: Istio dropped it on the way.
    let screen = app.see(&["AP/default/details-get", "▲ no rule"]).await;
    println!("{screen}");
}

#[tokio::test]
#[ignore = "requires live cluster: kind-lazyistio-ambient"]
async fn the_simulation_of_a_sidecar_agrees_with_requests() {
    let mut app = on("legacy", "curl").await;
    app.press("1");
    app.see(&["reviews"]).await;
    // The waypoint would refuse it: a sidecar does not go through it.
    assert_eq!(
        get("legacy", "http://reviews.default:9080/reviews/0"),
        "200"
    );
    app.simulate("GET reviews.default:9080/reviews/0");
    let screen = app
        .see(&[
            "The request reaches reviews",
            "waypoint default/waypoint is not on the way",
        ])
        .await;
    println!("{screen}");
    app.press("\x1b");
    assert_eq!(
        get("legacy", "http://details.default:9080/details/0"),
        "503"
    );
    app.simulate("GET details.default:9080/details/0");
    app.see(&["The connection is refused by the ztunnel of details"])
        .await;
}
