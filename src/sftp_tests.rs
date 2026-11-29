use super::{
    FileEntry, TransferLog, directory_nodes, fallback_tree, flatten_tree, format_owner_group,
    merge_tree_state, parent_path, prepare_tree_navigation, reveal_tree_path, valid_remote_name,
};

fn directory(path: &str) -> FileEntry {
    FileEntry {
        name: path.rsplit('/').next().unwrap_or(path).into(),
        path: path.into(),
        is_dir: true,
        size: 0,
        modified: None,
        permissions: None,
        owner: None,
        group: None,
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
            permissions: None,
            owner: None,
            group: None,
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
fn selecting_a_tree_directory_reveals_it_without_rebuilding_the_tree() {
    let entries = vec![
        directory("/home/deploy/app"),
        directory("/home/deploy/logs"),
    ];
    let mut tree = Some(fallback_tree("/home/deploy", &entries));
    let app = tree
        .as_mut()
        .and_then(|root| super::tree_node_mut(root, "/home/deploy/app"))
        .unwrap();
    app.loaded = true;
    app.expanded = false;
    reveal_tree_path(&mut tree, "/home/deploy/app");
    let app = tree
        .as_mut()
        .and_then(|root| super::tree_node_mut(root, "/home/deploy/app"))
        .unwrap();
    assert!(app.expanded);
    assert!(app.loaded);
    assert!(app.children.is_empty());
}

#[test]
fn clicking_an_unloaded_tree_row_or_chevron_opens_its_listing() {
    for toggle in [false, true] {
        let mut tree = Some(fallback_tree(
            "/home/deploy",
            &[directory("/home/deploy/app")],
        ));
        assert!(prepare_tree_navigation(
            &mut tree,
            "/home/deploy",
            "/home/deploy/app",
            toggle,
        ));
        let app = tree
            .as_mut()
            .and_then(|root| super::tree_node_mut(root, "/home/deploy/app"))
            .unwrap();
        assert!(app.expanded);
        assert!(app.loading);
        assert!(!app.loaded);
    }
}

#[test]
fn chevron_collapses_the_selected_directory_without_reloading_it() {
    let mut tree = Some(fallback_tree("/home/deploy/app", &[]));
    assert!(!prepare_tree_navigation(
        &mut tree,
        "/home/deploy/app",
        "/home/deploy/app",
        true,
    ));
    let app = tree
        .as_mut()
        .and_then(|root| super::tree_node_mut(root, "/home/deploy/app"))
        .unwrap();
    assert!(!app.expanded);
    assert!(app.loaded);
    assert!(!app.loading);
}

#[test]
fn selecting_a_loaded_tree_directory_opens_it_and_its_children() {
    let mut tree = Some(fallback_tree(
        "/home/deploy",
        &[directory("/home/deploy/app")],
    ));
    let app = tree
        .as_mut()
        .and_then(|root| super::tree_node_mut(root, "/home/deploy/app"))
        .unwrap();
    app.loaded = true;
    app.expanded = false;
    assert!(prepare_tree_navigation(
        &mut tree,
        "/home/deploy",
        "/home/deploy/app",
        false,
    ));
    let app = tree
        .as_mut()
        .and_then(|root| super::tree_node_mut(root, "/home/deploy/app"))
        .unwrap();
    assert!(app.expanded);
    assert!(!app.loading);
}

#[test]
fn clicking_a_missing_tree_directory_does_not_start_a_listing() {
    let mut tree = Some(fallback_tree("/home/deploy", &[]));
    assert!(!prepare_tree_navigation(
        &mut tree,
        "/home/deploy",
        "/home/deploy/missing",
        true,
    ));
}

#[test]
fn rebuilding_a_tree_keeps_expansion_but_uses_the_fresh_listing() {
    let mut previous = fallback_tree(
        "/home/deploy/app",
        &[
            directory("/home/deploy/app/old"),
            directory("/home/deploy/app/keep"),
        ],
    );
    super::tree_node_mut(&mut previous, "/home/deploy/app/keep")
        .unwrap()
        .expanded = true;
    let mut current = fallback_tree("/home/deploy/app", &[directory("/home/deploy/app/new")]);
    merge_tree_state(&previous, &mut current, "/home/deploy/app");
    let names: Vec<_> = super::tree_node_mut(&mut current, "/home/deploy/app")
        .unwrap()
        .children
        .iter()
        .map(|node| node.name.as_str())
        .collect();
    assert_eq!(names, ["new", "keep"]);
    assert!(
        super::tree_node_mut(&mut current, "/home/deploy/app/keep")
            .unwrap()
            .expanded
    );
}

#[test]
fn local_folder_size_counts_nested_files_without_following_symlinks() {
    let root = tempfile::tempdir().unwrap();
    std::fs::create_dir(root.path().join("nested")).unwrap();
    std::fs::write(root.path().join("a.txt"), b"abc").unwrap();
    std::fs::write(root.path().join("nested/b.txt"), b"de").unwrap();
    let outside = tempfile::tempdir().unwrap();
    std::fs::write(outside.path().join("outside.txt"), b"ignored").unwrap();
    #[cfg(unix)]
    std::os::unix::fs::symlink(
        outside.path().join("outside.txt"),
        root.path().join("linked.txt"),
    )
    .unwrap();
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    assert_eq!(
        runtime
            .block_on(super::local_folder_size(root.path()))
            .unwrap(),
        5
    );
}

#[test]
fn toolbar_matches_finalshell_order_and_leaves_mutations_to_context_menus() {
    let source = include_str!("sftp.rs");
    let toolbar = source
        .split_once("fn render_path_bar")
        .unwrap()
        .1
        .split_once("fn render_tree_row")
        .unwrap()
        .0;
    let actions = [
        "sftp-up",
        "sftp-refresh",
        "sftp-home",
        "sftp-follow-terminal",
        "sftp-upload",
        "sftp-upload-folder",
        "sftp-download",
        "sftp-download-list",
    ];
    let positions: Vec<_> = actions
        .iter()
        .map(|action| {
            toolbar
                .find(&format!("Button::new(\"{action}\")"))
                .unwrap_or_else(|| panic!("missing toolbar action {action}"))
        })
        .collect();
    assert!(positions.windows(2).all(|pair| pair[0] < pair[1]));
    for removed in ["sftp-new-folder", "sftp-rename", "sftp-delete"] {
        assert!(!source.contains(&format!("Button::new(\"{removed}\")")));
    }
    assert!(source.contains("PopupMenuItem::new(t!(\"New folder\"))"));
    assert!(source.contains("PopupMenuItem::new(t!(\"Rename\"))"));
    assert!(source.contains("PopupMenuItem::new(t!(\"Delete…\"))"));
}

#[test]
fn context_menus_copy_file_and_directory_paths() {
    let source = include_str!("sftp.rs");
    let copy_path = source
        .split_once("fn copy_path")
        .unwrap()
        .1
        .split_once("fn refresh")
        .unwrap()
        .0;
    assert!(copy_path.contains("cx.write_to_clipboard(ClipboardItem::new_string(path))"));
    assert!(copy_path.contains("t!(\"Path copied.\")"));

    let tree_row = source
        .split_once("fn render_tree_row")
        .unwrap()
        .1
        .split_once("fn render_tree(")
        .unwrap()
        .0;
    assert!(tree_row.contains(".context_menu("));
    assert!(tree_row.contains("event.standard_click()"));
    assert!(tree_row.contains("PopupMenuItem::new(t!(\"Open\"))"));
    assert!(tree_row.contains("PopupMenuItem::new(t!(\"Copy path\"))"));

    let remote_row = source
        .split_once("fn render_remote_row")
        .unwrap()
        .1
        .split_once("fn activate_remote_row")
        .unwrap()
        .0;
    assert!(remote_row.contains("PopupMenuItem::new(t!(\"Copy path\"))"));

    let remote_list = source
        .split_once("fn render_remote_list")
        .unwrap()
        .1
        .split_once("fn render_status")
        .unwrap()
        .0;
    assert!(remote_list.contains("PopupMenuItem::new(t!(\"Copy path\"))"));
    assert!(remote_list.contains(".disabled(current_path.is_empty())"));
}

#[test]
fn parent_paths_stop_at_the_remote_root() {
    assert_eq!(parent_path("/home/deploy").as_deref(), Some("/home"));
    assert_eq!(parent_path("/home").as_deref(), Some("/"));
    assert_eq!(parent_path("/"), None);
}

#[test]
fn owner_and_group_fall_back_to_available_values() {
    assert_eq!(
        format_owner_group(Some("deploy"), Some("www-data")),
        "deploy/www-data"
    );
    assert_eq!(format_owner_group(Some("1000"), None), "1000");
    assert_eq!(format_owner_group(None, Some("1000")), "/1000");
    assert_eq!(format_owner_group(None, None), "—");
}

#[test]
fn file_layout_keeps_headers_outside_the_scrolling_panes() {
    let source = include_str!("sftp.rs");
    let path_bar = source
        .split_once("fn render_path_bar")
        .unwrap()
        .1
        .split_once("fn render_tree_row")
        .unwrap()
        .0;
    assert!(path_bar.contains(".h(px(44.))"));
    assert!(path_bar.contains(".w_full()"));
    let path_input_position = path_bar.find(".id(\"sftp-path-input\")").unwrap();
    assert!(path_bar[..path_input_position].contains("Input::new("));
    let path_field = &path_bar[path_input_position..]
        .split_once(".child(\n                h_flex()")
        .unwrap()
        .0;
    assert!(path_field.contains(".h(px(32.))"));
    assert!(path_field.contains(".items_center()"));
    assert!(path_field.contains(".flex_1()"));
    assert!(!path_field.contains(".flex_none()"));
    assert!(!path_bar.contains("sftp-path-display"));

    let render = source
        .split_once("impl Render for SftpView")
        .unwrap()
        .1
        .split_once("impl Render for TransferLog")
        .unwrap()
        .0;
    assert!(render.contains("self.ensure_path_input(window, cx);"));
    assert!(render.contains("self.sync_path_input(window, cx);"));
    assert!(render.find("ensure_path_input").unwrap() < render.find("render_path_bar").unwrap());
    assert!(source.contains("InputEvent::PressEnter"));
    assert!(source.contains("this.submit_path(path, cx);"));

    let tree = source
        .split_once("fn render_tree(")
        .unwrap()
        .1
        .split_once("fn render_remote_row")
        .unwrap()
        .0;
    assert!(!tree.contains("t!(\"Directories\")"));
    assert!(tree.contains(".overflow_y_scrollbar()"));
    assert!(tree.contains(".id(\"remote-tree-scroll\")"));

    let remote = source
        .split_once("fn render_remote_list")
        .unwrap()
        .1
        .split_once("fn render_status")
        .unwrap()
        .0;
    let header_start = remote.find("remote-files-header").unwrap();
    let list_start = remote
        .find(".id((\"remote-files\", self.listing_request))")
        .unwrap();
    let header = &remote[header_start..list_start];
    assert!(header_start < list_start);
    assert!(header.contains(".w_full()"));
    assert!(header.contains(".bg(visual::chrome(cx))"));
    assert!(header.contains(".text_color(cx.theme().foreground)"));
    assert!(header.contains("t!(\"Permissions\")"));
    assert!(header.contains("t!(\"Owner/group\")"));
    assert!(remote[..header_start].contains(".h_full()"));
    assert!(remote[list_start..].contains(".overflow_y_scrollbar()"));
    assert!(remote[list_start..].contains("self.listing_request"));
    assert!(!remote.contains("remote_scroll"));
    assert!(remote.contains("self.remote.entries.is_empty()"));
    let entries_branch = remote.find("self.remote.entries.is_empty()").unwrap();
    let rows_branch = remote
        .find(".map(|(index, entry)| self.render_remote_row(index, entry, cx))")
        .unwrap();
    assert!(entries_branch < rows_branch);
    assert!(remote[entries_branch..rows_branch].contains("if self.remote.loading {"));

    let initial = source
        .split_once("pub fn new(")
        .unwrap()
        .1
        .split_once("fn rebuild_remote_tree")
        .unwrap()
        .0;
    assert!(
        initial.find("let entries = list_remote").unwrap()
            < initial.find("Ok((home, entries))").unwrap()
    );
    assert!(!initial.contains("build_remote_tree(&sftp, &home, &entries)"));
}
