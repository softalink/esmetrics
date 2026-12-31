use super::Service;
use crate::discovery::kubernetes::testutil::{are_equal_labelss, sorted_labelss};
use crate::discovery::kubernetes::types::parse_list;
use crate::discovery::testutil::labels;

#[test]
fn parse_service_list_failure() {
    let f = |s: &str| {
        assert!(parse_list::<Service>(s.as_bytes()).is_err(), "expecting non-nil error for {s:?}");
    };
    f("");
    f("[1,23]");
    f(r#"{"items":[{"metadata":1}]}"#);
    f(r#"{"items":[{"metadata":{"labels":[1]}}]}"#);
}

#[test]
fn parse_service_list_success() {
    let data = r#"{
  "kind": "ServiceList",
  "apiVersion": "v1",
  "metadata": {
    "selfLink": "/api/v1/services",
    "resourceVersion": "60485"
  },
  "items": [
    {
      "metadata": {
        "name": "kube-dns",
        "namespace": "kube-system",
        "selfLink": "/api/v1/namespaces/kube-system/services/kube-dns",
        "uid": "38a396f1-17fe-46c2-a5f4-3b225c18dcdf",
        "resourceVersion": "177",
        "creationTimestamp": "2020-03-16T20:44:26Z",
        "labels": {
          "k8s-app": "kube-dns",
          "kubernetes.io/cluster-service": "true",
          "kubernetes.io/name": "KubeDNS"
        },
        "annotations": {
          "prometheus.io/port": "9153",
          "prometheus.io/scrape": "true"
        }
      },
      "spec": {
        "ports": [
          {
            "name": "dns",
            "protocol": "UDP",
            "port": 53,
            "targetPort": 53
          },
          {
            "name": "dns-tcp",
            "protocol": "TCP",
            "port": 53,
            "targetPort": 53
          },
          {
            "name": "metrics",
            "protocol": "TCP",
            "port": 9153,
            "targetPort": 9153
          }
        ],
        "selector": {
          "k8s-app": "kube-dns"
        },
        "clusterIP": "10.96.0.10",
        "type": "ClusterIP",
        "sessionAffinity": "None"
      },
      "status": {
        "loadBalancer": {
          
        }
      }
    }
  ]
}
"#;
    let (objects_by_key, meta) = parse_list::<Service>(data.as_bytes()).unwrap();
    assert_eq!(meta.resource_version, "60485", "unexpected resource version");
    are_equal_labelss(
        sorted_labelss(&objects_by_key),
        vec![
            labels(&[
                ("__address__", "kube-dns.kube-system.svc:53"),
                ("__meta_kubernetes_namespace", "kube-system"),
                ("__meta_kubernetes_service_name", "kube-dns"),
                ("__meta_kubernetes_service_type", "ClusterIP"),
                ("__meta_kubernetes_service_port_name", "dns"),
                ("__meta_kubernetes_service_port_number", "53"),
                ("__meta_kubernetes_service_port_protocol", "UDP"),
                ("__meta_kubernetes_service_cluster_ip", "10.96.0.10"),
                ("__meta_kubernetes_service_label_k8s_app", "kube-dns"),
                ("__meta_kubernetes_service_label_kubernetes_io_cluster_service", "true"),
                ("__meta_kubernetes_service_label_kubernetes_io_name", "KubeDNS"),
                ("__meta_kubernetes_service_labelpresent_k8s_app", "true"),
                ("__meta_kubernetes_service_labelpresent_kubernetes_io_cluster_service", "true"),
                ("__meta_kubernetes_service_labelpresent_kubernetes_io_name", "true"),
                ("__meta_kubernetes_service_annotation_prometheus_io_port", "9153"),
                ("__meta_kubernetes_service_annotation_prometheus_io_scrape", "true"),
                ("__meta_kubernetes_service_annotationpresent_prometheus_io_port", "true"),
                ("__meta_kubernetes_service_annotationpresent_prometheus_io_scrape", "true"),
            ]),
            labels(&[
                ("__address__", "kube-dns.kube-system.svc:53"),
                ("__meta_kubernetes_namespace", "kube-system"),
                ("__meta_kubernetes_service_name", "kube-dns"),
                ("__meta_kubernetes_service_type", "ClusterIP"),
                ("__meta_kubernetes_service_port_name", "dns-tcp"),
                ("__meta_kubernetes_service_port_number", "53"),
                ("__meta_kubernetes_service_port_protocol", "TCP"),
                ("__meta_kubernetes_service_cluster_ip", "10.96.0.10"),
                ("__meta_kubernetes_service_label_k8s_app", "kube-dns"),
                ("__meta_kubernetes_service_label_kubernetes_io_cluster_service", "true"),
                ("__meta_kubernetes_service_label_kubernetes_io_name", "KubeDNS"),
                ("__meta_kubernetes_service_labelpresent_k8s_app", "true"),
                ("__meta_kubernetes_service_labelpresent_kubernetes_io_cluster_service", "true"),
                ("__meta_kubernetes_service_labelpresent_kubernetes_io_name", "true"),
                ("__meta_kubernetes_service_annotation_prometheus_io_port", "9153"),
                ("__meta_kubernetes_service_annotation_prometheus_io_scrape", "true"),
                ("__meta_kubernetes_service_annotationpresent_prometheus_io_port", "true"),
                ("__meta_kubernetes_service_annotationpresent_prometheus_io_scrape", "true"),
            ]),
            labels(&[
                ("__address__", "kube-dns.kube-system.svc:9153"),
                ("__meta_kubernetes_namespace", "kube-system"),
                ("__meta_kubernetes_service_name", "kube-dns"),
                ("__meta_kubernetes_service_type", "ClusterIP"),
                ("__meta_kubernetes_service_port_name", "metrics"),
                ("__meta_kubernetes_service_port_number", "9153"),
                ("__meta_kubernetes_service_port_protocol", "TCP"),
                ("__meta_kubernetes_service_cluster_ip", "10.96.0.10"),
                ("__meta_kubernetes_service_label_k8s_app", "kube-dns"),
                ("__meta_kubernetes_service_label_kubernetes_io_cluster_service", "true"),
                ("__meta_kubernetes_service_label_kubernetes_io_name", "KubeDNS"),
                ("__meta_kubernetes_service_labelpresent_k8s_app", "true"),
                ("__meta_kubernetes_service_labelpresent_kubernetes_io_cluster_service", "true"),
                ("__meta_kubernetes_service_labelpresent_kubernetes_io_name", "true"),
                ("__meta_kubernetes_service_annotation_prometheus_io_port", "9153"),
                ("__meta_kubernetes_service_annotation_prometheus_io_scrape", "true"),
                ("__meta_kubernetes_service_annotationpresent_prometheus_io_port", "true"),
                ("__meta_kubernetes_service_annotationpresent_prometheus_io_scrape", "true"),
            ]),
        ],
    );
}
