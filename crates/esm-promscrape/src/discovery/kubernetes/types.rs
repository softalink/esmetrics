//! What the Kubernetes objects share.
use std::collections::BTreeMap;
use std::io::Read;
use std::sync::Arc;

use anyhow::{Result, anyhow};
use esm_protocol::promutil::Labels;
use serde::Deserialize;
use serde::de::DeserializeOwned;
use serde_json::Value;

use super::endpoints::Endpoints;
use super::endpointslice::EndpointSlice;
use super::ingress::Ingress;
use super::namespace::Namespace;
use super::node::Node;
use super::pod::Pod;
use super::service::Service;
use super::watcher::GroupState;
use crate::discovery::common::{JsonError, from_value};
use crate::discoveryutil::sanitize_label_name;

#[derive(Clone, Debug, Default, Deserialize, PartialEq)]
#[serde(default)]
pub(crate) struct ObjectMeta {
    pub name: String,
    pub namespace: String,
    pub uid: String,
    pub labels: BTreeMap<String, String>,
    pub annotations: BTreeMap<String, String>,
    #[serde(rename = "ownerReferences")]
    pub owner_references: Vec<OwnerReference>,
}

impl ObjectMeta {
    pub fn key(&self) -> String {
        format!("{}/{}", self.namespace, self.name)
    }

    pub fn register_labels_and_annotations(&self, prefix: &str, m: &mut Labels) {
        for (kind, map) in [("label", &self.labels), ("annotation", &self.annotations)] {
            for (name, value) in map {
                m.add(sanitize_label_name(&format!("{prefix}_{kind}_{name}")), value);
                m.add(sanitize_label_name(&format!("{prefix}_{kind}present_{name}")), "true");
            }
        }
    }
}

#[derive(Clone, Debug, Default, Deserialize, PartialEq)]
#[serde(default)]
pub(crate) struct ListMeta {
    #[serde(rename = "resourceVersion")]
    pub resource_version: String,
}

#[derive(Clone, Debug, Default, Deserialize, PartialEq)]
#[serde(default)]
pub(crate) struct OwnerReference {
    pub name: String,
    pub controller: bool,
    pub kind: String,
}

/// An object of any watched role.
#[derive(Clone, Debug, PartialEq)]
pub(crate) enum Object {
    Pod(Arc<Pod>),
    Node(Arc<Node>),
    Service(Arc<Service>),
    Endpoints(Arc<Endpoints>),
    EndpointSlice(Arc<EndpointSlice>),
    Ingress(Arc<Ingress>),
    Namespace(Arc<Namespace>),
}

impl Object {
    pub fn key(&self) -> String {
        match self {
            Object::Pod(o) => o.metadata.key(),
            Object::Node(o) => o.metadata.key(),
            Object::Service(o) => o.metadata.key(),
            Object::Endpoints(o) => o.metadata.key(),
            Object::EndpointSlice(o) => o.metadata.key(),
            Object::Ingress(o) => o.metadata.key(),
            Object::Namespace(o) => format!("/{}", o.metadata.name),
        }
    }

    /// The label sets of the targets of this object.
    pub fn get_target_labels(&self, gw: &GroupState) -> Vec<Labels<'static>> {
        match self {
            Object::Pod(o) => o.get_target_labels(gw),
            Object::Node(o) => o.get_target_labels(),
            Object::Service(o) => o.get_target_labels(gw),
            Object::Endpoints(o) => o.get_target_labels(gw),
            Object::EndpointSlice(o) => o.get_target_labels(gw),
            Object::Ingress(o) => o.get_target_labels(gw),
            Object::Namespace(_) => Vec::new(),
        }
    }
}

pub(crate) type ObjectsByKey = BTreeMap<String, Object>;

/// A kind of object which can be watched.
pub(crate) trait Kind: Default + DeserializeOwned {
    const LIST: &'static str;
    fn into_object(self: Arc<Self>) -> Object;
}

macro_rules! kind {
    ($t:ident) => {
        impl Kind for $t {
            const LIST: &'static str = concat!(stringify!($t), "List");
            fn into_object(self: Arc<Self>) -> Object {
                Object::$t(self)
            }
        }
    };
}
kind!(Pod);
kind!(Node);
kind!(Service);
kind!(Endpoints);
kind!(EndpointSlice);
kind!(Ingress);
kind!(Namespace);

#[derive(Default, Deserialize)]
#[serde(default, bound = "T: Kind")]
struct List<T> {
    metadata: ListMeta,
    items: Vec<T>,
}

/// Parses the first JSON value of `r` as a list of `T`.
pub(crate) fn parse_list<T: Kind>(r: impl Read) -> Result<(ObjectsByKey, ListMeta)> {
    let fail = |e: JsonError| anyhow!("cannot unmarshal {}: {e}", T::LIST);
    let mut v = match serde_json::Deserializer::from_reader(r).into_iter::<Value>().next() {
        Some(v) => v.map_err(JsonError::from).map_err(fail)?,
        None => return Err(anyhow!("cannot unmarshal {}: EOF", T::LIST)),
    };
    let list: List<T> = from_value(&mut v).map_err(fail)?;
    let objects = list.items.into_iter().map(|o| {
        let o = Arc::new(o).into_object();
        (o.key(), o)
    });
    Ok((objects.collect(), list.metadata))
}

pub(crate) fn parse_object<T: Kind>(mut v: Value) -> Result<Object> {
    let o: T = from_value(&mut v)?;
    Ok(Arc::new(o).into_object())
}
