//! QUIC between members, beside TCP and on the same port, over UDP.
//!
//! The private network encrypts a stream, so it can't go under QUIC,
//! which is packets. QUIC's own handshake proves each end's peer ID, and
//! nothing about the mesh. So before a connection's anyone's to use, each
//! end proves it has the swarm key, on the first stream:
//!
//! - whoever dialled sends 32 random bytes and a proof over them;
//! - whoever was dialled checks it, and only then says anything, its own
//!   proof over the same bytes.
//!
//! A proof is an HMAC under the swarm key of which end it's from, the
//! random bytes, and both peer IDs, so one can't be passed on to a third
//! nor sent back. A stranger who dials learns the node's peer ID, from
//! QUIC's handshake, and is told nothing else.
//!
//! What TCP can't get over, QUIC can: a packet altered on the way is
//! dropped and sent again, where over TCP it ends the connection.

use std::future::poll_fn;
use std::io;
use std::pin::Pin;
use std::task::{Context, Poll};
use std::time::Duration;

use futures::future::BoxFuture;
use futures::{AsyncReadExt as _, AsyncWriteExt as _};
use libp2p::core::muxing::{StreamMuxerBox, StreamMuxerExt as _};
use libp2p::core::transport::{Boxed, DialOpts, ListenerId, TransportError, TransportEvent};
use libp2p::core::{ConnectedPoint, Endpoint};
use libp2p::identity::Keypair;
use libp2p::multiaddr::Protocol;
use libp2p::pnet::PreSharedKey;
use libp2p::{Multiaddr, PeerId, Transport, quic};

use super::mesh::{Result, swarm_key_bytes};

/// How long a connection may say nothing before it's taken for gone. A
/// node's busy loop answers no packets meanwhile, where over TCP the
/// kernel does.
const IDLE: Duration = Duration::from_mins(1);

/// How long QUIC waits for TCP to be through first, where that's better.
const LATER: Duration = Duration::from_secs(1);

/// How long proving the swarm key may take.
const PROVING: Duration = Duration::from_secs(20);

/// QUIC among members: only connections whose other end has proved it
/// has the swarm key.
pub fn transport(key: &Keypair, swarm_key: &PreSharedKey) -> Result<Boxed<(PeerId, StreamMuxerBox)>> {
    let (me, secret) = (key.public().to_peer_id(), swarm_key_bytes(swarm_key)?);
    let mut config = quic::Config::new(key);
    config.max_idle_timeout = u32::try_from(IDLE.as_millis()).unwrap_or(u32::MAX);
    config.keep_alive_interval = Duration::from_secs(10);
    let quic = quic::tokio::Transport::new(config)
        .and_then(move |(peer, muxer), endpoint: ConnectedPoint| async move {
            let proving = prove(secret, me, peer, StreamMuxerBox::new(muxer), dialled(&endpoint));
            tokio::time::timeout(PROVING, proving).await.map_err(io::Error::from)?
        })
        .boxed();
    Ok(Later(quic).boxed())
}

/// Whether this end's the one that dialled, as QUIC has it: punching
/// through a NAT both do, and one takes the part of the one dialled.
const fn dialled(endpoint: &ConnectedPoint) -> bool {
    matches!(endpoint, ConnectedPoint::Dialer { role_override: Endpoint::Dialer, .. })
}

/// Prove this end has the swarm key, and have the other prove it: the one
/// that dialled first.
async fn prove(secret: [u8; 32], me: PeerId, peer: PeerId, mut muxer: StreamMuxerBox, first: bool) -> io::Result<(PeerId, StreamMuxerBox)> {
    let (dialler, listener) = if first { (me, peer) } else { (peer, me) };
    let proof = |from: &[u8], random: &[u8; 32]| crate::vault::derive(&secret, from, &[random.as_slice(), &dialler.to_bytes(), &listener.to_bytes()].concat());
    let check = |proof: &[u8; 32], said: &[u8; 32]| {
        // All of it's read whatever differs, so how long it takes tells nothing
        let differs = proof.iter().zip(said).fold(0, |differs, (a, b)| differs | (a ^ b));
        if differs == 0 { Ok(()) } else { Err(io::Error::new(io::ErrorKind::PermissionDenied, format!("{peer} hasn't the swarm key"))) }
    };
    let (mut random, mut said) = ([0; 32], [0; 32]);
    if first {
        getrandom::getrandom(&mut random)?;
        let mut stream = poll_fn(|cx| muxer.poll_outbound_unpin(cx)).await.map_err(io::Error::other)?;
        stream.write_all(&[random, *proof(DIALLER, &random)].concat()).await?;
        stream.flush().await?;
        stream.read_exact(&mut said).await?;
        check(&proof(LISTENER, &random), &said)?;
    } else {
        let mut stream = poll_fn(|cx| muxer.poll_inbound_unpin(cx)).await.map_err(io::Error::other)?;
        stream.read_exact(&mut random).await?;
        stream.read_exact(&mut said).await?;
        check(&proof(DIALLER, &random), &said)?;
        stream.write_all(proof(LISTENER, &random).as_slice()).await?;
        stream.flush().await?;
    }
    Ok((peer, muxer))
}

const DIALLER: &[u8] = b"holokeep quic dialler";
const LISTENER: &[u8] = b"holokeep quic listener";

/// Where QUIC listens beside TCP: the same address and port, over UDP.
/// None if it isn't TCP over IP.
pub fn beside(addr: &Multiaddr) -> Option<Multiaddr> {
    let mut protocols = addr.iter();
    let ip = protocols.next().filter(|ip| matches!(ip, Protocol::Ip4(_) | Protocol::Ip6(_)))?;
    let Some(Protocol::Tcp(port)) = protocols.next() else {
        return None;
    };
    protocols.next().is_none().then(|| Multiaddr::empty().with(ip).with(Protocol::Udp(port)).with(Protocol::QuicV1))
}

/// Whether an address is QUIC's, and not through a relay reached over it.
fn is_quic(addr: &Multiaddr) -> bool {
    addr.iter().any(|protocol| protocol == Protocol::QuicV1) && !addr.iter().any(|protocol| protocol == Protocol::P2pCircuit)
}

/// What a direct connection's over.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Over {
    Tcp,
    /// QUIC, on a network of one's own, where TCP's better.
    QuicNear,
    Quic,
}

impl Over {
    /// What one to or from an address is over.
    pub fn of(remote: &Multiaddr) -> Self {
        match (is_quic(remote), near(remote)) {
            (false, _) => Self::Tcp,
            (true, true) => Self::QuicNear,
            (true, false) => Self::Quic,
        }
    }
}

/// Whether an address is on a network of one's own.
fn near(addr: &Multiaddr) -> bool {
    match addr.iter().next() {
        Some(Protocol::Ip4(ip)) => ip.is_private() || ip.is_loopback() || ip.is_link_local(),
        Some(Protocol::Ip6(ip)) => ip.is_unique_local() || ip.is_loopback() || ip.is_unicast_link_local(),
        _ => false,
    }
}

/// QUIC, dialling addresses on a network of one's own `LATER`.
///
/// A member's dialled everywhere it listens at once, the first through
/// kept, so there it's TCP wherever that's listened for. Nothing alters
/// packets there, and the kernel takes in TCP's while the node's busy,
/// where QUIC's are dropped once there are more than a socket holds.
/// Elsewhere QUIC is through first, as it takes fewer round trips.
struct Later(Boxed<(PeerId, StreamMuxerBox)>);

impl Transport for Later {
    type Output = (PeerId, StreamMuxerBox);
    type Error = io::Error;
    type ListenerUpgrade = <Boxed<Self::Output> as Transport>::ListenerUpgrade;
    type Dial = BoxFuture<'static, io::Result<Self::Output>>;

    fn listen_on(&mut self, id: ListenerId, addr: Multiaddr) -> std::result::Result<(), TransportError<io::Error>> {
        self.0.listen_on(id, addr)
    }

    fn remove_listener(&mut self, id: ListenerId) -> bool {
        self.0.remove_listener(id)
    }

    fn dial(&mut self, addr: Multiaddr, opts: DialOpts) -> std::result::Result<Self::Dial, TransportError<io::Error>> {
        // Punching through a NAT, both ends' packets have to cross
        let later = near(&addr) && opts.role.is_dialer();
        let dial = self.0.dial(addr, opts)?;
        Ok(Box::pin(async move {
            if later {
                tokio::time::sleep(LATER).await;
            }
            dial.await
        }))
    }

    fn poll(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<TransportEvent<Self::ListenerUpgrade, io::Error>> {
        Pin::new(&mut self.0).poll(cx)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use futures::StreamExt as _;
    use futures::future::{Either, select};
    use libp2p::core::transport::PortUse;

    type Quic = Boxed<(PeerId, StreamMuxerBox)>;

    fn swarm_key(byte: u8) -> PreSharedKey {
        PreSharedKey::new([byte; 32])
    }

    async fn listening(mut transport: Quic) -> (Quic, Multiaddr) {
        transport.listen_on(ListenerId::next(), "/ip4/127.0.0.1/udp/0/quic-v1".parse().expect("addr")).expect("listen");
        loop {
            if let Some(TransportEvent::NewAddress { listen_addr, .. }) = transport.next().await {
                return (transport, listen_addr);
            }
        }
    }

    /// What each end makes of one dialling the other.
    async fn meet(dialler: &mut Quic, listener: Quic) -> (std::result::Result<PeerId, String>, std::result::Result<PeerId, String>) {
        let (mut listener, addr) = listening(listener).await;
        let dial = dialler.dial(addr, DialOpts { role: Endpoint::Dialer, port_use: PortUse::New }).expect("dial");
        let taken = async {
            loop {
                if let Some(TransportEvent::Incoming { upgrade, .. }) = listener.next().await {
                    return upgrade.await;
                }
            }
        };
        // Each keeps its end open till the other's done
        let (theirs, taken) = tokio::time::timeout(Duration::from_secs(30), futures::future::join(dial, taken)).await.expect("in time");
        let peer = |end: std::result::Result<(PeerId, StreamMuxerBox), io::Error>| end.map(|(peer, _)| peer).map_err(|e| e.to_string());
        (peer(theirs), peer(taken))
    }

    #[tokio::test]
    async fn members_meet_over_quic_and_one_of_another_mesh_is_refused() {
        let (a, b) = (Keypair::generate_ed25519(), Keypair::generate_ed25519());
        let ends = meet(&mut transport(&a, &swarm_key(1)).expect("a"), transport(&b, &swarm_key(1)).expect("b")).await;
        assert_eq!(ends, (Ok(b.public().to_peer_id()), Ok(a.public().to_peer_id())));

        let (theirs, taken) = meet(&mut transport(&a, &swarm_key(2)).expect("a"), transport(&b, &swarm_key(1)).expect("b")).await;
        assert!(taken.as_ref().is_err_and(|e| e.contains("hasn't the swarm key")), "{taken:?}");
        assert!(theirs.is_err(), "{theirs:?}");
    }

    /// A stranger speaking QUIC, sending what's said as its proof, hears
    /// nothing back.
    #[tokio::test]
    async fn a_stranger_is_told_nothing() {
        let member = Keypair::generate_ed25519();
        let (mut listener, addr) = listening(transport(&member, &swarm_key(1)).expect("member")).await;
        let mut stranger = quic::tokio::Transport::new(quic::Config::new(&Keypair::generate_ed25519()));
        let dial = stranger.dial(addr, DialOpts { role: Endpoint::Dialer, port_use: PortUse::New }).expect("dial");
        let tries = async {
            let (_, muxer) = dial.await.expect("QUIC itself lets it in");
            let mut muxer = StreamMuxerBox::new(muxer);
            let mut stream = poll_fn(|cx| muxer.poll_outbound_unpin(cx)).await.expect("stream");
            stream.write_all(&[7; 64]).await.expect("write");
            let mut heard = Vec::new();
            let _ = stream.read_to_end(&mut heard).await;
            heard
        };
        let takes = async {
            loop {
                if let Some(TransportEvent::Incoming { upgrade, .. }) = listener.next().await {
                    assert!(upgrade.await.is_err(), "a stranger was let in");
                }
            }
        };
        let heard = match tokio::time::timeout(Duration::from_secs(30), select(Box::pin(tries), Box::pin(takes))).await.expect("in time") {
            Either::Left((heard, _)) => heard,
            Either::Right(((), _)) => panic!("it listens for good"),
        };
        assert_eq!(heard, Vec::<u8>::new());
    }

    /// A member's proof is no use to whoever it was sent to: neither passed
    /// on, nor sent back.
    #[tokio::test]
    async fn a_listener_without_the_key_is_refused_though_it_sends_the_proof_back() {
        let member = Keypair::generate_ed25519();
        let plain = quic::tokio::Transport::new(quic::Config::new(&Keypair::generate_ed25519())).map(|(peer, muxer), _| (peer, StreamMuxerBox::new(muxer))).boxed();
        let (mut listener, addr) = listening(plain).await;
        let mut dialler = transport(&member, &swarm_key(1)).expect("member");
        let dial = dialler.dial(addr, DialOpts { role: Endpoint::Dialer, port_use: PortUse::New }).expect("dial");
        let echo = async {
            let (_, mut muxer) = loop {
                if let Some(TransportEvent::Incoming { upgrade, .. }) = listener.next().await {
                    break upgrade.await.expect("QUIC itself lets it in");
                }
            };
            let mut stream = poll_fn(|cx| muxer.poll_inbound_unpin(cx)).await.expect("stream");
            let mut said = [0; 64];
            stream.read_exact(&mut said).await.expect("read");
            stream.write_all(said.get(32..).expect("its proof")).await.expect("write");
            stream.flush().await.expect("flush");
            futures::future::pending::<()>().await;
        };
        let met = match tokio::time::timeout(Duration::from_secs(30), select(dial, Box::pin(echo))).await.expect("in time") {
            Either::Left((met, _)) => met.map(|(peer, _)| peer).map_err(|e| e.to_string()),
            Either::Right(((), _)) => panic!("it waits for good"),
        };
        assert!(met.as_ref().is_err_and(|e| e.contains("hasn't the swarm key")), "{met:?}");
    }

    /// One in the middle, whom a member dials, passes the member's proof on
    /// to another as its own.
    #[tokio::test]
    async fn a_proof_passed_on_is_refused() {
        let (a, b, between) = (Keypair::generate_ed25519(), Keypair::generate_ed25519(), Keypair::generate_ed25519());
        let plain = || quic::tokio::Transport::new(quic::Config::new(&between)).map(|(peer, muxer), _| (peer, StreamMuxerBox::new(muxer))).boxed();
        let opts = DialOpts { role: Endpoint::Dialer, port_use: PortUse::New };
        let (mut middle, middle_addr) = listening(plain()).await;
        let (mut other, other_addr) = listening(transport(&b, &swarm_key(1)).expect("b")).await;
        let (mut member, mut onward) = (transport(&a, &swarm_key(1)).expect("a"), plain());
        let member_dials = member.dial(middle_addr, opts).expect("dial");
        let passes = async {
            let (_, mut muxer) = loop {
                if let Some(TransportEvent::Incoming { upgrade, .. }) = middle.next().await {
                    break upgrade.await.expect("QUIC itself lets it in");
                }
            };
            let mut said = [0; 64];
            poll_fn(|cx| muxer.poll_inbound_unpin(cx)).await.expect("stream").read_exact(&mut said).await.expect("read");
            let (_, mut muxer) = onward.dial(other_addr, opts).expect("dial").await.expect("QUIC itself lets it in");
            let mut stream = poll_fn(|cx| muxer.poll_outbound_unpin(cx)).await.expect("stream");
            stream.write_all(&said).await.expect("write");
            futures::future::pending::<()>().await;
        };
        let incoming = async {
            loop {
                if let Some(TransportEvent::Incoming { upgrade, .. }) = other.next().await {
                    return upgrade.await.map(|(peer, _)| peer).map_err(|e| e.to_string());
                }
            }
        };
        let both = futures::future::join(member_dials, passes);
        let taken = match tokio::time::timeout(Duration::from_secs(30), select(Box::pin(incoming), Box::pin(both))).await.expect("in time") {
            Either::Left((taken, _)) => taken,
            Either::Right(_) => panic!("it waits for good"),
        };
        assert!(taken.as_ref().is_err_and(|e| e.contains("hasn't the swarm key")), "{taken:?}");
    }

    /// On a network of one's own, a member listening over both is reached
    /// over TCP, though what it says over QUIC is heard as soon.
    #[tokio::test]
    async fn near_by_quic_is_dialled_later() {
        let (a, b) = (Keypair::generate_ed25519(), Keypair::generate_ed25519());
        let started = std::time::Instant::now();
        let (met, _) = meet(&mut transport(&a, &swarm_key(1)).expect("a"), transport(&b, &swarm_key(1)).expect("b")).await;
        assert!(met.is_ok() && started.elapsed() >= LATER, "{met:?} after {:?}", started.elapsed());
        for (addr, is) in [("/ip4/192.168.1.2/udp/4011/quic-v1", true), ("/ip4/9.9.9.9/udp/4011/quic-v1", false), ("/ip6/fd00::1/udp/4011/quic-v1", true), ("/ip6/2001:db8::1/udp/4011/quic-v1", false)] {
            assert_eq!(near(&addr.parse().expect("addr")), is, "{addr}");
        }
    }
}
