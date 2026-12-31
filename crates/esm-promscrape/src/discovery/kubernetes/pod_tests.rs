use crate::discovery::kubernetes::testutil::{are_equal_labelss, sorted_labelss};
use crate::discovery::kubernetes::types::parse_list;
use crate::discovery::testutil::labels;

use esm_protocol::promutil::Labels;

use super::Pod;

#[test]
fn parse_pod_list_failure() {
    let f = |s: &str| {
        assert!(parse_list::<Pod>(s.as_bytes()).is_err(), "expecting non-nil error for {s:?}");
    };
    f("");
    f("[1,23]");
    f(r#"{"items":[{"metadata":1}]}"#);
    f(r#"{"items":[{"metadata":{"labels":[1]}}]}"#);
}

include!("pod_testdata.rs");

#[test]
fn parse_pod_list_success() {
    let f = |response: &str, want: Vec<Labels<'static>>| {
        let (objects_by_key, meta) = parse_list::<Pod>(response.as_bytes()).unwrap();
        assert_eq!(meta.resource_version, "72425", "unexpected resource version");
        are_equal_labelss(sorted_labelss(&objects_by_key), want);
    };
    f(
        TEST_PODS_LIST,
        vec![labels(&[
            ("__address__", "172.17.0.2:1234"),
            ("__meta_kubernetes_namespace", "kube-system"),
            ("__meta_kubernetes_node_label_node_label", "xyz"),
            ("__meta_kubernetes_node_labelpresent_node_label", "true"),
            ("__meta_kubernetes_node_name", "test-node"),
            ("__meta_kubernetes_pod_name", "etcd-m01"),
            ("__meta_kubernetes_pod_ip", "172.17.0.2"),
            ("__meta_kubernetes_pod_container_image", "k8s.gcr.io/etcd:3.4.3-0"),
            ("__meta_kubernetes_pod_container_name", "etcd"),
            ("__meta_kubernetes_pod_container_port_name", "foobar"),
            ("__meta_kubernetes_pod_container_port_number", "1234"),
            ("__meta_kubernetes_pod_container_port_protocol", "TCP"),
            ("__meta_kubernetes_pod_ready", "true"),
            ("__meta_kubernetes_pod_phase", "Running"),
            ("__meta_kubernetes_pod_node_name", "test-node"),
            ("__meta_kubernetes_pod_host_ip", "172.17.0.2"),
            ("__meta_kubernetes_pod_uid", "9d328156-75d1-411a-bdd0-aeacb53a38de"),
            ("__meta_kubernetes_pod_controller_kind", "Node"),
            ("__meta_kubernetes_pod_controller_name", "m01"),
            ("__meta_kubernetes_pod_container_init", "false"),
            (
                "__meta_kubernetes_pod_container_id",
                "docker://a28f0800855008485376c1eece1cf61de97cb7026b9188d138b0d55d92fc2f5c",
            ),
            ("__meta_kubernetes_pod_label_component", "etcd"),
            ("__meta_kubernetes_pod_label_tier", "control-plane"),
            ("__meta_kubernetes_pod_labelpresent_component", "true"),
            ("__meta_kubernetes_pod_labelpresent_tier", "true"),
            ("__meta_kubernetes_pod_annotation_kubernetes_io_config_hash", "3ec997b76fb6ed3b78da8e0b5676dac4"),
            ("__meta_kubernetes_pod_annotation_kubernetes_io_config_mirror", "3ec997b76fb6ed3b78da8e0b5676dac4"),
            ("__meta_kubernetes_pod_annotation_kubernetes_io_config_seen", "2020-03-16T20:44:26.538136233Z"),
            ("__meta_kubernetes_pod_annotation_kubernetes_io_config_source", "file"),
            ("__meta_kubernetes_pod_annotationpresent_kubernetes_io_config_hash", "true"),
            ("__meta_kubernetes_pod_annotationpresent_kubernetes_io_config_mirror", "true"),
            ("__meta_kubernetes_pod_annotationpresent_kubernetes_io_config_seen", "true"),
            ("__meta_kubernetes_pod_annotationpresent_kubernetes_io_config_source", "true"),
        ])],
    );
    f(
        TEST_PODS_LIST_IPV6_ADDRESS,
        vec![labels(&[
            ("__address__", "[fd01:10:100:0:e38f:6f4b:9c53:9e4e]:1234"),
            ("__meta_kubernetes_namespace", "kube-system"),
            ("__meta_kubernetes_node_label_node_label", "xyz"),
            ("__meta_kubernetes_node_labelpresent_node_label", "true"),
            ("__meta_kubernetes_node_name", "test-node"),
            ("__meta_kubernetes_pod_name", "etcd-m01"),
            ("__meta_kubernetes_pod_ip", "fd01:10:100:0:e38f:6f4b:9c53:9e4e"),
            ("__meta_kubernetes_pod_container_image", "k8s.gcr.io/etcd:3.4.3-0"),
            ("__meta_kubernetes_pod_container_name", "etcd"),
            ("__meta_kubernetes_pod_container_port_name", "foobar"),
            ("__meta_kubernetes_pod_container_port_number", "1234"),
            ("__meta_kubernetes_pod_container_port_protocol", "TCP"),
            ("__meta_kubernetes_pod_ready", "true"),
            ("__meta_kubernetes_pod_phase", "Running"),
            ("__meta_kubernetes_pod_node_name", "test-node"),
            ("__meta_kubernetes_pod_host_ip", "fd01:10:100:0:e38f:6f4b:9c53:9e4e"),
            ("__meta_kubernetes_pod_uid", "9d328156-75d1-411a-bdd0-aeacb53a38de"),
            ("__meta_kubernetes_pod_controller_kind", "Node"),
            ("__meta_kubernetes_pod_controller_name", "m01"),
            ("__meta_kubernetes_pod_container_init", "false"),
            (
                "__meta_kubernetes_pod_container_id",
                "docker://a28f0800855008485376c1eece1cf61de97cb7026b9188d138b0d55d92fc2f5c",
            ),
            ("__meta_kubernetes_pod_label_component", "etcd"),
            ("__meta_kubernetes_pod_label_tier", "control-plane"),
            ("__meta_kubernetes_pod_labelpresent_component", "true"),
            ("__meta_kubernetes_pod_labelpresent_tier", "true"),
            ("__meta_kubernetes_pod_annotation_kubernetes_io_config_hash", "3ec997b76fb6ed3b78da8e0b5676dac4"),
            ("__meta_kubernetes_pod_annotation_kubernetes_io_config_mirror", "3ec997b76fb6ed3b78da8e0b5676dac4"),
            ("__meta_kubernetes_pod_annotation_kubernetes_io_config_seen", "2020-03-16T20:44:26.538136233Z"),
            ("__meta_kubernetes_pod_annotation_kubernetes_io_config_source", "file"),
            ("__meta_kubernetes_pod_annotationpresent_kubernetes_io_config_hash", "true"),
            ("__meta_kubernetes_pod_annotationpresent_kubernetes_io_config_mirror", "true"),
            ("__meta_kubernetes_pod_annotationpresent_kubernetes_io_config_seen", "true"),
            ("__meta_kubernetes_pod_annotationpresent_kubernetes_io_config_source", "true"),
        ])],
    );
    f(
        TEST_PODS_LIST_IPV6_ADDRESS_NO_PORTS,
        vec![labels(&[
            ("__address__", "[fd01:10:100:0:e38f:6f4b:9c53:9e4e]"),
            ("__meta_kubernetes_namespace", "kube-system"),
            ("__meta_kubernetes_node_label_node_label", "xyz"),
            ("__meta_kubernetes_node_labelpresent_node_label", "true"),
            ("__meta_kubernetes_node_name", "test-node"),
            ("__meta_kubernetes_pod_name", "etcd-m01"),
            ("__meta_kubernetes_pod_ip", "fd01:10:100:0:e38f:6f4b:9c53:9e4e"),
            ("__meta_kubernetes_pod_container_image", "k8s.gcr.io/etcd:3.4.3-0"),
            ("__meta_kubernetes_pod_container_name", "etcd"),
            ("__meta_kubernetes_pod_ready", "true"),
            ("__meta_kubernetes_pod_phase", "Running"),
            ("__meta_kubernetes_pod_node_name", "test-node"),
            ("__meta_kubernetes_pod_host_ip", "fd01:10:100:0:e38f:6f4b:9c53:9e4e"),
            ("__meta_kubernetes_pod_uid", "9d328156-75d1-411a-bdd0-aeacb53a38de"),
            ("__meta_kubernetes_pod_controller_kind", "Node"),
            ("__meta_kubernetes_pod_controller_name", "m01"),
            ("__meta_kubernetes_pod_container_init", "false"),
            (
                "__meta_kubernetes_pod_container_id",
                "docker://a28f0800855008485376c1eece1cf61de97cb7026b9188d138b0d55d92fc2f5c",
            ),
            ("__meta_kubernetes_pod_label_component", "etcd"),
            ("__meta_kubernetes_pod_label_tier", "control-plane"),
            ("__meta_kubernetes_pod_labelpresent_component", "true"),
            ("__meta_kubernetes_pod_labelpresent_tier", "true"),
            ("__meta_kubernetes_pod_annotation_kubernetes_io_config_hash", "3ec997b76fb6ed3b78da8e0b5676dac4"),
            ("__meta_kubernetes_pod_annotation_kubernetes_io_config_mirror", "3ec997b76fb6ed3b78da8e0b5676dac4"),
            ("__meta_kubernetes_pod_annotation_kubernetes_io_config_seen", "2020-03-16T20:44:26.538136233Z"),
            ("__meta_kubernetes_pod_annotation_kubernetes_io_config_source", "file"),
            ("__meta_kubernetes_pod_annotationpresent_kubernetes_io_config_hash", "true"),
            ("__meta_kubernetes_pod_annotationpresent_kubernetes_io_config_mirror", "true"),
            ("__meta_kubernetes_pod_annotationpresent_kubernetes_io_config_seen", "true"),
            ("__meta_kubernetes_pod_annotationpresent_kubernetes_io_config_source", "true"),
        ])],
    );
}
