mod model;
mod secrets;
pub mod ssh_config;
mod store;
pub mod sync;

pub use model::{
    AuthMethod, ConnectionBackup, Credential, CredentialKind, ForwardDirection, ForwardRule, Group,
    Host,
};
pub use secrets::{
    EncryptedSecretStore, MemorySecretStore, SecretStore, credential_passphrase_key,
    credential_password_key, host_key_passphrase_key, host_password_key, key_passphrase_key,
    saved_key_passphrase,
};
pub use store::{DIRECTORY_BOOKMARK_LIMIT, SidebarLayout, Store};

pub fn new_id() -> String {
    uuid::Uuid::new_v4().to_string()
}
