//! The files of the `vmui` directory.

/// Paths and contents, sorted by path.
pub(super) const FILES: &[(&str, &[u8])] = &[
    ("vmui/assets/MetricsQL-D3gwtBkC.md", include_bytes!("../../vmui/assets/MetricsQL-D3gwtBkC.md")),
    ("vmui/assets/favicon.svg", include_bytes!("../../vmui/assets/favicon.svg")),
    ("vmui/assets/index-DI_onr_d.js", include_bytes!("../../vmui/assets/index-DI_onr_d.js")),
    ("vmui/assets/index-SpKcF1zA.css", include_bytes!("../../vmui/assets/index-SpKcF1zA.css")),
    ("vmui/assets/rolldown-runtime-BWaJ3C7D.js", include_bytes!("../../vmui/assets/rolldown-runtime-BWaJ3C7D.js")),
    ("vmui/assets/vendor-BFKsqiPP.js", include_bytes!("../../vmui/assets/vendor-BFKsqiPP.js")),
    ("vmui/assets/vendor-CnsZ1jie.css", include_bytes!("../../vmui/assets/vendor-CnsZ1jie.css")),
    ("vmui/config.json", include_bytes!("../../vmui/config.json")),
    ("vmui/dashboards/README.md", include_bytes!("../../vmui/dashboards/README.md")),
    ("vmui/dashboards/index.js", include_bytes!("../../vmui/dashboards/index.js")),
    ("vmui/dashboards/perJobUsage.json", include_bytes!("../../vmui/dashboards/perJobUsage.json")),
    ("vmui/index.html", include_bytes!("../../vmui/index.html")),
    ("vmui/manifest.json", include_bytes!("../../vmui/manifest.json")),
    ("vmui/preview.jpg", include_bytes!("../../vmui/preview.jpg")),
    ("vmui/robots.txt", include_bytes!("../../vmui/robots.txt")),
];

/// The content of the file.
pub(super) fn read(name: &str) -> Option<&'static [u8]> {
    FILES.binary_search_by(|(path, _)| path.cmp(&name)).ok().map(|i| FILES[i].1)
}
