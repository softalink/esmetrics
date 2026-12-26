//! <https://docs.aws.amazon.com/AWSEC2/latest/APIReference/API_DescribeInstances.html>
use std::collections::{HashMap, HashSet};

use anyhow::{Result, anyhow};
use vm_http::awsapi::xml::{Element, parse};
use vm_protocol::promutil::Labels;

use crate::discoveryutil::{join_host_port, sanitize_label_name};

#[derive(Debug, Default, PartialEq)]
pub(super) struct InstancesResponse {
    pub reservation_set: ReservationSet,
    pub next_page_token: String,
}

#[derive(Debug, Default, PartialEq)]
pub(super) struct ReservationSet {
    pub items: Vec<Reservation>,
}

#[derive(Debug, Default, PartialEq)]
pub(super) struct Reservation {
    pub owner_id: String,
    pub instance_set: InstanceSet,
}

#[derive(Debug, Default, PartialEq)]
pub(super) struct InstanceSet {
    pub items: Vec<Instance>,
}

#[derive(Debug, Default, PartialEq)]
pub(super) struct Instance {
    pub private_ip_address: String,
    pub architecture: String,
    pub placement: Placement,
    pub image_id: String,
    pub id: String,
    pub lifecycle: String,
    pub state: InstanceState,
    pub r#type: String,
    pub platform: String,
    pub subnet_id: String,
    pub private_dns_name: String,
    pub public_dns_name: String,
    pub public_ip_address: String,
    pub vpcid: String,
    pub network_interface_set: NetworkInterfaceSet,
    pub tag_set: TagSet,
}

#[derive(Debug, Default, PartialEq)]
pub(super) struct Placement {
    pub availability_zone: String,
}

#[derive(Debug, Default, PartialEq)]
pub(super) struct InstanceState {
    pub name: String,
}

#[derive(Debug, Default, PartialEq)]
pub(super) struct NetworkInterfaceSet {
    pub items: Vec<NetworkInterface>,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub(super) struct NetworkInterface {
    pub subnet_id: String,
    pub attachment: NetworkInterfaceAttachment,
    pub ipv6_addresses_set: Ipv6AddressesSet,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub(super) struct NetworkInterfaceAttachment {
    pub attachment_id: String,
    pub device_index: i64,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub(super) struct Ipv6AddressesSet {
    pub items: Vec<InstanceIpv6Address>,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub(super) struct InstanceIpv6Address {
    pub ipv6_address: String,
    pub is_primary_ipv6: bool,
}

#[derive(Debug, Default, PartialEq)]
pub(super) struct TagSet {
    pub items: Vec<Tag>,
}

#[derive(Debug, Default, PartialEq)]
pub(super) struct Tag {
    pub key: String,
    pub value: String,
}

/// Device indexes of network cards are small; larger ones are ignored.
const MAX_DEVICE_INDEX: i64 = 1024;

fn text(e: &Element, path: &[&str]) -> String {
    e.text_at(path).to_owned()
}

fn items<'a>(e: &'a Element, set: &str) -> impl Iterator<Item = &'a Element> {
    e.child(set).into_iter().flat_map(|s| s.children_named("item"))
}

fn network_interface(e: &Element) -> Result<NetworkInterface> {
    let index = e.text_at(&["attachment", "deviceIndex"]).trim();
    let device_index = if index.is_empty() {
        0
    } else {
        index.parse().map_err(|_| anyhow!("strconv.ParseInt: parsing {index:?}: invalid syntax"))?
    };
    let address = |a: &Element| InstanceIpv6Address {
        ipv6_address: text(a, &["ipv6Address"]),
        is_primary_ipv6: matches!(a.text_at(&["isPrimaryIpv6"]).trim(), "1" | "t" | "T" | "TRUE" | "true" | "True"),
    };
    Ok(NetworkInterface {
        subnet_id: text(e, &["subnetId"]),
        attachment: NetworkInterfaceAttachment {
            attachment_id: text(e, &["attachment", "attachmentId"]),
            device_index,
        },
        ipv6_addresses_set: Ipv6AddressesSet { items: items(e, "ipv6AddressesSet").map(address).collect() },
    })
}

fn instance(e: &Element) -> Result<Instance> {
    let tag = |t: &Element| Tag { key: text(t, &["key"]), value: text(t, &["value"]) };
    Ok(Instance {
        private_ip_address: text(e, &["privateIpAddress"]),
        architecture: text(e, &["architecture"]),
        placement: Placement { availability_zone: text(e, &["placement", "availabilityZone"]) },
        image_id: text(e, &["imageId"]),
        id: text(e, &["instanceId"]),
        lifecycle: text(e, &["instanceLifecycle"]),
        state: InstanceState { name: text(e, &["instanceState", "name"]) },
        r#type: text(e, &["instanceType"]),
        platform: text(e, &["platform"]),
        subnet_id: text(e, &["subnetId"]),
        private_dns_name: text(e, &["privateDnsName"]),
        public_dns_name: text(e, &["dnsName"]),
        public_ip_address: text(e, &["ipAddress"]),
        vpcid: text(e, &["vpcId"]),
        network_interface_set: NetworkInterfaceSet {
            items: items(e, "networkInterfaceSet").map(network_interface).collect::<Result<_>>()?,
        },
        tag_set: TagSet { items: items(e, "tagSet").map(tag).collect() },
    })
}

pub(super) fn parse_instances_response(data: &[u8]) -> Result<InstancesResponse> {
    let fail = |e: anyhow::Error| {
        anyhow!("cannot unmarshal InstancesResponse from {:?}: {e:#}", String::from_utf8_lossy(data))
    };
    let root = parse(data).map_err(fail)?;
    let reservation = |r: &Element| {
        let instances = items(r, "instancesSet").map(instance).collect::<Result<_>>()?;
        Ok(Reservation { owner_id: text(r, &["ownerId"]), instance_set: InstanceSet { items: instances } })
    };
    let reservations = items(&root, "reservationSet").map(reservation).collect::<Result<_>>().map_err(fail)?;
    Ok(InstancesResponse {
        reservation_set: ReservationSet { items: reservations },
        next_page_token: text(&root, &["nextToken"]),
    })
}

impl Instance {
    pub fn append_target_labels(
        &self,
        ms: &mut Vec<Labels<'static>>,
        owner_id: &str,
        region: &str,
        port: i64,
        az_map: &HashMap<String, String>,
    ) {
        let (default_ipv6, primary_ipv6, ipv6) = self.get_ipv6_addresses();
        let address = if self.private_ip_address.is_empty() { &default_ipv6 } else { &self.private_ip_address };
        if address.is_empty() {
            return;
        }
        let zone = &self.placement.availability_zone;
        let mut m = Labels::new(24);
        m.add("__address__", join_host_port(address, port));
        m.add("__meta_ec2_architecture", &self.architecture);
        m.add("__meta_ec2_ami", &self.image_id);
        m.add("__meta_ec2_availability_zone", zone);
        m.add("__meta_ec2_availability_zone_id", az_map.get(zone).map_or("", String::as_str));
        if !default_ipv6.is_empty() {
            m.add("__meta_ec2_default_ipv6_address", &default_ipv6);
        }
        m.add("__meta_ec2_instance_id", &self.id);
        m.add("__meta_ec2_instance_lifecycle", &self.lifecycle);
        m.add("__meta_ec2_instance_state", &self.state.name);
        m.add("__meta_ec2_instance_type", &self.r#type);
        m.add("__meta_ec2_owner_id", owner_id);
        m.add("__meta_ec2_platform", &self.platform);
        m.add("__meta_ec2_primary_subnet_id", &self.subnet_id);
        m.add("__meta_ec2_private_dns_name", &self.private_dns_name);
        m.add("__meta_ec2_private_ip", &self.private_ip_address);
        m.add("__meta_ec2_public_dns_name", &self.public_dns_name);
        m.add("__meta_ec2_public_ip", &self.public_ip_address);
        m.add("__meta_ec2_region", region);
        m.add("__meta_ec2_vpc_id", &self.vpcid);
        if !self.vpcid.is_empty() {
            let mut seen = HashSet::new();
            let subnets: Vec<&str> = self
                .network_interface_set
                .items
                .iter()
                .map(|ni| ni.subnet_id.as_str())
                .filter(|s| !s.is_empty() && seen.insert(*s))
                .collect();
            m.add("__meta_ec2_subnet_id", format!(",{},", subnets.join(",")));
            if !primary_ipv6.is_empty() {
                m.add("__meta_ec2_primary_ipv6_addresses", format!(",{},", primary_ipv6.join(",")));
            }
            if !ipv6.is_empty() {
                m.add("__meta_ec2_ipv6_addresses", format!(",{},", ipv6.join(",")));
            }
        }
        for t in self.tag_set.items.iter().filter(|t| !t.key.is_empty() && !t.value.is_empty()) {
            m.add(sanitize_label_name(&format!("__meta_ec2_tag_{}", t.key)), &t.value);
        }
        ms.push(m);
    }

    /// The default address, the primary ones by device index and all of them.
    fn get_ipv6_addresses(&self) -> (String, Vec<String>, Vec<String>) {
        let mut primary: Vec<String> = Vec::new();
        let mut all = Vec::new();
        for ni in self.network_interface_set.items.iter().filter(|ni| !ni.subnet_id.is_empty()) {
            for a in ni.ipv6_addresses_set.items.iter().filter(|a| !a.ipv6_address.is_empty()) {
                all.push(a.ipv6_address.clone());
                let index = ni.attachment.device_index;
                if !a.is_primary_ipv6
                    || ni.attachment.attachment_id.is_empty()
                    || !(0..=MAX_DEVICE_INDEX).contains(&index)
                {
                    continue;
                }
                let index = index as usize;
                if primary.len() <= index {
                    primary.resize(index + 1, String::new());
                }
                primary[index] = a.ipv6_address.clone();
            }
        }
        let default = primary.iter().find(|a| !a.is_empty()).or_else(|| all.first()).cloned().unwrap_or_default();
        if all.is_empty() {
            return (default, Vec::new(), Vec::new());
        }
        (default, primary, all)
    }
}

#[cfg(test)]
#[path = "instance_tests.rs"]
mod tests;
