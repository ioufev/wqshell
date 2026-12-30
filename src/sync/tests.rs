use std::{collections::BTreeMap, path::Path};

use wqshell_hosts::{
    AuthMethod, Host, Store,
    sync::{Merge, Side},
};
use zeroize::Zeroizing;

use super::{Location, Outcome, Resolution};

fn synchronize(
    store: &Store,
    state: &Path,
    location: &Location,
    resolution: Option<Resolution>,
) -> super::Report {
    super::run(
        store,
        state,
        location,
        Zeroizing::new("test sync password".into()),
        Zeroizing::new(String::new()),
        resolution,
    )
    .unwrap()
}

#[test]
fn joining_reviews_before_applying_and_rechecks_changed_versions() {
    let storage = tempfile::tempdir().unwrap();
    let source_state = tempfile::tempdir().unwrap();
    let join_state = tempfile::tempdir().unwrap();
    let location = Location::Folder(storage.path().to_owned());
    let source = Store::open_in_memory().unwrap();
    let target = Store::open_in_memory().unwrap();
    let review = |versions: &std::collections::BTreeSet<[u8; 32]>| {
        super::run_for_setup(
            &target,
            join_state.path(),
            &location,
            "test sync password",
            &mut Zeroizing::new(String::new()),
            None,
            None,
            Some(versions),
        )
    };
    assert!(review(&Default::default()).is_err());
    let host = Host::new("prod", "example.test", "ops");
    source.save_host(&host).unwrap();
    synchronize(&source, source_state.path(), &location, None);
    let preview = review(&Default::default()).unwrap();
    assert!(matches!(
        preview.outcome,
        Outcome::JoinPreview { hosts: 1, .. }
    ));
    assert!(target.hosts().unwrap().is_empty());
    assert_eq!(std::fs::read_dir(storage.path()).unwrap().count(), 1);

    source
        .save_host(&Host::new("dev", "dev.example.test", "ops"))
        .unwrap();
    synchronize(&source, source_state.path(), &location, None);
    let refreshed = review(&preview.versions).unwrap();
    assert!(matches!(
        refreshed.outcome,
        Outcome::JoinPreview { hosts: 2, .. }
    ));
    assert!(target.hosts().unwrap().is_empty());

    assert!(matches!(
        review(&refreshed.versions).unwrap().outcome,
        Outcome::Updated { .. }
    ));
    assert_eq!(target.hosts().unwrap().len(), 2);
}

#[test]
fn offline_edits_conflicts_deletions_use_sqlite_baselines() {
    let shared = tempfile::tempdir().unwrap();
    let state_a = tempfile::tempdir().unwrap();
    let state_b = tempfile::tempdir().unwrap();
    let location = Location::Folder(shared.path().to_owned());
    let a = Store::open_in_memory().unwrap();
    let b = Store::open_in_memory().unwrap();
    let group = a.create_group("Deploy", None).unwrap();
    let mut host = Host::new("production", "example.test", "ops");
    host.auth = AuthMethod::Key {
        path: "/local-only/private.key".into(),
    };
    a.save_host(&host).unwrap();

    synchronize(&a, state_a.path(), &location, None);
    synchronize(&b, state_b.path(), &location, None);
    assert_eq!(a.sync_snapshot().unwrap(), b.sync_snapshot().unwrap());
    assert_eq!(
        b.host(&host.id).unwrap().unwrap().auth,
        AuthMethod::Key {
            path: String::new()
        }
    );
    assert_eq!(a.host(&host.id).unwrap().unwrap().auth, host.auth);

    a.move_host(&host.id, Some(&group.id)).unwrap();
    b.delete_group(&group.id).unwrap();
    synchronize(&b, state_b.path(), &location, None);
    let report = synchronize(&a, state_a.path(), &location, None);
    let Outcome::Conflict(Merge::Conflicts(conflicts)) = report.outcome else {
        panic!("a move into a deleted group must be resolved explicitly");
    };
    let choices = BTreeMap::from([(conflicts[0].path.clone(), Side::Local)]);
    let a_report = synchronize(
        &a,
        state_a.path(),
        &location,
        Some(Resolution {
            versions: report.versions,
            choices,
        }),
    );
    assert!(matches!(a_report.outcome, Outcome::Updated { .. }));
    synchronize(&b, state_b.path(), &location, None);
    assert_eq!(a.sync_snapshot().unwrap(), b.sync_snapshot().unwrap());
    assert_eq!(b.host(&host.id).unwrap().unwrap().group_id, Some(group.id));

    let mut local = a.host(&host.id).unwrap().unwrap();
    let mut remote = b.host(&host.id).unwrap().unwrap();
    local.name = "Production renamed".into();
    a.save_host(&local).unwrap();
    remote.port = 2222;
    b.save_host(&remote).unwrap();
    synchronize(&a, state_a.path(), &location, None);
    let report = synchronize(&b, state_b.path(), &location, None);
    let Outcome::Updated { .. } = report.outcome else {
        panic!("independent edits should merge")
    };
    let merged = b.host(&host.id).unwrap().unwrap();
    assert_eq!(merged.name, local.name);
    assert_eq!(merged.port, remote.port);
    assert!(!state_b.path().join("history.git").exists());
}

#[test]
fn wrong_sync_password_does_not_apply_remote_records() {
    let shared = tempfile::tempdir().unwrap();
    let state_a = tempfile::tempdir().unwrap();
    let state_b = tempfile::tempdir().unwrap();
    let a = Store::open_in_memory().unwrap();
    let b = Store::open_in_memory().unwrap();
    a.save_host(&Host::new("production", "example.test", "ops"))
        .unwrap();
    let location = Location::Folder(shared.path().to_owned());
    synchronize(&a, state_a.path(), &location, None);
    assert!(
        super::run(
            &b,
            state_b.path(),
            &location,
            Zeroizing::new("wrong sync password".into()),
            Zeroizing::new(String::new()),
            None
        )
        .is_err()
    );
    assert!(b.hosts().unwrap().is_empty());
}

#[test]
fn gist_git_transport_rejects_a_concurrent_publish() {
    use super::backend::{Backend, Gist};
    use git2::{Repository, Signature};
    let remote_dir = tempfile::tempdir().unwrap();
    let repo = Repository::init_bare(remote_dir.path()).unwrap();
    let mut tree = repo.treebuilder(None).unwrap();
    tree.insert(
        "wqshell-sync.json",
        repo.blob(br#"{"format":"wqshell-sync","version":1}"#)
            .unwrap(),
        0o100644,
    )
    .unwrap();
    let tree = repo.find_tree(tree.write().unwrap()).unwrap();
    let sig = Signature::now("Test", "test@example.invalid").unwrap();
    repo.commit(Some("HEAD"), &sig, &sig, "initial", &tree, &[])
        .unwrap();
    let mut one = Gist::test_remote(remote_dir.path());
    let mut two = Gist::test_remote(remote_dir.path());
    assert!(one.fetch().unwrap().is_empty());
    assert!(two.fetch().unwrap().is_empty());
    one.publish(b"first").unwrap();
    let error = two.publish(b"second").unwrap_err();
    assert!(error.is::<super::backend::ConcurrentPublish>(), "{error}");
    assert_eq!(two.fetch().unwrap(), vec![b"first".to_vec()]);
    let commit = repo.head().unwrap().peel_to_commit().unwrap();
    let tree = commit.tree().unwrap();
    assert_eq!(tree.len(), 1);
    let entry = tree.get_name("wqshell-sync.json").unwrap();
    let blob = repo.find_blob(entry.id()).unwrap();
    let document: serde_json::Value = serde_json::from_slice(blob.content()).unwrap();
    assert_eq!(document["format"], "wqshell-sync");
    assert_eq!(document["version"], 2);
    assert_eq!(document["revision"], 1);
    assert!(document["updated_at"].is_string());
    assert_eq!(document["encryption"]["cipher"], "aes-256-gcm");
    assert_eq!(document["payload"], "Zmlyc3Q=");

    two.publish(b"next").unwrap();
    assert_eq!(one.fetch().unwrap(), vec![b"next".to_vec()]);
    let commit = repo.head().unwrap().peel_to_commit().unwrap();
    let tree = commit.tree().unwrap();
    let entry = tree.get_name("wqshell-sync.json").unwrap();
    let blob = repo.find_blob(entry.id()).unwrap();
    let document: serde_json::Value = serde_json::from_slice(blob.content()).unwrap();
    assert_eq!(document["revision"], 2);
}

#[test]
fn an_upload_with_a_lost_acknowledgement_is_not_repeated() {
    use super::{
        backend::{Backend, Folder},
        synchronize,
    };
    struct DisconnectAfterWrite(Folder);
    impl Backend for DisconnectAfterWrite {
        fn fetch(&mut self) -> anyhow::Result<Vec<Vec<u8>>> {
            self.0.fetch()
        }
        fn publish(&mut self, payload: &[u8]) -> anyhow::Result<()> {
            self.0.publish(payload)?;
            anyhow::bail!("connection closed after the upload")
        }
    }

    let storage = tempfile::tempdir().unwrap();
    let state = tempfile::tempdir().unwrap();
    let store = Store::open_in_memory().unwrap();
    let host = Host::new("production", "example.test", "ops");
    store.save_host(&host).unwrap();
    let mut interrupted = DisconnectAfterWrite(Folder(storage.path().to_owned(), 0));
    assert!(
        synchronize(
            &store,
            state.path(),
            "test",
            &mut interrupted,
            "test sync password",
            None,
            None,
        )
        .is_err()
    );
    let report = synchronize(
        &store,
        state.path(),
        "test",
        &mut interrupted,
        "test sync password",
        None,
        None,
    )
    .unwrap();
    let Outcome::Updated { .. } = report.outcome else {
        panic!("retry should find its existing upload")
    };
    assert!(store.sync_baseline("test").unwrap().is_some());
    assert_eq!(std::fs::read_dir(storage.path()).unwrap().count(), 1);
}

#[test]
fn shared_keys_link_existing_synced_hosts_and_wait_for_a_unique_local_match() {
    use wqshell_hosts::{Credential, CredentialKind};

    let shared = tempfile::tempdir().unwrap();
    let state_a = tempfile::tempdir().unwrap();
    let state_b = tempfile::tempdir().unwrap();
    let location = Location::Folder(shared.path().to_owned());
    let source = Store::open_in_memory().unwrap();
    let target = Store::open_in_memory().unwrap();
    let mut host = Host::new("prod", "prod.example.test", "ops");
    let mut worker = Host::new("worker", "worker.example.test", "ops");
    source.save_host(&host).unwrap();
    source.save_host(&worker).unwrap();
    synchronize(&source, state_a.path(), &location, None);
    synchronize(&target, state_b.path(), &location, None);

    let key = |id: &str, name: &str| Credential {
        id: id.into(),
        name: name.into(),
        kind: CredentialKind::Key {
            path: format!("/local/{id}"),
        },
    };
    let source_key = key("source-id", "Deploy");
    let source_worker_key = key("source-worker-id", "Worker");
    let local_key = key("destination-id", "Deploy");
    let worker_key = key("destination-worker-id", "Worker");
    let duplicate = key("duplicate", "Worker");
    source.save_credential(&source_key).unwrap();
    source.save_credential(&source_worker_key).unwrap();
    target.save_credential(&local_key).unwrap();
    target.save_credential(&worker_key).unwrap();
    target.save_credential(&duplicate).unwrap();
    host.auth = AuthMethod::Credential { id: source_key.id };
    worker.auth = AuthMethod::Credential {
        id: source_worker_key.id,
    };
    source.save_host(&host).unwrap();
    source.save_host(&worker).unwrap();
    synchronize(&source, state_a.path(), &location, None);
    synchronize(&target, state_b.path(), &location, None);
    let auth = |id: &str| target.host(id).unwrap().unwrap().auth;
    assert_eq!(
        auth(&host.id),
        AuthMethod::Credential {
            id: local_key.id.clone()
        }
    );
    assert!(matches!(
        auth(&worker.id),
        AuthMethod::PendingSharedKey { .. }
    ));
    let snapshot = target.sync_snapshot().unwrap();
    assert_eq!(snapshot, source.sync_snapshot().unwrap());
    let json = serde_json::to_string(&snapshot).unwrap();
    assert!(
        !json.contains("/local/")
            && !json.contains("source-id")
            && !json.contains("destination-id")
    );
    target.delete_credential(&duplicate.id).unwrap();
    assert_eq!(
        auth(&worker.id),
        AuthMethod::Credential {
            id: worker_key.id.clone()
        }
    );
    assert!(target.delete_credential(&worker_key.id).is_err());

    let mut new_host = Host::new("dev", "dev.example.test", "ops");
    source.save_credential(&key("dev-source", "Dev")).unwrap();
    new_host.auth = AuthMethod::Credential {
        id: "dev-source".into(),
    };
    source.save_host(&new_host).unwrap();
    synchronize(&source, state_a.path(), &location, None);
    synchronize(&target, state_b.path(), &location, None);
    assert!(matches!(
        auth(&new_host.id),
        AuthMethod::PendingSharedKey {
            allow_auto_bind: true,
            ..
        }
    ));
    let dev_local = key("dev-local", "Dev");
    target.save_credential(&dev_local).unwrap();
    assert_eq!(
        auth(&new_host.id),
        AuthMethod::Credential { id: dev_local.id }
    );

    host.address = "new.example.test".into();
    source.save_host(&host).unwrap();
    synchronize(&source, state_a.path(), &location, None);
    synchronize(&target, state_b.path(), &location, None);
    target.save_credential(&local_key).unwrap();
    assert!(matches!(
        auth(&host.id),
        AuthMethod::PendingSharedKey {
            allow_auto_bind: false,
            ..
        }
    ));
}

#[test]
fn shared_key_catalog_reuses_verified_keys_and_configures_missing_files_once() {
    use wqshell_hosts::{Credential, CredentialKind};
    use wqshell_ssh::generated_key::{GeneratedKey, shared_key_id};

    let shared = tempfile::tempdir().unwrap();
    let source_state = tempfile::tempdir().unwrap();
    let configured_state = tempfile::tempdir().unwrap();
    let missing_state = tempfile::tempdir().unwrap();
    let location = Location::Folder(shared.path().to_owned());
    let source = Store::open_in_memory().unwrap();
    let configured = Store::open_in_memory().unwrap();
    let missing = Store::open_in_memory().unwrap();
    let material = GeneratedKey::generate().unwrap();
    let source_path = source_state.path().join("source-private");
    let local_path = configured_state.path().join("existing-private");
    material
        .write_private_key(std::fs::File::create(&source_path).unwrap(), "")
        .unwrap();
    material
        .write_private_key(
            std::fs::File::create(&local_path).unwrap(),
            "local-passphrase",
        )
        .unwrap();
    let id = shared_key_id(&source_path, None).unwrap();
    assert_eq!(id, shared_key_id(&local_path, None).unwrap());

    let mut origin = Credential {
        id: "source-credential".into(),
        name: "Deploy".into(),
        kind: CredentialKind::Key {
            path: source_path.to_string_lossy().into_owned(),
        },
    };
    source.save_credential(&origin).unwrap(); // An existing key is indexed on sync.
    for name in ["web", "worker"] {
        let mut host = Host::new(name, format!("{name}.example.test"), "ops");
        host.auth = AuthMethod::Credential {
            id: origin.id.clone(),
        };
        source.save_host(&host).unwrap();
    }
    let standalone = Credential {
        id: "standalone".into(),
        name: "Standalone".into(),
        kind: CredentialKind::Key {
            path: "/not-published".into(),
        },
    };
    let other_id = "b".repeat(43);
    source
        .save_credential_with_key_id(&standalone, Some(&other_id))
        .unwrap();

    let existing = Credential {
        id: "existing-local-id".into(),
        name: "My local label".into(),
        kind: CredentialKind::Key {
            path: local_path.to_string_lossy().into_owned(),
        },
    };
    configured.save_credential(&existing).unwrap();
    missing
        .save_credential_with_key_id(
            &Credential {
                id: "different-local-key".into(),
                name: "Deploy".into(),
                kind: standalone.kind.clone(),
            },
            Some(&"c".repeat(43)),
        )
        .unwrap();
    synchronize(&source, source_state.path(), &location, None);
    synchronize(&configured, configured_state.path(), &location, None);
    synchronize(&missing, missing_state.path(), &location, None);
    let assert_hosts = |store: &Store, credential_id: &str| {
        let hosts = store.hosts().unwrap();
        assert_eq!(hosts.len(), 2);
        assert!(hosts.iter().all(|host| matches!(&host.auth,
            AuthMethod::Credential { id } if id == credential_id)));
    };
    assert_hosts(&configured, &existing.id);
    assert_eq!(
        configured
            .credentials()
            .unwrap()
            .iter()
            .find(|entry| entry.id == existing.id)
            .unwrap()
            .kind,
        existing.kind
    );
    let mut pending = missing
        .credentials()
        .unwrap()
        .into_iter()
        .find(|entry| {
            entry.name == "Deploy"
                && matches!(&entry.kind, CredentialKind::Key { path } if path.is_empty())
        })
        .unwrap();
    assert_hosts(&missing, &pending.id);
    pending.kind = existing.kind.clone();
    assert!(
        missing
            .save_credential_with_key_id(&pending, Some(&other_id))
            .is_err()
    );
    missing
        .save_credential_with_key_id(&pending, Some(&id))
        .unwrap();
    assert_hosts(&missing, &pending.id);

    synchronize(&source, source_state.path(), &location, None);
    origin.name = "Production deploy".into();
    source
        .save_credential_with_key_id(&origin, Some(&id))
        .unwrap();
    synchronize(&source, source_state.path(), &location, None);
    synchronize(&configured, configured_state.path(), &location, None);
    assert_hosts(&configured, &existing.id);
    let renamed = configured
        .credentials()
        .unwrap()
        .into_iter()
        .find(|entry| entry.id == existing.id)
        .unwrap();
    assert_eq!(renamed.name, origin.name);
    assert_eq!(renamed.kind, existing.kind);
    let snapshot = serde_json::to_string(&configured.sync_snapshot().unwrap()).unwrap();
    assert!(snapshot.contains("Standalone"));
    assert!(
        !snapshot.contains("source-private")
            && !snapshot.contains("existing-private")
            && !snapshot.contains("local-passphrase")
            && !snapshot.contains("existing-local-id")
    );
}

#[test]
fn switching_sources_keeps_separate_merge_heads_and_resumes_on_manual_sync() {
    use super::config;
    let state = tempfile::tempdir().unwrap();
    let root = state.path();
    let a = Location::Folder(root.join("a"));
    let b = Location::Folder(root.join("b"));
    let store = Store::open_in_memory().unwrap();
    let vault = wqshell_hosts::MemorySecretStore::default();
    let sync = |location: &Location| {
        let report = super::run_for_setup(
            &store,
            root,
            location,
            "test sync password",
            &mut Zeroizing::new("token".to_owned()),
            Some(&vault),
            None,
            None,
        )
        .unwrap();
        assert!(matches!(report.outcome, Outcome::Updated { .. }));
    };
    let head = |location: &Location| {
        store
            .sync_baseline(&config::key(location).unwrap())
            .unwrap()
            .unwrap()
    };
    let mut host = Host::new("original", "example.test", "ops");
    store.save_host(&host).unwrap();
    sync(&a);
    let first = head(&a);
    host.name = "updated".into();
    store.save_host(&host).unwrap();
    sync(&b);
    let second = head(&b);
    assert_ne!(first, second);
    config::activate(root, Some(&a)).unwrap();
    assert_eq!(head(&a), first);
    sync(&a);
    assert_ne!(head(&a), first);
    assert_eq!(head(&b), second);
    assert_eq!(config::profiles(root).unwrap().len(), 2);
}

#[test]
fn legacy_pack_migrates_once_and_offline_deletion_survives_restart() {
    use super::{
        backend::{Backend, Folder},
        config,
        crypto::Encryption,
        history::History,
    };
    let root = tempfile::tempdir().unwrap();
    let cloud = tempfile::tempdir().unwrap();
    let path = root.path().join("hosts.db");
    let store = Store::open(&path).unwrap();
    let location = Location::Folder(cloud.path().to_owned());
    let mut host = Host::new("node-000", "example.test", "ops");
    store.save_host(&host).unwrap();
    let old = History::open(&config::history_path(root.path(), &location).unwrap()).unwrap();
    let id = old
        .capture(&store.sync_snapshot().unwrap(), "old", "save", None)
        .unwrap();
    let cipher = Encryption::new("test sync password", None).unwrap();
    let mut folder = Folder(cloud.path().to_owned(), 0);
    folder
        .publish(&cipher.seal(&old.pack(id).unwrap()).unwrap())
        .unwrap();
    let file = cloud.path().join("wqshell-sync.json");
    let read = || std::fs::read(&file).unwrap();
    let mut legacy: serde_json::Value = serde_json::from_slice(&read()).unwrap();
    legacy["version"] = 1.into();
    std::fs::write(&file, serde_json::to_vec(&legacy).unwrap()).unwrap();
    synchronize(&store, root.path(), &location, None);
    let first = read();
    let key = config::key(&location).unwrap();
    let saved = store.sync_baseline(&key).unwrap().unwrap();
    assert_eq!(saved, folder.fetch().unwrap()[0]);
    assert!(cipher.open(&saved).unwrap().starts_with(super::PREFIX));
    synchronize(&store, root.path(), &location, None);
    assert_eq!(first, read());
    for i in 1..=100 {
        host.name = format!("node-{i:03}");
        store.save_host(&host).unwrap();
    }
    assert_eq!(store.sync_baseline(&key).unwrap().unwrap(), saved);
    synchronize(&store, root.path(), &location, None);
    assert_eq!(first.len(), read().len());
    assert_eq!(old.head().unwrap(), Some(id));
    drop(store);
    let peer = Store::open_in_memory().unwrap();
    let peer_state = tempfile::tempdir().unwrap();
    synchronize(&peer, peer_state.path(), &location, None);
    peer.delete_host(&host.id).unwrap();
    synchronize(&peer, peer_state.path(), &location, None);
    let reopened = Store::open(&path).unwrap();
    synchronize(&reopened, root.path(), &location, None);
    assert!(reopened.host(&host.id).unwrap().is_none());
}

#[test]
fn stale_snapshot_or_baseline_cannot_advance_sync() {
    let store = Store::open_in_memory().unwrap();
    let empty = store.sync_snapshot().unwrap();
    store
        .save_host(&Host::new("node", "example.test", "ops"))
        .unwrap();
    assert!(
        !store
            .apply_sync(&empty, &empty, Some(("source", None, b"stale")))
            .unwrap()
    );
    assert!(store.sync_baseline("source").unwrap().is_none());
    let local = store.sync_snapshot().unwrap();
    assert!(
        store
            .apply_sync(&local, &local, Some(("source", None, b"saved")))
            .unwrap()
    );
    assert!(
        !store
            .apply_sync(&local, &empty, Some(("source", None, b"lost")))
            .unwrap()
    );
    assert_eq!(store.sync_snapshot().unwrap(), local);
    assert_eq!(store.sync_baseline("source").unwrap().unwrap(), b"saved");
}

#[test]
fn favorite_commands_sync_with_conflict_resolution_and_removal() {
    use wqshell_hosts::sync::Favorite;
    let shared = tempfile::tempdir().unwrap();
    let state_a = tempfile::tempdir().unwrap();
    let state_b = tempfile::tempdir().unwrap();
    let location = Location::Folder(shared.path().to_owned());
    let a = Store::open_in_memory().unwrap();
    let b = Store::open_in_memory().unwrap();
    let host = Host::new("test", "example.test", "ops");
    a.save_host(&host).unwrap();
    let original = BTreeMap::from([(
        "fav".to_owned(),
        Favorite {
            name: "Disk".into(),
            command: "df -h".into(),
            host_id: Some(host.id.clone()),
            sort_order: 2,
        },
    )]);
    a.save_favorites(&Default::default(), &original).unwrap();
    synchronize(&a, state_a.path(), &location, None);
    synchronize(&b, state_b.path(), &location, None);
    assert_eq!(b.favorites().unwrap(), original);
    for (store, text) in [(&a, "df -k"), (&b, "df -i")] {
        let mut edited = original.clone();
        edited.get_mut("fav").unwrap().command = text.into();
        store.save_favorites(&original, &edited).unwrap();
        assert!(store.save_favorites(&original, &original).is_err());
    }
    synchronize(&b, state_b.path(), &location, None);
    let report = synchronize(&a, state_a.path(), &location, None);
    let Outcome::Conflict(Merge::Conflicts(conflicts)) = report.outcome else {
        panic!("expected conflict")
    };
    let choices = BTreeMap::from([(conflicts[0].path.clone(), Side::Remote)]);
    synchronize(
        &a,
        state_a.path(),
        &location,
        Some(Resolution {
            versions: report.versions,
            choices,
        }),
    );
    assert_eq!(a.favorites().unwrap()["fav"].command, "df -i");
    a.save_favorites(&a.favorites().unwrap(), &Default::default())
        .unwrap();
    synchronize(&a, state_a.path(), &location, None);
    synchronize(&b, state_b.path(), &location, None);
    assert!(b.favorites().unwrap().is_empty());
}

#[test]
fn independent_first_favorites_merge_and_host_removal_is_scoped() {
    use wqshell_hosts::sync::{Favorite, Snapshot, merge};
    let db = Store::open_in_memory().unwrap();
    let host = Host::new("one", "example.test", "ops");
    db.save_host(&host).unwrap();
    let base = db.sync_snapshot().unwrap();
    let wire = serde_json::to_value(&base).unwrap();
    assert!(wire.get("favorites").is_none());
    assert_eq!(serde_json::from_value::<Snapshot>(wire).unwrap(), base);
    let mut local = base.clone();
    let mut remote = base.clone();
    let global = Favorite {
        name: "disk".into(),
        command: "df -h".into(),
        sort_order: 0,
        host_id: None,
    };
    local.favorites.insert("global".into(), global.clone());
    remote.favorites.insert(
        "local".into(),
        Favorite {
            host_id: Some(host.id.clone()),
            command: "pwd".into(),
            ..global
        },
    );
    let Merge::Clean(combined) = merge(&base, &local, &remote, &BTreeMap::new()).unwrap() else {
        panic!("independent additions should merge")
    };
    assert_eq!(combined.favorites.len(), 2);
    db.save_favorites(&base.favorites, &combined.favorites)
        .unwrap();
    db.delete_host(&host.id).unwrap();
    assert_eq!(db.favorites().unwrap(), local.favorites);
}

#[test]
fn reads_013_and_rejects_unknown_fields_before_writing() {
    use super::{
        backend::{Backend, Folder},
        config,
        crypto::Encryption,
    };
    let root = tempfile::tempdir().unwrap();
    let cloud = tempfile::tempdir().unwrap();
    let store = Store::open_in_memory().unwrap();
    let location = Location::Folder(cloud.path().to_owned());
    let key = config::key(&location).unwrap();
    let file = cloud.path().join("wqshell-sync.json");
    let cipher = Encryption::new("test sync password", None).unwrap();
    let mut wire = serde_json::json!({"dataset":"old","snapshot":{"hosts":{},"groups":{},"forwards":{},"shared_keys":{}}});
    let seal = |v: &serde_json::Value| {
        let mut bytes = super::PREFIX.to_vec();
        bytes.extend(serde_json::to_vec(v).unwrap());
        cipher.seal(&bytes).unwrap()
    };
    let mut folder = Folder(cloud.path().to_owned(), 0);
    folder.publish(&seal(&wire)).unwrap();
    synchronize(&store, root.path(), &location, None);
    assert!(store.favorites().unwrap().is_empty());
    let before = store.sync_baseline(&key).unwrap().unwrap();
    store
        .save_host(&Host::new("test", "example.test", "ops"))
        .unwrap();
    let current = store.sync_snapshot().unwrap();
    wire["snapshot"]["future"] = serde_json::json!({"v":1});
    let future = seal(&wire);
    std::fs::write(&file, &future).unwrap();
    let result = super::run(
        &store,
        root.path(),
        &location,
        Zeroizing::new("test sync password".into()),
        Zeroizing::new(String::new()),
        None,
    );
    assert!(result.is_err());
    assert_eq!(std::fs::read(file).unwrap(), future);
    assert_eq!(store.sync_baseline(&key).unwrap().unwrap(), before);
    assert_eq!(store.sync_snapshot().unwrap(), current);
}
