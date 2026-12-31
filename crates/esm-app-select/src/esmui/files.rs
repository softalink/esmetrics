//! The files of the `esmui` directory.
use super::file_server::Files;

/// Paths and contents, sorted by path.
pub(crate) const FILES: &Files = &[
    ("vmui/assets/MetricsQL-D3gwtBkC.md", include_bytes!("../../esmui/assets/MetricsQL-D3gwtBkC.md")),
    ("vmui/assets/favicon.svg", include_bytes!("../../esmui/assets/favicon.svg")),
    ("vmui/assets/index-BGthVpwF.js", include_bytes!("../../esmui/assets/index-BGthVpwF.js")),
    ("vmui/assets/index-BMQmoJ_3.css", include_bytes!("../../esmui/assets/index-BMQmoJ_3.css")),
    ("vmui/assets/rolldown-runtime-BWaJ3C7D.js", include_bytes!("../../esmui/assets/rolldown-runtime-BWaJ3C7D.js")),
    ("vmui/assets/vendor-BFKsqiPP.js", include_bytes!("../../esmui/assets/vendor-BFKsqiPP.js")),
    ("vmui/assets/vendor-CnsZ1jie.css", include_bytes!("../../esmui/assets/vendor-CnsZ1jie.css")),
    ("vmui/config.json", include_bytes!("../../esmui/config.json")),
    ("vmui/dashboards/README.md", include_bytes!("../../esmui/dashboards/README.md")),
    ("vmui/dashboards/index.js", include_bytes!("../../esmui/dashboards/index.js")),
    ("vmui/dashboards/perJobUsage.json", include_bytes!("../../esmui/dashboards/perJobUsage.json")),
    ("vmui/index.html", include_bytes!("../../esmui/index.html")),
    ("vmui/manifest.json", include_bytes!("../../esmui/manifest.json")),
    ("vmui/robots.txt", include_bytes!("../../esmui/robots.txt")),
];
