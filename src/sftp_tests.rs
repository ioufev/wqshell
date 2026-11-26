use super::{
    FileEntry, TransferLog, directory_nodes, fallback_tree, flatten_tree, parent_path,
    valid_remote_name,
};

fn directory(path: &str) -> FileEntry {
    FileEntry {
        name: path.rsplit('/').next().unwrap_or(path).into(),
        path: path.into(),
        is_dir: true,
        size: 0,
        modified: None,
    }
}

#[test]
fn fallback_tree_exposes_the_current_directory_and_its_children() {
    let tree = fallback_tree(
        "/home/deploy/app",
        &[
            directory("/home/deploy/app/logs"),
            directory("/home/deploy/app/data"),
        ],
    );
    let mut rows = Vec::new();
    flatten_tree(&tree, 0, &mut rows);
    let paths: Vec<_> = rows.iter().map(|row| row.path.as_str()).collect();
    assert_eq!(
        paths,
        [
            "/",
            "/home",
            "/home/deploy",
            "/home/deploy/app",
            "/home/deploy/app/logs",
            "/home/deploy/app/data"
        ]
    );
    assert!(rows.iter().take(4).all(|row| row.expanded));
}

#[test]
fn tree_node_children_keep_absolute_paths() {
    let entries = vec![
        FileEntry {
            name: "notes.txt".into(),
            path: "/notes.txt".into(),
            is_dir: false,
            size: 12,
            modified: None,
        },
        directory("/src"),
    ];
    let children = directory_nodes(&entries);
    assert_eq!(children.len(), 1);
    assert_eq!(children[0].name, "src");
    assert_eq!(children[0].path, "/src");
}

#[test]
fn remote_names_reject_path_segments_and_empty_values() {
    assert!(valid_remote_name("notes.txt"));
    assert!(valid_remote_name("新文件.txt"));
    for invalid in ["", ".", "..", "a/b", "../escape", "bad\0name"] {
        assert!(!valid_remote_name(invalid), "{invalid:?} must be rejected");
    }
}

#[test]
fn transfer_log_keeps_progress_and_completion_with_the_owning_transfer() {
    let mut log = TransferLog::default();
    let id = log.begin("notes.txt".into(), "web-1".into(), true, 100);
    log.progress(id + 1, 90);
    assert_eq!(log.active.as_ref().unwrap().transferred, 0);
    log.progress(id, 40);
    log.finish(id + 1, Some(90), None);
    assert!(log.active.is_some());
    assert!(log.history.is_empty());
    log.finish(id, Some(40), None);
    assert!(log.active.is_none());
    assert_eq!(log.history.len(), 1);
    assert_eq!(log.history[0].name, "notes.txt");
    assert_eq!(log.history[0].bytes, 40);
}

#[test]
fn parent_paths_stop_at_the_remote_root() {
    assert_eq!(parent_path("/home/deploy").as_deref(), Some("/home"));
    assert_eq!(parent_path("/home").as_deref(), Some("/"));
    assert_eq!(parent_path("/"), None);
}
