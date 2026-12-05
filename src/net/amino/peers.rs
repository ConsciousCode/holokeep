//! What Amino's routing table held, kept across restarts, so a node joins
//! by the peers it knew and goes to the bootstrap peers only when it knew
//! too few.
//!
//! Bootstrap peers are where every new node starts, so a stranger able to
//! pass as one could hand new nodes a routing table of its own choosing.
//! Most of Kubo's have RSA keys. So they're let go of once the table holds
//! enough others, and a peer named by its key's hash rather than the key
//! itself, which is what RSA and ECDSA keys are, is never kept for next
//! time: such peers are routed through as any others while the node runs,
//! but not trusted to start from.

use std::path::Path;

use libp2p::kad;
use libp2p::multiaddr::Protocol;
use libp2p::{Multiaddr, PeerId};

/// Where they're kept, beside the repo's other files.
pub const FILE: &str = "amino-peers";
/// How many are kept: enough to join by when most have gone.
const KEEP: usize = 200;
/// How many others the table holds before bootstrap peers are let go,
/// and how many kept make them unneeded: a bucket's worth.
pub const ENOUGH: usize = 20;
/// sha2-256's multihash code.
const SHA2_256: u64 = 0x12;

/// Whether a peer's named by its key's hash rather than the key: an RSA or
/// ECDSA key, too long to name inline.
pub fn hashed(peer: &PeerId) -> bool {
    peer.as_ref().code() == SHA2_256
}

/// The peers kept last time, each an address ending in its peer ID.
pub fn load(repo: &Path) -> Vec<Multiaddr> {
    std::fs::read_to_string(repo.join(FILE)).unwrap_or_default().lines()
        .filter_map(|line| line.parse::<Multiaddr>().ok())
        .filter(|addr| matches!(addr.iter().last(), Some(Protocol::P2p(peer)) if !hashed(&peer)))
        .collect()
}

/// The peers in the routing table worth starting from, an address each.
pub fn worth_keeping(kad: &mut kad::Behaviour<kad::store::MemoryStore>) -> Vec<Multiaddr> {
    let mut kept = Vec::new();
    for bucket in kad.kbuckets() {
        for entry in bucket.iter() {
            let peer = *entry.node.key.preimage();
            if hashed(&peer) {
                continue;
            }
            if let Some(addr) = entry.node.value.iter().next() {
                let addr = if matches!(addr.iter().last(), Some(Protocol::P2p(_))) { addr.clone() } else { addr.clone().with(Protocol::P2p(peer)) };
                kept.push(addr);
            }
        }
    }
    kept.truncate(KEEP);
    kept
}

/// Keep these peers for next time, in place of what was kept.
pub fn save(repo: &Path, peers: &[Multiaddr]) -> std::io::Result<()> {
    let text: String = peers.iter().fold(String::new(), |mut text, addr| {
        text.push_str(&addr.to_string());
        text.push('\n');
        text
    });
    let temp = repo.join(format!("{FILE}.new"));
    std::fs::write(&temp, text)?;
    std::fs::rename(&temp, repo.join(FILE))
}

/// Whom to join by: the peers kept, and the bootstrap peers too if too few
/// were kept. Returns them, and which of them are bootstrap peers, to be
/// let go of once there are enough others.
pub fn joining_by(repo: &Path, bootstrap: Vec<Multiaddr>) -> (Vec<Multiaddr>, Vec<PeerId>) {
    let mut by = load(repo);
    if by.len() >= ENOUGH {
        return (by, Vec::new());
    }
    let ids = bootstrap.iter().filter_map(|addr| match addr.iter().last() {
        Some(Protocol::P2p(peer)) => Some(peer),
        _ => None,
    }).collect();
    by.extend(bootstrap);
    (by, ids)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn peers_named_by_hash_are_never_kept_and_bootstrap_peers_only_when_too_few_are() {
        let dir = tempfile::tempdir().expect("dir");
        let rsa: PeerId = "QmNnooDu7bfjPFoTZYxMNLWUQJyrVwtbZg5gBMjTezGAJN".parse().expect("peer");
        let ed = libp2p::identity::Keypair::generate_ed25519().public().to_peer_id();
        assert!(hashed(&rsa) && !hashed(&ed));
        let bootstrap: Multiaddr = format!("/dnsaddr/bootstrap.libp2p.io/p2p/{rsa}").parse().expect("addr");
        let (by, let_go) = joining_by(dir.path(), vec![bootstrap.clone()]);
        assert_eq!((by, let_go), (vec![bootstrap.clone()], vec![rsa]), "nothing kept: the bootstrap peers");

        let at = |n: usize| -> Multiaddr { format!("/ip4/10.0.0.{n}/tcp/4001/p2p/{}", libp2p::identity::Keypair::generate_ed25519().public().to_peer_id()).parse().expect("addr") };
        let few: Vec<Multiaddr> = (1..=3).map(at).chain([format!("/ip4/10.0.0.9/tcp/4001/p2p/{rsa}").parse().expect("addr")]).collect();
        save(dir.path(), &few).expect("save");
        assert_eq!(load(dir.path()), few.get(..3).expect("three"), "hashed, not taken back");
        let (by, let_go) = joining_by(dir.path(), vec![bootstrap.clone()]);
        assert_eq!((by.len(), let_go.len()), (4, 1), "too few: and the bootstrap peers");

        let many: Vec<Multiaddr> = (1..=u8::try_from(ENOUGH).expect("small")).map(usize::from).map(at).collect();
        save(dir.path(), &many).expect("save");
        let (by, let_go) = joining_by(dir.path(), vec![bootstrap]);
        assert_eq!((by, let_go), (many, Vec::new()), "enough: no bootstrap peers");
    }
}
