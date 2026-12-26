//! `DescribeAvailabilityZones`.
use std::collections::HashMap;
use std::sync::Arc;

use anyhow::{Result, anyhow};
use vm_http::awsapi::get_filters_query_string;
use vm_http::awsapi::xml::parse;
use vm_runtime::warnf;

use super::ApiConfig;

#[derive(Debug, Default, PartialEq)]
pub(super) struct AvailabilityZonesResponse {
    pub availability_zone_info: AvailabilityZoneInfo,
}

#[derive(Debug, Default, PartialEq)]
pub(super) struct AvailabilityZoneInfo {
    pub items: Vec<AvailabilityZone>,
}

#[derive(Debug, Default, PartialEq)]
pub(super) struct AvailabilityZone {
    pub zone_name: String,
    pub zone_id: String,
}

pub(super) fn parse_availability_zones_response(data: &[u8]) -> Result<AvailabilityZonesResponse> {
    let root = parse(data).map_err(|e| {
        anyhow!("cannot unmarshal DescribeAvailabilityZonesResponse from {:?}: {e:#}", String::from_utf8_lossy(data))
    })?;
    let zones = root.child("availabilityZoneInfo").into_iter().flat_map(|i| i.children_named("item"));
    let zone = |e: &vm_http::awsapi::xml::Element| AvailabilityZone {
        zone_name: e.text_at(&["zoneName"]).to_owned(),
        zone_id: e.text_at(&["zoneId"]).to_owned(),
    };
    Ok(AvailabilityZonesResponse { availability_zone_info: AvailabilityZoneInfo { items: zones.map(zone).collect() } })
}

fn get_availability_zones(api: &ApiConfig) -> Result<Vec<AvailabilityZone>> {
    let filters = get_filters_query_string(&api.az_filters);
    let data = api
        .aws
        .get_ec2_api_response("DescribeAvailabilityZones", &filters, "")
        .map_err(|e| anyhow!("cannot obtain availability zones: {e:#}"))?;
    let resp =
        parse_availability_zones_response(&data).map_err(|e| anyhow!("cannot parse availability zones list: {e:#}"))?;
    Ok(resp.availability_zone_info.items)
}

/// The zone ids by zone name, fetched once.
pub(super) fn get_az_map(api: &ApiConfig) -> Arc<HashMap<String, String>> {
    let mut az_map = api.az_map.lock();
    let load = || {
        let zones = get_availability_zones(api).unwrap_or_else(|e| {
            warnf!("couldn't load availability zones map, so __meta_ec2_availability_zone_id label isn't set: {:#}", e);
            Vec::new()
        });
        Arc::new(zones.into_iter().map(|z| (z.zone_name, z.zone_id)).collect())
    };
    Arc::clone(az_map.get_or_insert_with(load))
}
