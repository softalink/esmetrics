use super::Ingress;
use crate::discovery::kubernetes::testutil::{are_equal_labelss, sorted_labelss};
use crate::discovery::kubernetes::types::parse_list;
use crate::discovery::testutil::labels;

#[test]
fn parse_ingress_list_failure() {
    let f = |s: &str| {
        assert!(parse_list::<Ingress>(s.as_bytes()).is_err(), "expecting non-nil error for {s:?}");
    };
    f("");
    f("[1,23]");
    f(r#"{"items":[{"metadata":1}]}"#);
    f(r#"{"items":[{"metadata":{"labels":[1]}}]}"#);
}

#[test]
fn parse_ingress_list_success() {
    let data = r#"
{
  "kind": "IngressList",
  "apiVersion": "extensions/v1",
  "metadata": {
    "selfLink": "/apis/extensions/v1/ingresses",
    "resourceVersion": "351452"
  },
  "items": [
    {
      "metadata": {
        "name": "test-ingress",
        "namespace": "default",
        "selfLink": "/apis/extensions/v1/namespaces/default/ingresses/test-ingress",
        "uid": "6d3f38f9-de89-4bc9-b273-c8faf74e8a27",
        "resourceVersion": "351445",
        "generation": 1,
        "creationTimestamp": "2020-04-13T16:43:52Z",
        "annotations": {
          "kubectl.kubernetes.io/last-applied-configuration": "{\"apiVersion\":\"networking.k8s.io/v1\",\"kind\":\"Ingress\",\"metadata\":{\"annotations\":{},\"name\":\"test-ingress\",\"namespace\":\"default\"},\"spec\":{\"backend\":{\"serviceName\":\"testsvc\",\"servicePort\":80}}}\n"
        }
      },
      "spec": {
        "backend": {
          "serviceName": "testsvc",
          "servicePort": 80
        },
	"rules": [
	  {
            "host": "foobar"
          }
	],
	"ingressClassName": "foo-class"
      },
      "status": {
        "loadBalancer": {
          "ingress": [
            {
              "ip": "172.17.0.2"
            }
          ]
        }
      }
    }
  ]
}"#;
    let (objects_by_key, meta) = parse_list::<Ingress>(data.as_bytes()).unwrap();
    assert_eq!(meta.resource_version, "351452", "unexpected resource version");
    are_equal_labelss(
        sorted_labelss(&objects_by_key),
        vec![labels(&[
            ("__address__", "foobar"),
            (
                "__meta_kubernetes_ingress_annotation_kubectl_kubernetes_io_last_applied_configuration",
                concat!(
                    r#"{"apiVersion":"networking.k8s.io/v1","kind":"Ingress","metadata":{"annotations":{},"name":"test-ingress","namespace":"default"},"spec":{"backend":{"serviceName":"testsvc","servicePort":80}}}"#,
                    "\n"
                ),
            ),
            ("__meta_kubernetes_ingress_annotationpresent_kubectl_kubernetes_io_last_applied_configuration", "true"),
            ("__meta_kubernetes_ingress_host", "foobar"),
            ("__meta_kubernetes_ingress_name", "test-ingress"),
            ("__meta_kubernetes_ingress_path", "/"),
            ("__meta_kubernetes_ingress_scheme", "http"),
            ("__meta_kubernetes_ingress_class_name", "foo-class"),
            ("__meta_kubernetes_namespace", "default"),
        ])],
    );
}

#[test]
fn matches_host_pattern() {
    let f = |pattern: &str, host: &str, want: bool| {
        assert_eq!(super::matches_host_pattern(pattern, host), want, "pattern={pattern} host={host}");
    };
    f("", "", true);
    f("", "foo", false);
    f("foo", "", false);
    f("localhost", "localhost", true);
    f("localhost", "localhost2", false);
    f("*.foo", "bar", false);
    f("foo.bar", "foo.bar", true);
    f("foo.baz", "foo.bar", false);
    f("a.x.yyy", "b.x.yyy", false);
    f("*.x.yyy", "b.x.yyy", true);
}
