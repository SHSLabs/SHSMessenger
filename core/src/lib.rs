//! SHS Messenger core: a peer node is a libp2p swarm (TCP + Noise + Yamux,
//! GossipSub for message exchange, identify + ping for liveness).
//! This is the Phase 3 prototype substrate; QUIC, Kademlia DHT, mDNS,
//! DCUtR/relay and the Signal ratchet layer are added in Phase 4+.

use futures::StreamExt;
use libp2p::{
    gossipsub, identify, identity, noise, ping, tcp, yamux, Multiaddr, PeerId, Transport,
    swarm::{NetworkBehaviour, Swarm, SwarmEvent},
};
use sha2::{Digest, Sha256};
use std::time::Duration;
use tokio::sync::mpsc;

#[derive(NetworkBehaviour)]
pub struct Behaviour {
    gossipsub: gossipsub::Behaviour,
    identify: identify::Behaviour,
    ping: ping::Behaviour,
}

#[derive(Debug)]
pub enum Command {
    Dial(Multiaddr),
    Publish(String),
}

pub struct Node {
    pub peer_id: PeerId,
    /// SHA-256 over the protobuf-encoded public key: the identity fingerprint
    /// users verify out-of-band (Signal safety-number style).
    pub fingerprint: String,
    pub cmd_tx: mpsc::UnboundedSender<Command>,
    /// Messages received from other peers (plaintext here only because the
    /// ratchet layer arrives in Phase 4; transport is Noise-encrypted already).
    pub inbox: mpsc::UnboundedReceiver<String>,
    /// Human-readable network events: listening:<addr>, connected:<peer>
    pub events: mpsc::UnboundedReceiver<String>,
}

pub fn fingerprint_of(keys: &identity::Keypair) -> String {
    let hash = Sha256::digest(keys.public().encode_protobuf());
    hash.iter().map(|b| format!("{b:02x}")).collect()
}

/// Spawn a node with a fresh Ed25519 identity listening on loopback.
pub fn spawn_node(topic: &str) -> Node {
    let ed = identity::ed25519::Keypair::generate();
    let keys = identity::Keypair::from(ed.clone());
    let peer_id = PeerId::from(keys.public());
    let fingerprint = fingerprint_of(&keys);
    let (cmd_tx, mut cmd_rx) = mpsc::unbounded_channel();
    let (inbox_tx, inbox_rx) = mpsc::unbounded_channel();
    let (events_tx, events_rx) = mpsc::unbounded_channel();

    let transport = tcp::tokio::Transport::new(tcp::Config::default().nodelay(true))
        .upgrade(libp2p::core::upgrade::Version::V1)
        .authenticate(noise::Config::new(&keys).expect("noise config"))
        .multiplex(yamux::Config::default())
        .timeout(Duration::from_secs(20))
        .boxed();

    let gs_config = gossipsub::ConfigBuilder::default()
        .build()
        .expect("gossipsub config");
    let mut gossip = gossipsub::Behaviour::new(
        gossipsub::MessageAuthenticity::Signed(keys.clone()),
        gs_config,
    )
    .expect("gossipsub behaviour");
    let gossip_topic = gossipsub::IdentTopic::new(topic);
    gossip.subscribe(&gossip_topic).expect("subscribe");

    let behaviour = Behaviour {
        gossipsub: gossip,
        identify: identify::Behaviour::new(identify::Config::new(
            "shsm/1.0.0".to_string(),
            keys.public(),
        )),
        ping: ping::Behaviour::new(ping::Config::new()),
    };

    let mut swarm = Swarm::new(
        transport,
        behaviour,
        peer_id,
        libp2p::swarm::Config::with_tokio_executor(),
    );
    swarm
        .listen_on("/ip4/127.0.0.1/tcp/0".parse().expect("addr"))
        .expect("listen");

    tokio::spawn(async move {
        loop {
            tokio::select! {
                event = swarm.select_next_some() => match event {
                    SwarmEvent::NewListenAddr { address, .. } => {
                        let _ = events_tx.send(format!("listening:{address}"));
                    }
                    SwarmEvent::ConnectionEstablished { peer_id, .. } => {
                        let _ = events_tx.send(format!("connected:{peer_id}"));
                    }
                    SwarmEvent::Behaviour(BehaviourEvent::Gossipsub(
                        gossipsub::Event::Message { message, .. },
                    )) => {
                        if let Ok(text) = String::from_utf8(message.data) {
                            let _ = inbox_tx.send(text);
                        }
                    }
                    _ => {}
                },
                Some(cmd) = cmd_rx.recv() => match cmd {
                    Command::Dial(addr) => {
                        let _ = swarm.dial(addr);
                    }
                    Command::Publish(text) => {
                        let _ = swarm
                            .behaviour_mut()
                            .gossipsub
                            .publish(gossip_topic.hash(), text.as_bytes());
                    }
                },
            }
        }
    });

    Node { peer_id, fingerprint, cmd_tx, inbox: inbox_rx, events: events_rx }
}
