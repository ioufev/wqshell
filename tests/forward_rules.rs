use wqshell::forward_dialog::build_rule;
use wqshell_hosts::ForwardDirection;

#[test]
fn build_rule_validates_ports_and_target() {
    assert!(build_rule("h", 0, "", "abc", "127.0.0.1", "80").is_err());
    assert!(build_rule("h", 0, "", "0", "127.0.0.1", "80").is_err());
    assert!(build_rule("h", 0, "", "8080", "127.0.0.1", "70000").is_err());
    assert!(build_rule("h", 0, "", "8080", " ", "80").is_err());
}

#[test]
fn build_rule_defaults() {
    let local = build_rule("h", 0, "", " 8080 ", " db.internal ", " 5432 ").unwrap();
    assert_eq!(local.direction, ForwardDirection::Local);
    assert_eq!(local.listen_host, "");
    assert_eq!(local.listen_port, 8080);
    assert_eq!(local.target_host, "db.internal");
    assert_eq!(local.target_port, 5432);

    let remote = build_rule("h", 1, "  ", "9090", "127.0.0.1", "22").unwrap();
    assert_eq!(remote.direction, ForwardDirection::Remote);
    assert_eq!(remote.listen_host, "127.0.0.1");
}
