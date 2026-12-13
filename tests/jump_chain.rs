use wqshell::host_dialog::jump_chain_reaches;
use wqshell_hosts::Host;

#[test]
fn a_host_cannot_be_its_own_jump() {
    let a = Host::new("a", "a.example", "u");
    let hosts = vec![a.clone()];
    assert!(jump_chain_reaches(&a, Some(&a.id), &hosts));
    assert!(!jump_chain_reaches(&a, None, &hosts));
}

#[test]
fn indirect_cycles_are_excluded() {
    let mut a = Host::new("a", "a.example", "u");
    let mut b = Host::new("b", "b.example", "u");
    let c = Host::new("c", "c.example", "u");
    // b jumps through c; editing a must not offer b if c jumps back to a.
    b.jump_host_id = Some(c.id.clone());
    let mut c = c;
    c.jump_host_id = Some(a.id.clone());
    a.jump_host_id = None;
    let hosts = vec![a.clone(), b.clone(), c.clone()];
    assert!(jump_chain_reaches(&b, Some(&a.id), &hosts));
    assert!(!jump_chain_reaches(&c, Some(&b.id), &hosts));
    assert!(jump_chain_reaches(&b, Some(&c.id), &hosts));
}

#[test]
fn an_existing_cycle_terminates() {
    let mut a = Host::new("a", "a.example", "u");
    let mut b = Host::new("b", "b.example", "u");
    a.jump_host_id = Some(b.id.clone());
    b.jump_host_id = Some(a.id.clone());
    let unrelated = Host::new("x", "x.example", "u");
    let hosts = vec![a.clone(), b.clone(), unrelated.clone()];
    // The a<->b cycle never reaches x; the walk must still terminate.
    assert!(!jump_chain_reaches(&a, Some(&unrelated.id), &hosts));
}
