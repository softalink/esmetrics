#![allow(clippy::needless_update)] // Struct literals converted from Go.
use super::xml::{Application, Applications, DataCenterInfo, Instance, MetaData, Port, Tag, parse_api_response};
use crate::discovery::testutil::labels;
use crate::discoveryutil::test_equal_labelss;

mod api {
    use super::*;

    #[test]
    fn parse_api_response() {
        let data = r#"<applications>
  <versions__delta>1</versions__delta>
  <apps__hashcode>UP_1_</apps__hashcode>
  <application>
    <name>HELLO-NETFLIX-OSS</name>
    <instance>
      <hostName>98de25ebef42</hostName>
      <app>HELLO-NETFLIX-OSS</app>
      <ipAddr>10.10.0.3</ipAddr>
      <status>UP</status>
      <overriddenstatus>UNKNOWN</overriddenstatus>
      <port enabled="true">8080</port>
      <securePort enabled="false">443</securePort>
      <countryId>1</countryId>
      <dataCenterInfo class="com.netflix.appinfo.InstanceInfo$DefaultDataCenterInfo">
        <name>MyOwn</name>
      </dataCenterInfo>
      <leaseInfo>
        <renewalIntervalInSecs>30</renewalIntervalInSecs>
        <durationInSecs>90</durationInSecs>
        <registrationTimestamp>1605757726477</registrationTimestamp>
        <lastRenewalTimestamp>1605759135484</lastRenewalTimestamp>
        <evictionTimestamp>0</evictionTimestamp>
        <serviceUpTimestamp>1605757725913</serviceUpTimestamp>
      </leaseInfo>
      <metadata class="java.util.Collections$EmptyMap"/>
      <appGroupName>UNKNOWN</appGroupName>
      <homePageUrl>http://98de25ebef42:8080/</homePageUrl>
      <statusPageUrl>http://98de25ebef42:8080/Status</statusPageUrl>
      <healthCheckUrl>http://98de25ebef42:8080/healthcheck</healthCheckUrl>
      <vipAddress>HELLO-NETFLIX-OSS</vipAddress>
      <isCoordinatingDiscoveryServer>false</isCoordinatingDiscoveryServer>
      <lastUpdatedTimestamp>1605757726478</lastUpdatedTimestamp>
      <lastDirtyTimestamp>1605757725753</lastDirtyTimestamp>
      <actionType>ADDED</actionType>
    </instance>
  </application>
</applications>"#;
        let want = Applications {
            applications: vec![Application {
                name: "HELLO-NETFLIX-OSS".into(),
                instances: vec![Instance {
                    host_name: "98de25ebef42".into(),
                    home_page_url: "http://98de25ebef42:8080/".into(),
                    status_page_url: "http://98de25ebef42:8080/Status".into(),
                    health_check_url: "http://98de25ebef42:8080/healthcheck".into(),
                    app: "HELLO-NETFLIX-OSS".into(),
                    ip_addr: "10.10.0.3".into(),
                    vip_address: "HELLO-NETFLIX-OSS".into(),
                    secure_vip_address: "".into(),
                    status: "UP".into(),
                    port: Port { enabled: true, port: 8080, ..Default::default() },
                    secure_port: Port { port: 443, ..Default::default() },
                    data_center_info: DataCenterInfo { name: "MyOwn".into(), ..Default::default() },
                    metadata: MetaData { ..Default::default() },
                    country_id: 1,
                    instance_id: "".into(),
                    ..Default::default()
                }],
                ..Default::default()
            }],
            ..Default::default()
        };
        assert_eq!(super::parse_api_response(data.as_bytes()).unwrap(), want);
    }
}

#[test]
fn add_instance_labels() {
    let applications = Applications {
        applications: vec![Application {
            name: "test-app".into(),
            instances: vec![Instance {
                status: "Ok".into(),
                health_check_url: "some-url".into(),
                home_page_url: "some-home-url".into(),
                status_page_url: "some-status-url".into(),
                host_name: "host-1".into(),
                ip_addr: "10.15.11.11".into(),
                country_id: 5,
                vip_address: "10.15.11.11".into(),
                instance_id: "some-id".into(),
                metadata: MetaData { items: vec![Tag { content: "value-1".into(), name: "key-1".into() }] },
                port: Port { port: 9100, ..Port::default() },
                ..Instance::default()
            }],
        }],
    };
    let got = super::add_instance_labels(&applications);
    test_equal_labelss(
        &got,
        &[labels(&[
            ("__address__", "host-1:9100"),
            ("instance", "some-id"),
            ("__meta_eureka_app_instance_hostname", "host-1"),
            ("__meta_eureka_app_name", "test-app"),
            ("__meta_eureka_app_instance_healthcheck_url", "some-url"),
            ("__meta_eureka_app_instance_ip_addr", "10.15.11.11"),
            ("__meta_eureka_app_instance_vip_address", "10.15.11.11"),
            ("__meta_eureka_app_instance_secure_vip_address", ""),
            ("__meta_eureka_app_instance_country_id", "5"),
            ("__meta_eureka_app_instance_homepage_url", "some-home-url"),
            ("__meta_eureka_app_instance_statuspage_url", "some-status-url"),
            ("__meta_eureka_app_instance_id", "some-id"),
            ("__meta_eureka_app_instance_metadata_key_1", "value-1"),
            ("__meta_eureka_app_instance_port", "9100"),
            ("__meta_eureka_app_instance_port_enabled", "false"),
            ("__meta_eureka_app_instance_status", "Ok"),
        ])],
    );
}

#[test]
fn errors_do_not_echo_the_response_body() {
    for body in [
        "<a>&S3CRET_BODY;</a>",
        "<a></S3CRET_BODY>",
        "S3CRET_BODY",
        "<applications><application><instance><port>S3CRET_BODY</port></instance></application></applications>",
    ] {
        let err = format!("{:#}", super::xml::parse_api_response(body.as_bytes()).unwrap_err());
        assert!(!err.contains("S3CRET_BODY"), "{err}");
        assert!(err.contains(&format!("{} bytes", body.len())), "{err}");
    }
}
