# SHS Messenger — Phase 2 Architecture

Companion to `PHASE1-FEASIBILITY.md`. This document defines the system we build: identity protocol, peer discovery, message delivery, the distributed mailbox, encryption and key management, local storage, Android integration, and every trade-off we accepted on purpose.

## 1. Component map

```
┌────────────────────────── Android app (Kotlin + Compose) ──────────────────────────┐
│  UI screens · ViewModels · notification/foreground service · file IO · Keystore    │
└───────────────────────────────────────┬────────────────────────────────────────────┘
                                        │ UniFFI-generated Kotlin bindings
┌───────────────────────────────────────▼────────────────────────────────────────────┐
│                       Rust core crate: shsmessenger-core                            │
│  ┌────────────┐ ┌───────────────┐ ┌──────────────┐ ┌────────────────────────────┐  │
│  │ identity   │ │ session layer │ │ mailbox      │ │ file transfer              │  │
│  │ (keys,     │ │ (libsignal    │ │ (DHT store-  │ │ (chunker, manifest,        │  │
│  │  username  │ │  PQXDH +      │ │  and-forward,│ │  resume, progress)         │  │
│  │  registry) │ │  ratchet)     │ │  TTL, GC)    │ │                            │  │
│  └─────┬──────┘ └───────┬───────┘ └──────┬───────┘ └─────────────┬──────────────┘  │
│        └────────────┬────┴────────────────┴───────────────────────┘                  │
│              ┌──────▼──────────────────────────────────────────────┐                 │
│              │ libp2p Swarm: QUIC+Noise · Kademlia DHT · mDNS ·    │                 │
│              │ DCUtR · circuit-relay-v2 · autonat · GossipSub      │                 │
│              └─────────────────────────────────────────────────────┘                 │
└─────────────────────────────────────────────────────────────────────────────────────┘
```

One rule holds everywhere: **the Rust core never touches plaintext it does not have to.** Message plaintext exists only inside the ratchet session on the two endpoints.

## 2. Identity protocol

### 2.1 Key hierarchy

- `IK` — long-term Ed25519 identity key, generated once on-device with the OS CSPRNG. Never leaves the device except inside the encrypted recovery blob. Fingerprint: `SHA-256(IK_pub)` rendered as 60-bit grouped digits (Signal safety-number style).
- `IK` also seeds libsignal's identity store. libsignal handles its own prekey/signed-prekey/one-time-prekey hierarchy and the PQXDH (X25519 + ML-KEM-768) initial handshake; we do not re-derive any of that.
- Device storage: the private key is wrapped with AES-256-GCM under a key held in the Android Keystore (StrongBox where available) and stored in the app's private dir. Backed up only via the explicit recovery export.

### 2.2 Username claim record

A username claim is a signed record stored in the Kademlia DHT:

```
key   = SHA-256("shsm-user-v1:" || username_lowercase_normalized)
value = Claim {
    version      : 1
    username     : string (normalized: lowercase, [a-z0-9_]{3,32})
    identity_key : Ed25519 public key (32 B)
    display_name : string (optional, 64 B max)
    created_unix : u64
    seq          : u64        // monotonic per identity, supersedes older claims
    prev_hash    : 32 B       // hash of the identity's previous claim, if updating
}
value is signed: Ed25519 over (canonical CBOR of Claim || key bytes)
```

Registration: generate claim → `put_record` with quorum 20 to the 20 closest peers → verify own read-back from ≥ 3 independent peers before showing "registered". Resolution: `get_record` from the k closest peers (k = 8); accept a claim only if (a) signature verifies, (b) the majority of responding peers return the same `identity_key`, (c) `seq` is the highest with valid prev-hash chain. A username resolves to a verified identity, never a bare string.

Collision rules:

- Two different identities claim one username: the claim with the smallest `created_unix` wins; exact ties break on the lexicographically smaller `identity_key`. Both resolvers converge on the same winner deterministically.
- A loser sees "taken"; the UI shows the winner's fingerprint so a human can spot an impostor. There is no admin and no registrar, by design.
- Re-claim/transfer of a username is possible only with the winner's `IK` signature on a new claim (seq+1). A lost key means the username is orphaned until TTL expiry — accepted trade-off, documented in the threat model.

### 2.3 Contact model

Contacts are stored locally as `(username, identity_key, fingerprint, first_seen, verified?)`. A contact can be pinned by fingerprint (out-of-band QR/short-code check), which immunizes the conversation against username-level Sybil games. Messages always bind to `identity_key`, never to the username string.

## 3. Peer discovery and connectivity

Order of preference, always attempted top-down:

1. **mDNS (LAN)** — same Wi-Fi peers connect directly over QUIC immediately.
2. **Kademlia DHT peer routing** — the peer's DHT address is `SHA-256(identity_key)`; find its advertised listen addresses via `FIND_NODE`/provider records.
3. **DCUtR hole punch** — when a relayed/observer address is all we have, both sides coordinate a simultaneous TCP/QUIC open through the relay.
4. **Circuit relay v2** — ciphertext-only last resort; UI states "Connected through relay" honestly. Relay never sees plaintext (transport is Noise/QUIC end-to-end).
5. **Bootstrap nodes** — a small list of community-run nodes that serve one function: initial DHT contact. They store no messages, no identities, no metadata beyond transient routing tables. The list is app config, user-editable; the app also persists every peer it has ever met and tries known peers before bootstrap (so the network self-heals away from bootstrap dependence).

Autonat (libp2p) classifies our own reachability and drives the UI "Direct P2P / Relay" states. IPv4 and IPv6 are both dialed; happy-eyeballs ordering applies. Android background note: a foreground service with a persistent notification holds the swarm; when the user kills it, the app goes offline by design and the mailbox handles the gap.

## 4. Message transport and wire format

- Transport: QUIC (libp2p) with Noise handshake. Per-connection encryption is libp2p's; **end-to-end message encryption is independent and layered on top**, so relays and even a malicious transport peer see only ciphertext.
- Conversation channel: a dedicated libp2p stream protocol `/shsm/msg/1`. Frames:

```
Frame {
    conv_id   : 32 B           // derived: SHA-256(sorted(identity_keys) || salt)
    msg_id    : 32 B           // BLAKE3(ciphertext)
    kind      : text | media | file_manifest | file_chunk | receipt | edit | delete | read
    seq       : u64            // sender's per-conversation sequence
    body      : ratchet ciphertext (Double Ratchet envelope)
    timestamp : u64
}
```

- Every `body` decrypts only inside the libsignal session between the two identity keys. Edits/deletes/read receipts are themselves ratchet messages, so a relay or DHT peer can distinguish nothing beyond "two identities exchanged an opaque blob".
- Ordering and dedup: `seq` per conversation, `msg_id` uniqueness; the receiving core drops duplicates idempotently (test scenario 9).

## 5. Encryption stack and key management

- **libsignal (Rust crate, AGPL-3.0)**: PQXDH for session establishment (post-quantum via ML-KEM-768 alongside X25519), Double Ratchet thereafter (forward secrecy + post-compromise security), per-message AEAD.
- Prekeys are published by each identity into the DHT under `SHA-256("shsm-prekey-v1:" || identity_key)` — a small signed bundle (signed prekey + N one-time prekeys, rotated). Fetching a peer's prekey bundle needs no server.
- Replay protection: ratchet sequence windows + `msg_id` dedup + DHT record TTLs.
- Randomness: `getrandom` on-device (Android `/dev/urandom` via the OS); no custom crypto anywhere. All primitives are audited upstream implementations.
- Threat model (short form): protects message content against network observers, relays, DHT peers, and a compromised transport layer; does NOT protect against a compromised endpoint, and provides no metadata anonymity (peer IPs are visible to routing peers; Tor-grade metadata hiding is explicitly out of scope for v1 and can be added later via pluggable transports).

## 6. Distributed mailbox (offline delivery)

### 6.1 Record design

```
mailbox key    = SHA-256("shsm-mail-v1:" || recipient_identity_key || epoch)
                 epoch = floor(now / 24h)  (recipient-side day bucket)
envelope value = SealedEnvelope {
    version     : 1
    msg_id      : 32 B                // dedup key
    recipient   : identity_key        // public
    epoch       : u64
    expires     : u64                 // TTL
    inner       : ratchet ciphertext + convo_id + seq (opaque to storage peers)
    sig         : sender Ed25519 over (msg_id || recipient || epoch || expires || hash(inner))
}
replication: put_record quorum 5; refresh every 12 h while unclaimed
```

### 6.2 Lifecycle

1. Sender encrypts (ratchet), wraps in SealedEnvelope, puts to the 5 closest peers for the mailbox key; also gossip-announces the mailbox key via GossipSub (provider record) so the recipient's DHT lookup finds it fast.
2. Recipient, on any connectivity event (app start, network switch, foreground service tick), scans mailbox keys for `epoch >= last_seen_epoch - 1` (covers clock skew and day boundaries), fetches and verifies envelopes, feeds them to the ratchet session, and renders.
3. Recipient publishes a **signed delivery receipt** to `SHA-256("shsm-rcpt-v1:" || msg_id)`; replicas observe receipts (GossipSub topic per mailbox key) and GC their copies immediately; anything unclaimed dies at TTL.
4. Duplicate prevention: `msg_id` checked before insert; a re-delivered envelope decrypts to an already-seen seq and is dropped idempotently.

### 6.3 Limits and honest failures

- Envelope size cap: 256 KiB (text + small media manifests). Larger payloads go through file transfer (§7); the mailbox carries only the manifest.
- If all 5 replicas churn before the recipient returns: message lost. UI shows "pending (stored on N peers, expires in Xh)" and the sender may optionally re-send on next direct contact. We do not pretend durability.
- Sybil/spam: a peer cannot read envelopes (ratchet ciphertext) but can drop them or flood the DHT. Flood defense: put_record rate limits enforced by our own client; per-identity signed envelopes make garbage attributable and garbage-prunable by peers (drop records whose signature does not verify).
- Availability ≠ durability: this is a store-and-forward best-effort layer by explicit design decision (Phase 1 §1).

## 7. File transfer

- Sender publishes a **manifest** (via mailbox if offline, or directly if online): `{file_hash (BLAKE3), size, mime, name, chunk_size (64 KiB), chunk_hashes[]}`.
- Chunks stream over a dedicated libp2p stream `/shsm/file/1` using a simple request/reply protocol (`GIVE chunk N`). Both sides keep a bitfield of received chunks → pause/resume/reconnect are stateless to restore.
- Optional "seed to replicas": sender may push chunk blocks to the same 5 mailbox peers under TTL so the transfer survives the sender going offline (size-capped, default 100 MiB, user-configurable off by default).
- Progress, speed, and per-chunk retries surface in the file transfer screen. APK/zip/video share the same path; no allowlist.

## 8. Local storage

Default mode (honest, private):

- SQLCipher database: identity, contacts, sessions/ratchet state, message history (ciphertext at rest via libsignal's own envelope storage), file metadata. Key wrapped by Android Keystore.
- Media cache: cache dir, LRU-capped (default 512 MiB), streamed-when-possible; large files playable from cache with auto-clean.

Amnesia mode (opt-in): nothing persists except the Keystore-wrapped identity; conversation state lives in memory and vanishes on process death. The welcome flow states this in one sentence before enabling. We never claim zero-storage while silently writing a DB.

## 9. Android integration (UniFFI surface)

Exposed to Kotlin: `create_identity`, `register_username`, `resolve_username`, `start_network/stop_network`, `send_message`, `send_file`, `observe_*(flows via callbacks)`, `export_recovery(passphrase)`, `import_recovery`, `set_retention_policy`. Async core ops run on the Rust side (tokio); UniFFI exposes them as Kotlin coroutines-friendly suspending functions where supported, callbacks elsewhere.

Screens map to states the core already knows: `Connecting → Direct P2P / Through Relay → Peer Offline / Synchronizing → Delivered/Read`. The UI is forbidden from inventing states; it renders core-reported truth only.

## 10. Trade-offs accepted (explicit)

| Decision | Alternative rejected | Why |
|---|---|---|
| DHT mailbox, best-effort durability | Centralized queue / IPFS pinning services | Violates the no-central-storage rule; peers-as-storage is the honest closest alternative |
| libsignal AGPL-3.0 | RustCrypto hand-built ratchet (MIT/Apache) | Audited > license purity; AGPL fits SHSLabs open-source posture |
| Username-first-claim-wins | Central registrar / blockchain | Both violate architecture; fingerprint pinning covers the residual risk |
| Bootstrap nodes as config | Pure bootstrap-less discovery | Impossible for cold start on the open internet; nodes are inert and community-replaceable |
| Foreground notification requirement | Silent background operation | Android kills background sockets; honesty over magic |
| No Tor in v1 | Tor transport | Latency/UX cost; metadata anonymity is a documented non-goal for v1 |

## 11. Test matrix mapping (Phase 6)

Brief §12 scenarios 1–17 map as: 1–2, 6–8 → connectivity suite (network sim in Rust tests + user's devices); 3–5, 13 → mailbox lifecycle tests; 9, 11 → dedup/resume unit tests; 10, 12 → file transfer chaos tests; 14–16 → registry attack tests (conflicting claims, forged signatures, flood); 17 → recovery round-trip. Anything not covered by an automated test or a device run is reported as untested, never "complete".
