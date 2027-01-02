//! The private mesh: the nodes of a repository, linked by libp2p. See
//! the wiki's Mesh page; `docs/design.md` says why it's this way.

// A node runs on one thread, with the catalog's database, which isn't
// `Send`; so are the futures which use them
#![allow(clippy::future_not_send)]

pub mod amino;
pub mod bitswap;
pub mod blocks;
pub mod check;
pub mod clients;
pub mod clock;
pub mod collect;
pub mod credit;
pub mod durability;
pub mod grants;
pub mod hosts;
pub mod local;
pub mod mesh;
pub mod node;
pub mod pace;
pub mod presence;
pub mod quic;
pub mod serve;
pub mod structure;
pub mod thin;
pub mod traffic;
pub mod trim;
pub mod daemon;
pub mod door;
