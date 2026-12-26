//! `/v1/agent/self`.
use std::collections::BTreeMap;

use anyhow::{Result, anyhow};
use serde::Deserialize;

use crate::discovery::common::from_json;
use crate::discoveryutil::Client;

/// <https://www.consul.io/api/agent.html#read-configuration>
#[derive(Debug, Default, Deserialize, PartialEq)]
#[serde(default)]
pub(crate) struct Agent {
    #[serde(rename = "Config")]
    pub config: AgentConfig,
    #[serde(rename = "Member")]
    pub member: AgentMember,
    #[serde(rename = "Meta")]
    pub meta: BTreeMap<String, String>,
}

#[derive(Debug, Default, Deserialize, PartialEq)]
#[serde(default)]
pub(crate) struct AgentConfig {
    #[serde(rename = "Datacenter")]
    pub datacenter: String,
    #[serde(rename = "NodeName")]
    pub node_name: String,
}

#[derive(Debug, Default, Deserialize, PartialEq)]
#[serde(default)]
pub(crate) struct AgentMember {
    #[serde(rename = "Addr")]
    pub addr: String,
}

pub(crate) fn parse_agent(data: &[u8]) -> Result<Agent> {
    // The response may hold tokens, so only its size is reported.
    from_json(data).map_err(|e| anyhow!("cannot unmarshal agent info from {} bytes: {e}", data.len()))
}

pub(crate) fn get_agent_info(client: &Client) -> Result<Agent> {
    let data =
        client.get_api_response("/v1/agent/self").map_err(|e| anyhow!("cannot query consul agent info: {e:#}"))?;
    parse_agent(&data)
}
