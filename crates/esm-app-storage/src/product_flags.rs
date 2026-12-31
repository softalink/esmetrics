//! The flags of `app/vmstorage` which differ from the cluster version.
use esm_runtime::flag;

flag!(pub(crate) STORAGE_DATA_PATH: String, "storageDataPath", "victoria-metrics-data".to_owned(),
    "Path to storage data");
flag!(pub(crate) VMSELECT_ADDR: String, "vmselectAddr", String::new(),
    "TCP address to listen for incoming connections from esselect. \
     When set, the node will be able to accept cluster-native esselect RPC requests as if it were esstorage. \
     The tenant ID assigned to this node's data is controlled by -accountID and -projectID flags. \
     See https://docs.victoriametrics.com/victoriametrics/single-server-victoriametrics/#multi-tenancy");
flag!(pub(crate) ACCOUNT_ID: u64, "accountID", 0, "The accountID of the stored data");
flag!(pub(crate) PROJECT_ID: u64, "projectID", 0, "The projectID of the stored data");
