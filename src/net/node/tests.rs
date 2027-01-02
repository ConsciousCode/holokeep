use super::*;
use crate::net::check::Asking;
use crate::net::mesh::{self, Ticket, unless_busy};
use crate::store::Db;
use libp2p::core::transport::MemoryTransport;
use libp2p::multiaddr::Protocol;

/// A node over the in-memory transport, listening at a fresh address.
async fn node(swarm_key: PreSharedKey) -> Node {
    let key = Keypair::generate_ed25519();
    let members = Members::open(Db::memory().expect("db"), crate::net::mesh::MAIN).expect("members");
    let ports = Ports::default();
    let transport = transport(MemoryTransport::default(), &key, swarm_key, ports.clone()).expect("transport");
    let catalog = Catalog::standard(Db::memory().expect("db")).expect("catalog");
    let mut node = Node::new(transport, &key, catalog, members, false, ports, Tunables::default()).expect("node");
    node.listen(Multiaddr::empty().with(Protocol::Memory(0))).expect("listen");
    loop {
        if let Event::Listening(_) = node.next().await.expect("event") {
            return node;
        }
    }
}

/// A node over the in-memory transport which may be reached through
/// relays, and relays itself if `relays`: listening directly only if
/// `listens`.
async fn relayed_node(swarm_key: PreSharedKey, relays: bool, listens: bool) -> Node {
    let key = Keypair::generate_ed25519();
    let members = Members::open(Db::memory().expect("db"), crate::net::mesh::MAIN).expect("members");
    let ports = Ports::default();
    let (relayed, client) = relay::client::new(key.public().to_peer_id());
    let transport = transport(relayed.or_transport(MemoryTransport::default()), &key, swarm_key, ports.clone()).expect("transport");
    let catalog = Catalog::standard(Db::memory().expect("db")).expect("catalog");
    let tunables = Tunables { relay: relays, ..Tunables::default() };
    let mut node = Node::relayed(transport, client, &key, catalog, members, false, ports, tunables).expect("node");
    if listens {
        node.listen(Multiaddr::empty().with(Protocol::Memory(0))).expect("listen");
        while !matches!(node.next().await.expect("event"), Event::Listening(_)) {}
    }
    node
}

/// A node over real TCP and QUIC, listening over both on loopback.
async fn wired_node(swarm_key: PreSharedKey) -> Node {
    let key = Keypair::generate_ed25519();
    let members = Members::open(Db::memory().expect("db"), crate::net::mesh::MAIN).expect("members");
    let ports = Ports::default();
    let tcp = transport(tcp::tokio::Transport::new(tcp::Config::default()), &key, swarm_key, ports.clone()).expect("tcp");
    let either = crate::net::quic::transport(&key, &swarm_key).expect("quic").or_transport(tcp).map(|either, _| either.into_inner()).boxed();
    let catalog = Catalog::standard(Db::memory().expect("db")).expect("catalog");
    let mut node = Node::new(either, &key, catalog, members, false, ports, Tunables::default()).expect("node");
    for addr in ["/ip4/127.0.0.1/tcp/0", "/ip4/127.0.0.1/udp/0/quic-v1"] {
        node.listen(addr.parse().expect("addr")).expect("listen");
        while !matches!(node.next().await.expect("event"), Event::Listening(_)) {}
    }
    node
}

/// A member's dialled at all its addresses at once, however many there
/// are before the one that answers.
#[tokio::test]
async fn a_member_is_reached_at_the_last_of_many_addresses() {
    let swarm_key = mesh::fresh_swarm_key().expect("key");
    let (mut a, mut b) = (Box::pin(wired_node(swarm_key)).await, Box::pin(wired_node(swarm_key)).await);
    let (from, to) = (a.peer_id(), b.peer_id());
    for (node, other) in [(&mut a, to), (&mut b, from)] {
        node.members().add(&other).expect("add");
        node.reload().expect("reload");
    }
    // Takes connections, and says nothing over them
    let silent = std::net::TcpListener::bind("0.0.0.0:0").expect("bind");
    let port = silent.local_addr().expect("addr").port();
    let mut addrs: Vec<Multiaddr> = (2..14).map(|n| format!("/ip4/127.0.0.{n}/tcp/{port}").parse().expect("addr")).collect();
    addrs.extend(b.listeners());
    a.dial(to, addrs);
    assert!(until(&mut [&mut a, &mut b], |nodes| nodes.iter().all(|node| !node.connected().is_empty())).await, "waited on addresses that don't answer");
}

/// On a network of one's own, members connected over both TCP and QUIC
/// come to TCP alone, whichever was first; and keep QUIC if it's all
/// there is.
#[tokio::test]
async fn near_by_tcp_takes_over_from_quic() {
    use libp2p::swarm::dial_opts::{DialOpts, PeerCondition};
    let swarm_key = mesh::fresh_swarm_key().expect("key");
    let (mut a, mut b) = (Box::pin(wired_node(swarm_key)).await, Box::pin(wired_node(swarm_key)).await);
    for (node, other) in [(&a, b.peer_id()), (&b, a.peer_id())] {
        node.members().add(&other).expect("add");
    }
    a.reload().expect("reload");
    b.reload().expect("reload");
    let at = |node: &Node, over: &str| node.listeners().into_iter().find(|addr| addr.to_string().contains(over)).expect("an address");
    let (quic, tcp, to) = (at(&b, "quic-v1"), at(&b, "/tcp/"), b.peer_id());
    let dial = |node: &mut Node, addr: &Multiaddr| node.swarm.dial(DialOpts::peer_id(to).condition(PeerCondition::Always).addresses(vec![addr.clone()]).build()).expect("dial");
    let over = |node: &Node| node.direct.values().map(|(_, over)| *over).collect::<Vec<_>>();
    dial(&mut a, &quic);
    assert!(until(&mut [&mut a, &mut b], |nodes| nodes.iter().all(|node| over(node) == [Over::QuicNear])).await, "not connected over QUIC");
    assert!(a.over_quic(&to));
    dial(&mut a, &tcp);
    assert!(until(&mut [&mut a, &mut b], |nodes| nodes.iter().all(|node| over(node) == [Over::Tcp])).await, "{:?} {:?}", over(&a), over(&b));
    assert!(!a.over_quic(&to));
    // Dialled again after, it's dropped again: both have seen it come and go
    dial(&mut a, &quic);
    within(Duration::from_secs(3), &mut [&mut a, &mut b], |_| false).await;
    assert_eq!((over(&a), over(&b)), (vec![Over::Tcp], vec![Over::Tcp]));
    assert!(a.connected().contains(&to));
}

/// Members connected over QUIC alone on a network of one's own, as when
/// one was dialled before it listened over TCP, are dialled over TCP as
/// members are, so it takes over: in the mesh scenario `quic`, one and two
/// stayed on QUIC for good, nothing dialling either again.
#[tokio::test]
async fn near_by_quic_alone_is_dialled_over_tcp() {
    use libp2p::swarm::dial_opts::{DialOpts, PeerCondition};
    let swarm_key = mesh::fresh_swarm_key().expect("key");
    let (mut a, mut b) = (Box::pin(wired_node(swarm_key)).await, Box::pin(wired_node(swarm_key)).await);
    invite(&b, &a, swarm_key);
    b.members().add(&a.peer_id()).expect("add");
    a.reload().expect("reload");
    b.reload().expect("reload");
    let (quic, to) = (b.listeners().into_iter().find(|addr| addr.to_string().contains("quic-v1")).expect("an address"), b.peer_id());
    let over = |node: &Node| node.direct.values().map(|(_, over)| *over).collect::<Vec<_>>();
    a.swarm.dial(DialOpts::peer_id(to).condition(PeerCondition::Always).addresses(vec![quic]).build()).expect("dial");
    assert!(until(&mut [&mut a, &mut b], |nodes| nodes.iter().all(|node| over(node) == [Over::QuicNear])).await, "not connected over QUIC");
    a.dial_members().expect("dial members");
    assert!(until(&mut [&mut a, &mut b], |nodes| nodes.iter().all(|node| over(node) == [Over::Tcp])).await, "{:?} {:?}", over(&a), over(&b));
}

/// A member's dialled alone where it was last reached, and everywhere it
/// listens only once that doesn't do: dialled everywhere at once, dials
/// given up on were through at the other end over QUIC, and closed, so it
/// saw the member come and go.
#[tokio::test]
async fn a_member_is_dialled_where_it_was_last_reached_first() {
    let swarm_key = mesh::fresh_swarm_key().expect("key");
    let (mut a, mut b) = (Box::pin(wired_node(swarm_key)).await, Box::pin(wired_node(swarm_key)).await);
    let (from, to) = (a.peer_id(), b.peer_id());
    for (node, other) in [(&mut a, to), (&mut b, from)] {
        node.members().add(&other).expect("add");
        node.reload().expect("reload");
    }
    // Takes connections, and says nothing over them
    let silent = std::net::TcpListener::bind("127.0.0.1:0").expect("bind");
    let silent: Multiaddr = format!("/ip4/127.0.0.1/tcp/{}", silent.local_addr().expect("addr").port()).parse().expect("addr");
    for addr in b.listeners().iter().chain([&silent]) {
        a.members().add_addr(&to, addr).expect("addr");
    }
    let connected = |nodes: &[&mut Node]| nodes.iter().all(|node| !node.connected().is_empty());
    let apart = |nodes: &[&mut Node]| nodes.iter().all(|node| node.connected().is_empty());
    let dialled = |node: &Node| node.reusing.values().filter(|(peer, _)| *peer == to).map(|(_, addrs)| addrs.clone()).collect::<Vec<_>>();
    a.dial_members().expect("dial");
    assert!(until(&mut [&mut a, &mut b], connected).await, "never connected");
    let reached = a.members().last_reached(&to).expect("reached").expect("somewhere");
    assert_ne!(reached, silent);
    // Gone and back: dialled where it was reached, alone
    let _ = a.swarm.disconnect_peer_id(to);
    assert!(until(&mut [&mut a, &mut b], apart).await, "never apart");
    a.dial_members().expect("dial");
    assert_eq!(dialled(&a), [vec![reached]]);
    assert!(until(&mut [&mut a, &mut b], connected).await, "never connected again");
    // Last reached where it says nothing: there alone, then everywhere
    a.members().reached(&to, &silent).expect("reached");
    let _ = a.swarm.disconnect_peer_id(to);
    assert!(until(&mut [&mut a, &mut b], apart).await, "never apart");
    a.dial_members().expect("dial");
    assert_eq!(dialled(&a), [vec![silent.clone()]]);
    within(super::REDIAL_LEAST + Duration::from_millis(200), &mut [&mut a, &mut b], |_| false).await;
    a.dial_members().expect("dial");
    assert!(dialled(&a).iter().any(|addrs| addrs.len() > 1), "{:?}", dialled(&a));
    assert!(until(&mut [&mut a, &mut b], connected).await, "never connected over another address");
}

/// Invite one node to another's mesh, as `hk node invite` and `join` do.
fn invite(inviter: &Node, joiner: &Node, swarm_key: PreSharedKey) {
    inviter.members().add(&joiner.peer_id()).expect("add");
    let mut members = inviter.members().list().expect("list");
    members.insert(inviter.peer_id(), inviter.listeners());
    let ticket = Ticket { swarm_key: Some(swarm_key), client: false, inviter: inviter.peer_id(), members, user: None, protected: false, sealed: Vec::new(), held: Vec::new(), grants: None };
    let ticket = Ticket::decode(&ticket.encode()).expect("round trip");
    joiner.members().merge(&ticket.members).expect("join");
}

/// Drive every node until `done` says so, or give up.
async fn until(nodes: &mut [&mut Node], done: impl FnMut(&[&mut Node]) -> bool) -> bool {
    within(Duration::from_secs(10), nodes, done).await
}

/// Drive every node until `done` says so, or the time's up.
async fn within(time: Duration, nodes: &mut [&mut Node], mut done: impl FnMut(&[&mut Node]) -> bool) -> bool {
    // What changes state needn't be an event `next` returns, so look again
    // every so often regardless
    let deadline = tokio::time::Instant::now().checked_add(time).expect("deadline");
    while !done(nodes) {
        if tokio::time::Instant::now() >= deadline {
            return false;
        }
        let events = futures::future::select_all(nodes.iter_mut().map(|node| Box::pin(node.next())));
        let _ = tokio::time::timeout(Duration::from_millis(50), events).await;
    }
    true
}

/// Connected, each knowing what the other hosts.
fn connected(a: &Node, b: &Node) -> bool {
    a.ready().contains(&b.peer_id()) && b.ready().contains(&a.peer_id())
}

#[tokio::test]
async fn members_connect() {
    let swarm_key = mesh::fresh_swarm_key().expect("key");
    let (mut a, mut b) = (node(swarm_key).await, node(swarm_key).await);
    invite(&a, &b, swarm_key);
    a.reload().expect("reload");
    b.reload().expect("reload");
    b.dial_members().expect("dial");
    // And the inviter learns where the joiner listens
    let listening = |a: &Node, b: &Node| a.members().list().expect("list").get(&b.peer_id()).is_some_and(|addrs| !addrs.is_empty());
    assert!(until(&mut [&mut a, &mut b], |n| connected(n[0], n[1]) && listening(n[0], n[1])).await);
}

#[tokio::test]
async fn outsiders_are_shut_out() {
    let swarm_key = mesh::fresh_swarm_key().expect("key");
    let mut a = node(swarm_key).await;
    let addr = a.listeners().first().cloned().expect("listening");

    // Without the key, nothing gets through
    let mut stranger = node(mesh::fresh_swarm_key().expect("key")).await;
    stranger.members().add(&a.peer_id()).expect("add");
    stranger.reload().expect("reload");
    stranger.dial(a.peer_id(), vec![addr.clone()]);
    assert!(!within(Duration::from_secs(2), &mut [&mut a, &mut stranger], |n| connected(n[0], n[1])).await);

    // With the key but not a member, a's allow list refuses it
    let mut intruder = node(swarm_key).await;
    intruder.members().add(&a.peer_id()).expect("add");
    intruder.reload().expect("reload");
    intruder.dial(a.peer_id(), vec![addr]);
    assert!(!within(Duration::from_secs(2), &mut [&mut a, &mut intruder], |n| connected(n[0], n[1])).await);
}

#[tokio::test]
async fn members_tell_each_other_of_members() {
    let swarm_key = mesh::fresh_swarm_key().expect("key");
    let (mut a, mut b, mut c) = (node(swarm_key).await, node(swarm_key).await, node(swarm_key).await);
    // a invites b, then c; b has never heard of c
    invite(&a, &b, swarm_key);
    invite(&a, &c, swarm_key);
    assert!(!b.members().contains(&c.peer_id()).expect("contains"));
    a.reload().expect("reload");
    for joiner in [&mut b, &mut c] {
        joiner.reload().expect("reload");
        joiner.dial_members().expect("dial");
    }
    // Once both have spoken to a, b and c let each other in and connect
    assert!(until(&mut [&mut a, &mut b, &mut c], |n| connected(n[0], n[1]) && connected(n[0], n[2]) && connected(n[1], n[2])).await);
}

/// Two members which listen nowhere the other can reach connect through
/// a member relaying, and fetch from each other over the circuit, which
/// is the private network and noise end to end.
#[tokio::test]
async fn members_which_cant_reach_each_other_connect_through_a_relay() {
    let swarm_key = mesh::fresh_swarm_key().expect("key");
    let mut relay = relayed_node(swarm_key, true, true).await;
    let (mut a, mut b) = (relayed_node(swarm_key, false, false).await, relayed_node(swarm_key, false, false).await);
    invite(&relay, &a, swarm_key);
    invite(&relay, &b, swarm_key);
    a.members().add(&b.peer_id()).expect("add");
    b.members().add(&a.peer_id()).expect("add");
    for node in [&mut relay, &mut a, &mut b] {
        node.reload().expect("reload");
    }
    a.dial_members().expect("dial");
    b.dial_members().expect("dial");
    // Each holds a reservation on the relay, and listens through it
    let reserved = |node: &Node| !node.relayed_listeners().is_empty();
    assert!(until(&mut [&mut relay, &mut a, &mut b], |n| reserved(n[1]) && reserved(n[2])).await, "reserved");
    a.dial_members().expect("dial");
    assert!(until(&mut [&mut relay, &mut a, &mut b], |n| connected(n[1], n[2])).await, "connected through the relay");
    // Where each is reached through the relay is worked out, not kept
    for node in [&relay, &a, &b] {
        let kept = node.members().list().expect("list");
        assert!(kept.values().flatten().all(|addr| !super::is_relayed(addr)), "{kept:?}");
    }
    assert!(a.members().add_addr(&b.peer_id(), b.relayed_listeners().first().expect("relayed")).is_ok());
    assert!(a.members().list().expect("list").values().flatten().all(|addr| !super::is_relayed(addr)), "a relayed address said is let go of");
    let block = raw(b"over the circuit");
    a.catalog().put_block(&block, CidVersion::V1).expect("put");
    b.fetch(link(&block)).expect("fetch");
    assert!(until(&mut [&mut relay, &mut a, &mut b], |n| has(n[2], &block)).await, "fetched over the circuit");
    assert!(!has(&relay, &block), "the relay passed it on, and kept nothing");
    // Once they're connected directly, the circuit's let go of
    assert!(!a.circuits.is_empty() && !b.circuits.is_empty(), "connected through the relay");
    b.listen(Multiaddr::empty().with(Protocol::Memory(0))).expect("listen");
    assert!(until(&mut [&mut relay, &mut a, &mut b], |n| !n[2].listeners().is_empty()).await);
    let direct = b.listeners().first().cloned().expect("listening");
    a.dial(b.peer_id(), vec![direct]);
    assert!(until(&mut [&mut relay, &mut a, &mut b], |n| n[1].circuits.is_empty() && n[2].circuits.is_empty() && connected(n[1], n[2])).await, "connected directly, and only so");
}

/// A relay relays for none but members, which alone reach it, and to
/// none who wouldn't let them in directly.
#[tokio::test]
async fn a_relay_relays_only_for_members() {
    let swarm_key = mesh::fresh_swarm_key().expect("key");
    let mut relay = relayed_node(swarm_key, true, true).await;
    let mut member = relayed_node(swarm_key, false, false).await;
    invite(&relay, &member, swarm_key);
    relay.reload().expect("reload");
    member.reload().expect("reload");
    member.dial_members().expect("dial");
    let reserved = |node: &Node| !node.relayed_listeners().is_empty();
    assert!(until(&mut [&mut relay, &mut member], |n| reserved(n[1])).await, "reserved");
    // With the key, knowing where the member listens, but no member
    let mut intruder = relayed_node(swarm_key, false, false).await;
    intruder.members().add(&member.peer_id()).expect("add");
    intruder.reload().expect("reload");
    let at = member.relayed_listeners().first().cloned().expect("relayed");
    intruder.dial(member.peer_id(), vec![at.clone()]);
    assert!(!within(Duration::from_secs(2), &mut [&mut relay, &mut member, &mut intruder], |n| connected(n[1], n[2])).await);
    // Nor through the relay to a member which doesn't let it in, though
    // the relay does
    relay.members().add(&intruder.peer_id()).expect("add");
    relay.reload().expect("reload");
    intruder.members().add(&relay.peer_id()).expect("add");
    intruder.reload().expect("reload");
    intruder.dial(member.peer_id(), vec![at]);
    assert!(!within(Duration::from_secs(2), &mut [&mut relay, &mut member, &mut intruder], |n| connected(n[1], n[2])).await);
    assert!(intruder.swarm.is_connected(&relay.peer_id()), "the relay let it in");
}

/// A member none can find by itself, told where it's reached on one
/// member, is dialled there, and the members connected are told too.
#[tokio::test]
async fn a_member_told_where_another_is_reached_dials_it_and_says_so() {
    let swarm_key = mesh::fresh_swarm_key().expect("key");
    let (mut a, mut c, mut far) = (node(swarm_key).await, node(swarm_key).await, node(swarm_key).await);
    invite(&a, &c, swarm_key);
    for (one, other) in [(&a, &far), (&c, &far), (&far, &a), (&far, &c)] {
        one.members().add(&other.peer_id()).expect("add");
    }
    for node in [&mut a, &mut c, &mut far] {
        node.reload().expect("reload");
    }
    c.dial_members().expect("dial");
    assert!(until(&mut [&mut a, &mut c, &mut far], |n| connected(n[0], n[1])).await);
    let knows = |node: &Node, peer: &PeerId| node.members().list().expect("list").get(peer).is_some_and(|addrs| !addrs.is_empty());
    assert!(!knows(&a, &far.peer_id()) && !knows(&c, &far.peer_id()), "no one knows where it is");
    let at = far.listeners();
    assert!(a.reach_member(&PeerId::random(), &at).is_err(), "a stranger's no member to reach");
    a.reach_member(&far.peer_id(), &at).expect("reach");
    let far_peer = far.peer_id();
    assert!(until(&mut [&mut a, &mut c, &mut far], |n| connected(n[0], n[2]) && knows(n[1], &far_peer)).await, "dialled, and the others told");
}

#[test]
fn a_member_not_reached_is_dialled_less_often_till_it_is() {
    let (peer, start) = (PeerId::random(), std::time::Instant::now());
    let at = |secs| start + Duration::from_secs(secs);
    let mut redial = super::Redial::default();
    assert!(redial.due(&peer, start), "never dialled");
    // Each wait twice the last, from 2 s to a minute
    let mut now = 0;
    for wait in [2, 4, 8, 16, 32, 60, 60] {
        redial.dialled(peer, at(now));
        assert!(!redial.due(&peer, at(now + wait - 1)), "dialled again before {wait} s");
        assert!(redial.due(&peer, at(now + wait)), "not dialled again after {wait} s");
        now += wait;
    }
    // Reached, or lost, it's dialled at once again
    redial.reset(&peer);
    assert!(redial.due(&peer, at(now)));
    redial.dialled(peer, at(now));
    assert!(redial.due(&peer, at(now + 2)));
}

#[tokio::test]
async fn members_measure_each_others_clocks() {
    let swarm_key = mesh::fresh_swarm_key().expect("key");
    let (mut a, mut b) = (node(swarm_key).await, node(swarm_key).await);
    invite(&a, &b, swarm_key);
    a.reload().expect("reload");
    b.reload().expect("reload");
    b.dial_members().expect("dial");
    assert!(until(&mut [&mut a, &mut b], |n| connected(n[0], n[1])).await);
    a.measure_clocks();
    b.measure_clocks();
    let (pa, pb) = (a.peer_id(), b.peer_id());
    assert!(until(&mut [&mut a, &mut b], |n| n[0].clocks().of(&pb).is_some() && n[1].clocks().of(&pa).is_some()).await);
    // One clock, so near none apart, and within the round trip
    let offset = a.clocks().of(&pb).expect("measured");
    assert!(offset.ahead.unsigned_abs() <= offset.trip.max(1000), "{offset:?}");
    assert_eq!(a.clocks().mesh().map(|(_, members)| members), Some(1));
}

//--------------//
//-[ Fetching ]-//
//--------------//

use crate::block::Block;
use crate::cid::{AnyCid, CidVersion, Cidv1Spec, DAG_CBOR_CODEC};
use crate::model::Ipld;
use crate::multihash::MultihashFunc;
use crate::cid::CidRef;
use crate::store::{BlockIndex, RefIndex};

fn raw(data: &[u8]) -> Block {
    Block::hash(Cidv1Spec::default(), data.into())
}

fn link(block: &Block) -> Link {
    AnyCid::V1(block.cid().clone())
}

fn cbor(value: &Ipld) -> Block {
    let data = crate::dagcbor::to_vec(value).expect("encode");
    Block::hash(Cidv1Spec::new(DAG_CBOR_CODEC, MultihashFunc::Sha2_256), data.into())
}

/// Two members, connected, the first holding a small DAG: a root linking
/// to a branch and a leaf, the branch to another leaf. Returns the blocks,
/// root first.
async fn holding() -> (Node, Node, Vec<Block>) {
    let swarm_key = mesh::fresh_swarm_key().expect("key");
    let (mut a, mut b) = (node(swarm_key).await, node(swarm_key).await);
    invite(&a, &b, swarm_key);
    a.reload().expect("reload");
    b.reload().expect("reload");
    b.dial_members().expect("dial");
    assert!(until(&mut [&mut a, &mut b], |n| connected(n[0], n[1])).await);
    let (leaf, deep) = (raw(b"leaf"), raw(b"deep"));
    let branch = cbor(&Ipld::List(vec![Ipld::Link(link(&deep))]));
    let root = cbor(&Ipld::List(vec![Ipld::Link(link(&branch)), Ipld::Link(link(&leaf))]));
    let blocks = vec![root, branch, leaf, deep];
    for block in &blocks {
        a.catalog().put_block(block, CidVersion::V1).expect("put");
    }
    (a, b, blocks)
}

/// Fetch a DAG with one node, while driving both, and say what came of it.
async fn fetch(a: &mut Node, b: &mut Node, root: Link) -> (usize, Vec<Link>) {
    let id = b.fetch(root).expect("fetch");
    fetched(a, b, id).await
}

/// Drive both nodes until the second's fetch is done, and say what came
/// of it.
async fn fetched(a: &mut Node, b: &mut Node, id: FetchId) -> (usize, Vec<Link>) {
    let deadline = tokio::time::Instant::now().checked_add(Duration::from_secs(10)).expect("deadline");
    loop {
        let event = tokio::time::timeout_at(deadline, async {
            tokio::select! {
                event = a.next() => event,
                event = b.next() => event,
            }
        });
        if let Event::Fetched { id: done, fetched, missing } = event.await.expect("in time").expect("event")
            && done == id
        {
            return (fetched, missing);
        }
    }
}

#[tokio::test]
async fn members_fetch_dags_from_each_other() {
    let (mut a, mut b, blocks) = Box::pin(holding()).await;
    let root = link(blocks.first().expect("root"));
    assert_eq!(fetch(&mut a, &mut b, root.clone()).await, (4, vec![]));
    for block in &blocks {
        let got = b.catalog().get_block(&link(block)).expect("get");
        assert_eq!(got.as_ref(), Some(block));
    }
    // Now it's all here, nothing's asked
    assert_eq!(fetch(&mut a, &mut b, root).await, (0, vec![]));
}

/// What's fetched is counted, by each end, as sent to or received from
/// the other: at least the block's bytes, and no more than twice them.
#[tokio::test]
async fn what_s_fetched_is_counted_as_sent_and_received() {
    let (mut a, mut b, _) = Box::pin(holding()).await;
    let big = raw(&vec![7; 200_000]);
    a.catalog().put_block(&big, CidVersion::V1).expect("put");
    let before = |node: &Node, peer: PeerId| node.traffic().tallies().into_iter().filter(|(of, _, _)| *of == peer).fold((0u64, 0u64), |(sent, received), (_, _, tally)| (sent + tally.sent, received + tally.received));
    let (a_before, b_before) = (before(&a, b.peer_id()), before(&b, a.peer_id()));
    assert_eq!(fetch(&mut a, &mut b, link(&big)).await, (1, vec![]));
    let (a_after, b_after) = (before(&a, b.peer_id()), before(&b, a.peer_id()));
    let (sent, received) = (a_after.0 - a_before.0, b_after.1 - b_before.1);
    assert!((200_000..400_000).contains(&sent), "a sent {sent}");
    assert!((200_000..400_000).contains(&received), "b received {received}");
    assert!(a.traffic().tallies().iter().all(|(_, over, _)| *over == crate::net::traffic::Over::Other));
}

/// A fetch begun as a member's still being dialled, as just after a node
/// starts, waits for it rather than finding no one to ask.
#[tokio::test]
async fn a_fetch_waits_for_a_member_being_dialled() {
    let swarm_key = mesh::fresh_swarm_key().expect("key");
    let (mut a, mut b) = (node(swarm_key).await, node(swarm_key).await);
    invite(&a, &b, swarm_key);
    a.reload().expect("reload");
    b.reload().expect("reload");
    let block = raw(b"wanted at once");
    a.catalog().put_block(&block, CidVersion::V1).expect("put");
    b.dial_members().expect("dial");
    let id = b.fetch(link(&block)).expect("fetch");
    assert_eq!(fetched(&mut a, &mut b, id).await, (1, vec![]));
}

/// A block reported lost by one member, which another has, is lost no more.
#[tokio::test]
async fn what_one_reports_lost_another_makes_good() {
    let (mut a, mut b, blocks) = Box::pin(holding()).await;
    keep_roots(&a, &blocks);
    let leaf = blocks.get(2).expect("leaf");
    b.catalog().report_lost(&link(leaf)).expect("report").expect("a claim");
    assert!(b.catalog().lost_at(&link(leaf)).expect("lost").is_some());
    // The claim travels as claims do, and the next audit there takes it up
    b.announce().expect("announce");
    let heard = |n: &[&mut Node]| n[0].catalog().claims().is_some_and(|claims| claims.lost(leaf.cid().multihash()).is_ok_and(|at| at.is_some()));
    assert!(within(Duration::from_secs(10), &mut [&mut a, &mut b], heard).await, "never heard of it");
    let id = a.trickle(2).expect("trickle");
    assert!(id.is_some());
    assert!(within(Duration::from_secs(10), &mut [&mut a, &mut b], |n| n[1].catalog().has(leaf.cid().multihash()).unwrap_or(false)).await, "it never came");
    assert_eq!(b.catalog().lost_at(&link(leaf)).expect("lost"), None);
    assert!(b.catalog().lost_blocks().expect("list").is_empty());
}

/// A member forgotten stays forgotten, whoever says it's a member, and one
/// that's there can't be.
#[tokio::test]
async fn a_member_forgotten_stays_so_till_its_invited() {
    let (mut a, b, _) = Box::pin(holding()).await;
    let ghost = PeerId::random();
    a.members().add(&ghost).expect("add");
    b.members().add(&ghost).expect("add");
    assert!(a.forget_member(&b.peer_id()).is_err(), "it's connected");
    assert!(a.forget_member(&PeerId::random()).is_err(), "not a member");
    a.forget_member(&ghost).expect("forget");
    assert!(!a.members().contains(&ghost).expect("contains"));
    let theirs = b.members().list().expect("list");
    assert!(!a.members().merge(&theirs).expect("merge").contains(&ghost));
    assert!(!a.members().contains(&ghost).expect("contains"), "not taken back");
    assert!(a.members().add(&ghost).expect("add"), "invited, it's let back in");
    assert!(a.members().contains(&ghost).expect("contains"));
}

/// A node's scan asks its members whether they hold what's gone, and only
/// reports with all of them there to ask; what one holds stays there.
#[tokio::test]
async fn a_scan_reports_only_what_no_member_has() {
    let (mut a, mut b, blocks) = Box::pin(holding()).await;
    let root = blocks.first().expect("root");
    let (held, gone) = (blocks.get(1).expect("branch"), blocks.get(2).expect("leaf"));
    // Both blocks were here, linked to by the root, and went
    b.catalog().put_block(root, CidVersion::V1).expect("put");
    for block in [held, gone] {
        b.catalog().put_block(block, CidVersion::V1).expect("put");
    }
    b.catalog().keep(&link(root)).expect("keep");
    let forget = |node: &Node, block: &Block| assert_eq!(node.catalog().lose(block.cid().multihash()).expect("lose"), 1);
    forget(&b, held);
    forget(&b, gone);
    // The other has one of them
    forget(&a, gone);

    // Each scan's waited for to its end, as a report can change before it,
    // and another isn't started till then
    b.scan_lost().expect("scan");
    let lost_at = |node: &Node, block: &Block| node.catalog().lost_at(&link(block)).expect("lost");
    assert!(within(Duration::from_secs(10), &mut [&mut a, &mut b], |n| n[1].lost_scan.is_none() && n[1].catalog().lost_at(&link(gone)).is_ok_and(|at| at.is_some())).await, "never reported");
    assert!(lost_at(&b, gone).is_some());
    assert_eq!(lost_at(&b, held), None, "a member holds it");
    assert!(!has(&b, held), "asked about, not fetched");

    // The other has it after all: asked again, the report's taken back
    a.catalog().put_block(gone, CidVersion::V1).expect("put");
    b.scan_lost().expect("scan");
    assert!(within(Duration::from_secs(10), &mut [&mut a, &mut b], |n| n[1].lost_scan.is_none() && n[1].catalog().lost_at(&link(gone)).is_ok_and(|at| at.is_none())).await, "never taken back");
    assert!(!has(&b, gone), "and not fetched");

    // With a member away, it might be with them, so nothing's even asked
    let deep = blocks.get(3).expect("deep");
    b.catalog().put_block(deep, CidVersion::V1).expect("put");
    forget(&b, deep);
    forget(&a, deep);
    // but what the other holds, wrongly reported, is taken back all the same
    b.catalog().report_lost(&link(held)).expect("report").expect("a claim");
    b.members().add(&PeerId::random()).expect("add");
    let said = b.scan_lost().expect("scan");
    assert!(said.contains("1 away"), "says who's away: {said}");
    assert!(within(Duration::from_secs(10), &mut [&mut a, &mut b], |n| n[1].lost_scan.is_none() && n[1].catalog().lost_at(&link(held)).is_ok_and(|at| at.is_none())).await, "not taken back with a member away");
    assert_eq!(lost_at(&b, deep), None, "not with a member away");

    // Away for a whole ttl, it's gone, and no longer waited for
    b.look_at_members().expect("look");
    b.catalog().db().conn().execute("UPDATE presence SET absent = 1e9 WHERE absent = 0 AND peer != ?1", [a.peer_id().to_string()]).expect("gone");
    let said = b.scan_lost().expect("scan");
    assert!(said.contains("not waiting for those gone for"), "says who's not waited for: {said}");
    assert!(within(Duration::from_secs(10), &mut [&mut a, &mut b], |n| n[1].lost_scan.is_none() && n[1].catalog().lost_at(&link(deep)).is_ok_and(|at| at.is_some())).await, "waited for one that's gone");

    // With every member out of reach, it's this node that's cut off
    b.heard.clear();
    assert!(b.scan_lost().expect("scan").contains("all away"));
}

/// Have each node tell the others what it hosts, and wait till all know.
async fn know_hosts(nodes: &mut [&mut Node]) {
    for node in nodes.iter_mut() {
        node.tell_hosts().expect("tell");
    }
    let hosts = |node: &Node, peer: &Node| node.local(node.catalog().uid()).is_ok_and(|local| node.machines_for(&local).contains(&peer.peer_id()));
    let all = |n: &[&mut Node]| (0..n.len()).all(|i| (0..n.len()).all(|j| i == j || hosts(n[i], n[j])));
    assert!(within(Duration::from_secs(10), nodes, all).await, "never heard what each hosts");
}

/// A member connected but yet to hear what this node hosts, as one just
/// back is, isn't asked, so what may be with it isn't reported lost; nor is
/// what one answers of before it knows this node may ask.
#[tokio::test]
async fn a_member_only_just_back_may_hold_what_s_looked_for() {
    let (mut a, mut b, mut c) = Box::pin(three()).await;
    one_user(&mut [&mut a, &mut b, &mut c]);
    let (with_c, with_a, gone) = (raw(b"with c"), raw(b"with a"), raw(b"with no one"));
    for block in [&with_c, &with_a, &gone] {
        b.catalog().put_block(block, CidVersion::V1).expect("put");
        b.catalog().keep(&link(block)).expect("keep");
        assert_eq!(b.catalog().lose(block.cid().multihash()).expect("lose"), 1);
    }
    c.catalog().put_block(&with_c, CidVersion::V1).expect("put");
    a.catalog().put_block(&with_a, CidVersion::V1).expect("put");
    let reported = |node: &Node| node.catalog().lost_blocks().expect("lost").into_iter().map(|(cid, _)| cid).collect::<Vec<_>>();
    know_hosts(&mut [&mut a, &mut b, &mut c]).await;

    let c_peer = c.peer_id();
    b.heard.remove(&c_peer);
    let said = b.scan_lost().expect("scan");
    assert!(said.contains("1 away"), "says one can't be asked: {said}");
    assert!(within(Duration::from_secs(10), &mut [&mut a, &mut b, &mut c], |n| n[1].lost_scan.is_none()).await, "never done");
    assert!(reported(&b).is_empty(), "c wasn't asked");

    // Asked, but not knowing yet that b hosts its user
    b.heard.insert(c_peer);
    let b_peer = b.peer_id();
    c.hosting.insert(b_peer, Hosting::Users(std::collections::BTreeSet::new()));
    b.scan_lost().expect("scan");
    assert!(within(Duration::from_secs(10), &mut [&mut a, &mut b, &mut c], |n| n[1].lost_scan.is_none()).await, "never done");
    assert!(reported(&b).is_empty(), "c couldn't say");

    let said = c.hosts_said.get(&b_peer).cloned().expect("said");
    c.heard_hosts(b_peer, &said).expect("heard");
    b.scan_lost().expect("scan");
    assert!(within(Duration::from_secs(10), &mut [&mut a, &mut b, &mut c], |n| n[1].lost_scan.is_none()).await, "never done");
    assert_eq!(reported(&b), [link(&gone)], "both asked, and only this with neither");
}

/// A scan of many blocks asks a batch at a time, so a member answering
/// slowly never has more waiting on it than it can answer before they
/// time out, and every batch's answers count.
#[tokio::test]
async fn a_scan_asks_a_batch_at_a_time() {
    let (mut a, mut b, _) = Box::pin(holding()).await;
    let many = durability::ADVERT_BATCH.saturating_mul(2).saturating_add(1);
    let blocks: Vec<Block> = (0..many).map(|n| raw(format!("held {n}").as_bytes())).collect();
    for block in &blocks {
        a.catalog().put_block(block, CidVersion::V1).expect("put");
        b.catalog().report_lost(&link(block)).expect("report").expect("a claim");
    }
    let said = b.scan_lost().expect("scan");
    assert!(said.contains(&format!("about {many} blocks reported lost")), "says what it's asking: {said}");
    let mut most = 0;
    let done = within(Duration::from_secs(30), &mut [&mut a, &mut b], |n| {
        most = most.max(n[1].adverts_waiting());
        n[1].catalog().lost_blocks().is_ok_and(|lost| lost.is_empty())
    }).await;
    assert!(done, "not every report taken back");
    assert!(most <= 1, "{most} adverts waiting on one member at once");
}

/// What may be lost is looked up a batch at a time too, between which the
/// node answers members: looked up all at once, miny's 110,986 held it for
/// 45 s, and members took it for gone.
#[tokio::test]
async fn a_scan_looks_up_a_batch_at_a_time() {
    let (mut a, mut b, _) = Box::pin(holding()).await;
    let many = durability::ADVERT_BATCH.saturating_mul(2).saturating_add(1);
    let leaves: Vec<Block> = (0..many).map(|n| raw(format!("gone {n}").as_bytes())).collect();
    for leaf in &leaves {
        b.catalog().put_block(leaf, CidVersion::V1).expect("put");
        // Kept, or it's not missed
        b.catalog().keep(&link(leaf)).expect("keep");
    }
    for leaf in &leaves {
        assert_eq!(b.catalog().lose(leaf.cid().multihash()).expect("lose"), 1);
    }
    b.scan_lost().expect("scan");
    let looked_up = b.lost_scan.as_ref().map(|scan| scan.batch.len() + scan.rest.len()).expect("scanning");
    assert!(looked_up <= durability::ADVERT_BATCH, "{looked_up} looked up at once");
    let all = |n: &[&mut Node]| n[1].catalog().lost_blocks().is_ok_and(|lost| leaves.iter().all(|leaf| lost.iter().any(|(cid, _)| *cid == link(leaf))));
    assert!(within(Duration::from_mins(1), &mut [&mut a, &mut b], all).await, "not all reported");
}

#[tokio::test]
async fn fetching_blocks_takes_only_them() {
    let (mut a, mut b, blocks) = Box::pin(holding()).await;
    // The root, and a leaf it doesn't link to directly
    let (root, deep) = (blocks.first().expect("root"), blocks.get(3).expect("deep"));
    let id = b.fetch_blocks(vec![link(root), link(deep)]).expect("fetch");
    assert_eq!(fetched(&mut a, &mut b, id).await, (2, vec![]));
    assert!(has(&b, root) && has(&b, deep));
    assert!(!has(&b, blocks.get(1).expect("branch")) && !has(&b, blocks.get(2).expect("leaf")));
    let nowhere = raw(b"nowhere");
    let id = b.fetch_blocks(vec![link(root), link(&nowhere)]).expect("fetch");
    assert_eq!(fetched(&mut a, &mut b, id).await, (0, vec![link(&nowhere)]));
}

#[tokio::test]
async fn only_whats_missing_is_fetched() {
    let (mut a, mut b, blocks) = Box::pin(holding()).await;
    // The branch is here already, its leaf isn't
    let branch = blocks.get(1).expect("branch");
    b.catalog().put_block(branch, CidVersion::V1).expect("put");
    assert_eq!(fetch(&mut a, &mut b, link(blocks.first().expect("root"))).await, (3, vec![]));
    assert!(b.catalog().has(blocks.get(3).expect("deep").cid().multihash()).expect("has"));
}

#[tokio::test]
async fn what_no_member_has_is_missing() {
    let (mut a, mut b, _) = Box::pin(holding()).await;
    let nowhere = raw(b"nowhere");
    assert_eq!(fetch(&mut a, &mut b, link(&nowhere)).await, (0, vec![link(&nowhere)]));
}

#[tokio::test]
async fn a_member_without_a_block_passes_it_on() {
    let swarm_key = mesh::fresh_swarm_key().expect("key");
    let (mut a, mut b, mut c) = (node(swarm_key).await, node(swarm_key).await, node(swarm_key).await);
    invite(&a, &b, swarm_key);
    invite(&a, &c, swarm_key);
    a.reload().expect("reload");
    for joiner in [&mut b, &mut c] {
        joiner.reload().expect("reload");
        joiner.dial_members().expect("dial");
    }
    assert!(until(&mut [&mut a, &mut b, &mut c], |n| connected(n[0], n[1]) && connected(n[0], n[2]) && connected(n[1], n[2])).await);
    // Only b has them; for some, c asks a first, for some b
    let leaves: Vec<Block> = (0..16u8).map(|i| raw(&[i])).collect();
    let root = cbor(&Ipld::List(leaves.iter().map(|leaf| Ipld::Link(link(leaf))).collect()));
    for block in leaves.iter().chain([&root]) {
        b.catalog().put_block(block, CidVersion::V1).expect("put");
    }
    let id = c.fetch(link(&root)).expect("fetch");
    let deadline = tokio::time::Instant::now().checked_add(Duration::from_secs(10)).expect("deadline");
    loop {
        let event = tokio::time::timeout_at(deadline, async {
            tokio::select! {
                event = a.next() => event,
                event = b.next() => event,
                event = c.next() => event,
            }
        });
        if let Event::Fetched { id: done, fetched, missing } = event.await.expect("in time").expect("event")
            && done == id
        {
            assert_eq!((fetched, missing), (17, vec![]));
            break;
        }
    }
}

//----------------//
//-[ Durability ]-//
//----------------//

use crate::net::durability::Report;
use crate::multihash::Multihash;

/// Drive every node until each audit named, by node and id, reports.
async fn audited(nodes: &mut [&mut Node], audits: &[(usize, AuditId)]) -> Vec<Report> {
    let mut reports: Vec<Option<Report>> = vec![None; audits.len()];
    let deadline = tokio::time::Instant::now().checked_add(Duration::from_secs(10)).expect("deadline");
    while reports.iter().any(Option::is_none) {
        let events = futures::future::select_all(nodes.iter_mut().map(|node| Box::pin(node.next())));
        let (event, from, _) = tokio::time::timeout_at(deadline, events).await.expect("in time");
        if let Event::Audited { id, report } = event.expect("event")
            && let Some(i) = audits.iter().position(|&audit| audit == (from, id))
            && let Some(slot) = reports.get_mut(i)
        {
            *slot = Some(report);
        }
    }
    reports.into_iter().flatten().collect()
}

fn report(advertised: usize, copied: usize, short: usize) -> Report {
    Report { advertised, copied, short, here: 0 }
}

/// Three members, all connected.
async fn three() -> (Node, Node, Node) {
    let swarm_key = mesh::fresh_swarm_key().expect("key");
    let (mut a, mut b, mut c) = (node(swarm_key).await, node(swarm_key).await, node(swarm_key).await);
    invite(&a, &b, swarm_key);
    invite(&a, &c, swarm_key);
    a.reload().expect("reload");
    for joiner in [&mut b, &mut c] {
        joiner.reload().expect("reload");
        joiner.dial_members().expect("dial");
    }
    assert!(until(&mut [&mut a, &mut b, &mut c], |n| connected(n[0], n[1]) && connected(n[0], n[2]) && connected(n[1], n[2])).await);
    (a, b, c)
}

/// Sixteen leaves and a root linking them.
fn wide() -> Vec<Block> {
    let leaves: Vec<Block> = (0..16u8).map(|i| raw(&[i, 0xd0])).collect();
    let root = cbor(&Ipld::List(leaves.iter().map(|leaf| Ipld::Link(link(leaf))).collect()));
    leaves.into_iter().chain([root]).collect()
}

/// Put a block on a node and keep it there, as `hk add` does: what nothing
/// keeps isn't audited.
fn put_kept(node: &Node, block: &Block) {
    node.catalog().put_block(block, CidVersion::V1).expect("put");
    node.catalog().keep(&link(block)).expect("keep");
}

/// Keep what nothing else among these blocks links to, as `hk add` keeps
/// the root it adds: what nothing keeps isn't audited.
fn keep_roots(node: &Node, blocks: &[Block]) {
    let linked: std::collections::HashSet<Vec<u8>> = blocks.iter()
        .flat_map(|block| crate::links::links(crate::cid::BaseCid::codec(block.cid()), block.data()).expect("links"))
        .map(|link| link.multihash().to_bytes())
        .collect();
    for block in blocks.iter().filter(|block| !linked.contains(&block.cid().multihash().to_bytes())) {
        node.catalog().keep(&link(block)).expect("keep");
    }
}

/// Whether a node has heard of a keep of each of these blocks it holds.
fn knows_kept(node: &Node, blocks: &[Block]) -> bool {
    blocks.iter().filter(|block| has(node, block)).all(|block| node.catalog().kept_under(block.cid().multihash()).expect("kept"))
}

fn has(node: &Node, block: &Block) -> bool {
    node.catalog().has(block.cid().multihash()).expect("has")
}

#[tokio::test]
async fn short_blocks_are_copied_to_a_member() {
    let (mut a, mut b, blocks) = Box::pin(holding()).await;
    keep_roots(&a, &blocks);
    let id = a.audit(2).expect("audit");
    assert_eq!(audited(&mut [&mut a, &mut b], &[(0, id)]).await, [report(4, 4, 0)]);
    for block in &blocks {
        assert!(has(&b, block));
        // And a knows b has it
        let sighted = a.sightings().of(block.cid().multihash()).expect("sightings");
        assert_eq!(sighted.iter().map(|(peer, _)| *peer).collect::<Vec<_>>(), [b.peer_id()]);
    }
    // Now nothing's short
    let id = a.audit(2).expect("audit");
    assert_eq!(audited(&mut [&mut a, &mut b], &[(0, id)]).await, [report(0, 0, 0)]);
}

#[tokio::test]
async fn whole_chunks_are_copied_and_fetched() {
    // A megabyte apiece, as `hk add` chunks files: more than one message
    // of libp2p's would carry
    let (mut a, mut b, _) = Box::pin(holding()).await;
    let chunks: Vec<Block> = (0..3u8).map(|i| raw(&vec![i; 1 << 20])).collect();
    for chunk in &chunks {
        put_kept(&a, chunk);
    }
    let id = a.audit(2).expect("audit");
    audited(&mut [&mut a, &mut b], &[(0, id)]).await;
    assert!(chunks.iter().all(|chunk| has(&b, chunk)));
    let big = raw(&vec![9; 3 << 20]);
    put_kept(&b, &big);
    assert_eq!(fetch(&mut b, &mut a, link(&big)).await, (1, vec![]));
}

#[tokio::test]
async fn a_copy_a_member_has_is_sighted_not_sent() {
    let (mut a, mut b, blocks) = Box::pin(holding()).await;
    keep_roots(&a, &blocks);
    let branch = blocks.get(1).expect("branch");
    put_kept(&b, branch);
    let id = a.audit(2).expect("audit");
    assert_eq!(audited(&mut [&mut a, &mut b], &[(0, id)]).await, [report(4, 3, 0)]);
    assert_eq!(a.sightings().of(branch.cid().multihash()).expect("sightings").len(), 1);
}

#[tokio::test]
async fn a_lone_node_reports_whats_short() {
    let swarm_key = mesh::fresh_swarm_key().expect("key");
    let mut a = node(swarm_key).await;
    for block in wide() {
        a.catalog().put_block(&block, CidVersion::V1).expect("put");
    }
    keep_roots(&a, &wide());
    let id = a.audit(2).expect("audit");
    assert_eq!(audited(&mut [&mut a], &[(0, id)]).await, [report(17, 0, 17)]);
    // One copy is all it takes failing to lose one
    let id = a.audit(1).expect("audit");
    assert_eq!(audited(&mut [&mut a], &[(0, id)]).await, [report(0, 0, 0)]);
}

#[tokio::test]
async fn each_block_goes_to_one_member() {
    let (mut a, mut b, mut c) = Box::pin(three()).await;
    let blocks = wide();
    for block in &blocks {
        a.catalog().put_block(block, CidVersion::V1).expect("put");
    }
    keep_roots(&a, &blocks);
    let id = a.audit(2).expect("audit");
    assert_eq!(audited(&mut [&mut a, &mut b, &mut c], &[(0, id)]).await, [report(17, 17, 0)]);
    let on_b = blocks.iter().filter(|block| has(&b, block)).count();
    let on_c = blocks.iter().filter(|block| has(&c, block)).count();
    assert_eq!(on_b + on_c, 17, "one copy each, not two");
    assert!(on_b > 0 && on_c > 0, "spread: {on_b} on b, {on_c} on c");
    // Three copies takes all three; a sees to those it's responsible for
    // among the two holders, the other holder to the rest
    // once the holders have heard of the keep, as what nothing keeps isn't
    // audited
    assert!(until(&mut [&mut a, &mut b, &mut c], |n| n.iter().all(|node| knows_kept(node, &blocks))).await);
    let audits = [(0, a.audit(3).expect("audit")), (1, b.audit(3).expect("audit")), (2, c.audit(3).expect("audit"))];
    let reports = audited(&mut [&mut a, &mut b, &mut c], &audits).await;
    // None sent twice: one may have gone with the keep instead
    assert!(reports.iter().map(|report| report.copied).sum::<usize>() <= 17, "{reports:?}");
    assert!(blocks.iter().all(|block| has(&b, block) && has(&c, block)));
}

#[tokio::test]
async fn holders_auditing_at_once_send_each_block_once() {
    let (mut a, mut b, mut c) = Box::pin(three()).await;
    let blocks = wide();
    for block in &blocks {
        put_kept(&a, block);
        put_kept(&b, block);
    }
    // Neither knows the other holds them, so both advertise everything;
    // the answers tell each which of them is responsible for which
    let (on_a, on_b) = (a.audit(3).expect("audit"), b.audit(3).expect("audit"));
    let reports = audited(&mut [&mut a, &mut b, &mut c], &[(0, on_a), (1, on_b)]).await;
    assert_eq!(reports.iter().map(|report| report.advertised).collect::<Vec<_>>(), [17, 17]);
    assert_eq!(reports.iter().map(|report| report.copied).sum::<usize>(), 17, "{reports:?}");
    assert!(reports.iter().all(|report| report.copied > 0), "{reports:?}");
    assert!(blocks.iter().all(|block| has(&c, block)));
    // And now each knows, only the one responsible advertises
    let (on_a, on_b) = (a.audit(3).expect("audit"), b.audit(3).expect("audit"));
    let reports = audited(&mut [&mut a, &mut b, &mut c], &[(0, on_a), (1, on_b)]).await;
    assert_eq!(reports, [report(0, 0, 0), report(0, 0, 0)]);
}

//---------------//
//-[ Structure ]-//
//---------------//

fn holds(node: &Node, cid: &Link) -> bool {
    node.catalog().holds(cid).expect("holds")
}

fn tags(node: &Node, target: &Block) -> Vec<Link> {
    node.catalog().claims().expect("claims").tags(target.cid().multihash()).expect("tags")
}

#[tokio::test]
async fn structure_reaches_holders_of_what_it_links_to() {
    let (mut a, mut b, mut c) = Box::pin(three()).await;
    let target = raw(b"held by a and b");
    for node in [&a, &b] {
        node.catalog().put_block(&target, CidVersion::V1).expect("put");
    }
    let linking = cbor(&Ipld::List(vec![Ipld::Link(link(&target))]));
    a.catalog().put_block(&linking, CidVersion::V1).expect("put");
    a.announce().expect("announce");
    let cid = link(&linking);
    assert!(until(&mut [&mut a, &mut b, &mut c], |n| holds(n[1], &cid)).await);
    let backrefs = b.catalog().backrefs(target.cid().multihash()).expect("backrefs");
    assert_eq!(backrefs, [linking.cid().multihash()]);
    // c holds nothing it links to, so it isn't sent it
    assert!(!within(Duration::from_millis(500), &mut [&mut a, &mut b, &mut c], |n| holds(n[2], &cid)).await);
}

#[tokio::test]
async fn tags_reach_holders_of_what_they_tag() {
    let (mut a, mut b, blocks) = Box::pin(holding()).await;
    let leaf = blocks.get(2).expect("leaf");
    b.catalog().put_block(leaf, CidVersion::V1).expect("put");
    let tag = raw(b"favourite");
    a.catalog().put_block(&tag, CidVersion::V1).expect("put");
    a.catalog().tag(&link(leaf), &link(&tag)).expect("tag");
    a.announce().expect("announce");
    assert!(until(&mut [&mut a, &mut b], |n| tags(n[1], leaf) == [link(&tag)]).await);
}

#[tokio::test]
async fn a_member_hears_of_what_it_missed_when_it_connects() {
    let swarm_key = mesh::fresh_swarm_key().expect("key");
    let (mut a, mut b) = (node(swarm_key).await, node(swarm_key).await);
    let target = raw(b"held by both");
    let linking = cbor(&Ipld::List(vec![Ipld::Link(link(&target))]));
    for block in [&target, &linking] {
        a.catalog().put_block(block, CidVersion::V1).expect("put");
    }
    b.catalog().put_block(&target, CidVersion::V1).expect("put");
    invite(&a, &b, swarm_key);
    a.reload().expect("reload");
    b.reload().expect("reload");
    b.dial_members().expect("dial");
    let cid = link(&linking);
    assert!(until(&mut [&mut a, &mut b], |n| holds(n[1], &cid)).await);
}

#[tokio::test]
async fn copies_take_what_links_to_them_along() {
    let (mut a, mut b, mut c) = Box::pin(three()).await;
    let blocks = wide();
    let (root, leaves) = blocks.split_last().expect("root");
    for block in &blocks {
        a.catalog().put_block(block, CidVersion::V1).expect("put");
    }
    keep_roots(&a, &blocks);
    // Only what's copied, not what's noticed from a's cursor
    for (peer, node) in [(b.peer_id(), &a), (c.peer_id(), &a)] {
        let latest = node.catalog().structure_since(0, usize::MAX).expect("latest").1;
        node.cursors.set(&peer, None, latest).expect("cursor");
    }
    let id = a.audit(2).expect("audit");
    audited(&mut [&mut a, &mut b, &mut c], &[(0, id)]).await;
    let root = link(root);
    let holding_a_leaf = |node: &Node| leaves.iter().any(|leaf| has(node, leaf));
    assert!(holding_a_leaf(&b) && holding_a_leaf(&c));
    assert!(until(&mut [&mut a, &mut b, &mut c], |n| holds(n[1], &root) && holds(n[2], &root)).await);
}

/// A block held without what links to it, as when the notice sent after it
/// was lost to a dropped connection, gets that by asking: bubby held two
/// images' last blocks but not the nodes linking to them, and after a week
/// told everyone it hadn't got them.
#[tokio::test]
async fn what_links_to_a_block_is_had_by_asking() {
    let (mut a, mut b, blocks) = Box::pin(holding()).await;
    one_user(&mut [&mut a, &mut b]);
    know_hosts(&mut [&mut a, &mut b]).await;
    let (root, branch, leaf, deep) = (blocks.first().expect("root"), blocks.get(1).expect("branch"), blocks.get(2).expect("leaf"), blocks.get(3).expect("deep"));
    keep_roots(&a, &blocks);
    // Noticed of it all while it holds none of it, and the last notice
    // answered: one still on its way would move the cursor back
    let latest = a.catalog().structure_since(0, usize::MAX).expect("latest").1;
    let peer = b.peer_id();
    a.announce().expect("announce");
    let noticed = |n: &[&mut Node]| n[0].noticing.is_empty() && n[0].cursors.get(&peer, None).expect("cursor") >= latest;
    assert!(within(Duration::from_secs(10), &mut [&mut a, &mut b], noticed).await, "never noticed");
    b.catalog().put_block(deep, CidVersion::V1).expect("put");
    assert!(!within(Duration::from_millis(500), &mut [&mut a, &mut b], |n| has(n[1], branch)).await, "sent it unasked");
    assert_eq!(b.catalog().unplaced().expect("unplaced").len(), 1);

    assert_eq!(b.ask_what_links().expect("ask"), 1);
    let placed = |n: &[&mut Node]| has(n[1], branch) && has(n[1], root) && n[1].catalog().kept_for_acting(deep.cid().multihash()).expect("kept");
    assert!(within(Duration::from_secs(10), &mut [&mut a, &mut b], placed).await, "never got what keeps it");
    assert!(!has(&b, leaf), "and nothing else the root links to");
    assert!(b.catalog().unplaced().expect("unplaced").is_empty());
    assert_eq!(b.ask_what_links().expect("ask"), 0, "nothing more to ask");
}

#[tokio::test]
async fn fetching_takes_tags_along() {
    let (mut a, mut b, blocks) = Box::pin(holding()).await;
    let leaf = blocks.get(2).expect("leaf");
    let tag = raw(b"fetched with it");
    a.catalog().put_block(&tag, CidVersion::V1).expect("put");
    a.catalog().tag(&link(leaf), &link(&tag)).expect("tag");
    assert_eq!(fetch(&mut a, &mut b, link(leaf)).await, (1, vec![]));
    assert!(until(&mut [&mut a, &mut b], |n| tags(n[1], leaf) == [link(&tag)]).await);
}

/// Run two nodes until the first has pushed what a notice asked for, then
/// drop their connection before it's answered, and connect them again.
async fn drop_a_push(a: &mut Node, b: &mut Node) {
    let peer = b.peer_id();
    // Each stepped alone: what the first pushes isn't sent until the other
    // has its turn
    let pushed = async {
        loop {
            let _ = futures::poll!(Box::pin(a.next()));
            if !a.settling.is_empty() {
                return;
            }
            let _ = futures::poll!(Box::pin(b.next()));
            tokio::time::sleep(Duration::from_millis(1)).await;
        }
    };
    tokio::time::timeout(Duration::from_secs(10), pushed).await.expect("pushed nothing");
    a.swarm.disconnect_peer_id(peer).expect("disconnect");
    assert!(within(Duration::from_secs(10), &mut [&mut *a, &mut *b], |n| n[0].settling.is_empty() && !n[0].swarm.is_connected(&peer)).await, "still connected");
}

/// Connect two nodes again.
async fn reconnect(a: &mut Node, b: &mut Node) {
    b.dial_members().expect("dial");
    assert!(until(&mut [&mut *a, &mut *b], |n| connected(n[0], n[1])).await);
}

/// What's written on a block a member holds already reaches it though the
/// push of it was lost after the member asked for it: its cursor waits for
/// the push, where it moved on once the notice was answered.
#[tokio::test]
async fn a_tag_whose_push_is_lost_is_noticed_again() {
    let (mut a, mut b, blocks) = Box::pin(holding()).await;
    one_user(&mut [&mut a, &mut b]);
    know_hosts(&mut [&mut a, &mut b]).await;
    let leaf = blocks.get(2).expect("leaf");
    b.catalog().put_block(leaf, CidVersion::V1).expect("put");
    let tag = raw(b"lost on the way");
    a.catalog().put_block(&tag, CidVersion::V1).expect("put");
    a.catalog().tag(&link(leaf), &link(&tag)).expect("tag");
    a.announce().expect("announce");
    drop_a_push(&mut a, &mut b).await;
    assert!(tags(&b, leaf).is_empty(), "it wasn't lost");
    assert!(a.noticing.is_empty());

    reconnect(&mut a, &mut b).await;
    a.announce().expect("announce");
    assert!(within(Duration::from_secs(10), &mut [&mut a, &mut b], |n| tags(n[1], leaf) == [link(&tag)]).await, "never told again");
    assert!(within(Duration::from_secs(10), &mut [&mut a, &mut b], |n| n[0].settling.is_empty() && n[0].noticing.is_empty()).await);
}

/// So does what links to a block it's fetched, noticed after it, though it
/// was written long before: no cursor would come to it.
#[tokio::test]
async fn whats_noticed_of_a_fetched_block_is_again_if_its_lost() {
    let (mut a, mut b, blocks) = Box::pin(holding()).await;
    one_user(&mut [&mut a, &mut b]);
    know_hosts(&mut [&mut a, &mut b]).await;
    let leaf = blocks.get(2).expect("leaf");
    let tag = raw(b"lost after it");
    a.catalog().put_block(&tag, CidVersion::V1).expect("put");
    a.catalog().tag(&link(leaf), &link(&tag)).expect("tag");
    // Past its cursor
    let peer = b.peer_id();
    a.cursors.set(&peer, None, a.catalog().structure_since(0, usize::MAX).expect("latest").1).expect("set");
    assert_eq!(fetch(&mut a, &mut b, link(leaf)).await, (1, vec![]));
    drop_a_push(&mut a, &mut b).await;
    assert!(tags(&b, leaf).is_empty(), "it wasn't lost");

    reconnect(&mut a, &mut b).await;
    a.announce().expect("announce");
    assert!(within(Duration::from_secs(10), &mut [&mut a, &mut b], |n| tags(n[1], leaf) == [link(&tag)]).await, "never told again");
    assert!(within(Duration::from_secs(10), &mut [&mut a, &mut b], |n| n[0].to_notice.keys.is_empty() && n[0].settling.is_empty()).await);
}

/// Comparing what's said keeps a pace of its own, however often the trickle
/// ticks, comes round to every block, and has the member asked write down
/// nothing.
#[tokio::test]
async fn whats_said_is_compared_a_few_a_minute_and_writes_nothing() {
    let (mut a, mut b, blocks) = Box::pin(holding()).await;
    one_user(&mut [&mut a, &mut b]);
    know_hosts(&mut [&mut a, &mut b]).await;
    let leaf = blocks.get(2).expect("leaf");
    b.catalog().put_block(leaf, CidVersion::V1).expect("put");
    b.sightings.forget(leaf.cid().multihash()).expect("forget");

    a.compare_said(&keys(std::slice::from_ref(leaf))).expect("compare");
    assert!(!a.comparing.asked.is_empty());
    assert!(within(Duration::from_secs(10), &mut [&mut a, &mut b], |n| n[0].comparing.asked.is_empty()).await);
    assert!(b.sightings.of(leaf.cid().multihash()).expect("sighted").is_empty(), "the asker's copies were noted");

    // In a ttl of three minutes, a third of what's here each minute
    a.sightings = Sightings::open(a.catalog().db().clone()).expect("sightings").with_ttl(Duration::from_mins(3));
    a.sightings.set_compared(0).expect("set");
    let here = usize::try_from(a.catalog().block_count().expect("count")).expect("count");
    let mut rounds = 0;
    while rounds <= here {
        a.comparing.due = Instant::now();
        a.compare_some().expect("compare");
        let at = a.sightings.compared().expect("compared");
        a.compare_some().expect("compare");
        assert_eq!(a.sightings.compared().expect("compared"), at, "before its time");
        rounds += 1;
        if at == 0 {
            break;
        }
    }
    assert!((3..=4).contains(&rounds), "{rounds} rounds for {here}");
}

/// A claim on a block two members hold which only one of them has heard of,
/// as when the pushes of it all failed, is had by comparing what's said of
/// it, whichever of them asks; and so is a tomb, by one which holds the tag
/// still. What's retracted isn't handed back to one that's let go of it.
#[tokio::test]
async fn whats_said_of_a_block_is_had_by_comparing() {
    use crate::store::Store as _;
    let (mut a, mut b, blocks) = Box::pin(holding()).await;
    one_user(&mut [&mut a, &mut b]);
    know_hosts(&mut [&mut a, &mut b]).await;
    // A notice still on its way would move the cursors set below back
    let settled = |n: &[&mut Node]| n.iter().all(|node| node.comparing.asked.is_empty() && node.notices.is_empty() && node.settling.is_empty() && node.to_notice.keys.is_empty());
    assert!(within(Duration::from_secs(10), &mut [&mut a, &mut b], settled).await);
    let [theirs, ours] = [2, 3].map(|i: usize| blocks.get(i).expect("leaf"));
    // A report of its being lost, from before it came, isn't handed on
    let report = b.catalog().report_lost(&link(theirs)).expect("report").expect("a claim");
    for leaf in [theirs, ours] {
        b.catalog().put_block(leaf, CidVersion::V1).expect("put");
    }
    let tag = crate::claim::tag("missed").expect("tag");
    a.catalog().tag(&link(theirs), &tag).expect("tag");
    b.catalog().tag(&link(ours), &tag).expect("tag");
    // Each takes the other for having heard all of it
    let latest = |node: &Node| node.catalog().structure_since(0, usize::MAX).expect("latest").1;
    let heard = |a: &Node, b: &Node| {
        a.cursors.set(&b.peer_id(), None, latest(a)).expect("set");
        b.cursors.set(&a.peer_id(), None, latest(b)).expect("set");
    };
    heard(&a, &b);
    let tagged = |node: &Node, block: &Block| tags(node, block) == [tag.clone()];
    assert!(!tagged(&b, theirs) && !tagged(&a, ours));

    a.compare_said(&keys(&blocks)).expect("compare");
    assert!(within(Duration::from_secs(10), &mut [&mut a, &mut b], |n| tagged(n[1], theirs) && tagged(n[0], ours)).await, "each from the other");
    assert!(within(Duration::from_secs(10), &mut [&mut a, &mut b], settled).await);
    let said = |node: &Node, block: &Block| structure::said_of(node.catalog(), block.cid().multihash()).expect("said");
    for leaf in [theirs, ours] {
        assert_eq!(said(&a, leaf), said(&b, leaf), "they've heard the same");
    }
    assert!(holds(&b, &report) && !holds(&a, &report), "a report was handed on");

    // Retracted at one, which the other hasn't heard
    a.catalog().untag(&link(theirs), &tag).expect("untag");
    heard(&a, &b);
    b.compare_said(&keys(std::slice::from_ref(theirs))).expect("compare");
    assert!(within(Duration::from_secs(10), &mut [&mut a, &mut b], |n| tags(n[1], theirs).is_empty()).await, "the tomb");
    assert!(within(Duration::from_secs(10), &mut [&mut a, &mut b], settled).await);

    // And let go of at one, the other holding it and its tomb still, with
    // something else on the block to differ over
    let claim = crate::claim::Claim::Group(crate::claim::Group::new([link(theirs)], tag.clone()).expect("group")).cid();
    b.catalog().claims().expect("claims").remove(claim.multihash()).expect("remove");
    a.catalog().keep(&link(theirs)).expect("keep");
    heard(&a, &b);
    a.compare_said(&keys(std::slice::from_ref(theirs))).expect("compare");
    assert!(within(Duration::from_secs(10), &mut [&mut a, &mut b], |n| said(n[0], theirs) == said(n[1], theirs)).await, "the keep");
    assert!(within(Duration::from_secs(10), &mut [&mut a, &mut b], settled).await);
    assert!(holds(&a, &claim) && !holds(&b, &claim), "the retracted tag was handed back");
}

#[tokio::test]
async fn fetching_takes_tombs_along() {
    let (mut a, mut b, blocks) = Box::pin(holding()).await;
    let leaf = blocks.get(2).expect("leaf");
    let tag = raw(b"retracted");
    a.catalog().put_block(&tag, CidVersion::V1).expect("put");
    a.catalog().tag(&link(leaf), &link(&tag)).expect("tag");
    let tombs = a.catalog().untag(&link(leaf), &link(&tag)).expect("untag");
    assert_eq!(fetch(&mut a, &mut b, link(leaf)).await, (1, vec![]));
    let tomb = tombs.first().expect("tomb").clone();
    assert!(until(&mut [&mut a, &mut b], |n| holds(n[1], &tomb)).await);
    assert!(tags(&b, leaf).is_empty());
}

#[tokio::test]
async fn fetching_takes_keeps_along() {
    let (mut a, mut b, blocks) = Box::pin(holding()).await;
    one_user(&mut [&mut a, &mut b]);
    let leaf = blocks.get(2).expect("leaf");
    let keep = a.catalog().keep(&link(leaf)).expect("keep");
    assert!(a.catalog().kept_under(leaf.cid().multihash()).expect("kept"));
    assert_eq!(fetch(&mut a, &mut b, link(leaf)).await, (1, vec![]));
    assert!(until(&mut [&mut a, &mut b], |n| holds(n[1], &keep)).await, "the keep");
    assert!(
        until(&mut [&mut a, &mut b], |n| n[1].catalog().kept_under(leaf.cid().multihash()).expect("kept")).await,
        "and what makes it count",
    );
}

#[tokio::test]
async fn a_vaults_keeps_reach_a_friend_holding_it() {
    use crate::store::RefIndex as _;
    let scratch = crate::testutil::Scratch::new("node-vault-keeps");
    let (mut a, mut b, _) = Box::pin(holding()).await;
    a.catalog_mut().set_signer(crate::keys::Key::generate().expect("key")).expect("signer");
    assert!(crate::vault::seal(a.catalog_mut(), scratch.path(), b"pass", crate::keys::Cost::NONE).expect("seal"));
    let vault = crate::vault::Vault::open(scratch.path(), a.catalog().uid()).expect("vault");
    a.catalog_mut().act_for(vault.uid(), vault.key().clone()).expect("act");
    let kept = a.catalog().claims().expect("claims").keeps().expect("keeps");
    let sealed = kept.first().expect("sealed").clone();
    let keep = a.catalog().backrefs(sealed.multihash()).expect("backrefs").first().and_then(|key| a.catalog().cid_of(key.as_ref()).expect("cid")).expect("keep");
    // A friend's account, the vault its user
    let friend = 0xC000_0000;
    b.catalog_mut().act_for(friend, crate::keys::Key::generate().expect("key")).expect("act");
    b.catalog().claims().expect("claims").set_user(friend, &vault.key().id()).expect("user");
    b.catalog_mut().act_for(friend, crate::keys::Key::generate().expect("key")).expect("act");
    assert_eq!(fetch(&mut a, &mut b, sealed.clone()).await, (1, vec![]));
    assert!(until(&mut [&mut a, &mut b], |n| holds(n[1], &keep)).await, "the keep");
    assert!(until(&mut [&mut a, &mut b], |n| n[1].catalog().kept_for_acting(sealed.multihash()).expect("kept")).await, "counting");
}

#[tokio::test]
async fn a_friend_holding_the_vault_holds_what_its_published_and_it_reads_from_that() {
    let scratch = crate::testutil::Scratch::new("node-published");
    let (mut a, mut b, blocks) = Box::pin(holding()).await;
    a.catalog_mut().set_signer(crate::keys::Key::generate().expect("key")).expect("signer");
    let vault = crate::vault::Vault::open(scratch.path(), a.catalog().uid()).expect("vault");
    // A friend's account, the vault its user
    let friend = 0xC000_0000;
    b.catalog_mut().act_for(friend, crate::keys::Key::generate().expect("key")).expect("act");
    b.catalog().claims().expect("claims").set_user(friend, &vault.key().id()).expect("user");
    b.catalog_mut().act_for(friend, crate::keys::Key::generate().expect("key")).expect("act");

    let anchor = crate::claim::anchor().expect("anchor");
    let published = crate::cap::Published::of(&crate::cap::secret(&vault), &anchor).expect("published");
    let publication = crate::cap::publish(a.catalog_mut(), &vault, &published, &link(&blocks[0])).expect("publish");
    let everything = crate::cap::published_blocks(a.catalog(), &publication.manifest).expect("blocks");
    // As the node of a protected mesh, holding the vault, acts for it
    a.catalog_mut().act_for(vault.uid(), vault.key().clone()).expect("act");
    a.reload().expect("reload");
    // Holding the vault, it holds what's published, every block of it,
    // once it's heard what this hosts now
    a.announce().expect("announce");
    let friend_peer = b.peer_id();
    assert!(until(&mut [&mut a, &mut b], |n| n[0].heard.contains(&friend_peer)).await, "heard");
    let id = a.audit(2).expect("audit");
    audited(&mut [&mut a, &mut b], &[(0, id)]).await;
    assert!(until(&mut [&mut a, &mut b], |n| everything.iter().all(|block| holds(n[1], &AnyCid::V1(block.cid().clone())))).await, "every published block");
    assert!(until(&mut [&mut a, &mut b], |n| n[1].catalog().kept_for_acting(publication.manifest.multihash()).expect("kept")).await, "the manifest kept");

    // And whoever has the capability reads it from what the friend holds
    let crate::cap::Capability::Live(live) = published.capability() else {
        panic!("not live");
    };
    let claims = crate::cap::claims_about(b.catalog(), &live.view).expect("claims");
    let (plain, read) = crate::cap::read_live(b.catalog(), claims.iter().map(|(_, data)| data.as_slice()), &live).expect("read");
    assert_eq!(plain, link(&blocks[0]));
    assert_eq!(read.len(), blocks.len());
}

#[tokio::test]
async fn a_write_a_friend_keeps_reaches_the_owner_which_takes_it_in() {
    use crate::cap::{self, Capability};
    let scratch = crate::testutil::Scratch::new("node-friend-write");
    let (mut a, mut b, blocks) = Box::pin(holding()).await;
    let owner_key = crate::keys::Key::generate().expect("key");
    a.catalog_mut().set_signer(owner_key.clone()).expect("signer");
    let owner_uid = a.catalog().uid();
    let vault = crate::vault::Vault::open(scratch.path(), owner_uid).expect("vault");
    let friend = 0xC000_0000;
    b.catalog_mut().act_for(friend, crate::keys::Key::generate().expect("key")).expect("act");
    b.catalog().claims().expect("claims").set_user(friend, &vault.key().id()).expect("user");
    b.catalog_mut().act_for(friend, crate::keys::Key::generate().expect("key")).expect("act");

    // The owner publishes a directory and lets a writer write it
    let anchor = a.catalog_mut().new_anchor().expect("anchor");
    let dir = crate::testutil::Scratch::new("node-friend-write-files");
    std::fs::write(dir.path().join("a.txt"), "as published").expect("write");
    let importer = crate::import::Importer::default();
    let first = AnyCid::V1(importer.add_path(dir.path(), a.catalog_mut(), &mut |_, _| {}).expect("import").expect("root").cid);
    a.catalog_mut().set_anchor(&anchor, &first).expect("set");
    let published = cap::Published::of(&cap::secret(&vault), &anchor).expect("published");
    cap::publish(a.catalog_mut(), &vault, &published, &first).expect("publish");
    let seed = cap::add_writer(a.catalog_mut(), &vault, &published).expect("writer");
    let Capability::Write(write) = published.write_capability(seed, None) else {
        panic!("not a write capability");
    };
    let _ = blocks;
    // The friend holds what the vault keeps
    a.catalog_mut().act_for(vault.uid(), vault.key().clone()).expect("act");
    a.reload().expect("reload");
    a.announce().expect("announce");
    let friend_peer = b.peer_id();
    assert!(until(&mut [&mut a, &mut b], |n| n[0].heard.contains(&friend_peer)).await, "heard");
    let id = a.audit(2).expect("audit");
    audited(&mut [&mut a, &mut b], &[(0, id)]).await;
    let view = published.view.clone();
    assert!(until(&mut [&mut a, &mut b], |n| !cap::claims_about(n[1].catalog(), &view).expect("claims").is_empty()).await, "the friend holds the sealed view");

    // The writer writes at the friend's, which keeps it as the vault's
    let base = cap::read(b.catalog(), &write.live, &|_| Vec::new()).expect("read").base.expect("base");
    let mut theirs = Catalog::open_repo(&scratch.path().join("writer")).expect("catalog");
    std::fs::write(dir.path().join("a.txt"), "written while the owner's away").expect("write");
    let edited = AnyCid::V1(importer.add_path(dir.path(), &mut theirs, &mut |_, _| {}).expect("import").expect("root").cid);
    let written = cap::write(&mut theirs, &write, &base, &edited).expect("write");
    for block in written.all() {
        b.catalog().put_block(&block, crate::cid::CidVersion::V1).expect("put");
    }
    assert!(cap::keep_written(b.catalog(), &view, &written.all().iter().map(|block| AnyCid::V1(block.cid().clone())).collect::<Vec<_>>()).expect("keep"), "kept as the vault's");

    // The friend holds it and sends nothing, its audits seeing to none of
    // a vault it holds; the owner's machine, tending, fetches it, a level
    // at a time, and takes it in
    b.members().set_account(friend).expect("account");
    b.members().set_protected(None).expect("protected");
    b.reload().expect("reload");
    b.announce().expect("announce");
    let id = b.audit(2).expect("audit");
    assert_eq!(audited(&mut [&mut a, &mut b], &[(1, id)]).await, [report(0, 0, 0)], "the friend sends nothing");
    let mut fetched = false;
    for _ in 0..20 {
        a.tend(scratch.path()).expect("tend");
        fetched = within(Duration::from_millis(500), &mut [&mut a, &mut b], |n| written.all().iter().all(|block| holds(n[0], &AnyCid::V1(block.cid().clone())))).await;
        if fetched {
            break;
        }
    }
    assert!(fetched, "every block written fetched");
    a.catalog_mut().act_for(owner_uid, owner_key).expect("act");
    assert_eq!(cap::take_in(a.catalog_mut(), &vault).expect("take in").len(), 1);
    assert_eq!(a.catalog().anchor_value(&anchor).expect("value"), Some(edited));
}

#[tokio::test]
async fn a_keep_noticed_with_its_target_goes_with_it() {
    let (mut a, mut b, blocks) = Box::pin(holding()).await;
    one_user(&mut [&mut a, &mut b]);
    let leaf = blocks.get(2).expect("leaf");
    b.catalog().put_block(leaf, CidVersion::V1).expect("put");
    // New structure over what b holds, and a keep of it, in one notice
    let over = cbor(&Ipld::List(vec![Ipld::Link(link(leaf))]));
    a.catalog().put_block(&over, CidVersion::V1).expect("put");
    let keep = a.catalog().keep(&link(&over)).expect("keep");
    a.announce().expect("announce");
    assert!(until(&mut [&mut a, &mut b], |n| holds(n[1], &link(&over))).await, "the structure");
    assert!(until(&mut [&mut a, &mut b], |n| holds(n[1], &keep)).await, "and its keep");
    assert!(until(&mut [&mut a, &mut b], |n| n[1].catalog().kept_under(over.cid().multihash()).expect("kept")).await, "counting");
}

#[tokio::test]
async fn signatures_over_what_a_member_lacks_stay_put() {
    let (mut a, mut b, blocks) = Box::pin(holding()).await;
    one_user(&mut [&mut a, &mut b]);
    let keep = a.catalog().keep(&link(&blocks[0])).expect("keep");
    let device = a.catalog().signer().expect("signer").id();
    a.announce().expect("announce");
    // b holds none of it, so neither the keep nor what signs it is b's. What
    // b does hold, such as the certificates, may yet be signed by others
    let heard = |n: &[&mut Node]| {
        let claims = n[1].catalog().claims().expect("claims");
        n[1].catalog().backrefs(blocks[0].cid().multihash()).is_ok_and(|about| !about.is_empty())
            || claims.signed_by(&keep, &device).unwrap_or(false)
    };
    assert!(!within(Duration::from_millis(500), &mut [&mut a, &mut b], heard).await);
}

/// Make nodes devices of one user, its root certifying each.
fn one_user(nodes: &mut [&mut Node]) -> crate::keys::Key {
    let root = crate::keys::Key::generate().expect("key");
    let devices: Vec<crate::keys::Key> = nodes.iter().map(|_| crate::keys::Key::generate().expect("key")).collect();
    for node in nodes.iter_mut() {
        node.catalog().set_user(&root.id()).expect("user");
        for device in &devices {
            node.catalog().certify(&root, &device.id()).expect("certify");
        }
    }
    for (node, device) in nodes.iter_mut().zip(devices) {
        node.catalog_mut().set_signer(device).expect("signer");
    }
    root
}

#[tokio::test]
async fn a_devices_claims_count_where_they_go_and_a_strangers_dont() {
    let (mut a, mut b, blocks) = Box::pin(holding()).await;
    one_user(&mut [&mut a, &mut b]);
    let (signed, unsigned) = (blocks.get(2).expect("leaf"), blocks.get(3).expect("leaf"));
    let (tag, other) = (raw(b"from a device"), raw(b"from a stranger"));
    for block in [&tag, &other] {
        a.catalog().put_block(block, CidVersion::V1).expect("put");
    }
    a.catalog().tag(&link(signed), &link(&tag)).expect("tag");
    // A key the user never certified, as a stranger's; then the device's
    // again, or the machine couldn't say it hosts the user
    let device = a.catalog().signer().cloned().expect("device");
    a.catalog_mut().set_signer(crate::keys::Key::generate().expect("key")).expect("signer");
    a.catalog().tag(&link(unsigned), &link(&other)).expect("tag");
    a.catalog_mut().set_signer(device).expect("signer");
    assert!(tags(&a, unsigned).is_empty(), "not even where it was made");

    assert_eq!(fetch(&mut a, &mut b, link(signed)).await.0, 1);
    assert_eq!(fetch(&mut a, &mut b, link(unsigned)).await.0, 1);
    assert!(until(&mut [&mut a, &mut b], |n| tags(n[1], signed) == [link(&tag)]).await);
    // The stranger's tag arrives after its leaf, but doesn't count
    assert!(until(&mut [&mut a, &mut b], |n| !n[1].catalog().claims().expect("claims").backrefs(unsigned.cid().multihash()).expect("backrefs").is_empty()).await);
    assert!(tags(&b, unsigned).is_empty());
}

//-------------//
//-[ Trickle ]-//
//-------------//

#[tokio::test]
async fn the_trickle_copies_what_arrives() {
    let (mut a, mut b, blocks) = Box::pin(holding()).await;
    keep_roots(&a, &blocks);
    let id = a.trickle(2).expect("trickle").expect("connected");
    assert_eq!(audited(&mut [&mut a, &mut b], &[(0, id)]).await, [report(4, 4, 0)]);
    assert!(blocks.iter().all(|block| has(&b, block)));
    // b was told of a's copies with them, so it needn't ask
    let id = b.trickle(2).expect("trickle").expect("connected");
    assert_eq!(audited(&mut [&mut a, &mut b], &[(1, id)]).await, [report(0, 0, 0)]);
    // And what a's seen arrive it doesn't audit again unless sampled,
    // when it finds nothing to do, and relaxes
    let before = a.trickle_interval();
    let id = a.trickle(2).expect("trickle").expect("connected");
    assert_eq!(audited(&mut [&mut a, &mut b], &[(0, id)]).await, [report(0, 0, 0)]);
    assert!(a.trickle_interval() > before, "{:?} after {before:?}", a.trickle_interval());
    // Until something new arrives
    assert!(!a.arrived().expect("arrived"));
    put_kept(&a, &raw(b"new"));
    assert!(a.arrived().expect("arrived"));
    assert_eq!(a.trickle_interval(), durability::ALERT);
}

/// The trickle's page is trimmed as well as audited, a whole batch while
/// a trim's due, and the next trim waits by the share the last let go of.
#[tokio::test]
async fn the_trickle_trims_its_page_and_waits_by_what_went() {
    let (mut a, mut b, mut c) = Box::pin(three()).await;
    let blocks = wide();
    let (_, leaves) = blocks.split_last().expect("root");
    for node in [&a, &b, &c] {
        for block in &blocks {
            node.catalog().put_block(block, CidVersion::V1).expect("put");
        }
        keep_roots(node, &blocks);
    }
    let audits = [(0, a.audit(2).expect("audit")), (1, b.audit(2).expect("audit")), (2, c.audit(2).expect("audit"))];
    audited(&mut [&mut a, &mut b, &mut c], &audits).await;
    assert_eq!(a.sightings().spare_waiting(), blocks.len(), "each newly seen elsewhere, so perhaps spare");
    // A quarter full, a's third copies cost more than they're worth
    let stored = a.catalog().stored().expect("stored");
    capacity(&mut a, stored.saturating_mul(4));
    a.trickle(2).expect("trickle").expect("connected");
    let (id, _) = a.trickle_trim.started.expect("a trim, due from the start");
    assert_eq!(a.sightings().spare_waiting(), 0, "taken by the trim");
    let reports = trimmed(&mut [&mut a, &mut b, &mut c], &[(0, id)]).await;
    assert_eq!(reports[0].dropped, 16, "{reports:?}");
    assert!(leaves.iter().all(|leaf| !has(&a, leaf) && has(&b, leaf)));
    // All it looked at went, so another's due at once; that one finds
    // nothing, so the next waits the longest
    assert_eq!(a.trickle_delay(), Duration::ZERO);
    while a.auditing() {
        a.next().await.expect("event");
    }
    a.trickle(2).expect("trickle");
    // With nothing of a's to let go of, it asks no one, and is done at once
    if let Some((id, _)) = a.trickle_trim.started {
        trimmed(&mut [&mut a, &mut b, &mut c], &[(0, id)]).await;
    }
    assert!(a.trickle_trim.due.saturating_duration_since(Instant::now()) > trim::LONGEST_PAUSE.saturating_sub(Duration::from_secs(1)), "due in {:?}", a.trickle_trim.due.saturating_duration_since(Instant::now()));
    while a.auditing() {
        a.next().await.expect("event");
    }
    a.trickle(2).expect("trickle").expect("an audit, without a trim");
    assert!(a.trickle_trim.started.is_none(), "not due yet");
}

#[tokio::test]
async fn the_trickle_waits_for_someone_to_send_copies_to() {
    let swarm_key = mesh::fresh_swarm_key().expect("key");
    let mut a = node(swarm_key).await;
    a.catalog().put_block(&raw(b"alone"), CidVersion::V1).expect("put");
    assert_eq!(a.trickle(2).expect("trickle"), None);
    // What arrived is still to be audited
    assert_eq!(a.sightings().fresh_cursor().expect("cursor"), 0);
}

//----------//
//-[ Trim ]-//
//----------//

/// Drive every node until each trim named, by node and id, reports.
async fn trimmed(nodes: &mut [&mut Node], trims: &[(usize, TrimId)]) -> Vec<trim::Report> {
    let mut reports: Vec<Option<trim::Report>> = vec![None; trims.len()];
    let deadline = tokio::time::Instant::now().checked_add(Duration::from_secs(10)).expect("deadline");
    while reports.iter().any(Option::is_none) {
        let events = futures::future::select_all(nodes.iter_mut().map(|node| Box::pin(node.next())));
        let (event, from, _) = tokio::time::timeout_at(deadline, events).await.expect("in time");
        if let Event::Trimmed { id, report } = event.expect("event")
            && let Some(i) = trims.iter().position(|&trim| trim == (from, id))
            && let Some(slot) = reports.get_mut(i)
        {
            *slot = Some(report);
        }
    }
    reports.into_iter().flatten().collect()
}

fn keys(blocks: &[Block]) -> Vec<Multihash> {
    blocks.iter().map(|block| Multihash::decode(&block.cid().multihash().to_bytes()).expect("key")).collect()
}

#[tokio::test]
async fn surplus_copies_are_let_go_of_once() {
    let (mut a, mut b, mut c) = Box::pin(three()).await;
    let blocks = wide();
    let (_, leaves) = blocks.split_last().expect("root");
    for node in [&a, &b, &c] {
        for block in &blocks {
            node.catalog().put_block(block, CidVersion::V1).expect("put");
        }
        keep_roots(node, &blocks);
    }
    // Each learns the others hold everything
    let audits = [(0, a.audit(2).expect("audit")), (1, b.audit(2).expect("audit")), (2, c.audit(2).expect("audit"))];
    audited(&mut [&mut a, &mut b, &mut c], &audits).await;
    // Three copies of each where two will do: all three mean to let go of
    // every leaf at once, and for each the lowest-ranked does
    let trims = [
        (0, a.trim(2, &keys(&blocks), false).expect("trim")),
        (1, b.trim(2, &keys(&blocks), false).expect("trim")),
        (2, c.trim(2, &keys(&blocks), false).expect("trim")),
    ];
    let reports = trimmed(&mut [&mut a, &mut b, &mut c], &trims).await;
    assert!(reports.iter().all(|report| report.considered == 16), "the root is structure: {reports:?}");
    assert_eq!(reports.iter().map(|report| report.dropped).sum::<usize>(), 16, "{reports:?}");
    for leaf in leaves {
        let holders: Vec<&Node> = [&a, &b, &c].into_iter().filter(|node| has(node, leaf)).collect();
        assert_eq!(holders.len(), 2);
    }
    // And the others were told, so each holder counts only the other, and
    // whoever let go forgets
    assert!(until(&mut [&mut a, &mut b, &mut c], |n| {
        leaves.iter().all(|leaf| {
            n.iter().all(|node| node.sightings().of(leaf.cid().multihash()).expect("of").len() == usize::from(has(node, leaf)))
        })
    })
    .await);
    // Two copies left, none spare
    let trims = [(0, a.trim(2, &keys(&blocks), false).expect("trim")), (1, b.trim(2, &keys(&blocks), false).expect("trim"))];
    let reports = trimmed(&mut [&mut a, &mut b, &mut c], &trims).await;
    assert!(reports.iter().all(|report| report.dropped == 0), "{reports:?}");
}

#[tokio::test]
async fn where_space_is_spare_blocks_have_more_copies_than_asked_till_its_dear() {
    let (mut a, mut b, mut c) = Box::pin(three()).await;
    let blocks = wide();
    let (_, leaves) = blocks.split_last().expect("root");
    for block in &blocks {
        a.catalog().put_block(block, CidVersion::V1).expect("put");
    }
    keep_roots(&a, &blocks);
    // Each all but empty, so space costs next to nothing, and a third copy
    // of two is worth having
    for node in [&mut a, &mut b, &mut c] {
        capacity(node, 1 << 30);
        node.measure().expect("measure");
    }
    let id = a.audit(2).expect("audit");
    audited(&mut [&mut a, &mut b, &mut c], &[(0, id)]).await;
    for leaf in leaves {
        assert!(has(&a, leaf) && has(&b, leaf) && has(&c, leaf));
    }
    // A quarter full, a's space costs a third: more than a third copy's
    // worth, less than a second's, so it lets go of the third
    let stored = a.catalog().stored().expect("stored");
    capacity(&mut a, stored.saturating_mul(4));
    a.measure().expect("measure");
    let id = a.trim(2, &keys(&blocks), false).expect("trim");
    let reports = trimmed(&mut [&mut a, &mut b, &mut c], &[(0, id)]).await;
    assert_eq!(reports[0].dropped, 16, "{reports:?}");
    for leaf in leaves {
        assert!(!has(&a, leaf) && has(&b, leaf) && has(&c, leaf));
    }
    // And b, whose space costs as little as ever, keeps what's now one of two
    let id = b.trim(2, &keys(&blocks), false).expect("trim");
    let reports = trimmed(&mut [&mut a, &mut b, &mut c], &[(1, id)]).await;
    assert_eq!(reports[0].dropped, 0, "{reports:?}");
}

#[tokio::test]
async fn sightings_arent_trusted_with_the_last_copies() {
    let (mut a, mut b, blocks) = Box::pin(holding()).await;
    keep_roots(&a, &blocks);
    let leaf = blocks.get(2).expect("leaf");
    put_kept(&b, leaf);
    let id = a.audit(2).expect("audit");
    audited(&mut [&mut a, &mut b], &[(0, id)]).await;
    // a believes b holds it, but b has let it go without saying
    b.catalog().drop_copies(leaf.cid().multihash()).expect("drop");
    // One copy will do, and a believes there'd be one left
    let id = a.trim(1, &keys(std::slice::from_ref(leaf)), false).expect("trim");
    let reports = trimmed(&mut [&mut a, &mut b], &[(0, id)]).await;
    assert_eq!(reports, [trim::Report { considered: 1, ..trim::Report::default() }]);
    assert!(has(&a, leaf));
}

#[tokio::test]
async fn whats_needed_here_is_handed_to_a_member_with_room() {
    let (mut a, mut b, mut c) = Box::pin(three()).await;
    let blocks = wide();
    let (_, leaves) = blocks.split_last().expect("root");
    for node in [&a, &b] {
        for block in &blocks {
            node.catalog().put_block(block, CidVersion::V1).expect("put");
        }
    }
    let audits = [(0, a.audit(2).expect("audit")), (1, b.audit(2).expect("audit"))];
    audited(&mut [&mut a, &mut b, &mut c], &audits).await;
    // Two copies of each where two are asked for: nothing's spare, so
    // without handing off nothing goes
    let id = a.trim(2, &keys(&blocks), false).expect("trim");
    let reports = trimmed(&mut [&mut a, &mut b, &mut c], &[(0, id)]).await;
    assert_eq!(reports[0].dropped, 0, "{reports:?}");
    // Short of space, handing off, c takes a copy of each leaf first, and
    // a lets go of its
    capacity(&mut a, 1);
    a.measure().expect("measure");
    let id = a.trim(2, &keys(&blocks), true).expect("trim");
    let reports = trimmed(&mut [&mut a, &mut b, &mut c], &[(0, id)]).await;
    assert_eq!((reports[0].dropped, reports[0].handed), (16, 16), "{reports:?}");
    assert!(reports[0].freed > 0);
    for leaf in leaves {
        assert!(!has(&a, leaf) && has(&b, leaf) && has(&c, leaf));
    }
    assert!(has(&a, blocks.last().expect("root")), "structure stays");
}

#[tokio::test]
async fn nothing_is_handed_off_without_a_member_to_make_up_for_it() {
    let (mut a, mut b, blocks) = Box::pin(holding()).await;
    for block in &blocks {
        b.catalog().put_block(block, CidVersion::V1).expect("put");
    }
    let id = a.audit(2).expect("audit");
    audited(&mut [&mut a, &mut b], &[(0, id)]).await;
    // b holds them already, and there's no one else
    let id = a.trim(2, &keys(&blocks), true).expect("trim");
    let reports = trimmed(&mut [&mut a, &mut b], &[(0, id)]).await;
    assert_eq!(reports[0].dropped, 0, "{reports:?}");
    assert!(blocks.iter().all(|block| has(&a, block)));
}

#[tokio::test]
async fn a_member_without_room_isnt_handed_anything() {
    let (mut a, mut b, mut c) = Box::pin(three()).await;
    let blocks = wide();
    for node in [&a, &b] {
        for block in &blocks {
            node.catalog().put_block(block, CidVersion::V1).expect("put");
        }
    }
    // c keeps nothing more for others
    capacity(&mut c, 0);
    let audits = [(0, a.audit(2).expect("audit")), (1, b.audit(2).expect("audit"))];
    audited(&mut [&mut a, &mut b, &mut c], &audits).await;
    let id = a.trim(2, &keys(&blocks), true).expect("trim");
    let reports = trimmed(&mut [&mut a, &mut b, &mut c], &[(0, id)]).await;
    assert_eq!(reports[0].dropped, 0, "{reports:?}");
    assert!(blocks.iter().all(|block| has(&a, block) && !has(&c, block)));
}

#[tokio::test]
async fn a_sole_copy_may_move_but_never_goes() {
    let (mut a, mut b, blocks) = Box::pin(holding()).await;
    let leaf = &blocks[2];
    // Only a holds the leaf, and space there is all but gone: handed to b,
    // whose fill isn't known, as at half full, it's no shorter, so it moves
    capacity(&mut a, 1);
    a.measure().expect("measure");
    let id = a.trim(2, &keys(std::slice::from_ref(leaf)), true).expect("trim");
    let reports = trimmed(&mut [&mut a, &mut b], &[(0, id)]).await;
    assert_eq!(reports[0].handed, 1, "{reports:?}");
    assert!(!has(&a, leaf) && has(&b, leaf));
    // And b, with no one to hand it to, a being as full as it means to be,
    // keeps it
    capacity(&mut a, 0);
    let id = b.trim(2, &keys(std::slice::from_ref(leaf)), true).expect("trim");
    let reports = trimmed(&mut [&mut a, &mut b], &[(1, id)]).await;
    assert_eq!(reports[0].dropped, 0, "{reports:?}");
    assert!(has(&b, leaf));
}

#[tokio::test]
async fn a_copy_dear_where_it_is_moves_to_a_cheaper_volume_here() {
    use crate::config::Capacity::Bytes;
    let (mut a, mut b, blocks) = Box::pin(holding()).await;
    let leaf = &blocks[2];
    // A volume on a disk, where the repo's own are in memory, so a
    // filesystem of its own, all but empty, while the repo's own are full
    let scratch = crate::testutil::Scratch::new("node-move");
    a.catalog_mut().add_volume("usb", &scratch.path().join("usb")).expect("add");
    let volumes = crate::store::Capacities { own: Some(Bytes(1)), volumes: [("usb".to_owned(), Bytes(1 << 30))].into() };
    a.load_volumes(&volumes).expect("load");
    // The sole copy, so not spare, nor handed off: it moves, no copy added
    let id = a.trim(2, &keys(std::slice::from_ref(leaf)), false).expect("trim");
    let reports = trimmed(&mut [&mut a, &mut b], &[(0, id)]).await;
    assert_eq!((reports[0].moved, reports[0].dropped), (1, 0), "{reports:?}");
    assert_eq!(a.catalog().store_of(leaf.cid().multihash()).expect("store").as_deref(), Some("flatfs"));
    assert_eq!(a.catalog().get_block(&leaf.cid().clone().into()).expect("get").as_ref(), Some(leaf));
    assert!(!has(&b, leaf));
}

#[tokio::test]
async fn a_node_no_member_will_take_a_copy_from_settles_for_another_disk() {
    use crate::config::Capacity::Bytes;
    let (mut a, mut b, blocks) = Box::pin(holding()).await;
    keep_roots(&a, &blocks);
    let leaf = &blocks[2];
    // b's full, so no copy's worth its space there; a has a second volume,
    // on a disk, where its own are in memory
    capacity(&mut b, 1);
    let scratch = crate::testutil::Scratch::new("node-second");
    a.catalog_mut().add_volume("usb", &scratch.path().join("usb")).expect("add");
    let roomy = crate::store::Capacities { own: Some(Bytes(1 << 30)), volumes: [("usb".to_owned(), Bytes(1 << 30))].into() };
    a.load_volumes(&roomy).expect("load");
    let id = a.audit(2).expect("audit");
    let reports = audited(&mut [&mut a, &mut b], &[(0, id)]).await;
    assert!(reports[0].here > 0, "{reports:?}");
    assert!(!has(&b, leaf));
    let forms: Vec<String> = a.catalog().placements(leaf.cid().multihash()).expect("placements").into_iter().map(|(_, form)| form).collect();
    assert_eq!(forms.len(), 2, "two copies here: {forms:?}");
    // Structure too, the catalog's copy staying as its index
    let root = &blocks[0];
    assert_eq!(a.catalog().placements(root.cid().multihash()).expect("placements").len(), 2);

    // Once that disk's full, its copy's worth less than its space, and
    // goes alone, without asking anyone: the node keeps its other
    let cramped = crate::store::Capacities { volumes: [("usb".to_owned(), Bytes(1))].into(), ..roomy };
    a.load_volumes(&cramped).expect("load");
    let id = a.trim(2, &keys(&[leaf.clone(), root.clone()]), false).expect("trim");
    let reports = trimmed(&mut [&mut a, &mut b], &[(0, id)]).await;
    assert_eq!((reports[0].seconds, reports[0].dropped), (2, 0), "{reports:?}");
    assert_eq!(a.catalog().placements(leaf.cid().multihash()).expect("placements").len(), 1);
    assert_eq!(a.catalog().get_block(&leaf.cid().clone().into()).expect("get").as_ref(), Some(leaf));
    let left: Vec<String> = a.catalog().placements(root.cid().multihash()).expect("placements").into_iter().map(|(_, form)| form).collect();
    assert_eq!(left.len(), 1);
    assert_ne!(left.first().map(String::as_str), Some("flatfs"), "the index's copy stays: {left:?}");
}

/// Have a node keep at most this much on its own volumes.
fn capacity(node: &mut Node, bytes: u64) {
    use crate::config::Capacity::Bytes;
    node.load_volumes(&crate::store::Capacities { own: Some(Bytes(bytes)), ..crate::store::Capacities::default() }).expect("load");
}

/// Collect everything on a node, and wait for members to answer for what it
/// condemned, and whatever that cascades to.
async fn condemn(nodes: &mut [&mut Node]) -> collect::Report {
    let report = nodes[0].collect(true).expect("collect");
    assert!(until(nodes, |n| !n[0].condemning()).await);
    report
}

#[tokio::test]
async fn garbage_goes_top_down_once_every_member_says_it_keeps_none() {
    let (mut a, mut b, blocks) = Box::pin(holding()).await;
    a.set_grace(Duration::ZERO).expect("grace");
    // Only the root has nothing referencing it; the rest follow it, a level
    // per round of answers
    let report = condemn(&mut [&mut a, &mut b]).await;
    assert_eq!(report.condemned, 1, "{report:?}");
    assert!(blocks.iter().all(|block| !has(&a, block)), "structure and all");
    assert_eq!(a.condemned().count().expect("count"), 0);
}

#[tokio::test]
async fn whats_kept_here_isnt_condemned() {
    let (mut a, mut b, blocks) = Box::pin(holding()).await;
    a.set_grace(Duration::ZERO).expect("grace");
    a.catalog().keep(&link(&blocks[0])).expect("keep");
    let report = condemn(&mut [&mut a, &mut b]).await;
    assert_eq!(report.condemned, 0);
    assert!(blocks.iter().all(|block| has(&a, block)));
}

#[tokio::test]
async fn whats_shared_with_something_kept_stays() {
    let (mut a, mut b, blocks) = Box::pin(holding()).await;
    a.set_grace(Duration::ZERO).expect("grace");
    // Another root, kept, shares the leaf
    let leaf = &blocks[2];
    let other = cbor(&Ipld::List(vec![Ipld::Link(link(leaf))]));
    a.catalog().put_block(&other, CidVersion::V1).expect("put");
    a.catalog().keep(&link(&other)).expect("keep");
    condemn(&mut [&mut a, &mut b]).await;
    assert!(has(&a, leaf) && has(&a, &other));
    assert!([&blocks[0], &blocks[1], &blocks[3]].iter().all(|block| !has(&a, block)));
}

#[tokio::test]
async fn a_member_keeping_it_pardons_it() {
    let (mut a, mut b, blocks) = Box::pin(holding()).await;
    a.set_grace(Duration::ZERO).expect("grace");
    // b keeps the DAG, holding all of it, and a's yet to hear of the keep
    for block in &blocks {
        b.catalog().put_block(block, CidVersion::V1).expect("put");
    }
    b.catalog().keep(&link(&blocks[0])).expect("keep");
    let report = condemn(&mut [&mut a, &mut b]).await;
    assert_eq!(report.condemned, 1);
    assert_eq!(a.condemned().count().expect("count"), 0, "pardoned");
    assert!(blocks.iter().all(|block| has(&a, block)));
}

#[tokio::test]
async fn a_member_keeping_whats_under_it_stops_the_cascade() {
    let (mut a, mut b, blocks) = Box::pin(holding()).await;
    a.set_grace(Duration::ZERO).expect("grace");
    // b keeps only the branch, which a's yet to hear of
    let (branch, deep) = (&blocks[1], &blocks[3]);
    for block in [branch, deep] {
        b.catalog().put_block(block, CidVersion::V1).expect("put");
    }
    b.catalog().keep(&link(branch)).expect("keep");
    condemn(&mut [&mut a, &mut b]).await;
    assert!(!has(&a, &blocks[0]) && !has(&a, &blocks[2]), "the root and the leaf go");
    assert!(has(&a, branch) && has(&a, deep), "what b keeps stays");
}

#[tokio::test]
async fn nothing_goes_before_its_grace() {
    let (mut a, mut b, blocks) = Box::pin(holding()).await;
    condemn(&mut [&mut a, &mut b]).await;
    assert_eq!(a.collect(true).expect("collect").collected, 0);
    assert_eq!(a.condemned().count().expect("count"), 1);
    assert!(blocks.iter().all(|block| has(&a, block)));
}

/// A wave of what's due, as after a week off, goes a turn at a time, so
/// the node answers members between; and none of it's left.
#[tokio::test]
async fn a_wave_of_whats_due_goes_in_turns() {
    let (mut a, _b, _) = Box::pin(holding()).await;
    a.set_grace(Duration::ZERO).expect("grace");
    a.set_turn(Duration::ZERO);
    let loose: Vec<Block> = (0..300u32).map(|n| raw(&n.to_be_bytes())).collect();
    for block in &loose {
        a.catalog().put_block(block, CidVersion::V1).expect("put");
    }
    for peer in a.members().everyone().expect("members") {
        a.members().remove(&peer).expect("remove");
    }
    let keys: Vec<Multihash> = keys(&loose);
    a.condemned().condemn(&keys, None).expect("condemn");
    let mut turns = Vec::new();
    while turns.is_empty() || a.still_due() {
        turns.push(a.collect(false).expect("collect").collected);
    }
    assert!(turns.len() > 3 && turns.iter().all(|&gone| gone <= collect::STEP), "{turns:?}");
    assert!(loose.iter().all(|block| !has(&a, block)));
}

#[tokio::test]
async fn a_member_away_holds_collection_up() {
    let (mut a, mut b, blocks) = Box::pin(holding()).await;
    a.set_grace(Duration::ZERO).expect("grace");
    // A member which never connects, so never answers
    a.members().add(&PeerId::random()).expect("add");
    condemn(&mut [&mut a, &mut b]).await;
    assert_eq!(a.collect(true).expect("collect").collected, 0);
    assert!(blocks.iter().all(|block| has(&a, block)));
}

#[tokio::test]
async fn condemned_copies_dont_count_to_a_trimmer() {
    let (mut a, mut b, blocks) = Box::pin(holding()).await;
    let leaf = &blocks[2];
    b.catalog().put_block(leaf, CidVersion::V1).expect("put");
    let id = a.audit(2).expect("audit");
    audited(&mut [&mut a, &mut b], &[(0, id)]).await;
    // b means to collect its copy, so a mustn't let go of its own for it
    b.condemned().condemn(&keys(std::slice::from_ref(leaf)), None).expect("condemn");
    let id = a.trim(1, &keys(std::slice::from_ref(leaf)), false).expect("trim");
    let reports = trimmed(&mut [&mut a, &mut b], &[(0, id)]).await;
    assert_eq!(reports[0].dropped, 0, "{reports:?}");
    assert!(has(&a, leaf));
}

#[tokio::test]
async fn files_imported_in_place_which_change_are_let_go_of_and_said_so() {
    let (mut a, mut b, _) = Box::pin(holding()).await;
    let scratch = crate::testutil::Scratch::new("node-in-place");
    let file = scratch.path().join("file");
    std::fs::write(&file, vec![9u8; 3000]).expect("write");
    let importer = crate::import::Importer { chunk_size: 1000, ..crate::import::Importer::default() };
    let root = importer.add_path(&file, &mut crate::store::InPlace::new(a.catalog_mut()), &mut |_, _| {}).expect("import").expect("root");
    a.catalog().keep(&AnyCid::V1(root.cid)).expect("keep");
    let leaf = raw(&[9u8; 1000]);
    assert!(has(&a, &leaf));
    // b has a copy, and knows a has one
    let id = a.audit(2).expect("audit");
    audited(&mut [&mut a, &mut b], &[(0, id)]).await;
    assert!(has(&b, &leaf));
    assert_eq!(b.sightings().of(leaf.cid().multihash()).expect("of").len(), 1);

    // The user changes it, which the trickle notices
    std::fs::write(&file, vec![8u8; 3000]).expect("change");
    a.trickle(2).expect("trickle");
    assert!(!has(&a, &leaf));
    assert!(until(&mut [&mut a, &mut b], |n| n[1].sightings().of(leaf.cid().multihash()).expect("of").is_empty()).await, "b's told");
}

#[tokio::test]
async fn another_accounts_blocks_arent_this_meshs() {
    let (mut a, mut b, _) = Box::pin(holding()).await;
    let theirs = raw(b"another account's");
    let me = a.catalog().uid();
    a.catalog_mut().act_for(me.wrapping_add(1), crate::keys::Key::generate().expect("key")).expect("act");
    a.catalog().put_block(&theirs, CidVersion::V1).expect("put");
    a.catalog_mut().act_for(me, crate::keys::Key::generate().expect("key")).expect("act");
    assert_eq!(fetch(&mut a, &mut b, link(&theirs)).await, (0, vec![link(&theirs)]));
    // Once this account puts it here too, it's in its repo, and its mesh's
    a.catalog().put_block(&theirs, CidVersion::V1).expect("put");
    assert_eq!(fetch(&mut a, &mut b, link(&theirs)).await, (1, vec![]));
}

#[tokio::test]
async fn what_a_root_mounts_stays_till_its_own_anchor_goes() {
    use crate::cid::BaseCid as _;
    use crate::store::Catalog;
    let (mut a, mut b, _) = Box::pin(holding()).await;
    a.set_grace(Duration::ZERO).expect("grace");
    let inside = raw(b"inside");
    a.catalog().put_block(&inside, CidVersion::V1).expect("put");
    let anchor = a.catalog().new_anchor().expect("anchor");
    a.catalog().set_anchor(&anchor, &link(&inside)).expect("set");
    // The root names the anchor by a mount point, imported elsewhere and
    // put here block by block
    let scratch = crate::testutil::Scratch::new("node-mounted");
    let t = scratch.path().join("t");
    std::fs::create_dir_all(&t).expect("mkdir");
    std::os::unix::fs::symlink(format!("/anchors/{anchor}"), t.join("wiki")).expect("symlink");
    let mut there = Catalog::open_repo(&scratch.path().join("there")).expect("open");
    let top = AnyCid::V1(crate::import::Importer::default().add_path(&t, &mut there, &mut |_, _| {}).expect("import").expect("top").cid);
    for key in there.keys().expect("keys") {
        let cid = there.cid_of(key.as_ref()).expect("cid").expect("cid");
        if cid.codec() == crate::cid::DAG_PB_CODEC {
            a.catalog().put_block(&there.get_block(&cid).expect("get").expect("block"), CidVersion::V1).expect("put");
        }
    }
    // A kept anchor naming it, as a root is
    let root = a.catalog().new_anchor().expect("anchor");
    a.catalog().set_anchor(&root, &top).expect("set");
    a.catalog().keep(&root).expect("keep");
    let top_block = a.catalog().get_block(&top).expect("get").expect("top");
    condemn(&mut [&mut a, &mut b]).await;
    assert!(has(&a, &inside) && has(&a, &top_block), "kept through the root and its mount point");

    // The root naming nothing now, it did: that's history
    let empty = raw(b"");
    a.catalog().set_anchor(&root, &link(&empty)).expect("set");
    condemn(&mut [&mut a, &mut b]).await;
    assert!(has(&a, &top_block) && has(&a, &inside), "what the root named, and what that mounted");

    // Forgotten, the mount point goes; what it mounted is its own
    // anchor's, which stands till it's tombed
    let versions = a.catalog().versions_before(&root, u64::MAX).expect("versions");
    a.catalog().forget_versions(&root, &versions).expect("forget");
    condemn(&mut [&mut a, &mut b]).await;
    assert!(!has(&a, &top_block), "what the root named");
    assert!(has(&a, &inside), "held by the anchor mounted, whatever named it");
    a.catalog().drop_anchor(&anchor).expect("drop").expect("tomb");
    condemn(&mut [&mut a, &mut b]).await;
    assert!(!has(&a, &inside), "till that's let go of");
}

#[tokio::test]
async fn what_a_document_links_to_by_anchor_stays_till_the_anchor_goes() {
    let (mut a, mut b, _) = Box::pin(holding()).await;
    a.set_grace(Duration::ZERO).expect("grace");
    let linked = raw(b"linked");
    a.catalog().put_block(&linked, CidVersion::V1).expect("put");
    let anchor = a.catalog().new_anchor().expect("anchor");
    a.catalog().set_anchor(&anchor, &link(&linked)).expect("set");
    let doc = cbor(&Ipld::List(vec![Ipld::Link(anchor.clone())]));
    a.catalog().put_block(&doc, CidVersion::V1).expect("put");
    a.catalog().keep(&link(&doc)).expect("keep");
    condemn(&mut [&mut a, &mut b]).await;
    assert!(has(&a, &doc) && has(&a, &linked), "kept through the document");
    a.catalog().unkeep(&link(&doc)).expect("unkeep");
    condemn(&mut [&mut a, &mut b]).await;
    assert!(!has(&a, &doc));
    assert!(has(&a, &linked), "its anchor holds it still");
    a.catalog().drop_anchor(&anchor).expect("drop").expect("tomb");
    condemn(&mut [&mut a, &mut b]).await;
    assert!(!has(&a, &linked), "till it's let go of");
}

#[tokio::test]
async fn what_a_keep_asks_one_copy_of_isnt_copied() {
    let (mut a, mut b, blocks) = Box::pin(holding()).await;
    let [root, branch, leaf, deep] = &blocks[..] else {
        panic!("{blocks:?}");
    };
    a.catalog().keep(&link(root)).expect("keep");
    // What's made again easily: the branch and what's under it
    a.catalog().keep_copies(&link(branch), 1).expect("keep");
    let id = a.audit(2).expect("audit");
    assert_eq!(audited(&mut [&mut a, &mut b], &[(0, id)]).await, [report(2, 2, 0)]);
    assert!(has(&b, root) && has(&b, leaf), "kept as the mesh runs");
    assert!(!has(&b, branch) && !has(&b, deep), "one copy, here");
}

/// A node with a catalog in a file, that gives up on other writers quickly,
/// and a connection to hold its write lock with.
async fn node_in_file(swarm_key: PreSharedKey, path: &std::path::Path) -> (Node, rusqlite::Connection) {
    let key = Keypair::generate_ed25519();
    let members = Members::open(Db::memory().expect("db"), crate::net::mesh::MAIN).expect("members");
    let transport = transport(MemoryTransport::default(), &key, swarm_key, Ports::default()).expect("transport");
    let catalog = Catalog::standard(Db::open(path).expect("db")).expect("catalog");
    catalog.wait_for_writers(Duration::from_millis(20)).expect("wait");
    let mut node = Node::new(transport, &key, catalog, members, false, Ports::default(), Tunables::default()).expect("node");
    node.listen(Multiaddr::empty().with(Protocol::Memory(0))).expect("listen");
    loop {
        if let Event::Listening(_) = node.next().await.expect("event") {
            return (node, rusqlite::Connection::open(path).expect("open"));
        }
    }
}

async fn beside_one_in_a_file(path: &std::path::Path) -> (Node, Node, rusqlite::Connection) {
    let swarm_key = mesh::fresh_swarm_key().expect("key");
    let mut a = node(swarm_key).await;
    let (mut b, writer) = Box::pin(node_in_file(swarm_key, path)).await;
    invite(&a, &b, swarm_key);
    a.reload().expect("reload");
    b.reload().expect("reload");
    b.dial_members().expect("dial");
    assert!(until(&mut [&mut a, &mut b], |n| connected(n[0], n[1])).await);
    (a, b, writer)
}

/// A fetch goes on, and finishes, though for a while something else is
/// writing, so nothing can be kept.
#[tokio::test]
async fn a_fetch_outlasts_another_writer() {
    let scratch = crate::testutil::Scratch::new("busy-fetch");
    let (mut a, mut b, writer) = Box::pin(beside_one_in_a_file(&scratch.path().join("b.db"))).await;
    let blocks = [raw(b"kept once the writer's done"), raw(b"and so is this")];
    let root = cbor(&Ipld::List(blocks.iter().map(|block| Ipld::Link(link(block))).collect()));
    a.catalog().put_block(&root, CidVersion::V1).expect("put");
    for block in &blocks {
        a.catalog().put_block(block, CidVersion::V1).expect("put");
    }
    writer.execute_batch("BEGIN IMMEDIATE").expect("lock");
    let id = b.fetch(link(&root)).expect("fetch");
    let release = std::thread::spawn(move || {
        std::thread::sleep(Duration::from_millis(500));
        writer.execute_batch("COMMIT").expect("unlock");
    });
    let deadline = tokio::time::Instant::now().checked_add(Duration::from_secs(10)).expect("deadline");
    let (fetched, missing) = loop {
        assert!(tokio::time::Instant::now() < deadline, "the fetch never finished");
        let event = tokio::time::timeout(Duration::from_millis(50), async {
            tokio::select! {
                event = a.next() => event,
                event = b.next() => event,
            }
        });
        match event.await {
            Ok(event) => {
                if let Event::Fetched { id: done, fetched, missing } = event.expect("event")
                    && done == id
                {
                    break (fetched, missing);
                }
            },
            // As the daemon does every so often
            Err(_) => unless_busy(b.redrive(), "the test").expect("redrive"),
        }
    };
    release.join().expect("release");
    assert!(missing.is_empty(), "{missing:?}");
    assert_eq!(fetched, 3);
    for block in &blocks {
        assert!(has(&b, block));
    }
}

/// An audit finishes, though what it's learned can't be noted for something
/// else writing: stranded, a node would never audit again.
#[tokio::test]
async fn an_audit_finishes_beside_another_writer() {
    let scratch = crate::testutil::Scratch::new("busy-audit");
    let (mut a, mut b, writer) = Box::pin(beside_one_in_a_file(&scratch.path().join("b.db"))).await;
    let blocks = wide();
    for block in &blocks {
        b.catalog().put_block(block, CidVersion::V1).expect("put");
    }
    keep_roots(&b, &blocks);
    let id = b.audit(2).expect("audit");
    writer.execute_batch("BEGIN IMMEDIATE").expect("lock");
    let reports = audited(&mut [&mut a, &mut b], &[(1, id)]).await;
    assert_eq!(reports, [report(17, 17, 0)]);
    assert!(!b.auditing());
    for block in &blocks {
        assert!(has(&a, block));
    }
    // Still busy throughout, and fine after
    writer.execute_batch("COMMIT").expect("unlock");
    let id = b.audit(2).expect("audit");
    assert_eq!(audited(&mut [&mut a, &mut b], &[(1, id)]).await.len(), 1);
}

//------------------------//
//-[ Users sharing nodes ]-//
//------------------------//

/// A server hosting two users, an account for each, and a laptop of each,
/// all members of one mesh. Returns the server, the laptops, and the
/// server's account for the second user, by uid.
async fn shared() -> (Node, Node, Node, u32) {
    let (server, mine, theirs, other, _) = Box::pin(shared_by()).await;
    (server, mine, theirs, other)
}

/// As `shared`, with the two users' root keys, mine first.
async fn shared_by() -> (Node, Node, Node, u32, (crate::keys::Key, crate::keys::Key)) {
    use crate::keys::Key;
    let (mut server, mut mine, mut theirs) = Box::pin(three()).await;
    let (me, them) = (Key::generate().expect("key"), Key::generate().expect("key"));
    let (server_mine, server_theirs) = (Key::generate().expect("key"), Key::generate().expect("key"));
    let (laptop_mine, laptop_theirs) = (Key::generate().expect("key"), Key::generate().expect("key"));
    let other = server.catalog().uid().wrapping_add(1);
    for node in [&server, &mine, &theirs] {
        for device in [&server_mine, &laptop_mine] {
            node.catalog().certify(&me, &device.id()).expect("certify");
        }
        for device in [&server_theirs, &laptop_theirs] {
            node.catalog().certify(&them, &device.id()).expect("certify");
        }
    }
    let claims = server.catalog().claims().expect("claims");
    claims.set_device(other, &server_theirs.id()).expect("device");
    claims.set_user(other, &them.id()).expect("user");
    server.catalog().set_user(&me.id()).expect("user");
    server.catalog_mut().set_signer(server_mine).expect("signer");
    server.serve(vec![(other, server_theirs)]).expect("serve");
    mine.catalog().set_user(&me.id()).expect("user");
    mine.catalog_mut().set_signer(laptop_mine).expect("signer");
    theirs.catalog().set_user(&them.id()).expect("user");
    theirs.catalog_mut().set_signer(laptop_theirs).expect("signer");
    for node in [&mut server, &mut mine, &mut theirs] {
        node.announce().expect("announce");
    }
    // Each laptop knows the server hosts its user, and the server both
    let hosting = |n: &[&mut Node]| {
        let (server, mine, theirs) = (&n[0], &n[1], &n[2]);
        [(server, mine), (server, theirs), (mine, server), (theirs, server)].iter().all(|(a, b)| a.ready().contains(&b.peer_id()))
    };
    assert!(until(&mut [&mut server, &mut mine, &mut theirs], hosting).await);
    (server, mine, theirs, other, (me, them))
}

/// Whether a node's account by uid has a block in its repo.
fn sees(node: &mut Node, uid: u32, block: &Block) -> bool {
    node.catalog_mut().viewing(uid, |catalog| catalog.visible(block.cid().multihash()).expect("visible")).expect("view")
}

#[tokio::test]
async fn a_users_blocks_go_only_to_machines_hosting_them() {
    let (mut server, mut mine, mut theirs, other) = Box::pin(shared()).await;
    let home = server.catalog().uid();
    let (ours, yours) = (raw(b"mine"), raw(b"theirs"));
    put_kept(&mine, &ours);
    put_kept(&theirs, &yours);

    // Each laptop's copies go to the server, for the account of its user,
    // with what certifies its devices
    let audits = [(1, mine.audit(2).expect("audit")), (2, theirs.audit(2).expect("audit"))];
    let reports = audited(&mut [&mut server, &mut mine, &mut theirs], &audits).await;
    assert!(reports.iter().all(|report| report.copied >= 1), "{reports:?}");
    assert!(has(&server, &ours) && has(&server, &yours));
    assert!(!has(&theirs, &ours) && !has(&mine, &yours), "never to the other user's laptop");
    assert!(sees(&mut server, home, &ours) && !sees(&mut server, home, &yours));
    assert!(sees(&mut server, other, &yours) && !sees(&mut server, other, &ours));

    // Nor can either fetch the other's from the server
    assert_eq!(fetch(&mut server, &mut theirs, link(&ours)).await, (0, vec![link(&ours)]));
    assert_eq!(fetch(&mut server, &mut mine, link(&yours)).await, (0, vec![link(&yours)]));
    // But each its own user's
    let more = raw(b"more of theirs");
    server.catalog_mut().viewing(other, |catalog| catalog.put_block(&more, CidVersion::V1)).expect("view").expect("put");
    assert_eq!(fetch(&mut server, &mut theirs, link(&more)).await, (1, vec![]));
    assert_eq!(fetch(&mut server, &mut mine, link(&more)).await, (0, vec![link(&more)]));
}

#[tokio::test]
async fn a_machine_says_it_hosts_only_users_whose_device_it_has() {
    let (mut server, mut mine, mut theirs, _) = Box::pin(shared()).await;
    // A key the second user never certified, as a thief's machine might
    // claim to host them with
    theirs.catalog_mut().set_signer(crate::keys::Key::generate().expect("key")).expect("signer");
    let yours = raw(b"theirs");
    server.catalog().put_block(&yours, CidVersion::V1).expect("put");
    theirs.announce().expect("announce");
    assert!(until(&mut [&mut server, &mut mine, &mut theirs], |n| n[0].ready().contains(&n[2].peer_id()) && n[2].ready().contains(&n[0].peer_id())).await);
    assert_eq!(fetch(&mut server, &mut theirs, link(&yours)).await.0, 0);
}

//------------//
//-[ Grants ]-//
//------------//

use crate::grants::{MACHINE, USER};

fn key_of(node: &Node) -> Link {
    crate::keys::from_peer_id(&node.peer_id().to_string()).expect("key")
}

/// Whether a node's worked out grants saying someone holds a command.
fn says(node: &Node, who: &Link, command: &str) -> bool {
    node.granted.as_ref().is_some_and(|(_, state)| state.holds(who, command))
}

/// Give a mesh grants, founded by a root key, on the first node, which
/// gives each node /mesh/machine; the others know only its first grant,
/// as a ticket would tell them, and ask for the rest.
fn found(nodes: &mut [&mut Node], root: &crate::keys::Key) -> Link {
    let first = nodes.first().expect("a node");
    let genesis = first.catalog().found_grants(root).expect("found");
    let machines: Vec<Link> = nodes.iter().map(|node| key_of(node)).collect();
    first.catalog().grant(&genesis, &machines, &[MACHINE.to_owned()], &[]).expect("grant");
    for node in nodes.iter_mut() {
        node.members().set_genesis(&genesis).expect("genesis");
        node.reload().expect("reload");
    }
    genesis
}

/// A member that joined before its mesh had grants takes them up from
/// the first member to name them, if its own user founded them, and not
/// if anyone else did.
#[tokio::test]
async fn a_member_from_before_grants_takes_up_those_its_user_founded() {
    let (mut a, mut b, mut c) = Box::pin(three()).await;
    let root = one_user(&mut [&mut a, &mut b, &mut c]);
    // A stranger's first grant, named by a, is no mesh of c's
    let stranger = crate::keys::Key::generate().expect("key");
    let theirs = a.catalog().found_grants(&stranger).expect("found");
    a.members().set_genesis(&theirs).expect("genesis");
    a.reload().expect("reload");
    let taken = |n: &[&mut Node]| n[2].members().genesis().expect("genesis").is_some();
    assert!(!within(Duration::from_secs(3), &mut [&mut a, &mut b, &mut c], taken).await, "c took a stranger's grants");

    // Its own user's, named by b, it takes up
    let genesis = b.catalog().found_grants(&root).expect("found");
    let machines: Vec<Link> = [&a, &b, &c].iter().map(|node| key_of(node)).collect();
    b.catalog().grant(&genesis, &machines, &[MACHINE.to_owned()], &[]).expect("grant");
    b.members().set_genesis(&genesis).expect("genesis");
    b.reload().expect("reload");
    let kc = key_of(&c);
    assert!(until(&mut [&mut a, &mut b, &mut c], |n| says(n[2], &kc, MACHINE)).await);
    assert_eq!(c.members().genesis().expect("genesis"), Some(genesis));
}

#[tokio::test]
async fn grants_say_which_machines_are_let_in() {
    let (mut a, mut b, mut c) = Box::pin(three()).await;
    let root = one_user(&mut [&mut a, &mut b, &mut c]);
    let genesis = found(&mut [&mut a, &mut b, &mut c], &root);
    let (kc, peer_c) = (key_of(&c), c.peer_id());
    // The others learn the grants from the first
    assert!(until(&mut [&mut a, &mut b, &mut c], |n| says(n[1], &kc, MACHINE) && says(n[2], &kc, MACHINE)).await);

    // Taken away on one, every machine shuts it out
    a.catalog().grant(&genesis, std::slice::from_ref(&kc), &[], &[MACHINE.to_owned()]).expect("grant");
    a.reload().expect("reload");
    let shut = |n: &[&mut Node]| {
        !n[0].connected().contains(&peer_c) && !n[1].connected().contains(&peer_c) && !n[1].members().contains(&peer_c).expect("contains")
    };
    assert!(until(&mut [&mut a, &mut b, &mut c], shut).await);
    assert!(a.forget_member(&b.peer_id()).is_err(), "a machine the grants say is in isn't forgotten");
    // Nor is it let back in by a roster that lists it
    c.dial_members().expect("dial");
    assert!(!within(Duration::from_secs(2), &mut [&mut a, &mut b, &mut c], |n| connected(n[0], n[2]) || connected(n[1], n[2])).await);
}

#[tokio::test]
async fn only_users_the_grants_recognize_are_hosted() {
    let (mut server, mut mine, mut theirs, other, (me, them)) = Box::pin(shared_by()).await;
    let genesis = found(&mut [&mut server, &mut mine, &mut theirs], &me);
    let ks = key_of(&server);
    assert!(until(&mut [&mut server, &mut mine, &mut theirs], |n| says(n[1], &ks, MACHINE) && says(n[2], &ks, MACHINE)).await);
    let yours = raw(b"theirs");
    server.catalog_mut().viewing(other, |catalog| catalog.put_block(&yours, CidVersion::V1)).expect("view").expect("put");
    assert_eq!(fetch(&mut server, &mut theirs, link(&yours)).await.0, 0, "their user isn't one of the mesh's");

    server.catalog().grant(&genesis, &[them.id()], &[USER.to_owned()], &[]).expect("grant");
    server.reload().expect("reload");
    assert!(until(&mut [&mut server, &mut mine, &mut theirs], |n| says(n[2], &them.id(), USER)).await);
    assert_eq!(fetch(&mut server, &mut theirs, link(&yours)).await.0, 1);
}

//-------------//
//-[ Clients ]-//
//-------------//

/// A client of a member, its device key its peer ID, told where the
/// member listens for clients, or `at`.
fn client_of(member: &Node, device: &crate::keys::Key, at: Option<Vec<Multiaddr>>) -> Node {
    let key = Keypair::from_protobuf_encoding(&device.to_protobuf()).expect("keypair");
    let members = Members::open(Db::memory().expect("db"), mesh::MAIN).expect("members");
    let at = at.unwrap_or_else(|| member.client_listeners());
    members.merge(&BTreeMap::from([(member.peer_id(), at)])).expect("merge");
    members.set_client_of(&member.peer_id()).expect("client of");
    let transport = crate::net::clients::client_transport(MemoryTransport::default(), &key).expect("transport");
    let catalog = Catalog::standard(Db::memory().expect("db")).expect("catalog");
    let mut client = Node::new(transport, &key, catalog, members, false, Ports::default(), Tunables::default()).expect("node");
    client.catalog_mut().set_signer(device.clone()).expect("signer");
    client
}

/// A member listening for clients too, and a client of it, devices of
/// one user, connected. Returns the user's root key.
async fn with_client() -> (Node, Node, crate::keys::Key) {
    use crate::keys::Key;
    let swarm_key = mesh::fresh_swarm_key().expect("key");
    let mut member = node(swarm_key).await;
    member.listen_for_clients(Multiaddr::empty().with(Protocol::Memory(0))).expect("listen");
    assert!(until(&mut [&mut member], |n| !n[0].client_listeners().is_empty()).await);
    assert!(member.listeners().iter().all(|addr| !member.client_listeners().contains(addr)));
    let (root, laptop, device) = (Key::generate().expect("key"), Key::generate().expect("key"), Key::generate().expect("key"));
    let mut client = client_of(&member, &device, None);
    for node in [&member, &client] {
        node.catalog().set_user(&root.id()).expect("user");
        for key in [&laptop, &device] {
            node.catalog().certify(&root, &key.id()).expect("certify");
        }
    }
    member.catalog_mut().set_signer(laptop).expect("signer");
    member.members().add_client(&client.peer_id(), member.catalog().uid()).expect("client");
    member.reload().expect("reload");
    client.reload().expect("reload");
    client.dial_members().expect("dial");
    assert!(until(&mut [&mut member, &mut client], |n| connected(n[0], n[1])).await);
    (member, client, root)
}

#[tokio::test]
async fn a_client_reads_and_writes_through_its_member() {
    let (mut member, mut client, _) = Box::pin(with_client()).await;
    assert!(member.is_client(&client.peer_id()) && client.client_of() == Some(member.peer_id()));
    assert!(!client.is_client(&member.peer_id()));
    // What the member holds, the client fetches
    let held = raw(b"on the member");
    member.catalog().put_block(&held, CidVersion::V1).expect("put");
    assert_eq!(fetch(&mut member, &mut client, link(&held)).await, (1, vec![]));
    // What the client says reaches the member, and counts there
    let tag = raw(b"from the client");
    client.catalog().put_block(&tag, CidVersion::V1).expect("put");
    client.catalog().tag(&link(&held), &link(&tag)).expect("tag");
    client.announce().expect("announce");
    assert!(until(&mut [&mut member, &mut client], |n| tags(n[0], &held) == [link(&tag)]).await);
    // What the client makes, its audit copies to the member
    let made = raw(b"made on the client");
    client.catalog().put_block(&made, CidVersion::V1).expect("put");
    let id = client.audit(2).expect("audit");
    let reports = audited(&mut [&mut member, &mut client], &[(1, id)]).await;
    assert_eq!(reports.first().map(|report| report.short), Some(0), "{reports:?}");
    assert!(has(&member, &made));
    // The member's roster isn't the client's to know, nor the client's
    // the member's
    assert!(!member.members().contains(&client.peer_id()).expect("contains"));
    assert_eq!(client.members().list().expect("list").len(), 1);
}

#[tokio::test]
async fn a_clients_copies_count_for_nothing() {
    let (mut member, mut client, _) = Box::pin(with_client()).await;
    let held = raw(b"on the member");
    put_kept(&member, &held);
    assert_eq!(fetch(&mut member, &mut client, link(&held)).await.0, 1);
    // The client says it holds a copy, which the member doesn't believe in
    let id = client.audit(3).expect("audit");
    audited(&mut [&mut member, &mut client], &[(1, id)]).await;
    assert!(member.sightings().of(held.cid().multihash()).expect("sightings").is_empty());
    // Nor copies anything to it
    let id = member.audit(2).expect("audit");
    let reports = audited(&mut [&mut member, &mut client], &[(0, id)]).await;
    assert!(reports.iter().all(|report| report.copied == 0 && report.short > 0), "{reports:?}");
}

#[tokio::test]
async fn only_clients_let_in_get_in_and_only_where_clients_do() {
    let (mut member, mut client, root) = Box::pin(with_client()).await;
    // A device of the user's, but never let in as a client
    let device = crate::keys::Key::generate().expect("key");
    member.catalog().certify(&root, &device.id()).expect("certify");
    let mut stranger = client_of(&member, &device, None);
    stranger.reload().expect("reload");
    stranger.dial_members().expect("dial");
    assert!(!within(Duration::from_secs(2), &mut [&mut member, &mut stranger], |n| connected(n[0], n[1])).await);

    // One let in, dialing where members connect, without the mesh's key
    let device = crate::keys::Key::generate().expect("key");
    member.catalog().certify(&root, &device.id()).expect("certify");
    let mut astray = client_of(&member, &device, Some(member.listeners()));
    member.members().add_client(&astray.peer_id(), member.catalog().uid()).expect("client");
    member.reload().expect("reload");
    assert!(member.is_client(&astray.peer_id()));
    astray.reload().expect("reload");
    astray.dial_members().expect("dial");
    assert!(!within(Duration::from_secs(2), &mut [&mut member, &mut astray], |n| connected(n[0], n[1])).await);

    // A member, with the key, dialing where clients connect
    let swarm_key = mesh::fresh_swarm_key().expect("key");
    let mut other = node(swarm_key).await;
    other.members().merge(&BTreeMap::from([(member.peer_id(), member.client_listeners())])).expect("merge");
    member.members().add(&other.peer_id()).expect("add");
    member.reload().expect("reload");
    other.reload().expect("reload");
    other.dial_members().expect("dial");
    assert!(!within(Duration::from_secs(2), &mut [&mut member, &mut other], |n| connected(n[0], n[1])).await);

    // And a client forgotten is shut out at once
    member.forget_member(&client.peer_id()).expect("forget");
    assert!(until(&mut [&mut member, &mut client], |n| !n[0].connected().contains(&n[1].peer_id())).await);
    assert!(!member.is_client(&client.peer_id()));
}

#[tokio::test]
async fn what_a_client_makes_goes_to_its_member_whatever_they_share() {
    let (mut member, mut client, _) = Box::pin(with_client()).await;
    // On one disk, as a sandbox on its member's machine: a copy there
    // raises nothing, but the client's own counts for nothing
    for node in [&member, &client] {
        for volume in node.catalog().volume_list().expect("volumes") {
            node.catalog().add_risk(&volume.name, "disk:shared").expect("risk");
        }
    }
    let made = raw(b"made on a shared disk");
    client.catalog().put_block(&made, CidVersion::V1).expect("put");
    let id = client.audit(2).expect("audit");
    let reports = audited(&mut [&mut member, &mut client], &[(1, id)]).await;
    assert!(has(&member, &made), "{reports:?}");
    // And once it's there, nothing's short
    let id = client.audit(2).expect("audit");
    assert_eq!(audited(&mut [&mut member, &mut client], &[(1, id)]).await.first().map(|report| report.advertised), Some(0));
}

#[tokio::test]
async fn what_its_member_lacks_a_client_has_next_time() {
    use crate::keys::Key;
    let swarm_key = mesh::fresh_swarm_key().expect("key");
    let (mut member, mut other) = (node(swarm_key).await, node(swarm_key).await);
    invite(&member, &other, swarm_key);
    member.listen_for_clients(Multiaddr::empty().with(Protocol::Memory(0))).expect("listen");
    assert!(until(&mut [&mut member], |n| !n[0].client_listeners().is_empty()).await);
    let (root, mine, theirs, device) = (Key::generate().expect("key"), Key::generate().expect("key"), Key::generate().expect("key"), Key::generate().expect("key"));
    let mut client = client_of(&member, &device, None);
    for node in [&member, &other, &client] {
        node.catalog().set_user(&root.id()).expect("user");
        for key in [&mine, &theirs, &device] {
            node.catalog().certify(&root, &key.id()).expect("certify");
        }
    }
    member.catalog_mut().set_signer(mine).expect("signer");
    other.catalog_mut().set_signer(theirs).expect("signer");
    member.members().add_client(&client.peer_id(), member.catalog().uid()).expect("client");
    for node in [&mut member, &mut other, &mut client] {
        node.reload().expect("reload");
        node.dial_members().expect("dial");
    }
    assert!(until(&mut [&mut member, &mut other, &mut client], |n| connected(n[0], n[1]) && connected(n[0], n[2])).await);
    assert!(!other.connected().contains(&client.peer_id()));
    // Only the other member has it: the first ask finds it missing, and
    // has the member fetch it
    let elsewhere = raw(b"on the other member");
    other.catalog().put_block(&elsewhere, CidVersion::V1).expect("put");
    let id = client.fetch_blocks(vec![link(&elsewhere)]).expect("fetch");
    let deadline = tokio::time::Instant::now().checked_add(Duration::from_secs(10)).expect("deadline");
    loop {
        let events = futures::future::select_all([&mut member, &mut other, &mut client].map(|node| Box::pin(node.next())));
        let (event, from, _) = tokio::time::timeout_at(deadline, events).await.expect("in time");
        if let Event::Fetched { id: done, missing, .. } = event.expect("event")
            && (from, done) == (2, id)
        {
            assert_eq!(missing, [link(&elsewhere)]);
            break;
        }
    }
    assert!(until(&mut [&mut member, &mut other, &mut client], |n| has(n[0], &elsewhere)).await);
    let id = client.fetch_blocks(vec![link(&elsewhere)]).expect("fetch");
    let deadline = tokio::time::Instant::now().checked_add(Duration::from_secs(10)).expect("deadline");
    loop {
        let events = futures::future::select_all([&mut member, &mut other, &mut client].map(|node| Box::pin(node.next())));
        let (event, from, _) = tokio::time::timeout_at(deadline, events).await.expect("in time");
        if let Event::Fetched { id: done, fetched, .. } = event.expect("event")
            && (from, done) == (2, id)
        {
            assert_eq!(fetched, 1);
            break;
        }
    }
}

//------------------//
//-[ Thin clients ]-//
//------------------//

use crate::net::thin::Thin;

/// Drive nodes while some work's done, or give up.
async fn serving<T>(nodes: &mut [&mut Node], work: impl Future<Output = T>) -> T {
    let mut work = std::pin::pin!(work);
    let deadline = tokio::time::Instant::now().checked_add(Duration::from_secs(30)).expect("deadline");
    loop {
        assert!(tokio::time::Instant::now() < deadline, "out of time");
        let events = futures::future::select_all(nodes.iter_mut().map(|node| Box::pin(node.next())));
        tokio::select! {
            out = &mut work => return out,
            _ = tokio::time::timeout(Duration::from_millis(50), events) => {},
        }
    }
}

/// A thin client of a member, its device key its peer ID, for a user.
fn thin_of(member: &Node, device: &crate::keys::Key, user: &Link) -> Thin {
    let key = Keypair::from_protobuf_encoding(&device.to_protobuf()).expect("keypair");
    let transport = crate::net::clients::client_transport(MemoryTransport::default(), &key).expect("transport");
    Thin::new(transport, &key, vec![(member.peer_id(), member.client_listeners())], user)
}

/// A member listening for clients, and a thin client of it let in,
/// devices of one user, whose root key it returns.
async fn with_thin() -> (Node, Thin, crate::keys::Key) {
    use crate::keys::Key;
    let mut member = node(mesh::fresh_swarm_key().expect("key")).await;
    member.listen_for_clients(Multiaddr::empty().with(Protocol::Memory(0))).expect("listen");
    assert!(until(&mut [&mut member], |n| !n[0].client_listeners().is_empty()).await);
    let (root, laptop, device) = (Key::generate().expect("key"), Key::generate().expect("key"), Key::generate().expect("key"));
    member.catalog().set_user(&root.id()).expect("user");
    for key in [&laptop, &device] {
        member.catalog().certify(&root, &key.id()).expect("certify");
    }
    member.catalog_mut().set_signer(laptop).expect("signer");
    let thin = thin_of(&member, &device, &root.id());
    member.members().add_client(&thin.peer_id(), member.catalog().uid()).expect("client");
    member.reload().expect("reload");
    (member, thin, root)
}

#[tokio::test]
async fn a_thin_client_reads_writes_and_says_through_its_member() {
    let (mut member, mut thin, _) = Box::pin(with_thin()).await;
    serving(&mut [&mut member], thin.connect()).await.expect("connect");
    // What the member holds, the thin client reads
    let held = raw(b"on the member");
    member.catalog().put_block(&held, CidVersion::V1).expect("put");
    let got = serving(&mut [&mut member], thin.get(&[link(&held)])).await.expect("get");
    assert_eq!(got.iter().map(|block| block.data().to_vec()).collect::<Vec<_>>(), [b"on the member".to_vec()]);
    // What it writes, whole chunks among them, the member holds for it
    let chunks: Vec<Block> = (0..3u8).map(|i| raw(&vec![i; 1 << 20])).collect();
    let root = cbor(&Ipld::List(chunks.iter().map(|chunk| Ipld::Link(link(chunk))).collect()));
    let written: Vec<Block> = chunks.iter().cloned().chain([root.clone()]).collect();
    serving(&mut [&mut member], thin.push(written.clone())).await.expect("push");
    assert!(written.iter().all(|block| has(&member, block)));
    // And what it says, the member says as its account
    let words = |words: &[&str]| words.iter().map(|word| (*word).to_owned()).collect::<Vec<_>>();
    let kept = serving(&mut [&mut member], thin.ask(words(&["keep", "add", &link(&root).to_string()]))).await.expect("keep");
    assert_eq!(kept.len(), 1);
    assert!(member.catalog().claims().expect("claims").keeps().expect("keeps").contains(&link(&root)));
    let tag = serving(&mut [&mut member], thin.ask(words(&["tag", "add", "from afar", &link(&held).to_string()]))).await.expect("tag");
    assert_eq!(tag.len(), 1);
    assert_eq!(serving(&mut [&mut member], thin.ask(words(&["tag", "ls", &link(&held).to_string()]))).await.expect("tags"), ["from afar"]);
    serving(&mut [&mut member], thin.ask(words(&["attr", "mtime", &link(&held).to_string(), "1700000000"]))).await.expect("mtime");
    assert_eq!(member.catalog().mtime_of(link(&held).multihash()).expect("mtime"), Some(1_700_000_000));
    assert!(serving(&mut [&mut member], thin.ask(words(&["attr", "mtime", &link(&held).to_string()]))).await.is_err(), "no time");
    let anchor = serving(&mut [&mut member], thin.ask(words(&["anchor", "new"]))).await.expect("anchor").remove(0);
    serving(&mut [&mut member], thin.ask(words(&["anchor", "set", &anchor, &link(&root).to_string()]))).await.expect("set");
    assert_eq!(member.catalog().anchor_value(&anchor.parse().expect("anchor")).expect("value"), Some(link(&root)));
    // What it can't, it's told
    let refused = serving(&mut [&mut member], thin.ask(words(&["collect"]))).await;
    assert!(refused.is_err_and(|e| e.to_string().starts_with("not something an account can ask")));
}

#[tokio::test]
async fn what_its_member_lacks_a_thin_client_reads_and_keeps_all_the_same() {
    use crate::keys::Key;
    let swarm_key = mesh::fresh_swarm_key().expect("key");
    let (mut member, mut other) = (node(swarm_key).await, node(swarm_key).await);
    invite(&member, &other, swarm_key);
    member.listen_for_clients(Multiaddr::empty().with(Protocol::Memory(0))).expect("listen");
    assert!(until(&mut [&mut member], |n| !n[0].client_listeners().is_empty()).await);
    let (root, mine, theirs, device) = (Key::generate().expect("key"), Key::generate().expect("key"), Key::generate().expect("key"), Key::generate().expect("key"));
    for node in [&member, &other] {
        node.catalog().set_user(&root.id()).expect("user");
        for key in [&mine, &theirs, &device] {
            node.catalog().certify(&root, &key.id()).expect("certify");
        }
    }
    member.catalog_mut().set_signer(mine).expect("signer");
    other.catalog_mut().set_signer(theirs).expect("signer");
    let mut thin = thin_of(&member, &device, &root.id());
    member.members().add_client(&thin.peer_id(), member.catalog().uid()).expect("client");
    for node in [&mut member, &mut other] {
        node.reload().expect("reload");
        node.dial_members().expect("dial");
    }
    assert!(until(&mut [&mut member, &mut other], |n| connected(n[0], n[1])).await);
    // Only the other member has these: the member fetches them as asked
    let blocks = wide();
    for block in &blocks {
        other.catalog().put_block(block, CidVersion::V1).expect("put");
    }
    let (first, top) = (blocks.first().expect("leaf").clone(), blocks.last().expect("root").clone());
    let got = serving(&mut [&mut member, &mut other], thin.get(&[link(&first)])).await.expect("get");
    assert_eq!(got.len(), 1);
    let words = vec!["keep".to_owned(), "add".to_owned(), link(&top).to_string()];
    serving(&mut [&mut member, &mut other], thin.ask(words)).await.expect("keep");
    assert!(blocks.iter().all(|block| has(&member, block)));
    assert!(member.catalog().claims().expect("claims").keeps().expect("keeps").contains(&link(&top)));
}

#[tokio::test]
async fn only_thin_clients_let_in_get_in() {
    let (mut member, _, root) = Box::pin(with_thin()).await;
    // A device of the user's, never let in
    let device = crate::keys::Key::generate().expect("key");
    member.catalog().certify(&root, &device.id()).expect("certify");
    let mut stranger = thin_of(&member, &device, &root.id());
    let refused = serving(&mut [&mut member], async {
        stranger.connect().await?;
        stranger.ask(vec!["whoami".to_owned()]).await
    }).await;
    assert!(refused.is_err());
}

//----------------------------//
//-[ Clients of the mesh's ]-//
//----------------------------//

/// Two members serving one user, both listening for clients, with grants;
/// and a device of the user's the first gives /mesh/client, which both
/// have heard of. Returns the device.
async fn granted_client() -> (Node, Node, crate::keys::Key, crate::keys::Key, Link) {
    let swarm_key = mesh::fresh_swarm_key().expect("key");
    let (mut a, mut b) = (node(swarm_key).await, node(swarm_key).await);
    for node in [&mut a, &mut b] {
        node.listen_for_clients(Multiaddr::empty().with(Protocol::Memory(0))).expect("listen");
    }
    assert!(until(&mut [&mut a, &mut b], |n| n.iter().all(|node| !node.client_listeners().is_empty())).await);
    invite(&a, &b, swarm_key);
    a.reload().expect("reload");
    b.reload().expect("reload");
    b.dial_members().expect("dial");
    assert!(until(&mut [&mut a, &mut b], |n| connected(n[0], n[1])).await);
    let root = one_user(&mut [&mut a, &mut b]);
    let device = crate::keys::Key::generate().expect("key");
    for node in [&a, &b] {
        node.catalog().certify(&root, &device.id()).expect("certify");
    }
    let genesis = found(&mut [&mut a, &mut b], &root);
    a.catalog().grant(&genesis, &[device.id()], &[crate::grants::CLIENT.to_owned()], &[]).expect("grant");
    a.reload().expect("reload");
    assert!(until(&mut [&mut a, &mut b], |n| says(n[1], &device.id(), crate::grants::CLIENT) && n[1].granted_clients().is_some_and(|clients| !clients.is_empty())).await);
    (a, b, root, device, genesis)
}

#[tokio::test]
async fn a_client_of_the_mesh_connects_to_every_member_serving_its_user() {
    let (mut a, mut b, root, device, genesis) = Box::pin(granted_client()).await;
    let mut client = client_of(&a, &device, None);
    client.catalog().set_user(&root.id()).expect("user");
    for key in [a.catalog().signer().expect("signer").id(), b.catalog().signer().expect("signer").id(), device.id()] {
        client.catalog().certify(&root, &key).expect("certify");
    }
    let peer = client.peer_id();
    assert!(a.is_client(&peer) && b.is_client(&peer), "each lets it in, as the grants say");
    client.reload().expect("reload");
    client.dial_members().expect("dial");
    // Told by the one it was invited by where the other listens, it
    // connects to both
    assert!(until(&mut [&mut a, &mut b, &mut client], |n| n[2].connected().contains(&n[0].peer_id()) && n[2].connected().contains(&n[1].peer_id())).await);
    assert!(!a.members().contains(&peer).expect("contains") && !b.members().contains(&peer).expect("contains"));
    // What only the other has, it reads from it, whichever it asks first,
    // so every node's driven
    let theirs = raw(b"only on b");
    b.catalog().put_block(&theirs, CidVersion::V1).expect("put");
    client.fetch(link(&theirs)).expect("fetch");
    assert!(until(&mut [&mut a, &mut b, &mut client], |n| has(n[2], &theirs)).await);
    // Forgetting it isn't enough; taking the grant away shuts it out of both
    assert!(a.forget_member(&peer).is_err());
    a.catalog().grant(&genesis, &[device.id()], &[], &[crate::grants::CLIENT.to_owned()]).expect("grant");
    a.reload().expect("reload");
    assert!(until(&mut [&mut a, &mut b, &mut client], |n| n[2].connected().is_empty() && !n[0].is_client(&peer) && !n[1].is_client(&peer)).await);
}

#[tokio::test]
async fn a_thin_client_reaches_whichever_member_is_there() {
    let (a, mut b, root, device, _) = Box::pin(granted_client()).await;
    let key = Keypair::from_protobuf_encoding(&device.to_protobuf()).expect("keypair");
    let transport = crate::net::clients::client_transport(MemoryTransport::default(), &key).expect("transport");
    let mut thin = Thin::new(transport, &key, vec![(a.peer_id(), a.client_listeners()), (b.peer_id(), b.client_listeners())], &root.id());
    // Its first member's gone
    let gone = a.peer_id();
    drop(a);
    let held = raw(b"on b");
    b.catalog().put_block(&held, CidVersion::V1).expect("put");
    let got = serving(&mut [&mut b], thin.get(&[link(&held)])).await.expect("get");
    assert_eq!(got.len(), 1);
    assert_ne!(thin.member(), gone);
}

//--------------//
//-[ Visitors ]-//
//--------------//

#[tokio::test]
async fn a_visitor_reads_only_what_is_shared_with_it() {
    use crate::grants::READ;
    let mut member = node(mesh::fresh_swarm_key().expect("key")).await;
    member.listen_for_clients(Multiaddr::empty().with(Protocol::Memory(0))).expect("listen");
    assert!(until(&mut [&mut member], |n| !n[0].client_listeners().is_empty()).await);
    let root = one_user(&mut [&mut member]);
    let genesis = found(&mut [&mut member], &root);
    // A folder on an anchor, shared; another not
    let blocks = wide();
    for block in &blocks {
        member.catalog().put_block(block, CidVersion::V1).expect("put");
    }
    let top = link(blocks.last().expect("root"));
    let (anchor, private) = (member.catalog().new_anchor().expect("anchor"), raw(b"not shared"));
    member.catalog().put_block(&private, CidVersion::V1).expect("put");
    let other = member.catalog().new_anchor().expect("anchor");
    member.catalog_mut().batch(|catalog| {
        catalog.set_anchor(&anchor, &top)?;
        catalog.set_anchor(&other, &link(&private))
    }).expect("set");
    let visitor = crate::keys::Key::generate().expect("key");
    member.catalog().grant_on(&genesis, &anchor, &[visitor.id()], &[READ.to_owned()], &[], &[]).expect("share");
    member.reload().expect("reload");
    let mut thin = thin_of(&member, &visitor, &root.id()).with_patience(Duration::from_millis(300));
    assert!(member.is_visitor(&thin.peer_id()) && !member.is_client(&thin.peer_id()));
    let words = |words: &[&str]| words.iter().map(|word| (*word).to_owned()).collect::<Vec<_>>();
    // It's told what's shared with it, and reads it
    let shared = serving(&mut [&mut member], thin.ask(words(&["shared"]))).await.expect("shared");
    let view = crate::claim::view(&anchor, &root.id()).expect("view");
    assert_eq!(shared.len(), 1);
    assert!(shared.first().is_some_and(|line| line.starts_with(&format!("{view}\t")) && line.ends_with(READ)));
    assert_eq!(serving(&mut [&mut member], thin.ask(words(&["anchor", "show", &view.to_string()]))).await.expect("show"), [top.to_string()]);
    let got = serving(&mut [&mut member], thin.get(&blocks.iter().map(link).collect::<Vec<_>>())).await.expect("get");
    assert_eq!(got.len(), blocks.len());
    // And nothing else
    assert!(serving(&mut [&mut member], thin.get(&[link(&private)])).await.is_err());
    let theirs = crate::claim::view(&other, &root.id()).expect("view");
    assert_eq!(serving(&mut [&mut member], thin.ask(words(&["anchor", "show", &theirs.to_string()]))).await.expect("show"), ["unset"]);
    assert!(serving(&mut [&mut member], thin.ask(words(&["keep", "ls"]))).await.is_err());
    assert!(serving(&mut [&mut member], thin.push(vec![raw(b"from a visitor")])).await.is_err());
    assert!(!member.catalog().has(raw(b"from a visitor").cid().multihash()).expect("has"));
    // Unshared, it's shut out
    member.catalog().grant_on(&genesis, &anchor, &[visitor.id()], &[], &[READ.to_owned()], &[]).expect("unshare");
    member.reload().expect("reload");
    assert!(!member.is_visitor(&thin.peer_id()));
    assert!(serving(&mut [&mut member], thin.ask(words(&["shared"]))).await.is_err());
}

/// A visitor let write a view sets it as itself: what it pushes is held
/// for the owner, its set, signed with its own key, counts in the owner's
/// view, and claims of other kinds aren't taken. Write taken away, it's
/// refused, and what stood stands.
#[tokio::test]
async fn a_visitor_let_write_sets_a_view_as_itself() {
    use crate::grants::{READ, WRITE};
    let mut member = node(mesh::fresh_swarm_key().expect("key")).await;
    member.listen_for_clients(Multiaddr::empty().with(Protocol::Memory(0))).expect("listen");
    assert!(until(&mut [&mut member], |n| !n[0].client_listeners().is_empty()).await);
    let root = one_user(&mut [&mut member]);
    let genesis = found(&mut [&mut member], &root);
    let (before, written, later) = (raw(b"before"), raw(b"from a visitor"), raw(b"too late"));
    member.catalog().put_block(&before, CidVersion::V1).expect("put");
    let anchor = member.catalog().new_anchor().expect("anchor");
    member.catalog().set_anchor(&anchor, &link(&before)).expect("set");
    let visitor = crate::keys::Key::generate().expect("key");
    member.catalog().grant_on(&genesis, &anchor, &[visitor.id()], &[READ.to_owned(), WRITE.to_owned()], &[], &[]).expect("share");
    member.reload().expect("reload");
    let mut thin = thin_of(&member, &visitor, &root.id()).with_patience(Duration::from_millis(300)).as_visitor(visitor.clone());
    let view = crate::claim::view(&anchor, &root.id()).expect("view");

    serving(&mut [&mut member], thin.push(vec![written.clone()])).await.expect("push");
    let set = serving(&mut [&mut member], thin.set_own(&view, &link(&written))).await.expect("set");
    assert_eq!(member.catalog().anchor_value(&anchor).expect("value"), Some(link(&written)), "it counts in the owner's view");
    assert!(member.catalog().has(written.cid().multihash()).expect("has"));
    assert_eq!(member.catalog().latest_sets_by(&anchor, &visitor.id()).expect("latest"), std::slice::from_ref(&set));
    // A keep of its own isn't taken (of two, so it's no inline CID)
    let keep = crate::claim::Claim::Keep(crate::claim::Keep::new([link(&written), link(&before)]).expect("keep"));
    let _ = serving(&mut [&mut member], thin.push(vec![keep.block()])).await;
    assert!(!member.catalog().has(keep.cid().multihash()).expect("has"));

    // Write taken away: refused, and what it set stands
    member.catalog().grant_on(&genesis, &anchor, &[visitor.id()], &[], &[WRITE.to_owned()], std::slice::from_ref(&set)).expect("unshare");
    member.reload().expect("reload");
    assert!(member.is_visitor(&thin.peer_id()), "it still reads");
    assert!(serving(&mut [&mut member], thin.set_own(&view, &link(&before))).await.is_err());
    assert!(serving(&mut [&mut member], thin.push(vec![later.clone()])).await.is_err());
    assert!(!member.catalog().has(later.cid().multihash()).expect("has"));
    assert_eq!(member.catalog().anchor_value(&anchor).expect("value"), Some(link(&written)));
}

/// A visitor let pass a view on does, as itself: a friend it shares with
/// is let in and reads it, and is shut out once the visitor takes it back.
/// One not let pass it on can't.
#[tokio::test]
async fn a_visitor_passes_a_view_on() {
    use crate::grants::{ANCHOR_GRANT, READ};
    let mut member = node(mesh::fresh_swarm_key().expect("key")).await;
    member.listen_for_clients(Multiaddr::empty().with(Protocol::Memory(0))).expect("listen");
    assert!(until(&mut [&mut member], |n| !n[0].client_listeners().is_empty()).await);
    let root = one_user(&mut [&mut member]);
    let genesis = found(&mut [&mut member], &root);
    let note = raw(b"passed on");
    member.catalog().put_block(&note, CidVersion::V1).expect("put");
    let anchor = member.catalog().new_anchor().expect("anchor");
    member.catalog().set_anchor(&anchor, &link(&note)).expect("set");
    let (visitor, friend, stranger) = (crate::keys::Key::generate().expect("key"), crate::keys::Key::generate().expect("key"), crate::keys::Key::generate().expect("key"));
    member.catalog().grant_on(&genesis, &anchor, &[visitor.id()], &[READ.to_owned(), ANCHOR_GRANT.to_owned()], &[], &[]).expect("share");
    member.catalog().grant_on(&genesis, &anchor, &[stranger.id()], &[READ.to_owned()], &[], &[]).expect("share");
    member.reload().expect("reload");
    let view = crate::claim::view(&anchor, &root.id()).expect("view");
    let read = [READ.to_owned()];

    // One let only read can't pass it on
    let mut theirs = thin_of(&member, &stranger, &root.id()).as_visitor(stranger.clone());
    assert!(serving(&mut [&mut member], theirs.share_own(&view, &friend.id(), &read, &[], None)).await.is_err());
    // Nor is a grant it signs and pushes itself taken
    let heads = member.catalog().grant_state(&genesis).expect("state").expect("a mesh").heads();
    let grant = crate::claim::Claim::Grant(crate::claim::Grant::new([friend.id()], Some(anchor.clone()), read.iter().cloned(), [], [], heads).expect("grant"));
    let sign = crate::claim::Claim::Sign(crate::claim::Sign::new(&stranger, [grant.cid()], None, 1).expect("sign"));
    let _ = serving(&mut [&mut member], theirs.push(vec![grant.block(), sign.block()])).await;
    assert!(!member.catalog().has(grant.cid().multihash()).expect("has"));
    assert!(!member.is_visitor(&PeerId::from_bytes(&friend.id().multihash().to_bytes()).expect("peer")));

    let mut thin = thin_of(&member, &visitor, &root.id()).as_visitor(visitor.clone());
    serving(&mut [&mut member], thin.share_own(&view, &friend.id(), &read, &[], None)).await.expect("passed on");
    let mut friends = thin_of(&member, &friend, &root.id()).with_patience(Duration::from_millis(300)).as_visitor(friend.clone());
    assert!(member.is_visitor(&friends.peer_id()), "the friend's let in");
    let words = vec!["anchor".to_owned(), "show".to_owned(), view.to_string()];
    assert_eq!(serving(&mut [&mut member], friends.ask(words)).await.expect("show"), [link(&note).to_string()]);
    assert_eq!(serving(&mut [&mut member], friends.get(&[link(&note)])).await.expect("get").len(), 1);

    // Taken back, the friend's shut out
    serving(&mut [&mut member], thin.share_own(&view, &friend.id(), &[], &read, None)).await.expect("taken back");
    assert!(!member.is_visitor(&friends.peer_id()));
    assert!(serving(&mut [&mut member], friends.ask(vec!["shared".to_owned()])).await.is_err());
}

/// What's shared till a time goes then: once it's passed, a visitor let
/// in for so long is shut out, and told nothing more.
#[tokio::test]
async fn a_visitor_let_in_for_a_while_is_shut_out_after() {
    use crate::grants::READ;
    let mut member = node(mesh::fresh_swarm_key().expect("key")).await;
    member.listen_for_clients(Multiaddr::empty().with(Protocol::Memory(0))).expect("listen");
    assert!(until(&mut [&mut member], |n| !n[0].client_listeners().is_empty()).await);
    let root = one_user(&mut [&mut member]);
    let genesis = found(&mut [&mut member], &root);
    let anchor = member.catalog().new_anchor().expect("anchor");
    let note = raw(b"for a while");
    member.catalog().put_block(&note, CidVersion::V1).expect("put");
    member.catalog().set_anchor(&anchor, &link(&note)).expect("set");
    let visitor = crate::keys::Key::generate().expect("key");
    let now = super::now_secs();
    member.catalog().grant_on_until(&genesis, &anchor, &[visitor.id()], &[READ.to_owned()], &[], &[], Some(now + 2)).expect("share");
    member.reload().expect("reload");
    let mut thin = thin_of(&member, &visitor, &root.id()).as_visitor(visitor.clone());
    assert!(member.is_visitor(&thin.peer_id()));
    let shared = serving(&mut [&mut member], thin.ask(vec!["shared".to_owned()])).await.expect("shared");
    assert!(shared.first().is_some_and(|line| line.ends_with(&format!("\tuntil {}", now + 2))), "{shared:?}");
    // Not yet, then gone, and what's shared with it as a guest
    member.expire().expect("expire");
    assert!(member.is_visitor(&thin.peer_id()));
    assert!(!member.catalog().guest_claims(&visitor.id()).expect("claims").is_empty());
    while super::now_secs() < now + 2 {
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    member.expire().expect("expire");
    assert!(!member.is_visitor(&thin.peer_id()));
    assert!(member.catalog().guest_claims(&visitor.id()).expect("claims").is_empty());
    assert!(serving(&mut [&mut member], thin.ask(vec!["shared".to_owned()])).await.is_err());
}

/// Drive both nodes until the first's check is done, and say what it
/// found.
async fn checked(a: &mut Node, b: &mut Node, id: CheckId) -> crate::health::Known {
    let deadline = tokio::time::Instant::now().checked_add(Duration::from_secs(10)).expect("deadline");
    loop {
        let event = tokio::time::timeout_at(deadline, async {
            tokio::select! {
                event = a.next() => event,
                event = b.next() => event,
            }
        });
        if let Event::Checked { id: done, known } = event.await.expect("in time").expect("event")
            && done == id
        {
            return known;
        }
    }
}

/// Who a check found holding a block.
fn holders(known: &crate::health::Known, block: &Block) -> Vec<String> {
    known.elsewhere.get(&block.cid().multihash().to_bytes()).map(|copies| copies.iter().map(|copy| copy.peer.clone()).collect()).unwrap_or_default()
}

#[tokio::test]
async fn a_check_asks_members_only_of_what_it_hasnt_sighted_unless_told_to() {
    let (mut a, mut b, blocks) = Box::pin(holding()).await;
    let leaf = blocks.get(2).expect("leaf");
    b.catalog().put_block(leaf, CidVersion::V1).expect("put");
    let all = keys(&blocks);
    // Going by sightings alone, there are none yet, and no one's asked
    let id = a.check(&all, Asking::No).expect("check");
    let known = checked(&mut a, &mut b, id).await;
    assert!(known.node && known.asked.is_empty() && known.elsewhere.values().all(Vec::is_empty), "{known:?}");
    // Asked, b says it holds the leaf, and nothing else
    let id = a.check(&all, Asking::Unsighted).expect("check");
    let known = checked(&mut a, &mut b, id).await;
    assert_eq!(known.asked.iter().collect::<Vec<_>>(), [&b.peer_id().to_string()]);
    assert_eq!(holders(&known, leaf), [b.peer_id().to_string()]);
    assert!(blocks.iter().filter(|block| *block != leaf).all(|block| holders(&known, block).is_empty()));
    // Which is sighted now, so it's not asked about again, though b's let
    // it go without saying
    b.catalog().drop_copies(leaf.cid().multihash()).expect("drop");
    let id = a.check(&keys(std::slice::from_ref(leaf)), Asking::Unsighted).expect("check");
    let known = checked(&mut a, &mut b, id).await;
    assert!(known.asked.is_empty());
    assert_eq!(holders(&known, leaf), [b.peer_id().to_string()]);
    // Asking about everything finds it gone, and the sighting's forgotten
    let id = a.check(&all, Asking::All).expect("check");
    let known = checked(&mut a, &mut b, id).await;
    assert!(holders(&known, leaf).is_empty());
    assert!(a.sightings().of(leaf.cid().multihash()).expect("sighted").is_empty());
}

//-----------//
//-[ Serve ]-//
//-----------//

/// Drive both nodes until the first has an answer for a session.
async fn served_answer(nodes: &mut [&mut Node], session: u64) -> crate::ninep::Rmsg {
    let deadline = tokio::time::Instant::now().checked_add(Duration::from_secs(10)).expect("deadline");
    loop {
        let events = futures::future::select_all(nodes.iter_mut().map(|node| Box::pin(node.next())));
        let (event, from, _) = tokio::time::timeout_at(deadline, events).await.expect("in time");
        if let (0, Event::Served { session: of, message }) = (from, event.expect("event"))
            && of == session
        {
            return crate::ninep::Rmsg::decode(&message).expect("an answer").1;
        }
    }
}

/// A node serving an anchor from a filesystem in memory, on a socket its
/// config names.
fn serve_memfs(node: &mut Node, scratch: &crate::testutil::Scratch, fs: crate::ninep::memfs::MemFs) -> (Link, crate::ninep::memfs::Shared) {
    use std::os::unix::fs::PermissionsExt as _;
    let (run, repo) = (scratch.path().join("run"), scratch.path().join("repo"));
    for dir in [&run, &repo] {
        std::fs::create_dir_all(dir).expect("mkdir");
    }
    std::fs::set_permissions(&run, std::fs::Permissions::from_mode(0o700)).expect("chmod");
    let socket = run.join("fs.9p");
    let shared = crate::ninep::memfs::Shared::new(fs);
    crate::ninep::memfs::listen(shared.clone(), &socket).expect("listen");
    std::fs::write(repo.join(crate::config::FILE), format!("[[serve]]\nname = \"notes\"\nsocket = {:?}\n", socket.display().to_string())).expect("config");
    std::fs::set_permissions(repo.join(crate::config::FILE), std::fs::Permissions::from_mode(0o644)).expect("chmod");
    node.set_repo(repo);
    let anchor = node.catalog().new_anchor().expect("anchor");
    node.catalog().serve_anchor(&anchor, &node.peer_id().to_bytes(), "notes", false).expect("serve");
    (anchor, shared)
}

#[tokio::test]
async fn a_member_reaches_an_anchor_another_serves_as_that_node_says() {
    use crate::ninep::{NOFID, Rmsg, Tmsg};
    let (mut a, mut b, _) = Box::pin(holding()).await;
    let scratch = crate::testutil::Scratch::new("node-served");
    let mut fs = crate::ninep::memfs::MemFs::new();
    fs.file("hello", b"hello from b");
    // b signs with a key of its own, as a repo opened does, which is its
    // owner's user till it's in a mesh, so who it is on b
    b.catalog_mut().set_signer(crate::keys::Key::from_seed(&[7; 32])).expect("signer");
    let (anchor, shared) = serve_memfs(&mut b, &scratch, fs);
    let peer = b.peer_id();

    // As root, of another tree, as a uid of b's: none of which b believes
    let attach = Tmsg::Attach { fid: 1, afid: NOFID, uname: b"root".to_vec(), aname: b"/".to_vec(), n_uname: 0 }.encode(1).expect("encode");
    a.ask_served(&peer, 7, &anchor, "notes", attach).expect("ask");
    assert!(matches!(served_answer(&mut [&mut a, &mut b], 7).await, Rmsg::Attach { .. }));
    let attached = shared.lock().attached.clone();
    let first = attached.first().expect("attached");
    // The uid the user acts as on b: its account there, as one of the
    // host's users, or nobody, as root is never had from an account
    let (uid, passwd) = (b.catalog().uid(), crate::runas::Passwd::host());
    let acts_as = if uid != 0 && passwd.name(uid).is_some() { uid } else { passwd.nobody() };
    assert_eq!((first.aname.clone(), first.n_uname), (anchor.to_string().into_bytes(), acts_as));
    assert_ne!(first.uname, b"root");

    // Then whatever it serves
    let walk = Tmsg::Walk { fid: 1, newfid: 2, names: vec![b"hello".to_vec()] }.encode(2).expect("encode");
    a.ask_served(&peer, 7, &anchor, "notes", walk).expect("ask");
    assert!(matches!(served_answer(&mut [&mut a, &mut b], 7).await, Rmsg::Walk { .. }));
    a.ask_served(&peer, 7, &anchor, "notes", Tmsg::Lopen { fid: 2, flags: 0 }.encode(3).expect("encode")).expect("ask");
    served_answer(&mut [&mut a, &mut b], 7).await;
    a.ask_served(&peer, 7, &anchor, "notes", Tmsg::Read { fid: 2, offset: 0, count: 100 }.encode(4).expect("encode")).expect("ask");
    assert_eq!(served_answer(&mut [&mut a, &mut b], 7).await, Rmsg::Read { data: b"hello from b".to_vec() });

    // An anchor b doesn't serve so, or a service it hasn't, isn't reached
    let other = b.catalog().new_anchor().expect("anchor");
    let attach = Tmsg::Attach { fid: 1, afid: NOFID, uname: Vec::new(), aname: Vec::new(), n_uname: 0 }.encode(1).expect("encode");
    a.ask_served(&peer, 8, &other, "notes", attach.clone()).expect("ask");
    assert_eq!(served_answer(&mut [&mut a, &mut b], 8).await, Rmsg::Lerror { ecode: 13 });
    a.ask_served(&peer, 9, &anchor, "other", attach).expect("ask");
    assert_eq!(served_answer(&mut [&mut a, &mut b], 9).await, Rmsg::Lerror { ecode: 13 });
    assert_eq!(shared.lock().attached.len(), 1, "nothing connected to for either");

    // An ended session's fids are the service's no more
    a.end_served(&peer, 7, &anchor, "notes");
    a.ask_served(&peer, 7, &anchor, "notes", Tmsg::Read { fid: 2, offset: 0, count: 100 }.encode(5).expect("encode")).expect("ask");
    assert!(matches!(served_answer(&mut [&mut a, &mut b], 7).await, Rmsg::Lerror { .. }), "a new session, with no such fid");
}

#[tokio::test]
async fn only_machines_hosting_its_user_reach_what_a_node_serves() {
    use crate::ninep::{NOFID, Rmsg, Tmsg};
    let (mut server, mut mine, mut theirs, _, (me, _)) = Box::pin(shared_by()).await;
    let scratch = crate::testutil::Scratch::new("node-served-users");
    let (anchor, shared) = serve_memfs(&mut server, &scratch, crate::ninep::memfs::MemFs::new());
    let peer = server.peer_id();
    let attach = Tmsg::Attach { fid: 1, afid: NOFID, uname: Vec::new(), aname: Vec::new(), n_uname: 0 }.encode(1).expect("encode");

    // My laptop, as me
    mine.ask_served(&peer, 1, &anchor, "notes", attach.clone()).expect("ask");
    assert!(matches!(served_answer(&mut [&mut mine, &mut server, &mut theirs], 1).await, Rmsg::Attach { .. }));
    assert_eq!(shared.lock().attached.first().map(|attached| attached.uname.clone()), Some(me.id().to_string().into_bytes()), "who's asking, as the server says");

    // Theirs, as them, or saying it's me
    theirs.ask_served(&peer, 2, &anchor, "notes", attach.clone()).expect("ask");
    assert_eq!(served_answer(&mut [&mut theirs, &mut server, &mut mine], 2).await, Rmsg::Lerror { ecode: 13 });
    let forged = crate::net::serve::Asked {
        user: Some(serde_bytes::ByteBuf::from(me.id().to_bytes())),
        session: 3,
        anchor: serde_bytes::ByteBuf::from(anchor.to_bytes()),
        service: "notes".into(),
        message: serde_bytes::ByteBuf::from(attach.clone()),
    };
    let request = theirs.swarm.behaviour_mut().serve.send_request(&peer, forged);
    theirs.asking_served.insert(request, (3, attach));
    assert_eq!(served_answer(&mut [&mut theirs, &mut server, &mut mine], 3).await, Rmsg::Lerror { ecode: 13 });
    assert_eq!(shared.lock().attached.len(), 1, "theirs never reached it");
}

/// The shell is reached only by a device its user's root key gave
/// `/serve/shell`: a machine hosting the user is refused till then, and
/// again once it's taken away, with `EPERM`, as no other refusal is.
#[tokio::test]
async fn only_devices_given_the_shell_by_their_root_key_reach_it() {
    use crate::ninep::{NOFID, Rmsg, Tmsg};
    let (mut server, mut mine, mut theirs, _, (me, them)) = Box::pin(shared_by()).await;
    let scratch = crate::testutil::Scratch::new("node-served-shell");
    let repo = scratch.path().join("repo");
    crate::private::make_dir(&repo).expect("mkdir");
    let shared = crate::ninep::memfs::Shared::new(crate::ninep::memfs::MemFs::new());
    crate::ninep::memfs::listen(shared.clone(), &crate::served::shell_socket(&repo).expect("socket")).expect("listen");
    std::fs::write(repo.join(crate::config::FILE), "[[serve]]\nname = \"shell\"\nshell = true\n").expect("config");
    std::fs::set_permissions(repo.join(crate::config::FILE), std::os::unix::fs::PermissionsExt::from_mode(0o644)).expect("chmod");
    server.set_repo(repo);
    let anchor = server.catalog().new_anchor().expect("anchor");
    server.catalog().serve_anchor(&anchor, &server.peer_id().to_bytes(), crate::machine::SHELL, false).expect("serve");
    // The server's mesh has grants: every node a machine, both users users
    let genesis = server.catalog().found_grants(&me).expect("found");
    let machines: Vec<Link> = [&server, &mine, &theirs].iter().map(|node| key_of(node)).collect();
    server.catalog().grant(&genesis, &machines, &[MACHINE.to_owned()], &[]).expect("grant");
    server.catalog().grant(&genesis, &[them.id()], &[crate::grants::USER.to_owned()], &[]).expect("grant");
    server.members().set_genesis(&genesis).expect("genesis");
    server.reload().expect("reload");
    let peer = server.peer_id();
    let attach = |tag| Tmsg::Attach { fid: 1, afid: NOFID, uname: Vec::new(), aname: Vec::new(), n_uname: 0 }.encode(tag).expect("encode");

    // My laptop hosts me, but isn't given the shell
    mine.ask_served(&peer, 1, &anchor, crate::machine::SHELL, attach(1)).expect("ask");
    assert_eq!(served_answer(&mut [&mut mine, &mut server, &mut theirs], 1).await, Rmsg::Lerror { ecode: 1 });
    // Nor by a grant this server's device signs as me
    let shell = crate::grants::serve_command(crate::machine::SHELL).expect("command");
    let state = server.catalog().grant_state(&genesis).expect("state").expect("a mesh");
    let forged = crate::claim::Grant::new([key_of(&mine)], Some(me.id()), [shell.clone()], [], [], state.heads()).expect("grant");
    server.catalog().put_claim(&crate::claim::Claim::Grant(forged)).expect("put");
    server.reload().expect("reload");
    mine.ask_served(&peer, 2, &anchor, crate::machine::SHELL, attach(1)).expect("ask");
    assert_eq!(served_answer(&mut [&mut mine, &mut server, &mut theirs], 2).await, Rmsg::Lerror { ecode: 1 });
    assert!(shared.lock().attached.is_empty());

    // Given it by my root key, it's let in
    server.catalog().grant_devices(&me, &genesis, &[key_of(&mine)], std::slice::from_ref(&shell), &[]).expect("grant");
    server.reload().expect("reload");
    mine.ask_served(&peer, 3, &anchor, crate::machine::SHELL, attach(1)).expect("ask");
    assert!(matches!(served_answer(&mut [&mut mine, &mut server, &mut theirs], 3).await, Rmsg::Attach { .. }));

    // Taken away, a session already open is shut out too
    server.catalog().grant_devices(&me, &genesis, &[key_of(&mine)], &[], std::slice::from_ref(&shell)).expect("grant");
    server.reload().expect("reload");
    mine.ask_served(&peer, 3, &anchor, crate::machine::SHELL, Tmsg::Clunk { fid: 1 }.encode(2).expect("encode")).expect("ask");
    assert_eq!(served_answer(&mut [&mut mine, &mut server, &mut theirs], 3).await, Rmsg::Lerror { ecode: 1 });
}

/// A device revoked while it stays connected, as a machine of the mesh
/// still, hosts its user no more: its session open is ended at the next
/// announce, not left to run, and it's let in to nothing as them.
#[tokio::test]
async fn a_revoked_device_still_connected_loses_its_sessions() {
    use crate::ninep::{NOFID, Rmsg, Tmsg};
    let (mut server, mut mine, mut theirs, _, (me, _)) = Box::pin(shared_by()).await;
    let scratch = crate::testutil::Scratch::new("node-served-revoked");
    let repo = scratch.path().join("repo");
    crate::private::make_dir(&repo).expect("mkdir");
    let shared = crate::ninep::memfs::Shared::new(crate::ninep::memfs::MemFs::new());
    crate::ninep::memfs::listen(shared, &crate::served::shell_socket(&repo).expect("socket")).expect("listen");
    std::fs::write(repo.join(crate::config::FILE), "[[serve]]\nname = \"shell\"\nshell = true\n").expect("config");
    std::fs::set_permissions(repo.join(crate::config::FILE), std::os::unix::fs::PermissionsExt::from_mode(0o644)).expect("chmod");
    server.set_repo(repo);
    let anchor = server.catalog().new_anchor().expect("anchor");
    server.catalog().serve_anchor(&anchor, &server.peer_id().to_bytes(), crate::machine::SHELL, false).expect("serve");
    let genesis = server.catalog().found_grants(&me).expect("found");
    let machines: Vec<Link> = [&server, &mine, &theirs].iter().map(|node| key_of(node)).collect();
    server.catalog().grant(&genesis, &machines, &[MACHINE.to_owned()], &[]).expect("grant");
    let shell = crate::grants::serve_command(crate::machine::SHELL).expect("command");
    server.catalog().grant_devices(&me, &genesis, &[key_of(&mine)], &[shell], &[]).expect("grant");
    server.members().set_genesis(&genesis).expect("genesis");
    server.reload().expect("reload");
    let peer = server.peer_id();
    let attach = |tag| Tmsg::Attach { fid: 1, afid: NOFID, uname: Vec::new(), aname: Vec::new(), n_uname: 0 }.encode(tag).expect("encode");
    mine.ask_served(&peer, 1, &anchor, crate::machine::SHELL, attach(1)).expect("ask");
    assert!(matches!(served_answer(&mut [&mut mine, &mut server, &mut theirs], 1).await, Rmsg::Attach { .. }));
    server.announce().expect("announce");
    assert_eq!(server.sessions.open().len(), 1, "let in still, it keeps its session");

    // Its key revoked, but a machine still, so still connected
    let laptop = mine.catalog().signer().expect("signer").id();
    server.catalog().revoke(&me, &laptop, None).expect("revoke");
    server.announce().expect("announce");
    assert!(server.sessions.open().is_empty(), "its session's ended");
    assert!(server.connected().contains(&mine.peer_id()));
    mine.ask_served(&peer, 2, &anchor, crate::machine::SHELL, attach(1)).expect("ask");
    assert_eq!(served_answer(&mut [&mut mine, &mut server, &mut theirs], 2).await, Rmsg::Lerror { ecode: 13 });
}

/// Another user reaches what a node serves of an anchor only as grants on
/// it say: nothing without, reading with `/anchor/read`, and changing it
/// only with `/anchor/write`. The serve claim reaches them as a guest, and
/// a session stays theirs.
#[tokio::test]
async fn other_users_reach_what_a_node_serves_as_grants_on_it_say() {
    use crate::grants::{READ, USER, WRITE};
    use crate::ninep::{NOFID, Rmsg, Tmsg};
    let (mut server, mut mine, mut theirs, _, (me, them)) = Box::pin(shared_by()).await;
    let genesis = found(&mut [&mut server, &mut mine, &mut theirs], &me);
    server.catalog().grant(&genesis, &[them.id()], &[USER.to_owned()], &[]).expect("grant");
    server.reload().expect("reload");
    assert!(until(&mut [&mut server, &mut mine, &mut theirs], |n| says(n[2], &them.id(), USER)).await);
    let scratch = crate::testutil::Scratch::new("node-served-guests");
    let mut fs = crate::ninep::memfs::MemFs::new();
    fs.file("hello", b"hello");
    let (anchor, shared) = serve_memfs(&mut server, &scratch, fs);
    let view = crate::claim::view(&anchor, &me.id()).expect("view");
    let peer = server.peer_id();
    let ask = |node: &mut Node, session: u64, message: Tmsg, tag: u16| node.ask_served(&peer, session, &view, "notes", message.encode(tag).expect("encode")).expect("ask");
    let attach = || Tmsg::Attach { fid: 1, afid: NOFID, uname: Vec::new(), aname: Vec::new(), n_uname: 0 };

    // Nothing's shared
    ask(&mut theirs, 1, attach(), 1);
    assert_eq!(served_answer(&mut [&mut theirs, &mut server, &mut mine], 1).await, Rmsg::Lerror { ecode: 13 });

    // Shared to read, which is all they may do, as themselves
    server.catalog().grant_on(&genesis, &anchor, &[them.id()], &[READ.to_owned()], &[], &[]).expect("share");
    server.reload().expect("reload");
    let shared_with = |n: &[&mut Node]| n[2].catalog().serving(&view).ok().flatten().is_some() && n[1].guest_of(&n[0].peer_id(), Some(&them.id().to_bytes())).ok().flatten().is_some();
    assert!(until(&mut [&mut theirs, &mut server, &mut mine], shared_with).await, "the serve claim's theirs to see, and they're a guest");
    ask(&mut theirs, 2, attach(), 1);
    assert!(matches!(served_answer(&mut [&mut theirs, &mut server, &mut mine], 2).await, Rmsg::Attach { .. }));
    let attached = shared.lock().attached.last().cloned().expect("attached");
    assert_eq!((attached.uname, attached.aname), (them.id().to_string().into_bytes(), anchor.to_string().into_bytes()), "who they are, and the anchor itself");
    ask(&mut theirs, 2, Tmsg::Walk { fid: 1, newfid: 2, names: vec![b"hello".to_vec()] }, 2);
    served_answer(&mut [&mut theirs, &mut server, &mut mine], 2).await;
    ask(&mut theirs, 2, Tmsg::Lopen { fid: 2, flags: 2 }, 3);
    assert_eq!(served_answer(&mut [&mut theirs, &mut server, &mut mine], 2).await, Rmsg::Lerror { ecode: 30 }, "not to write");
    ask(&mut theirs, 2, Tmsg::Lopen { fid: 2, flags: 0 }, 4);
    served_answer(&mut [&mut theirs, &mut server, &mut mine], 2).await;
    ask(&mut theirs, 2, Tmsg::Read { fid: 2, offset: 0, count: 100 }, 5);
    assert_eq!(served_answer(&mut [&mut theirs, &mut server, &mut mine], 2).await, Rmsg::Read { data: b"hello".to_vec() });
    ask(&mut theirs, 2, Tmsg::Write { fid: 2, offset: 0, data: b"mine now".to_vec() }, 6);
    assert_eq!(served_answer(&mut [&mut theirs, &mut server, &mut mine], 2).await, Rmsg::Lerror { ecode: 30 });

    // A session's theirs alone: what's asked in it for anyone else, or of
    // another anchor, isn't sent
    let forged = crate::net::serve::Asked {
        user: Some(serde_bytes::ByteBuf::from(me.id().to_bytes())),
        session: 2,
        anchor: serde_bytes::ByteBuf::from(view.to_bytes()),
        service: "notes".into(),
        message: serde_bytes::ByteBuf::from(Tmsg::Clunk { fid: 2 }.encode(7).expect("encode")),
    };
    let request = theirs.swarm.behaviour_mut().serve.send_request(&peer, forged);
    theirs.asking_served.insert(request, (2, Tmsg::Clunk { fid: 2 }.encode(7).expect("encode")));
    assert_eq!(served_answer(&mut [&mut theirs, &mut server, &mut mine], 2).await, Rmsg::Lerror { ecode: 13 });

    // Let write, they may
    server.catalog().grant_on(&genesis, &anchor, &[them.id()], &[WRITE.to_owned()], &[], &[]).expect("share");
    server.reload().expect("reload");
    ask(&mut theirs, 2, Tmsg::Write { fid: 2, offset: 0, data: b"ours".to_vec() }, 8);
    assert_eq!(served_answer(&mut [&mut theirs, &mut server, &mut mine], 2).await, Rmsg::Write { count: 4 });

    // Taken away, nothing more
    server.catalog().grant_on(&genesis, &anchor, &[them.id()], &[], &[READ.to_owned(), WRITE.to_owned()], &[]).expect("unshare");
    server.reload().expect("reload");
    ask(&mut theirs, 2, Tmsg::Read { fid: 2, offset: 0, count: 100 }, 9);
    assert_eq!(served_answer(&mut [&mut theirs, &mut server, &mut mine], 2).await, Rmsg::Lerror { ecode: 13 });
}

/// What a device's called reaches every member, since it targets the
/// device's certificate, which they hold.
#[tokio::test]
async fn names_reach_every_member() {
    let (mut a, mut b, _) = Box::pin(holding()).await;
    one_user(&mut [&mut a, &mut b]);
    let (mine, theirs) = (a.catalog().signer().expect("signer").id(), b.catalog().signer().expect("signer").id());
    a.catalog().name_device(&mine, "ender").expect("name");
    a.catalog().name_device(&theirs, "theseus").expect("name");
    a.announce().expect("announce");
    let names = |node: &Node| node.catalog().device_names().expect("names");
    let expected = |node: &Node| {
        let names = names(node);
        names.contains(&(mine.clone(), "ender".to_owned())) && names.contains(&(theirs.clone(), "theseus".to_owned()))
    };
    assert!(until(&mut [&mut a, &mut b], |n| expected(n[1])).await, "{:?}", names(&b));
    // Renamed, the tomb goes the same way
    a.catalog().name_device(&theirs, "theseus-desk").expect("rename");
    a.announce().expect("announce");
    assert!(until(&mut [&mut a, &mut b], |n| names(n[1]).contains(&(theirs.clone(), "theseus-desk".to_owned()))).await, "{:?}", names(&b));
}

/// What's public is known to every member, holding it or not, so any can
/// serve it, fetching it if need be.
#[tokio::test]
async fn every_member_hears_whats_public() {
    let (mut a, mut b, blocks) = Box::pin(holding()).await;
    one_user(&mut [&mut a, &mut b]);
    let root = link(blocks.first().expect("root"));
    let leaf = link(blocks.get(2).expect("leaf"));
    assert!(!b.catalog().has(root.multihash()).expect("has"), "b holds none of it");
    a.catalog().publish(&root, crate::claim::Public::SERVE).expect("publish");
    a.announce().expect("announce");
    assert!(until(&mut [&mut a, &mut b], |n| n[1].catalog().is_public(&root).unwrap_or(false)).await, "b knows it's public");
    assert!(!b.catalog().has(root.multihash()).expect("has"), "and holds it no more for that");
    // What's under it is known so as what links to it arrives
    assert!(!b.catalog().is_public(&leaf).expect("public"), "nothing here links to it yet");
    assert_eq!(fetch(&mut a, &mut b, root).await.0, 4);
    assert!(b.catalog().is_public(&leaf).expect("public"));
}

/// A file of one chunk is that chunk: its whole file's CID is its leaf's.
/// Asked for alone, as a mount reading it asks, it's fetched, not swapped
/// for the layout here said to be the same, which only links to it: so
/// swapped, nothing was fetched, and the read failed.
#[tokio::test]
async fn a_one_chunk_files_leaf_is_fetched_though_its_layout_is_here() {
    let (mut a, mut b, _) = Box::pin(holding()).await;
    let scratch = crate::testutil::Scratch::new("one-chunk");
    let file = scratch.path().join("small.zip");
    std::fs::write(&file, b"a file of one chunk").expect("write");
    // Its mode and mtime give it a layout of its own, linking to its leaf
    let importer = crate::import::Importer { preserve: true, ..crate::import::Importer::default() };
    let root = importer.add_path(&file, b.catalog_mut(), &mut |_, _| {}).expect("import").expect("root");
    let leaf = raw(b"a file of one chunk");
    let root = AnyCid::V1(root.cid);
    assert_ne!(root, link(&leaf), "a layout of its own");
    // As keeping it whole says
    b.catalog().say_same(&[root.clone(), link(&leaf)], Some(crate::same::UNIXFS)).expect("same");
    // The other holds the leaf; this one only the layout
    a.catalog().put_block(&leaf, CidVersion::V1).expect("put");
    assert_eq!(b.catalog().lose(leaf.cid().multihash()).expect("lose"), 1);
    assert_eq!(crate::export::Fetch::same_file(b.catalog(), &link(&leaf)).expect("same"), Some(root), "said to be the same as its layout");
    let id = b.fetch_blocks(vec![link(&leaf)]).expect("fetch");
    assert_eq!(fetched(&mut a, &mut b, id).await, (1, vec![]));
    assert!(has(&b, &leaf));
}

/// A member without a one-chunk file's leaf, which says it's the same as
/// the layout here, doesn't end the fetch as though that were it: the
/// leaf's asked of the next member, or, with none, said to be missing.
#[tokio::test]
async fn a_one_chunk_files_leaf_no_member_has_is_said_missing() {
    let (mut a, mut b, _) = Box::pin(holding()).await;
    let scratch = crate::testutil::Scratch::new("one-chunk-missing");
    let file = scratch.path().join("small.zip");
    std::fs::write(&file, b"a file of one chunk, nowhere").expect("write");
    let importer = crate::import::Importer { preserve: true, ..crate::import::Importer::default() };
    let leaf = raw(b"a file of one chunk, nowhere");
    // Both have its layout and say so, and neither has its leaf
    for node in [&mut a, &mut b] {
        let root = AnyCid::V1(importer.add_path(&file, node.catalog_mut(), &mut |_, _| {}).expect("import").expect("root").cid);
        node.catalog().say_same(&[root, link(&leaf)], Some(crate::same::UNIXFS)).expect("same");
        assert_eq!(node.catalog().lose(leaf.cid().multihash()).expect("lose"), 1);
    }
    let id = b.fetch_blocks(vec![link(&leaf)]).expect("fetch");
    assert_eq!(fetched(&mut a, &mut b, id).await, (0, vec![link(&leaf)]));
}

/// Structure linking to what's served is noticed once, a moment after,
/// for all that's served meanwhile: a want's answered without walking it,
/// and a directory over many blocks wanted one by one, as a mount reads
/// them, is noticed once, not once for each.
#[tokio::test]
async fn whats_served_is_noticed_together_a_moment_after() {
    let (mut a, mut b, blocks) = Box::pin(holding()).await;
    one_user(&mut [&mut a, &mut b]);
    let (root, branch, leaf) = (link(&blocks[0]), link(&blocks[1]), link(&blocks[2]));
    for wanted in [&leaf, &branch] {
        let id = b.fetch_blocks(vec![wanted.clone()]).expect("fetch");
        assert_eq!(fetched(&mut a, &mut b, id).await, (1, vec![]));
    }
    let pending: Vec<&BTreeSet<Vec<u8>>> = a.to_notice.keys.values().collect();
    assert_eq!(pending.len(), 1, "one member, one account");
    assert!(pending.iter().all(|keys| keys.contains(&leaf.multihash().to_bytes()) && keys.contains(&branch.multihash().to_bytes())), "both, together");
    assert!(a.notices.is_empty(), "nothing noticed while answering");
    // Then the root over both is noticed, and b takes it
    assert!(until(&mut [&mut a, &mut b], |n| holds(n[1], &root)).await, "the root, noticed");
}

/// A want for blocks is handled as it comes, ahead of pushes and adverts
/// waiting; a connection's own event after everything waiting, as what
/// came on it came after it; and what waits, in the order it came.
#[test]
fn a_want_for_blocks_goes_ahead_of_what_waits() {
    let mut turns = InTurn::default();
    assert!(turns.came("push", &Turn::Waits).is_empty());
    assert!(turns.came("advert", &Turn::Waits).is_empty());
    assert_eq!(turns.came("want", &Turn::Now), ["want"], "ahead of both");
    assert!(turns.came("notice", &Turn::Waits).is_empty());
    assert_eq!(turns.next(), Some("push"), "then what waited longest");
    assert_eq!(turns.came("closed", &Turn::After), ["advert", "notice", "closed"]);
    assert!(turns.is_empty());
}

/// A node replacing another, as a lone node's is once it joins a mesh,
/// keeps the set of peers online it was told of, emptied, and the repo it
/// served and answered asks from.
#[tokio::test]
async fn a_node_taking_over_keeps_what_was_told_of_the_one_before() {
    let swarm_key = mesh::fresh_swarm_key().expect("key");
    let mut alone = Box::pin(wired_node(swarm_key)).await;
    alone.set_repo(std::path::PathBuf::from("/repo"));
    let online = alone.online();
    online.lock().expect("lock").insert("someone".to_owned());
    let mut joined = Box::pin(wired_node(swarm_key)).await;
    joined.succeed(&alone);
    assert!(std::sync::Arc::ptr_eq(&joined.online(), &online), "the thread told of the alone node's set hears of this one's");
    assert!(online.lock().expect("lock").is_empty());
    assert_eq!(joined.repo.as_deref(), Some(std::path::Path::new("/repo")));
}

/// A trickle whose trims have been slow takes fewer blocks at once, as
/// many as fit in the time it may hold the loop, and the rest later.
#[tokio::test]
async fn a_slow_trims_next_takes_fewer_blocks() {
    let (mut a, mut b, mut c) = Box::pin(three()).await;
    let leaves: Vec<Block> = (0..40u8).map(|i| raw(&[i, 0xd1])).collect();
    let root = cbor(&Ipld::List(leaves.iter().map(|leaf| Ipld::Link(link(leaf))).collect()));
    let blocks: Vec<Block> = leaves.into_iter().chain([root]).collect();
    for node in [&a, &b, &c] {
        for block in &blocks {
            node.catalog().put_block(block, CidVersion::V1).expect("put");
        }
        keep_roots(node, &blocks);
    }
    let audits = [(0, a.audit(2).expect("audit")), (1, b.audit(2).expect("audit")), (2, c.audit(2).expect("audit"))];
    audited(&mut [&mut a, &mut b, &mut c], &audits).await;
    let stored = a.catalog().stored().expect("stored");
    capacity(&mut a, stored.saturating_mul(4));
    // A second a block: as few as may be taken fit in a tenth of one
    a.paces.trim.took(10, Duration::from_secs(10));
    a.trickle(2).expect("trickle").expect("connected");
    let (id, _) = a.trickle_trim.started.expect("a trim");
    let reports = trimmed(&mut [&mut a, &mut b, &mut c], &[(0, id)]).await;
    // Half the spare, half the least used, which may be the same blocks
    assert!((1..=16).contains(&reports[0].considered), "{reports:?}");
}

/// What members took is looked at for what links to it as many blocks at
/// a time as fit in the time it may hold the loop, the rest straight after.
#[tokio::test]
async fn whats_noticed_is_looked_at_a_paced_few_at_a_time() {
    let (mut a, mut b, blocks) = Box::pin(holding()).await;
    one_user(&mut [&mut a, &mut b]);
    let id = b.fetch_blocks(vec![link(&blocks[2])]).expect("fetch");
    assert_eq!(fetched(&mut a, &mut b, id).await, (1, vec![]));
    let pending = a.to_notice.keys.values_mut().next().expect("pending");
    pending.extend((0..39u8).map(|i| raw(&[i, 0xd2]).cid().multihash().to_bytes()));
    a.paces.notice.took(10, Duration::from_secs(10));
    let left = |a: &Node| a.to_notice.keys.values().map(BTreeSet::len).sum::<usize>();
    a.notice_pending().expect("notice");
    assert_eq!(left(&a), 24, "16 looked at");
    assert!(a.to_notice.at.is_some(), "the rest straight after");
    a.notice_pending().expect("notice");
    a.notice_pending().expect("notice");
    assert_eq!((left(&a), a.to_notice.at), (0, None));
}
