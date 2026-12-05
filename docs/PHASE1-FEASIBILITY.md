# SHS Messenger — Phase 1 Feasibility Report

Date: 2026-12-05 · Status: Phase 1 complete · Next: Phase 2 (architecture) → Phase 3 (prototype)

## 1. Verdict

A genuinely serverless, username-identity P2P messenger is **feasible with three honest caveats**:

1. **"No storage anywhere" is mathematically impossible** for offline delivery. A message that must outlive the sender's connection has to live on *some* disk while the recipient is away. The closest valid architecture is **encrypted, replicated store-and-forward across volunteer peers** (DHT mailbox), with TTLs, no plaintext on any intermediary, and no guarantee of durability. We will not claim otherwise.
2. **"No local persistent storage" is possible only in an amnesia mode.** Android kills processes; an app that keeps zero bytes on disk loses its identity keys and conversation state on every restart. We ship: (a) an encrypted local store (SQLCipher/encrypted files) for identity + ratchet state + message history, and (b) a configurable "amnesia mode" that keeps only the identity in memory/Keystore and discards history. Both are explicit user choices, documented.
3. **Some bootstrap/relay contact points are unavoidable for internet-wide discovery** when both peers sit behind hard NAT (carrier-grade NAT is common on Bangladeshi mobile networks). Bootstrap nodes and relays carry **no message content** (only signed peer records / relayed ciphertext), and the app treats them as swappable config so community-operated nodes can replace ours.

The four requirements from the brief are therefore four different truths:

| Requirement | Verdict |
|---|---|
| No centralized messaging server | Achievable (libp2p peer network; bootstrap nodes are inert signposts, not servers) |
| No centralized cloud storage | Achievable (distributed encrypted mailbox on peers) |
| No local persistent app storage | Achievable only as opt-in amnesia mode; default keeps an encrypted local store |
| No storage anywhere | Impossible for offline delivery; proven below, closest alternative implemented |

## 2. Prior art studied

| Project | Stack | What we take | What we leave |
|---|---|---|---|
| **Kursal** (kursal.chat/kursal.pdf, open source, public beta 2026) | libp2p + Double Ratchet + PQXDH | Closest match to our target: libp2p transport + Signal protocol; their honest treatment of offline delivery via public mailbox nodes; their documented weakness (weaker forward secrecy for first messages off Long-Term Codes) | Their product decisions; we design our own identity/username layer |
| **Quibble** (quibble.chat) | Hyperswarm/HyperDHT + Autobase (JS) | Multi-writer cryptographic log giving offline delivery for late joiners; room/invite-key UX | JS/DAT ecosystem — not usable on Android from Kotlin; lessons only |
| **Quiet** (tryquiet.org) | Tor-based P2P groups | Proof that serverless group chat ships on mobile; metadata-resistance thinking | Tor dependency (heavy, slow); not the right trade for a fast 1:1-first app |
| **fybrrChat** (arXiv 2207.02487) | libp2p + IPFS-style content addressing | Distributed message queue located by content addressing for offline recipients | Research-grade; no mobile hardening |
| **libsignal** (signalapp/libsignal) | Rust, AGPL-3.0 | The audited implementation of PQXDH + Double Ratchet, **with ML-KEM post-quantum KEM included** | Not the transport; crypto layer only |
| **libp2p-rust** + kad-dht spec | Rust, MIT/Apache-2.0 | The transport substrate: Kademlia, QUIC+Noise, DCUtR, circuit relay, mDNS, autonat | — |

Key documented lesson (OpenChat post-mortem, dev.to 2026-08): the word "serverless" misleads when signaling/TURN infra still exists. Our architecture diagrams will state exactly what every node does.

## 3. Recommended stack (verified current as of Dec 2026)

- **Rust core** (single crate, no Android deps): `libp2p` (Kademlia DHT, QUIC + Noise transport, GossipSub for discovery gossip, DCUtR hole punch, mDNS LAN discovery, circuit relay v2, autonat) — MIT/Apache-2.0, actively maintained.
- **Kotlin binding**: UniFFI (Mozilla, 0.32+, June 2026) generating Kotlin from the Rust core. This is the exact pattern Matrix/Element X ships at scale (matrix-rust-sdk → UniFFI → Kotlin), and multiple 2026 projects confirm it works on Android (cdylib via JNI, Android dlopens the shared object). Alternatives rejected: go-libp2p + gomobile (clumsy FFI, GC pressure), pure-Kotlin P2P (no mature libp2p equivalent).
- **Android shell**: Kotlin + Jetpack Compose, Android Keystore for key-at-rest wrapping.
- **Crypto**: libsignal's PQXDH + Double Ratchet (Ed25519 identity, X25519 agreement, XChaCha20-Poly1305 via its AEAD layer, HKDF, ML-KEM-768 post-quantum KEM). License implication: libsignal is **AGPL-3.0** → SHS Messenger ships AGPL-3.0, which fits SHSLabs' open-source posture. Fallback if AGPL is unacceptable: RustCrypto stack (x25519-dalek, ed25519-dalek, chacha20poly1305, hkdf, ml-kem) under MIT/Apache with a hand-assembled double-ratchet against a published spec — more surface risk, less license weight. **Decision: start with libsignal; revisit only if AGPL blocks a goal.**

## 4. Identity: username-only, decentralized

- Identity key: Ed25519 long-term keypair generated on device (OS CSPRNG), fingerprint = BLAKE3/SHA-256 of pubkey, shown as a short human-verifiable code (like Signal safety numbers).
- **Username claim record**: `{username, pubkey, timestamp, seq_no, prev_hash}` signed with the identity key. Stored in the Kademlia DHT under key `SHA-256("shs-user:" || username)`.
- **Resolution**: fetch the record, verify the signature, verify the pubkey matches; the username resolves to a *cryptographic identity*, not a string. Resolver also fetches the record from the k closest peers and detects conflicting signed claims.
- **First-claim-wins with revocation window**: a claim wins if it is the earliest validly signed one the resolver can find; a later claimant gets a clear "taken" state with the existing fingerprint shown. Tie-break on equal timestamps: lexicographically smaller pubkey wins (deterministic, both sides converge).
- **Collision/impersonation defense**: a username has zero authority by itself — every message carries a signature verifiable against the pubkey; the UI surfaces fingerprints prominently and supports out-of-band safety-code verification. Honest limitation: without a central registrar or a blockchain, a Sybil-heavy DHT can serve a forged "taken" view; documented in the threat model, mitigated by multi-peer consensus reads (query k closest, require majority agreement) and by a "pin contact by fingerprint" flow.
- **Recovery**: identity + ratchet state exported as an encrypted blob (Argon2id KDF over a user passphrase, XChaCha20-Poly1305), restorable on any device. No phone/email anywhere.

## 5. Offline delivery: the distributed mailbox

Design (matches the brief's workflow 1–10):

1. Recipient's mailbox key: `SHA-256("shs-mail:" || recipient_pubkey || epoch)` where epoch = current day bucket (prevents unbounded growth, forces re-publication).
2. Sender encrypts the message envelope end-to-end (ratchet ciphertext) and `put_record`s it to the **k closest peers** (k = 3–5) under the mailbox key, with TTL (default 7 days, configurable).
3. Each replica stores only ciphertext under a content hash; intermediaries cannot decrypt.
4. On reconnect, recipient does `get_record` on all its mailbox keys since last seen epoch, decrypts, applies ratchet.
5. Recipient publishes a **signed delivery receipt** under a receipt key; senders/replicas observe it and delete their copies (GC on TTL for lost receipts).
6. Dedup by message ID (BLAKE3 of ciphertext); seq numbers per conversation defeat replays; ratchet state already rejects replays.
7. **Large files** are never stored in the DHT: mailbox carries a small manifest (content hash, size, chunk map); the file streams peer-to-peer from the sender or any caching peer that also received the manifest, with chunk-level resume. A sender expecting to go offline can optionally seed the file chunks into the same replica set under the same TTL — explicit user choice, size-capped.

Durability truth: Kademlia puts are **best-effort**. If all k replicas churn before the recipient returns, the message is lost. We mitigate (replication factor, refresh on republish, TTL) and surface the truth in the UI ("stored on N peers, expires in Xd"). No fake offline-delivery claim.

## 6. Networking

- LAN: mDNS discovery → direct QUIC.
- Internet: Kademlia-based peer routing; bootstrap nodes provide *initial contact only* (a signed peer list; community-replaceable config); NAT traversal in order: direct → QUIC + ICE-lite style address discovery (autonat) → DCUtR hole punch → **circuit relay v2** (ciphertext relay; "Connected through relay" shown honestly in the UI, and DCUtR upgrades relay → direct automatically).
- Both IPv4 and IPv6; QUIC over both; Noise XX handshake baked into libp2p transport.
- Android reality: Doze/background restrictions will kill sockets when the app is backgrounded; a foreground service with a persistent notification is required for reliable receive (the notification is a UX cost we state, not hide).

## 7. What real-device testing needs (your side)

I can build and test the Rust core with network simulations (localhost multi-peer harness, lossy/duplication/failure injection) and verify the APK builds. **True multi-device scenarios from the brief (§12: two phones, cross-network NAT, real churn) need real Android devices** — I have no Android device or emulator in my workspace (no KVM, RAM-capped). Plan: I deliver the core + tests + APK build pipeline; you run the 17-scenario device matrix on two phones; I fix what you find.

## 8. Risks

| Risk | Severity | Mitigation |
|---|---|---|
| CGNAT on BD mobile carriers blocks direct links | High | Circuit relay fallback is first-class, UI-honest |
| DHT replica churn loses offline messages | High | k=5 replication + republish + explicit expiry UI; documented, not hidden |
| Android background limits | Medium | Foreground service + battery-optimization exemption request |
| AGPL-3.0 (libsignal) | Low | Fits SHSLabs open-source posture; RustCrypto fallback documented |
| Username Sybil squatting | Medium | Multi-peer consensus reads + fingerprint pinning; central registrar explicitly rejected |
| ML-KEM availability on old Android | Low | Pure-Rust implementations need no OS crypto APIs |

## 9. Phase plan

- **Phase 2 (next):** full architecture doc — message wire format, ratchet integration points, DHT record schemas, mailbox state machine, UI state map.
- **Phase 3:** Rust-core prototype: two nodes on localhost establish mDNS/DHT discovery, encrypted libp2p streams, exchange ratchet messages; tested.
- **Phase 4:** DHT identity registry + mailbox + TTL/receipt GC.
- **Phase 5:** Android Compose shell over UniFFI, all messaging features, file transfer with resume.
- **Phase 6:** security review + your device matrix.
- **Phase 7:** release APK, docs, build instructions.
