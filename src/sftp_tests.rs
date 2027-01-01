use super::{
    FileEntry, TransferLog, directory_nodes, fallback_tree, flatten_tree, format_owner_group,
    merge_tree_state, parent_path, prepare_tree_navigation, reveal_tree_path, valid_remote_name,
};

fn directory(path: &str) -> FileEntry {
    FileEntry {
        name: path.rsplit('/').next().unwrap_or(path).into(),
        path: path.into(),
        is_dir: true,
        is_symlink: false,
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
            is_symlink: false,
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
    let id = log.begin("notes.txt".into(), "web-1".into(), true, 100, None);
    let mut stale = log.active.clone().unwrap();
    stale.id = id + 1;
    stale.transferred = 90;
    assert!(!log.publish(stale));
    assert_eq!(log.active.as_ref().unwrap().transferred, 0);
    log.active
        .as_mut()
        .unwrap()
        .sample(40, std::time::Instant::now());
    log.finish(id + 1, Some(90), None, false);
    assert!(log.active.is_some());
    assert!(log.history.is_empty());
    log.finish(id, Some(40), None, false);
    assert!(log.active.is_none());
    assert_eq!(log.history.len(), 1);
    assert_eq!(log.history[0].name, "notes.txt");
    assert_eq!(log.history[0].bytes, 40);
    let destination = std::path::PathBuf::from("/downloads/chosen/renamed.tar");
    let id = log.begin(
        "archive.tar".into(),
        "web-1".into(),
        false,
        0,
        Some(destination.clone()),
    );
    log.finish(id, Some(0), None, false);
    assert_eq!(log.history[0].download_path, Some(destination));
    let failed = log.begin("failed.txt".into(), "web-1".into(), false, 0, None);
    log.finish(failed, None, Some("failed".into()), false);
    let active = log.begin("active.txt".into(), "web-1".into(), true, 0, None);
    log.clear_history();
    assert!(log.history.is_empty());
    assert_eq!(
        log.active.as_ref().map(|transfer| transfer.id),
        Some(active)
    );
}

#[test]
fn transfer_progress_calculates_percentage_speed_and_eta() {
    let mut log = TransferLog::default();
    log.begin("archive.tar".into(), "web-1".into(), false, 1000, None);
    let active = log.active.as_mut().unwrap();
    active.sample_at = std::time::Instant::now() - std::time::Duration::from_secs(2);
    active.sample(250, std::time::Instant::now());
    let active = log.active.as_ref().unwrap();
    assert_eq!(super::transfer_percent(active), 25.);
    assert!((active.speed - 125.).abs() < 1.);
    assert!(super::transfer_eta(active).is_some_and(|seconds| (6..=7).contains(&seconds)));
    assert_eq!(super::format_transfer_duration(65), "1m 5s");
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
    let mut current = fallback_tree(
        "/home/deploy/app",
        &[
            directory("/home/deploy/app/new"),
            directory("/home/deploy/app/keep"),
        ],
    );
    super::tree_node_mut(&mut previous, "/home/deploy/app/old")
        .unwrap()
        .expanded = true;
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
fn directory_history_traverses_and_branches_only_after_success() {
    let mut history = super::DirectoryHistory::default();
    for path in ["/", "/home", "/tmp"] {
        history.visit(path, None);
    }
    assert_eq!(history.target(-1), Some((1, "/home")));
    assert_eq!(history.target(1), None);
    history.visit("/home", Some(1));
    history.visit("/home", None);
    assert_eq!(history.target(1), Some((2, "/tmp")));
    history.visit("/tmp", Some(2));
    history.visit("/home", Some(1));
    history.visit("/var", None);
    assert_eq!(history.target(1), None);
    assert_eq!(history.target(-1), Some((1, "/home")));
    for i in 0..150 {
        history.visit(&format!("/dir-{i}"), None);
    }
    assert_eq!(history.paths.len(), 100);
    assert_eq!(history.target(-1), Some((98, "/dir-148")));
}

#[test]
fn toolbar_starts_with_path_and_inline_bookmarks_before_navigation() {
    let source = include_str!("sftp.rs");
    let toolbar = source
        .split_once("fn render_path_bar")
        .unwrap()
        .1
        .split_once("fn render_tree_row")
        .unwrap()
        .0;
    let field = source
        .split_once("fn path_field(")
        .unwrap()
        .1
        .split_once("fn path_choices(")
        .unwrap()
        .0;
    assert!(field.contains("self.path_choices(cx)"));
    let toolbar = toolbar.replace("self.path_field(window, cx)", field);
    let actions = [
        "sftp-up",
        "sftp-refresh",
        "sftp-open-terminal",
        "sftp-locate-terminal",
        "sftp-upload",
        "sftp-upload-folder",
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
    let path = toolbar.find("sftp-path-input").unwrap();
    let bookmark = toolbar.find(".suffix(bookmarks)").unwrap();
    assert!(path < bookmark && bookmark < positions[0]);
    assert!(!toolbar.contains("sftp-back") && !toolbar.contains("sftp-forward"));
    assert!(toolbar.find("render_transfer_popover(").unwrap() > *positions.last().unwrap());
    assert!(!toolbar.contains("sftp-follow-terminal"));
    assert!(!source.contains("FollowTerminal"));
    for icon in [
        "IconName::ArrowUp",
        "IconName::RefreshCw",
        "IconName::CloudUpload",
    ] {
        assert!(
            toolbar.contains(icon),
            "missing transfer toolbar icon {icon}"
        );
    }
    let popover = source
        .split_once("fn render_transfer_popover(")
        .unwrap()
        .1
        .split_once("fn download_folder_bar(")
        .unwrap()
        .0;
    assert!(popover.contains("IconName::List"));
    assert!(source.contains("PopupMenuItem::new(t!(\"Download\"))"));
    assert!(!toolbar[positions[0]..].contains(".xsmall()"));
    for removed in [
        "sftp-rename",
        "sftp-delete",
        "sftp-home",
        "sftp-new-folder",
        "sftp-download",
    ] {
        assert!(!source.contains(&format!("Button::new(\"{removed}\")")));
    }
    assert!(source.contains("PopupMenuItem::new(t!(\"New folder\"))"));
    assert!(source.contains("PopupMenuItem::new(t!(\"Rename\"))"));
    assert!(source.contains("PopupMenuItem::new(t!(\"Delete\"))"));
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
    assert!(tree_row.contains("PopupMenuItem::new(t!(\"Copy folder path\"))"));
    assert!(tree_row.contains(".item(terminal_item)"));

    let remote_row = source
        .split_once("fn render_remote_row")
        .unwrap()
        .1
        .split_once("fn activate_remote_row")
        .unwrap()
        .0;
    assert!(remote_row.contains("t!(\"Copy file path\")"));
    assert!(remote_row.contains("t!(\"Copy folder path\")"));

    let remote_list = source
        .split_once("fn render_remote_list")
        .unwrap()
        .1
        .split_once("fn render_status")
        .unwrap()
        .0;
    assert!(remote_list.contains("PopupMenuItem::new(t!(\"Copy current folder path\"))"));
    assert!(remote_list.contains(".disabled(current_path.is_empty())"));
}

#[test]
fn text_editor_entry_reuses_the_sftp_session_and_refreshes_after_save() {
    let source = include_str!("sftp.rs");
    let open = source
        .split_once("fn open_text_entry")
        .unwrap()
        .1
        .split_once("fn enter_row")
        .unwrap()
        .0;
    assert!(open.contains("if entry.is_dir || self.remote.loading"));
    assert!(open.contains("self.transfers.read(cx).active.is_some()"));
    assert!(open.contains("let sftp = self.sftp.clone();"));
    assert!(open.contains("operation_runtime"));
    assert!(open.contains(".open_editor_text("));
    assert!(!open.contains("let result = sftp.read_text("));
    assert!(open.contains("RemoteEditorWindow::open_file("));
    assert!(open.contains("editor.activate_path(&entry.path, cx)"));
    assert!(open.contains("view.refresh(cx)"));
    assert!(open.contains("editor_error(&err)"));
}

#[test]
fn file_context_menus_offer_editing_and_double_click_opens_the_editor() {
    let source = include_str!("sftp.rs");
    let row = source
        .split_once("fn render_remote_row")
        .unwrap()
        .1
        .split_once("fn activate_remote_row")
        .unwrap()
        .0;
    let conditional = row
        .split_once(".when(!menu_entry.is_dir")
        .unwrap()
        .1
        .split_once("t!(\"Copy folder path\")")
        .unwrap()
        .0;
    assert!(conditional.contains("PopupMenuItem::new(t!(\"Edit\"))"));
    assert!(conditional.contains("view.open_text_entry("));
    for operation in [
        "New file",
        "New folder",
        "Upload…",
        "Upload file…",
        "Upload folder…",
        "Refresh",
    ] {
        assert!(
            !row.contains(&format!("t!(\"{operation}\")")),
            "{operation} belongs to the current folder menu"
        );
    }
    assert!(row.contains("t!(\"Open\")"));
    assert!(row.contains("t!(\"Download\")"));
    let directory_only = row
        .split_once(".when(menu_entry.is_dir")
        .unwrap()
        .1
        .split_once(".when(!menu_entry.is_dir")
        .unwrap()
        .0;
    assert!(directory_only.contains("view.choose_packed_download("));

    let enter = source
        .split_once("fn enter_row")
        .unwrap()
        .1
        .split_once("fn go_up")
        .unwrap()
        .0;
    assert!(enter.contains("self.open_text_entry(entry, window, cx);"));
    assert!(!enter.contains("choose_download"));
}

#[test]
fn blank_file_list_context_menu_offers_current_folder_actions() {
    let source = include_str!("sftp.rs");
    let list = source
        .split_once("fn render_remote_list")
        .unwrap()
        .1
        .split_once("fn render_status")
        .unwrap()
        .0;
    let blank = list.split_once(".id(\"remote-files-blank\")").unwrap().1;
    assert!(blank.contains("PopupMenuItem::new(t!(\"New file\"))"));
    assert!(blank.contains("view.new_file(window, cx)"));
    assert!(blank.contains("view.select_upload_folder(window.window_handle()"));
    assert!(!blank.contains("Upload as Archive"));
    assert!(blank.contains(".item(open_in_terminal_item("));
    assert!(!blank.contains("view.confirm_delete_entry("));
    assert!(blank.contains(".disabled(transferring || loading)"));
}

#[test]
fn new_file_prompts_for_a_name_and_creates_an_empty_remote_file() {
    let source = include_str!("sftp.rs");
    let new_file = source
        .split_once("fn new_file")
        .unwrap()
        .1
        .split_once("fn create_file")
        .unwrap()
        .0;
    assert!(new_file.contains("open_remote_name_dialog("));
    assert!(new_file.contains("RemoteNamePrompt::NewFile"));
    assert!(new_file.contains("view.create_file(join_posix(&base, &name), cx)"));

    let create = source
        .split_once("fn create_file")
        .unwrap()
        .1
        .split_once("fn rename_entry")
        .unwrap()
        .0;
    assert!(create.contains("sftp.create_file(&path).await"));
    assert!(create.contains("t!(\"File created.\")"));
    assert!(create.contains("this.refresh_changed(&refresh, cx)"));

    let sftp = include_str!("../crates/wqshell-sftp/src/lib.rs");
    assert!(sftp.contains("OpenFlags::CREATE | OpenFlags::WRITE | OpenFlags::EXCLUDE"));
}

#[test]
fn editor_binds_save_and_guards_dirty_close_operations() {
    let source = include_str!("remote_editor.rs");
    let shortcuts = include_str!("shortcuts.rs");
    assert!(shortcuts.contains("id: \"save-file\""));
    assert!(shortcuts.contains("context: Some(\"RemoteEditor\")"));
    assert!(shortcuts.contains("mac: \"cmd-s\""));
    assert!(shortcuts.contains("other: \"ctrl-s\""));
    let open = source.split_once("pub(crate) fn open_file(").unwrap().1;
    assert!(
        !open
            .split_once("struct RemoteEditorTabs")
            .unwrap()
            .0
            .contains("bind_keys")
    );
    assert!(include_str!("main.rs").contains("wqshell::shortcuts::init(cx);"));
    assert!(source.contains(".key_context(CONTEXT)"));
    assert!(source.contains("window.on_window_should_close("));
    assert!(!source.contains("open-remote-editor-tab"));
    assert!(source.contains("let save_enabled = !busy && dirty && !self.preview;"));
    assert!(source.contains("if self.busy {"));
    assert!(source.contains("Save your changes before closing?"));
    let confirm_reload = source
        .split_once("fn confirm_reload")
        .unwrap()
        .1
        .split_once("fn request_close")
        .unwrap()
        .0;
    let on_ok = confirm_reload.split_once(".on_ok(").unwrap().1;
    assert!(
        on_ok.find("window.close_dialog(cx);").unwrap() < on_ok.find("this.start_reload").unwrap()
    );
    let arguments = source
        .split_once(".write_checked_edit(")
        .unwrap()
        .1
        .split_once(".await")
        .unwrap()
        .0;
    let compact = arguments.split_whitespace().collect::<String>();
    assert_eq!(
        compact.strip_suffix(')').unwrap().trim_end_matches(','),
        "&operation_path,&transfer_text,&stamp,encoding,crlf,Some(&original)"
    );
    assert!(source.contains("this.saved_text = text;"));
    assert!(source.contains("this.stamp = Some(stamp);"));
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
    let field = source
        .split_once("fn path_field(")
        .unwrap()
        .1
        .split_once("fn path_choices(")
        .unwrap()
        .0;
    assert!(field.contains("self.path_choices(cx)"));
    let path_bar = path_bar.replace("self.path_field(window, cx)", field);
    assert!(path_bar.contains(".h(px(44.))"));
    assert!(path_bar.contains(".w_full()"));
    let path_input_position = path_bar.find(".id(\"sftp-path-input\")").unwrap();
    assert!(path_bar[..path_input_position].contains("Input::new("));
    let path_field = &path_bar[path_input_position..]
        .split_once("Toolbar::new(\"sftp-tools\")")
        .unwrap()
        .0;
    assert!(path_field.contains(".h(px(32.))"));
    assert!(path_field.contains(".flex_1()"));
    assert!(path_bar.contains("field_input"));
    assert!(!path_bar.contains("sftp-path-display"));
    assert!(!path_bar.contains("sftp-edit-path"));
    assert!(!path_bar.contains("sftp-copy-path"));
    assert!(!path_bar.contains("open_bookmark_dialog("));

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
    assert!(source.contains("this.submit_path(input.read(cx).value().to_string(), cx);"));

    let tree = source
        .split_once("fn render_tree(")
        .unwrap()
        .1
        .split_once("fn render_remote_row")
        .unwrap()
        .0;
    assert!(!tree.contains("t!(\"Directories\")"));
    assert!(tree.contains("\"remote-tree\""));
    assert!(tree.contains("&self.tree_scroll"));

    let remote = source
        .split_once("fn render_remote_list")
        .unwrap()
        .1
        .split_once("fn render_status")
        .unwrap()
        .0;
    let header_start = remote.find("file_list_header(").unwrap();
    let list_start = remote.find("\"remote-files\"").unwrap();
    assert!(remote.contains(".overflow_x_scrollbar()"));
    let header = source
        .split_once("fn file_list_header<")
        .unwrap()
        .1
        .split_once("fn file_scroll_pane(")
        .unwrap()
        .0;
    assert!(header_start < list_start);
    assert!(header.contains(".w_full()"));
    assert!(header.contains(".bg(visual::chrome(cx))"));
    assert!(header.contains(".text_color(cx.theme().foreground)"));
    assert!(header.contains("t!(\"Permissions\")"));
    assert!(header.contains("t!(\"Owner/group\")"));
    assert!(remote[..header_start].contains(".h_full()"));
    assert!(remote[list_start..].contains("&self.remote_scroll"));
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
            < initial.find("Ok((home.clone(), home, entries))").unwrap()
    );
    assert!(!initial.contains("build_remote_tree(&sftp, &home, &entries)"));
}

#[test]
fn archive_keeps_the_selected_folder_name_and_empty_subfolders() {
    let staging = tempfile::tempdir().unwrap();
    let from = staging.path().join("-sample folder");
    std::fs::create_dir_all(from.join("empty")).unwrap();
    std::fs::write(from.join("note.txt"), b"archive contents").unwrap();
    let archive = staging.path().join("test.tar.gz");
    tokio::runtime::Runtime::new()
        .unwrap()
        .block_on(super::pack_directory(&from, &archive))
        .unwrap();
    let list = std::process::Command::new("tar")
        .arg("-tzf")
        .arg(&archive)
        .output()
        .unwrap();
    assert!(list.status.success());
    let list = String::from_utf8(list.stdout).unwrap();
    assert!(list.lines().any(|name| name == "-sample folder/empty/"));
    assert!(list.lines().any(|name| name == "-sample folder/note.txt"));
}

#[test]
fn archive_rejects_remote_names_that_could_escape_the_staging_folder() {
    for invalid in [
        "",
        ".",
        "..",
        "../secrets",
        "/root",
        "..\\secrets",
        "C:outside",
    ] {
        assert!(super::archive_member(invalid).is_err());
    }
    assert!(super::archive_member("报告 2026.txt").is_ok());
}

#[gpui_kit::test]
fn remote_name_dialogs_accept_typing_without_clicking_the_field(cx: &mut gpui_kit::TestAppContext) {
    use gpui_kit::component::Root;
    use gpui_kit::test::TestWindowExt as _;
    use gpui_kit::{AppContext as _, Context, IntoElement, Render, Window, div, px, size};

    struct Content;
    impl Render for Content {
        fn render(&mut self, _window: &mut Window, _cx: &mut Context<Self>) -> impl IntoElement {
            div()
        }
    }

    cx.update(gpui_kit::init);
    let handle = cx.open_window(size(px(800.), px(600.)), |window, cx| {
        let content = cx.new(|_| Content);
        Root::new(content, window, cx)
    });
    let saved = std::rc::Rc::new(std::cell::RefCell::new(None));
    for (prompt, field, typed, expected) in [
        (
            super::RemoteNamePrompt::NewFile,
            "file-name",
            "report.txt",
            "report.txt",
        ),
        (
            super::RemoteNamePrompt::NewFolder,
            "folder-name",
            "reports",
            "reports",
        ),
        (
            super::RemoteNamePrompt::Rename {
                name: "报告.txt",
                is_dir: false,
            },
            "rename-name",
            "notes",
            "notes.txt",
        ),
        (
            super::RemoteNamePrompt::Rename {
                name: ".bashrc",
                is_dir: false,
            },
            "rename-name",
            "shell",
            "shell",
        ),
        (
            super::RemoteNamePrompt::Rename {
                name: "a.b",
                is_dir: true,
            },
            "rename-name",
            "archive",
            "archive",
        ),
    ] {
        let result = saved.clone();
        cx.update_window(handle.into(), |_, window, cx| {
            super::open_remote_name_dialog(prompt, window, cx, move |name, _| {
                *result.borrow_mut() = Some(name);
            });
        })
        .unwrap();
        cx.run_until_parked();
        cx.update_window(handle.into(), |_, window, cx| {
            window.input(typed, cx);
            assert_eq!(window.find(field).value().as_deref(), Some(expected));
            window.click("ok", cx);
        })
        .unwrap();
        cx.run_until_parked();
        assert_eq!(saved.borrow_mut().take().as_deref(), Some(expected));
    }

    cx.update_window(handle.into(), |_, window, cx| {
        super::open_remote_name_dialog(super::RemoteNamePrompt::NewFolder, window, cx, |_, _| {
            panic!("an invalid name must not be submitted");
        });
    })
    .unwrap();
    cx.run_until_parked();
    cx.update_window(handle.into(), |_, window, cx| {
        window.input("invalid/name", cx);
        window.click("ok", cx);
        window.input("x", cx);
        assert_eq!(
            window.find("folder-name").value().as_deref(),
            Some("invalid/namex")
        );
        window.press("escape", cx);
    })
    .unwrap();
}

#[gpui_kit::test]
fn file_panes_restore_independent_offsets_when_remounted(cx: &mut gpui_kit::TestAppContext) {
    use gpui_kit::component::{Root, h_flex, v_flex};
    use gpui_kit::test::TestWindowExt as _;
    use gpui_kit::*;

    struct Sessions {
        active: usize,
        scroll: [[ScrollHandle; 2]; 2],
    }

    impl Render for Sessions {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            let [tree, files] = &self.scroll[self.active];
            let rows = || {
                v_flex().children(
                    (0..80).map(|row| div().h(px(24.)).flex_none().child(row.to_string())),
                )
            };
            h_flex()
                .size_full()
                .child(v_flex().flex_1().h_full().child(super::file_scroll_pane(
                    "tree",
                    tree,
                    rows(),
                )))
                .child(
                    v_flex().flex_1().h_full().child(super::file_scroll_pane(
                        "files",
                        files,
                        rows()
                            .min_h(relative(1.))
                            .child(div().flex_1().min_h(px(120.))),
                    )),
                )
        }
    }

    cx.update(gpui_kit::init);
    let sessions = cx.new(|_| Sessions {
        active: 0,
        scroll: std::array::from_fn(|_| std::array::from_fn(|_| ScrollHandle::new())),
    });
    let handle = cx.open_window(size(px(900.), px(600.)), |window, cx| {
        Root::new(sessions.clone(), window, cx)
    });

    cx.update_window(handle.into(), |_, window, cx| {
        let offsets = |cx: &mut App, index: usize| {
            let [tree, files] = &sessions.read(cx).scroll[index];
            [tree.offset().y, files.offset().y]
        };
        let switch = |cx: &mut App, active| {
            sessions.update(cx, |sessions, cx| {
                sessions.active = active;
                cx.notify();
            });
        };
        window.render_frame(cx);
        window.scroll("tree", ScrollDelta::Lines(point(0., -3.)), cx);
        window.scroll("files", ScrollDelta::Lines(point(0., -5.)), cx);
        let first = offsets(cx, 0);
        assert!(first[1] < first[0] && first[0] < px(0.));

        switch(cx, 1);
        window.render_frame(cx);
        assert_eq!(offsets(cx, 1), [px(0.); 2]);
        window.scroll("tree", ScrollDelta::Lines(point(0., -7.)), cx);
        window.scroll("files", ScrollDelta::Lines(point(0., -9.)), cx);
        let second = offsets(cx, 1);
        assert!(second[0] < first[0] && second[1] < first[1]);

        switch(cx, 0);
        window.render_frame(cx);
        assert_eq!(offsets(cx, 0), first);

        switch(cx, 1);
        window.render_frame(cx);
        assert_eq!(offsets(cx, 1), second);
    })
    .unwrap();
}

#[tokio::test]
async fn dropped_files_are_direct_or_packed_with_unique_top_level_names() {
    let staging = tempfile::tempdir().unwrap();
    let folder = staging.path().join("logs");
    let file = staging.path().join("-config.yaml");
    std::fs::create_dir_all(folder.join("empty")).unwrap();
    std::fs::write(&file, b"config").unwrap();

    let direct = [file.clone()];
    assert_eq!(
        super::inspect_dropped_paths(&direct).await.unwrap(),
        (false, 6)
    );
    assert_eq!(super::dropped_upload_name(&direct).unwrap(), "-config.yaml");
    let directory = [folder.clone()];
    assert_eq!(
        super::inspect_dropped_paths(&directory).await.unwrap(),
        (true, 0)
    );
    assert_eq!(super::dropped_upload_name(&directory).unwrap(), "logs");

    let batch = [file.clone(), folder.clone()];
    assert_eq!(
        super::inspect_dropped_paths(&batch).await.unwrap(),
        (true, 0)
    );
    let archive = staging.path().join("upload.tar.gz");
    super::pack_paths(&batch, &archive).await.unwrap();
    let listing = std::process::Command::new("tar")
        .arg("-tzf")
        .arg(&archive)
        .output()
        .unwrap();
    assert!(listing.status.success());
    let listing = String::from_utf8(listing.stdout).unwrap();
    assert!(
        listing
            .lines()
            .any(|name| name.trim_start_matches("./") == "-config.yaml")
    );
    assert!(
        listing
            .lines()
            .any(|name| name.trim_start_matches("./") == "logs/empty/")
    );

    let duplicate = folder.join("-config.yaml");
    std::fs::write(&duplicate, b"duplicate").unwrap();
    assert!(
        super::inspect_dropped_paths(&[file, duplicate])
            .await
            .unwrap_err()
            .to_string()
            .contains("duplicate name")
    );
}

#[gpui_kit::test]
fn transfer_toolbar_popover_uses_live_session_history(cx: &mut gpui_kit::TestAppContext) {
    use gpui_kit::component::Root;
    use gpui_kit::test::TestWindowExt as _;
    use gpui_kit::*;

    struct Harness(Entity<TransferLog>);

    impl Render for Harness {
        fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
            super::render_transfer_popover(
                Some(std::sync::Arc::new(|_, _| {})),
                self.0.clone(),
                PathBuf::from("/downloads"),
                None,
                cx,
            )
        }
    }

    use std::path::PathBuf;
    cx.update(gpui_kit::init);
    let log = cx.new(|_| TransferLog::default());
    let window = cx.open_window(size(px(840.), px(660.)), |window, cx| {
        let view = cx.new(|_| Harness(log.clone()));
        Root::new(view, window, cx)
    });
    cx.update_window(window.into(), |_, window, cx| {
        window.render_frame(cx);
        assert!(window.try_find("sftp-transfer-popover-content").is_none());
        window.click("sftp-download-list", cx);
        window.render_frame(cx);
        assert!(window.try_find("sftp-transfer-popover-content").is_some());

        log.update(cx, |log, cx| {
            let id = log.begin(
                "notes.txt".into(),
                "host".into(),
                false,
                10,
                Some(PathBuf::from("/downloads/renamed.txt")),
            );
            log.finish(id, Some(10), None, false);
            cx.notify();
        });
        window.render_frame(cx);
        assert!(window.try_find(("open-downloaded-file", 0usize)).is_some());
        assert!(
            window
                .try_find(("open-download-directory", 0usize))
                .is_some()
        );

        log.update(cx, |log, cx| {
            let id = log.begin("failed".into(), "host".into(), true, 0, None);
            log.finish(id, None, Some("permission denied".into()), false);
            cx.notify();
        });
        window.render_frame(cx);
        window.click(("remove-transfer", 1usize), cx);
        window.render_frame(cx);
        assert_eq!(log.read(cx).history.len(), 1);
        assert!(log.read(cx).history[0].error.is_some());
        assert!(window.try_find("clear-transfer-history").is_none());
        assert!(window.try_find("all-transfers").is_some());
        log.update(cx, |log, cx| {
            log.clear_history();
            cx.notify();
        });
        window.render_frame(cx);
        assert!(window.try_find(("open-downloaded-file", 0usize)).is_none());
        assert!(log.read(cx).history.is_empty());

        let queued_id = log.update(cx, |log, cx| {
            let file = queue_file("broken");
            let id = log.begin(file.name.clone(), "host".into(), false, 100, None);
            log.active_job = Some(file.job.clone());
            log.remember(file);
            log.finish(id, None, Some("offline".into()), false);
            let active = queue_file("active");
            log.begin(active.name.clone(), "host".into(), false, 100, None);
            log.active_job = Some(active.job.clone());
            log.remember(active);
            log.enqueue("next".into(), true, None, Box::new(|_, _| {}));
            cx.notify();
            log.waiting[0].id as usize
        });
        window.render_frame(cx);
        assert!(window.try_find("pause-transfer").is_some());
        assert!(window.try_find("retry-failed-transfers").is_none());
        assert!(window.try_find(("resume-single-file", 0usize)).is_some());
        assert!(window.try_find(("resume-single-file", 1usize)).is_none());
        window.click(("cancel-queued", queued_id), cx);
        window.render_frame(cx);
        assert!(log.read(cx).waiting.is_empty());
        assert!(log.read(cx).active.is_some());
        window.press("escape", cx);
        window.render_frame(cx);
        assert!(window.try_find("sftp-transfer-popover-content").is_none());
        assert!(log.read(cx).active.is_some());
    })
    .unwrap();
}

#[test]
fn remote_drag_accepts_only_distinct_destinations_outside_source() {
    use super::move_destination;
    assert_eq!(
        move_destination("/a/log", "log", "/b").as_deref(),
        Some("/b/log")
    );
    assert_eq!(
        move_destination("/a/log", "log", "/").as_deref(),
        Some("/log")
    );
    assert_eq!(
        move_destination("/a/log", "log", "/a/logs").as_deref(),
        Some("/a/logs/log")
    );
    for path in ["/a", "/a/log", "/a/log/child", ""] {
        assert!(move_destination("/a/log", "log", path).is_none());
    }
    assert!(move_destination("/a/log", "..", "/b").is_none());
}

#[test]
fn file_dividers_keep_previous_columns_stable() {
    use super::{FILE_WIDTHS, resize_file_column};
    let mut widths = FILE_WIDTHS;
    resize_file_column(&mut widths, 1, 936., 520.);
    assert_eq!(widths[0], 400.);
    assert_eq!(widths[1], 100.);
    resize_file_column(&mut widths, 0, 964., 712.);
    assert_eq!(widths[0], 700.);
    assert_eq!(widths[1], 100.);
    resize_file_column(&mut widths, 0, 1264., -10.);
    assert_eq!(widths[0], 100.);
}

#[test]
fn tree_drag_reserves_space_for_the_file_list() {
    use super::tree_drag_width;
    assert_eq!(tree_drag_width(-20., 1000.), 140.);
    assert_eq!(tree_drag_width(326.4, 1000.), 326.);
    assert_eq!(tree_drag_width(800., 840.), 420.);
    assert_eq!(tree_drag_width(1250., 1800.), 520.);
    assert_eq!(tree_drag_width(300., 200.), 140.);
}

fn queue_file(name: &str) -> super::PendingFileTransfer {
    super::PendingFileTransfer {
        job: super::journal::Journal::new(),
        name: name.into(),
        local: name.into(),
        remote: format!("/{name}"),
        total: 100,
        upload: false,
        elevated: false,
        checkpoint: std::sync::Arc::new(tokio::sync::Mutex::new(super::FileCheckpoint::Download(
            Default::default(),
        ))),
    }
}

#[tokio::test]
async fn pause_stops_worker_keeps_checkpoint_and_skips_batch_retry() {
    let mut log = TransferLog::default();
    let task = queue_file("paused");
    log.remember(task.clone());
    let id = log.begin(task.name.clone(), "host".into(), false, 100, None);
    log.active_job = Some(task.job.clone());
    let worker = tokio::spawn(std::future::pending::<()>());
    log.set_cancel(worker.abort_handle());
    let mut snapshot = log.active.clone().unwrap();
    snapshot.transferred = 50;
    assert!(log.publish(snapshot));
    log.pause(id + 1);
    assert!(!log.pausing);
    log.pause(id);
    assert!(worker.await.unwrap_err().is_cancelled());
    assert!(!log.complete_pause(id + 1));
    assert!(log.complete_pause(id));
    assert!(log.active.is_none() && log.history.is_empty());
    assert_eq!(
        task.job.observed.load(std::sync::atomic::Ordering::Relaxed),
        50
    );
    assert!(!log.scheduled(&task.job));
    assert!(std::sync::Arc::ptr_eq(
        &log.pending_files[0].checkpoint,
        &task.checkpoint
    ));
    assert!(log.retryable().is_empty());
}

#[test]
fn queue_preserves_order_and_only_retries_failed_files_for_current_identity() {
    let mut log = TransferLog::default();
    log.remember(queue_file("restored"));
    for name in ["one", "cancel", "root", "two"] {
        let mut task = queue_file(name);
        task.elevated = name == "root";
        log.remember(task.clone());
        let id = log.begin(task.name, "host".into(), false, 100, None);
        log.active_job = Some(task.job);
        log.finish(id, None, Some("offline".into()), false);
    }
    for task in log.retryable() {
        log.remember(task.clone());
        log.enqueue(
            task.name,
            false,
            Some(task.job.clone()),
            Box::new(|_, _| {}),
        );
        assert!(log.scheduled(&task.job));
        if log.waiting.back().unwrap().name == "cancel" {
            log.discard(&task.job);
        }
    }
    log.clear_history();
    assert!(log.retryable().is_empty());
    assert_eq!(log.waiting.pop_front().unwrap().name, "one");
    assert_eq!(log.waiting.pop_front().unwrap().name, "two");
    assert!(log.waiting.is_empty());
    log.file_view_elevated = true;
    assert_eq!(log.retryable()[0].name, "root");
}

#[test]
fn transfer_list_badge_shows_active_direction_first_and_omits_zero_counts() {
    for (upload, single, mixed) in [(false, "↓1", "↓1 ↑2"), (true, "↑1", "↑1 ↓2")] {
        let mut log = TransferLog::default();
        assert_eq!(log.activity_label(), None);
        log.begin("file".into(), "host".into(), upload, 100, None);
        assert_eq!(log.activity_label().as_deref(), Some(single));
        for _ in 0..2 {
            log.enqueue("next".into(), !upload, None, Box::new(|_, _| {}));
        }
        assert_eq!(log.activity_label().as_deref(), Some(mixed));
        assert_eq!(log.interrupt_counts(), (1, 2));
        assert_eq!(log.tab_suffix(), if upload { " ↑0% +2" } else { " ↓0% +2" });
    }
}

#[test]
fn path_shortcuts_preserve_literal_names() {
    for (input, expected) in [
        ("~", "/home/me"),
        ("~/test dir", "/home/me/test dir"),
        ("..", "/var"),
        ("~other", "~other"),
        ("/a/..b", "/a/..b"),
    ] {
        assert_eq!(
            super::resolve_input_path(input, "/var/tmp", Some("/home/me")),
            expected
        );
    }
    assert_eq!(super::resolve_input_path("..", "/", None), "/");
}

#[gpui_kit::test]
fn discard_offline_download_preserves_other_jobs(cx: &mut gpui_kit::TestAppContext) {
    use gpui_kit::*;
    let log = cx.new(|_| TransferLog::default());
    log.update(cx, |log, cx| {
        let first = queue_file("missing");
        let job = first.job.clone();
        log.remember(first);
        log.remember(queue_file("keep"));
        log.failed.push(job.clone());
        log.cancel_job(&job, cx);
    });
    cx.run_until_parked();
    log.update(cx, |log, _| {
        assert!(log.cleaning.is_empty() && log.cleanup_errors.is_empty() && log.failed.is_empty());
        assert_eq!(log.pending_files.len(), 1);
        assert_eq!(log.pending_files[0].name, "keep");
        let job = log.pending_files[0].job.clone();
        log.cleanup_failed(&job, "test-error".into());
        assert!(log.cleanup_errors[0].1.contains("test-error"));
        log.discard(&job);
        assert!(log.cleanup_errors.is_empty() && log.pending_files.is_empty());
    });
}

#[test]
fn resume_excludes_previous_bytes_and_stalls_expire_eta() {
    use super::TransferUpdate::*;
    use std::time::{Duration, Instant};
    let mut log = TransferLog::default();
    log.begin("image".into(), "server".into(), true, 10000, None);
    let state = log.active.as_mut().unwrap();
    let now = Instant::now();
    state.apply(Offset(8000), now);
    assert_eq!(super::transfer_percent(state), 80.);
    assert_eq!(super::transfer_eta(state), None);
    state.apply(Bytes(8500), now + Duration::from_secs(1));
    assert_eq!(state.speed, 500.);
    assert_eq!(super::transfer_eta(state), Some(3));
    state.apply(Bytes(8600), now + Duration::from_secs(2));
    assert!(state.speed > 100. && state.speed < 500.);
    state.display_sample(now + Duration::from_secs(5));
    assert_eq!(super::transfer_eta(state), None);
    state.apply(UploadSize(50), now + Duration::from_secs(6));
    assert_eq!((state.offset, state.transferred, state.total), (0, 0, 50));
    assert_eq!(state.speed, 0.);
}

#[test]
fn burst_progress_retains_latest_offset_and_completion() {
    use super::TransferUpdate::*;
    let mut log = TransferLog::default();
    let id = log.begin("archive".into(), "server".into(), false, 10000, None);
    let (tx, rx) = tokio::sync::watch::channel(log.active.clone().unwrap());
    let sender = super::ProgressSender(tx);
    sender.send(Offset(5000));
    for n in 5001..=10000 {
        sender.send(Bytes(n));
    }
    drop(sender);
    assert!(log.publish(rx.borrow().clone()));
    assert_eq!(log.active.as_ref().unwrap().transferred, 10000);
    log.finish(id, Some(10000), None, false);
    assert_eq!(log.history[0].offset, 5000);
    assert_eq!(log.history[0].bytes, 10000);
    assert!(!log.publish(rx.borrow().clone()));
}

#[test]
fn cleaning_jobs_cannot_retry_and_resume_clears_cleanup_warning() {
    let mut log = TransferLog::default();
    let file = queue_file("file");
    log.remember(file.clone());
    log.failed.push(file.job.clone());
    log.cleaning.push(file.job.clone());
    assert!(log.retryable().is_empty());
    log.cleaning.clear();
    log.cleanup_failed(&file.job, "retry".into());
    assert_eq!(log.retryable().len(), 1);
    log.remember(file);
    assert!(log.cleanup_errors.is_empty());
    assert!(log.retryable().is_empty());
}
