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
    let review = |versions: &std::collections::BTreeSet<git2::Oid>| {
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
    assert_eq!(
        std::fs::read_dir(storage.path().join("wqshell-sync-v1"))
            .unwrap()
            .count(),
        1
    );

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
fn offline_edits_conflicts_deletions_and_restore_use_shared_git_ancestry() {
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
    let Outcome::Updated { entries, .. } = report.outcome else {
        panic!("independent edits should merge")
    };
    let merged = b.host(&host.id).unwrap().unwrap();
    assert_eq!(merged.name, local.name);
    assert_eq!(merged.port, remote.port);
    assert!(entries.iter().any(|entry| entry.revision.action == "merge"));
    let older = entries.last().unwrap().id;
    super::restore(&b, state_b.path(), older).unwrap();
    assert_eq!(
        super::entries(state_b.path()).unwrap()[0].revision.action,
        "restore"
    );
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
    tree.insert("wqshell-sync.txt", repo.blob(b"wqshell").unwrap(), 0o100644)
        .unwrap();
    let tree = repo.find_tree(tree.write().unwrap()).unwrap();
    let sig = Signature::now("Test", "test@example.invalid").unwrap();
    repo.commit(Some("HEAD"), &sig, &sig, "initial", &tree, &[])
        .unwrap();
    let mut one = Gist::test_remote(remote_dir.path());
    let mut two = Gist::test_remote(remote_dir.path());
    assert!(one.fetch().unwrap().is_empty());
    assert!(two.fetch().unwrap().is_empty());
    one.publish(git2::Oid::zero(), b"first").unwrap();
    let error = two.publish(git2::Oid::zero(), b"second").unwrap_err();
    assert!(error.is::<super::backend::ConcurrentPublish>(), "{error}");
    assert_eq!(two.fetch().unwrap(), vec![b"first".to_vec()]);
    let commit = repo.head().unwrap().peel_to_commit().unwrap();
    let tree = commit.tree().unwrap();
    assert_eq!(tree.len(), 1);
    let entry = tree.get_name("wqshell-sync.json").unwrap();
    let blob = repo.find_blob(entry.id()).unwrap();
    let document: serde_json::Value = serde_json::from_slice(blob.content()).unwrap();
    assert_eq!(document["format"], "wqshell-sync");
    assert_eq!(document["version"], 1);
    assert_eq!(document["revision"], 1);
    assert!(document["updated_at"].is_string());
    assert_eq!(document["encryption"]["cipher"], "aes-256-gcm");
    assert_eq!(document["payload"], "Zmlyc3Q=");

    two.publish(git2::Oid::zero(), b"next").unwrap();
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
        capture_pending, open_history, synchronize,
    };
    struct DisconnectAfterWrite(Folder);
    impl Backend for DisconnectAfterWrite {
        fn fetch(&mut self) -> anyhow::Result<Vec<Vec<u8>>> {
            self.0.fetch()
        }
        fn publish(&mut self, head: git2::Oid, payload: &[u8]) -> anyhow::Result<()> {
            self.0.publish(head, payload)?;
            anyhow::bail!("connection closed after the upload")
        }
    }

    let storage = tempfile::tempdir().unwrap();
    let state = tempfile::tempdir().unwrap();
    let store = Store::open_in_memory().unwrap();
    let host = Host::new("production", "example.test", "ops");
    store.save_host(&host).unwrap();
    let (_lock, history, device) = open_history(state.path()).unwrap();
    let (current, local) = capture_pending(&store, &history, &device).unwrap();
    let mut interrupted = DisconnectAfterWrite(Folder(storage.path().to_owned(), device.clone()));
    assert!(
        synchronize(
            &store,
            &history,
            &device,
            &mut interrupted,
            "test sync password",
            None,
            current.clone(),
            local,
            None,
        )
        .is_err()
    );
    let report = synchronize(
        &store,
        &history,
        &device,
        &mut interrupted,
        "test sync password",
        None,
        current,
        local,
        None,
    )
    .unwrap();
    let Outcome::Updated { entries, .. } = report.outcome else {
        panic!("retry should find its existing upload")
    };
    assert_eq!(entries.len(), 1);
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
