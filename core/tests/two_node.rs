use shsmessenger_core::{spawn_node, Command};
use std::time::Duration;
use tokio::time::sleep;

/// Phase 3 prototype acceptance: two independent nodes (separate identities,
/// separate swarms) discover, connect over an encrypted transport, and
/// exchange messages in both directions.
#[tokio::test(flavor = "multi_thread")]
async fn two_nodes_exchange_messages() {
    let mut a = spawn_node("shsm/test");
    let mut b = spawn_node("shsm/test");
    assert_ne!(a.peer_id, b.peer_id, "identities must be independent");
    assert_ne!(a.fingerprint, b.fingerprint, "fingerprints must differ");

    // Node A reports its listen address.
    let mut listen_addr = None;
    for _ in 0..100 {
        if let Some(ev) = a.events.try_recv().ok().or(a.events.recv().await) {
            if let Some(rest) = ev.strip_prefix("listening:") {
                listen_addr = Some(rest.to_string());
                break;
            }
        }
    }
    let addr = listen_addr.expect("node A must report a listen address");
    b.cmd_tx.send(Command::Dial(addr.parse().unwrap())).unwrap();

    // Wait until both sides report an established connection.
    let mut a_conn = false;
    let mut b_conn = false;
    for _ in 0..300 {
        tokio::select! {
            ev = a.events.recv() => {
                if ev.as_deref().unwrap_or("").starts_with("connected:") { a_conn = true; }
            }
            ev = b.events.recv() => {
                if ev.as_deref().unwrap_or("").starts_with("connected:") { b_conn = true; }
            }
        }
        if a_conn && b_conn { break; }
    }
    assert!(a_conn && b_conn, "both nodes must report an established connection");

    // Exchange one message each way; gossipsub needs a moment to graft the
    // mesh after connect, so republish on a short interval until delivered.
    let mut a_got_b = false;
    let mut b_got_a = false;
    for _ in 0..40 {
        if !b_got_a {
            a.cmd_tx.send(Command::Publish("shsm-msg-from-a-1".into())).unwrap();
        }
        if !a_got_b {
            b.cmd_tx.send(Command::Publish("shsm-msg-from-b-1".into())).unwrap();
        }
        sleep(Duration::from_millis(300)).await;
        while let Ok(m) = a.inbox.try_recv() {
            if m == "shsm-msg-from-b-1" { a_got_b = true; }
        }
        while let Ok(m) = b.inbox.try_recv() {
            if m == "shsm-msg-from-a-1" { b_got_a = true; }
        }
        if a_got_b && b_got_a { break; }
    }
    assert!(a_got_b, "node A must receive B's message");
    assert!(b_got_a, "node B must receive A's message");

    // A second round proves the channel stays usable (connection recovery basis).
    a.cmd_tx.send(Command::Publish("shsm-msg-from-a-2".into())).unwrap();
    let mut got_second = false;
    for _ in 0..40 {
        sleep(Duration::from_millis(300)).await;
        while let Ok(m) = b.inbox.try_recv() {
            if m == "shsm-msg-from-a-2" { got_second = true; }
        }
        if got_second { break; }
    }
    assert!(got_second, "a follow-up message must still be delivered");
}
