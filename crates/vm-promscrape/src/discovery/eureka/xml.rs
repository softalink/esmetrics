//! The XML of `/apps`: <https://github.com/Netflix/eureka/wiki/Eureka-REST-operations>
use anyhow::{Result, anyhow};
use vm_http::awsapi::xml::{Element, parse};

#[derive(Debug, Default, PartialEq)]
pub(super) struct Applications {
    pub applications: Vec<Application>,
}

#[derive(Debug, Default, PartialEq)]
pub(super) struct Application {
    pub name: String,
    pub instances: Vec<Instance>,
}

#[derive(Debug, Default, PartialEq)]
pub(super) struct Port {
    pub port: i64,
    pub enabled: bool,
}

#[derive(Debug, Default, PartialEq)]
pub(super) struct Instance {
    pub host_name: String,
    pub home_page_url: String,
    pub status_page_url: String,
    pub health_check_url: String,
    pub app: String,
    pub ip_addr: String,
    pub vip_address: String,
    pub secure_vip_address: String,
    pub status: String,
    pub port: Port,
    pub secure_port: Port,
    pub data_center_info: DataCenterInfo,
    pub metadata: MetaData,
    pub country_id: i64,
    pub instance_id: String,
}

#[derive(Debug, Default, PartialEq)]
pub(super) struct MetaData {
    pub items: Vec<Tag>,
}

#[derive(Debug, Default, PartialEq)]
pub(super) struct Tag {
    pub name: String,
    pub content: String,
}

#[derive(Debug, Default, PartialEq)]
pub(super) struct DataCenterInfo {
    pub name: String,
    pub metadata: MetaData,
}

/// The reader has no attributes, so `enabled="x"` of the port elements becomes a child.
fn attributes_to_children(data: &str) -> String {
    let mut out = String::with_capacity(data.len());
    let mut rest = data;
    while let Some(start) = rest.find('<') {
        let (before, tail) = rest.split_at(start);
        out.push_str(before);
        let end = tail.find('>').map_or(tail.len(), |i| i + 1);
        let (tag, after) = tail.split_at(end);
        rest = after;
        let name = ["port", "securePort"]
            .into_iter()
            .find(|n| tag[1..].strip_prefix(n).is_some_and(|r| r.starts_with(char::is_whitespace)));
        let enabled = tag.split_once("enabled=").and_then(|(_, v)| {
            let quote = v.chars().next().filter(|c| matches!(c, '"' | '\''))?;
            v[1..].split_once(quote).map(|(v, _)| v)
        });
        match (name, enabled) {
            (Some(name), Some(enabled)) => {
                out.push_str(&format!("<{name}><enabled>{enabled}</enabled>"));
                if tag.ends_with("/>") {
                    out.push_str(&format!("</{name}>"));
                }
            }
            _ => out.push_str(tag),
        }
    }
    out.push_str(rest);
    out
}

fn text(e: &Element, name: &str) -> String {
    e.text_at(&[name]).to_owned()
}

fn integer(text: &str) -> Result<i64> {
    let text = text.trim();
    if text.is_empty() {
        return Ok(0);
    }
    text.parse().map_err(|_| anyhow!("strconv.ParseInt: parsing {text:?}: invalid syntax"))
}

fn port(e: &Element, name: &str) -> Result<Port> {
    let Some(p) = e.child(name) else { return Ok(Port::default()) };
    let enabled = matches!(p.text_at(&["enabled"]).trim(), "1" | "t" | "T" | "TRUE" | "true" | "True");
    Ok(Port { port: integer(&p.text)?, enabled })
}

fn metadata(e: &Element) -> MetaData {
    let items = e.child("metadata").map_or(&[][..], |m| &m.children);
    MetaData { items: items.iter().map(|t| Tag { name: t.name.clone(), content: t.text.clone() }).collect() }
}

fn instance(e: &Element) -> Result<Instance> {
    let dc = e.child("dataCenterInfo");
    Ok(Instance {
        host_name: text(e, "hostName"),
        home_page_url: text(e, "homePageUrl"),
        status_page_url: text(e, "statusPageUrl"),
        health_check_url: text(e, "healthCheckUrl"),
        app: text(e, "app"),
        ip_addr: text(e, "ipAddr"),
        vip_address: text(e, "vipAddress"),
        secure_vip_address: text(e, "secureVipAddress"),
        status: text(e, "status"),
        port: port(e, "port")?,
        secure_port: port(e, "securePort")?,
        data_center_info: dc.map_or_else(DataCenterInfo::default, |dc| DataCenterInfo {
            name: text(dc, "name"),
            metadata: metadata(dc),
        }),
        metadata: metadata(e),
        country_id: integer(e.text_at(&["countryId"]))?,
        instance_id: text(e, "instanceId"),
    })
}

pub(super) fn parse_api_response(data: &[u8]) -> Result<Applications> {
    let fail =
        |e: anyhow::Error| anyhow!("failed parse eureka api response: {:?}, err: {e:#}", String::from_utf8_lossy(data));
    let root = parse(attributes_to_children(&String::from_utf8_lossy(data)).as_bytes()).map_err(fail)?;
    let application = |a: &Element| {
        let instances = a.children_named("instance").map(instance).collect::<Result<_>>()?;
        Ok(Application { name: text(a, "name"), instances })
    };
    let applications = root.children_named("application").map(application).collect::<Result<_>>().map_err(fail)?;
    Ok(Applications { applications })
}
