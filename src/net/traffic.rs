//! How many bytes a node has sent and received since it started, by peer
//! and by what carried them: QUIC, TCP or a relay.
//!
//! Every connection's streams are counted as they're read and written,
//! under the muxer, so it's what the node's protocols said and heard:
//! what encryption and packet headers add on the wire isn't in it, nor
//! what's sent again. What a node relays for two others counts for each.
//! Peers are kept once gone, so the counts are since the node started.

use std::collections::BTreeMap;
use std::io::{self, IoSlice, IoSliceMut};
use std::pin::Pin;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::task::{Context, Poll};
use std::time::Instant;

use futures::{AsyncRead, AsyncWrite};
use libp2p::core::muxing::{StreamMuxer, StreamMuxerBox, StreamMuxerEvent, SubstreamBox};
use libp2p::core::transport::Boxed;
use libp2p::core::ConnectedPoint;
use libp2p::multiaddr::Protocol;
use libp2p::{Multiaddr, PeerId, Transport as _};

/// What carried a connection.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Over {
    Quic,
    Tcp,
    Relay,
    /// Another transport, as tests' in memory.
    Other,
}

impl Over {
    /// What carries a connection to or from an address.
    fn of(addr: &Multiaddr) -> Self {
        let has = |wanted: fn(&Protocol<'_>) -> bool| addr.iter().any(|protocol| wanted(&protocol));
        if has(|protocol| matches!(protocol, Protocol::P2pCircuit)) {
            Self::Relay
        } else if has(|protocol| matches!(protocol, Protocol::QuicV1)) {
            Self::Quic
        } else if has(|protocol| matches!(protocol, Protocol::Tcp(_))) {
            Self::Tcp
        } else {
            Self::Other
        }
    }

    pub const fn name(self) -> &'static str {
        match self {
            Self::Quic => "QUIC",
            Self::Tcp => "TCP",
            Self::Relay => "a relay",
            Self::Other => "another transport",
        }
    }
}

/// Bytes sent and received over some connections.
#[derive(Debug, Default)]
struct Counts {
    sent: AtomicU64,
    received: AtomicU64,
}

/// Bytes sent and received, as counted.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Tally {
    pub sent: u64,
    pub received: u64,
}

/// Each peer's counts, and what carried them.
type ByPeer = BTreeMap<(PeerId, Over), Arc<Counts>>;

/// What a node's sent and received since it started, by peer and by what
/// carried it; shared with every connection's counting.
#[derive(Debug, Clone)]
pub struct Traffic {
    started: Instant,
    counts: Arc<Mutex<ByPeer>>,
}

impl Default for Traffic {
    fn default() -> Self {
        Self { started: Instant::now(), counts: Arc::default() }
    }
}

impl Traffic {
    /// A transport whose connections are counted here.
    pub fn counting(&self, transport: Boxed<(PeerId, StreamMuxerBox)>) -> Boxed<(PeerId, StreamMuxerBox)> {
        let traffic = self.clone();
        transport
            .map(move |(peer, muxer), endpoint| {
                let addr = match &endpoint {
                    ConnectedPoint::Dialer { address, .. } => address,
                    ConnectedPoint::Listener { send_back_addr, .. } => send_back_addr,
                };
                let counts = traffic.counts_for(peer, Over::of(addr));
                (peer, StreamMuxerBox::new(Counted { muxer, counts }))
            })
            .boxed()
    }

    fn counts_for(&self, peer: PeerId, over: Over) -> Arc<Counts> {
        // A poisoned lock counts into counts of its own, not kept
        self.counts.lock().map_or_else(|_| Arc::default(), |mut counts| Arc::clone(counts.entry((peer, over)).or_default()))
    }

    /// When counting started: when the node did.
    pub const fn since(&self) -> Instant {
        self.started
    }

    /// What's been sent and received, by peer and by what carried it.
    pub fn tallies(&self) -> Vec<(PeerId, Over, Tally)> {
        let Ok(counts) = self.counts.lock() else {
            return Vec::new();
        };
        counts.iter().map(|(&(peer, over), counts)| (peer, over, Tally { sent: counts.sent.load(Ordering::Relaxed), received: counts.received.load(Ordering::Relaxed) })).collect()
    }
}

/// A connection's muxer, its streams counted.
struct Counted {
    muxer: StreamMuxerBox,
    counts: Arc<Counts>,
}

impl StreamMuxer for Counted {
    type Substream = SubstreamBox;
    type Error = io::Error;

    fn poll_inbound(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Result<Self::Substream, Self::Error>> {
        let counts = Arc::clone(&self.counts);
        Pin::new(&mut self.muxer).poll_inbound(cx).map_ok(|stream| SubstreamBox::new(Stream { stream, counts }))
    }

    fn poll_outbound(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Result<Self::Substream, Self::Error>> {
        let counts = Arc::clone(&self.counts);
        Pin::new(&mut self.muxer).poll_outbound(cx).map_ok(|stream| SubstreamBox::new(Stream { stream, counts }))
    }

    fn poll_close(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Result<(), Self::Error>> {
        Pin::new(&mut self.muxer).poll_close(cx)
    }

    fn poll(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Result<StreamMuxerEvent, Self::Error>> {
        Pin::new(&mut self.muxer).poll(cx)
    }
}

/// A stream, what's read and written through it counted.
struct Stream {
    stream: SubstreamBox,
    counts: Arc<Counts>,
}

impl Stream {
    fn read(&self, done: &Poll<io::Result<usize>>) {
        if let Poll::Ready(Ok(n)) = done {
            self.counts.received.fetch_add(u64::try_from(*n).unwrap_or(u64::MAX), Ordering::Relaxed);
        }
    }

    fn wrote(&self, done: &Poll<io::Result<usize>>) {
        if let Poll::Ready(Ok(n)) = done {
            self.counts.sent.fetch_add(u64::try_from(*n).unwrap_or(u64::MAX), Ordering::Relaxed);
        }
    }
}

impl AsyncRead for Stream {
    fn poll_read(mut self: Pin<&mut Self>, cx: &mut Context<'_>, buf: &mut [u8]) -> Poll<io::Result<usize>> {
        let done = Pin::new(&mut self.stream).poll_read(cx, buf);
        self.read(&done);
        done
    }

    fn poll_read_vectored(mut self: Pin<&mut Self>, cx: &mut Context<'_>, bufs: &mut [IoSliceMut<'_>]) -> Poll<io::Result<usize>> {
        let done = Pin::new(&mut self.stream).poll_read_vectored(cx, bufs);
        self.read(&done);
        done
    }
}

impl AsyncWrite for Stream {
    fn poll_write(mut self: Pin<&mut Self>, cx: &mut Context<'_>, buf: &[u8]) -> Poll<io::Result<usize>> {
        let done = Pin::new(&mut self.stream).poll_write(cx, buf);
        self.wrote(&done);
        done
    }

    fn poll_write_vectored(mut self: Pin<&mut Self>, cx: &mut Context<'_>, bufs: &[IoSlice<'_>]) -> Poll<io::Result<usize>> {
        let done = Pin::new(&mut self.stream).poll_write_vectored(cx, bufs);
        self.wrote(&done);
        done
    }

    fn poll_flush(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        Pin::new(&mut self.stream).poll_flush(cx)
    }

    fn poll_close(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        Pin::new(&mut self.stream).poll_close(cx)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn what_carries_a_connection_is_told_by_its_address() {
        let over = |addr: &str| Over::of(&addr.parse().expect("addr"));
        assert_eq!(over("/ip4/1.2.3.4/udp/4011/quic-v1"), Over::Quic);
        assert_eq!(over("/ip4/1.2.3.4/tcp/4011"), Over::Tcp);
        assert_eq!(over("/ip4/1.2.3.4/udp/4011/quic-v1/p2p/12D3KooWDAmJ7edo7m8T1A9B2bGwWAFfkiEdauc7DFRFG6mUjsvw/p2p-circuit"), Over::Relay);
        assert_eq!(over("/memory/5"), Over::Other);
    }
}
