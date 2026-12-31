//! What the tests of this module share.
use std::collections::BTreeMap;
use std::sync::Arc;

use esm_protocol::promutil::Labels;

use super::node::Node;
use super::pod::{Container, ContainerPort, Pod, PodSpec, PodStatus};
use super::service::Service;
use super::types::{Object, ObjectMeta, ObjectsByKey};
use super::watcher::{GroupState, UrlState};
use super::{SdConfig, namespace::Namespace};
use crate::discovery::testutil::{Reply, Server, labels, ok, wait_for};
use crate::discovery::{ScrapeWorkFunc, SdConfig as _};
use crate::scrapework::ScrapeWork;

/// A group state with one URL watcher per role, holding the given objects.
pub(crate) fn gw_of(watchers: Vec<(&str, Vec<(&str, Object)>)>) -> GroupState {
    let watcher = |(role, objects): (&str, Vec<(&str, Object)>)| {
        let objects_by_key = objects.into_iter().map(|(k, o)| (k.to_owned(), o)).collect();
        (role.to_owned(), UrlState { role: role.to_owned(), objects_by_key, ..UrlState::default() })
    };
    GroupState { m: watchers.into_iter().map(watcher).collect(), ..GroupState::default() }
}

pub(crate) fn map(pairs: &[(&str, &str)]) -> BTreeMap<String, String> {
    pairs.iter().map(|(k, v)| ((*k).to_owned(), (*v).to_owned())).collect()
}

fn meta(name: &str, namespace: &str) -> ObjectMeta {
    ObjectMeta { name: name.into(), namespace: namespace.into(), ..ObjectMeta::default() }
}

/// `newTestGroupWatcher`
fn test_group_state() -> GroupState {
    let node = Node {
        metadata: ObjectMeta { labels: map(&[("node-label", "xyz")]), ..ObjectMeta::default() },
        ..Node::default()
    };
    let mut gw = gw_of(vec![("node", vec![("/test-node", Object::Node(Arc::new(node)))])]);
    gw.attach_node_metadata = true;
    gw
}

pub(crate) fn sorted_labelss(objects_by_key: &ObjectsByKey) -> Vec<Labels<'static>> {
    let gw = test_group_state();
    let mut result: Vec<_> = objects_by_key.values().flat_map(|o| o.get_target_labels(&gw)).collect();
    result.iter_mut().for_each(Labels::sort);
    result
}

#[track_caller]
pub(crate) fn are_equal_labelss(mut got: Vec<Labels<'static>>, mut want: Vec<Labels<'static>>) {
    let key = |l: &Labels| {
        let pairs = l
            .labels
            .iter()
            .map(|l| format!("{:?}:{:?},", String::from_utf8_lossy(&l.name), String::from_utf8_lossy(&l.value)));
        pairs.collect::<String>()
    };
    got.sort_by_key(key);
    want.sort_by_key(key);
    assert_eq!(got, want, "unexpected labels");
}

/// The service `ns-a/demo` and the pod `ns-b/demo-backend`, which exposes the endpoint port
/// 8080 and an extra port 9090.
pub(crate) fn gw_with_pod_in_other_namespace() -> GroupState {
    let namespace = |name: &str, team: &str| {
        let metadata = ObjectMeta { name: name.into(), labels: map(&[("team", team)]), ..ObjectMeta::default() };
        Object::Namespace(Arc::new(Namespace { metadata, ..Namespace::default() }))
    };
    let port =
        |name: &str, container_port| ContainerPort { name: name.into(), container_port, ..ContainerPort::default() };
    let pod = Pod {
        metadata: meta("demo-backend", "ns-b"),
        spec: PodSpec {
            containers: vec![Container {
                name: "backend".into(),
                ports: vec![port("http", 8080), port("metrics", 9090)],
                ..Container::default()
            }],
            ..PodSpec::default()
        },
        status: PodStatus { pod_ip: "10.1.2.3".into(), ..PodStatus::default() },
    };
    let svc = Service { metadata: meta("demo", "ns-a"), ..Service::default() };
    let mut gw = gw_of(vec![
        ("pod", vec![("ns-b/demo-backend", Object::Pod(Arc::new(pod)))]),
        ("service", vec![("ns-a/demo", Object::Service(Arc::new(svc)))]),
        ("namespace", vec![("/ns-a", namespace("ns-a", "team-a")), ("/ns-b", namespace("ns-b", "team-b"))]),
    ]);
    gw.attach_namespace_metadata = true;
    gw
}

#[track_caller]
pub(crate) fn check_namespace_labels(mut m: Labels) {
    m.remove_duplicates();
    for (name, want) in [
        ("__meta_kubernetes_namespace", "ns-a"),
        ("__meta_kubernetes_namespace_label_team", "team-a"),
        ("__meta_kubernetes_pod_name", "demo-backend"),
    ] {
        assert_eq!(String::from_utf8_lossy(m.get(name)), want, "unexpected {name}");
    }
}

/// A target per non-empty label set.
pub(crate) fn swc_func() -> ScrapeWorkFunc {
    Arc::new(|l| (!labels(&[]).eq(l)).then(|| Arc::new(ScrapeWork::default())))
}

pub(crate) struct Case {
    pub name: &'static str,
    pub expected_targets_len: usize,
    /// The list returned for each role.
    pub init: &'static [(&'static str, &'static str)],
    /// The objects the watch of a role adds.
    pub watch: &'static [(&'static str, &'static [&'static str])],
}

/// An API server answering the lists of `init` and streaming the `watch` objects.
pub(crate) fn api_server(
    init: &'static [(&'static str, &'static str)],
    watch: &'static [(&'static str, &'static [&'static str])],
) -> Server {
    Server::new(move |req| {
        let (path, query) = req.path.split_once('?').unwrap_or((&req.path, ""));
        let role = init.iter().find(|(role, _)| {
            let plural = match *role {
                "endpoints" => "endpoints".to_owned(),
                "ingress" => "ingresses".to_owned(),
                r => format!("{r}s"),
            };
            path.ends_with(&format!("/{plural}"))
        });
        let Some((role, list)) = role else {
            return crate::discovery::testutil::status(404, "not found");
        };
        if !query.contains("watch=1") {
            return ok(*list);
        }
        let objects = watch.iter().filter(|(r, _)| r == role).flat_map(|(_, objects)| objects.iter());
        let events = objects.map(|o| format!("{{\"type\":\"ADDED\",\"object\":{o}}}"));
        Reply::Stream(events.collect())
    })
}

#[track_caller]
pub(crate) fn run_case(case: Case, mut sdc: SdConfig) {
    let srv = api_server(case.init, case.watch);
    sdc.api_server = srv.url.clone();
    sdc.must_start("", &swc_func());
    let count = || sdc.get_scrape_work_objects().unwrap().unwrap().len();
    count();
    wait_for(case.name, || count() == case.expected_targets_len && srv.open_responses() == case.init.len());
    std::thread::sleep(std::time::Duration::from_millis(30));
    assert_eq!(count(), case.expected_targets_len, "unexpected count of objects in {:?}", case.name);
    sdc.must_stop();
}
