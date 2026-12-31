use crate::discovery::kubernetes::testutil::sorted_labelss;
use crate::discovery::kubernetes::types::{Object, parse_list};

use super::Namespace;

#[test]
fn parse_namespace_list_failure() {
    let f = |s: &str| {
        assert!(parse_list::<Namespace>(s.as_bytes()).is_err(), "expecting non-nil error for {s:?}");
    };
    f("");
    f("[1,23]");
    f(r#"{"items":[{"metadata":1}]}"#);
    f(r#"{"items":[{"metadata":{"labels":[1]}}]}"#);
}

#[test]
fn parse_namespace_list_success() {
    let data = r#"{
  "kind": "NamespaceList",
  "apiVersion": "v1",
  "metadata": {
    "resourceVersion": "2295"
  },
  "items": [
    {
      "metadata": {
        "name": "default",
        "uid": "b5d26698-3840-4f04-9c6e-e0b029a49109",
        "resourceVersion": "23",
        "creationTimestamp": "2025-10-17T16:27:07Z",
        "labels": {
          "kubernetes.io/metadata.name": "default"
        },
        "managedFields": [
          {
            "manager": "kube-apiserver",
            "operation": "Update",
            "apiVersion": "v1",
            "time": "2025-10-17T16:27:07Z",
            "fieldsType": "FieldsV1",
            "fieldsV1": {
              "f:metadata": {
                "f:labels": {
                  ".": {},
                  "f:kubernetes.io/metadata.name": {}
                }
              }
            }
          }
        ]
      },
      "spec": {
        "finalizers": [
          "kubernetes"
        ]
      },
      "status": {
        "phase": "Active"
      }
    },
    {
      "metadata": {
        "name": "kube-system",
        "uid": "fa5a7bd9-43e5-43cd-acad-41ad238e3b91",
        "resourceVersion": "5",
        "creationTimestamp": "2025-10-17T16:27:07Z",
        "labels": {
          "kubernetes.io/metadata.name": "kube-system"
        },
        "managedFields": [
          {
            "manager": "kube-apiserver",
            "operation": "Update",
            "apiVersion": "v1",
            "time": "2025-10-17T16:27:07Z",
            "fieldsType": "FieldsV1",
            "fieldsV1": {
              "f:metadata": {
                "f:labels": {
                  ".": {},
                  "f:kubernetes.io/metadata.name": {}
                }
              }
            }
          }
        ]
      },
      "spec": {
        "finalizers": [
          "kubernetes"
        ]
      },
      "status": {
        "phase": "Active"
      }
    }
  ]
}
"#;
    let (objects_by_key, meta) = parse_list::<Namespace>(data.as_bytes()).unwrap();
    assert_eq!(meta.resource_version, "2295", "unexpected resource version");
    assert_eq!(objects_by_key.keys().collect::<Vec<_>>(), ["/default", "/kube-system"], "unexpected namespaces");
    let Some(Object::Namespace(default_ns)) = objects_by_key.get("/default") else {
        panic!("expected namespace object for default");
    };
    assert_eq!(default_ns.metadata.name, "default");
    assert_eq!(default_ns.status.phase, "Active");
    // Namespaces don't generate scrape targets.
    assert!(sorted_labelss(&objects_by_key).is_empty());
}
