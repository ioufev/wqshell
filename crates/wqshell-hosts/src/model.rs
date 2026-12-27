use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Group {
    pub id: String,
    pub name: String,
    pub parent_id: Option<String>,
    pub sort_order: i64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum AuthMethod {
    /// Password encrypted in the app-owned secret vault, keyed by the host id.
    Password,
    /// The server's `none` auth, then the SSH agent, then default keys in ~/.ssh.
    None,
    /// A private key file; its passphrase, if any, lives in the encrypted vault.
    Key { path: String },
    /// A shared credential.
    Credential { id: String },
    /// A synced key requiring approval after the endpoint changed.
    PendingSyncedKey { id: String },
    /// A synced reference awaiting a matching local shared key.
    PendingSharedKey { name: String, allow_auto_bind: bool },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Host {
    pub id: String,
    pub name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub http_alias: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub icon_override: Option<String>,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub notes: String,
    pub group_id: Option<String>,
    pub address: String,
    pub port: u16,
    pub username: String,
    pub auth: AuthMethod,
    pub sort_order: i64,
    /// Optional jump host (ProxyJump): connect through this host first.
    pub jump_host_id: Option<String>,
}

impl Host {
    pub fn new(
        name: impl Into<String>,
        address: impl Into<String>,
        username: impl Into<String>,
    ) -> Self {
        Self {
            id: crate::new_id(),
            name: name.into(),
            http_alias: None,
            icon_override: None,
            notes: String::new(),
            group_id: None,
            address: address.into(),
            port: 22,
            username: username.into(),
            auth: AuthMethod::Password,
            sort_order: 0,
            jump_host_id: None,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum ForwardDirection {
    Http,
    Dynamic,
    /// Local (-L): listen locally, forward to the target through the server.
    Local,
    /// Remote (-R): the server listens and forwards back to the target.
    Remote,
}

/// A port forwarding rule attached to a host, applied when its terminal opens.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ForwardRule {
    pub id: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub name: String,
    pub host_id: String,
    pub direction: ForwardDirection,
    /// Bind address for the listening side (remote rules only; local binds 127.0.0.1).
    pub listen_host: String,
    pub listen_port: u16,
    pub target_host: String,
    pub target_port: u16,
    pub enabled: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum CredentialKind {
    Password,
    Key { path: String },
    Agent,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Credential {
    pub id: String,
    pub name: String,
    pub kind: CredentialKind,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub(crate) struct DirectoryBookmark {
    pub host_id: String,
    pub path: String,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct ConnectionBackup {
    pub(crate) version: u32,
    pub(crate) groups: Vec<Group>,
    pub(crate) hosts: Vec<Host>,
    pub(crate) forwards: Vec<ForwardRule>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub(crate) directory_bookmarks: Vec<DirectoryBookmark>,
}

impl ConnectionBackup {
    pub fn host_count(&self) -> usize {
        self.hosts.len()
    }
    pub fn group_count(&self) -> usize {
        self.groups.len()
    }
}
