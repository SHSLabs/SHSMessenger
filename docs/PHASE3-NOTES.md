# Phase 3 — Prototype notes

`core/` builds and passes its acceptance test (`cargo test`): two nodes with
independent Ed25519 identities, listening on loopback, dial, establish a
Noise-encrypted TCP transport, graft a GossipSub mesh, and deliver messages in
both directions plus a follow-up round. Events and inboxes surface the exact
states the Android UI will render later.

Build environment note (reproducibility): the toolchain used was rustup
(stable 1.100.1) with zig 0.13 as the C linker (no system gcc in the build
sandbox); a normal machine with gcc needs none of that — standard
`cargo test` in `core/` suffices.

What this does NOT yet prove (honest list): mDNS LAN discovery, Kademlia DHT
identity registry, distributed mailbox offline delivery, QUIC transport,
relay/DCUtR NAT traversal, ratchet encryption (messages here ride the Noise
transport only), Android/UniFFI integration. All are Phase 4+.
