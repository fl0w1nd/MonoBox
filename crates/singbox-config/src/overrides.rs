use serde::{Deserialize, Serialize};

/// Port of the system proxy inbound unless the user prefers another.
pub const DEFAULT_PROXY_PORT: u16 = 7890;

/// Port of the `api` service unless the user prefers another.
pub const DEFAULT_API_PORT: u16 = 9090;

/// What the GUI sets in every profile it starts: the inbound the system proxy points at, and the
/// `api` service. With the ports preferred (0: the default) in a Start, as bound in a status.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Overrides {
    pub proxy_port: u16,
    /// Listen on every interface, not only 127.0.0.1.
    pub proxy_lan: bool,
    pub api: ApiOverrides,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ApiOverrides {
    pub port: u16,
    /// Empty: helperd makes one up.
    pub secret: String,
    pub lan: bool,
    pub allow_origin: Vec<String>,
    pub allow_private_network: bool,
}
