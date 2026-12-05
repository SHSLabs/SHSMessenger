# SHS Messenger

Decentralized, serverless, username-based P2P messaging. No central server, no phone number, no email, no central cloud storage. By SHSLabs.

- `docs/PHASE1-FEASIBILITY.md` — Phase 1 feasibility report (what is possible, what is not, and why)
- `docs/PHASE2-ARCHITECTURE.md` — full architecture: identity, DHT mailbox, discovery, crypto, trade-offs
- `core/` — Rust core crate (Phase 3 prototype: two-node encrypted P2P message exchange, tested)

Rust + libp2p core, Kotlin/Compose Android app via UniFFI, libsignal PQXDH + Double Ratchet.

Status: Phase 3 prototype working: two independent libp2p nodes establish an encrypted (Noise) connection and exchange messages both ways; `cd core && cargo test` passes. Next: Phase 4 (Kademlia DHT identity registry + distributed mailbox).
