//! A volume's superblock: what it takes to bring this node back from that
//! volume alone, should every other disk of it be lost.
//!
//! It's a small dag-cbor file beside what the volume holds, one for each
//! node writing to it, named by its peer ID (in `.superblocks` in a flatfs
//! directory, `<file>.superblocks` beside a database), saying:
//!
//! - the node's key, sealed with the user's passphrase, with the mesh's
//!   swarm key sealed after it;
//! - the user's root key as it's sealed in the repo;
//! - the repo's config, and the volumes the node had, by name and label;
//! - the mesh's members and where they listened, to dial them again.
//!
//! The volume's blocks, and the claims about them that go wherever they're
//! copied (see `Catalog::carry_claims`), are the rest: restoring makes a
//! repo with the config, attaches the volume, catches up with it, and
//! becomes the user again with the passphrase. The node gets a fresh key,
//! certified by the root, so two machines restored from copies of one
//! volume can't both be one node; the old key comes back only when asked,
//! for a machine that's truly gone, and with it the swarm key and the
//! members, so it's in the mesh again as it was.
//!
//! Sealing takes the passphrase, which a daemon never has, so superblocks
//! are written by the commands that ask for it.

use std::collections::BTreeMap;
use std::io;
use std::path::{Path, PathBuf};

use crate::keys::{Cost, Key, Sealed};
use crate::model::Ipld;

/// What a superblock says it is.
const FORMAT: &str = "holokeep-superblock-1";
/// What the node's key is sealed as.
const SEALED_NODE: &str = "node";
/// The directory of them in a flatfs directory.
pub const DIR: &str = ".superblocks";

/// A volume the node had.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VolumeEntry {
    pub name: String,
    pub kind: String,
    pub label: Vec<u8>,
}

/// What a superblock holds, as read.
#[derive(Debug, Clone)]
pub struct Superblock {
    /// The node's peer ID, as it was.
    pub node: String,
    sealed_node: Vec<u8>,
    /// The user's root key, sealed, as each block of it was.
    pub roots: Vec<Vec<u8>>,
    pub config: String,
    pub volumes: Vec<VolumeEntry>,
    /// The main mesh's members, and where each listened.
    pub members: BTreeMap<String, Vec<String>>,
    /// The name of the volume this one's written on, of `volumes`.
    pub this: String,
}

/// What's sealed in a superblock, opened with the passphrase.
pub struct Opened {
    pub node: Key,
    /// The swarm key, in Kubo's `swarm.key` format, if the node was in a
    /// mesh.
    pub swarm: Option<String>,
}

/// Where a volume's superblocks are: in its directory, or beside its file.
pub fn dir_of(volume: &Path) -> PathBuf {
    if volume.is_dir() {
        return volume.join(DIR);
    }
    let mut name = volume.as_os_str().to_owned();
    name.push(".superblocks");
    PathBuf::from(name)
}

/// The nodes a volume has superblocks of, by peer ID.
pub fn nodes_on(volume: &Path) -> io::Result<Vec<String>> {
    let mut nodes = Vec::new();
    match std::fs::read_dir(dir_of(volume)) {
        Ok(entries) => {
            for entry in entries {
                if let Some(name) = entry?.file_name().to_str().filter(|name| !name.contains('.')) {
                    nodes.push(name.to_owned());
                }
            }
        },
        Err(e) if e.kind() == io::ErrorKind::NotFound => {},
        Err(e) => return Err(e),
    }
    nodes.sort();
    Ok(nodes)
}

fn invalid(what: impl Into<String>) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, what.into())
}

impl Superblock {
    /// A superblock for this node, sealing its key and the swarm key with
    /// the passphrase.
    #[allow(clippy::too_many_arguments)]
    pub fn seal(node: &Key, swarm: Option<&str>, passphrase: &[u8], cost: Cost, roots: Vec<Vec<u8>>, config: String, volumes: Vec<VolumeEntry>, members: BTreeMap<String, Vec<String>>) -> io::Result<Self> {
        let sealed = Sealed::seal_with(node, Some(SEALED_NODE), swarm.unwrap_or_default().as_bytes(), passphrase, cost)?;
        Ok(Self { node: crate::keys::peer_id(&node.id()), sealed_node: sealed.block().data().to_vec(), roots, config, volumes, members, this: String::new() })
    }

    /// Open the node's key and the swarm key with the passphrase.
    pub fn open(&self, passphrase: &[u8]) -> io::Result<Opened> {
        let sealed = Sealed::parse(&self.sealed_node).filter(|sealed| sealed.what() == Some(SEALED_NODE)).ok_or_else(|| invalid("a superblock with no node key sealed in it"))?;
        let (node, swarm) = sealed.open_with(passphrase).ok_or_else(|| invalid("that's not the passphrase this superblock was sealed with"))?;
        let swarm = (!swarm.is_empty()).then(|| String::from_utf8(swarm.to_vec())).transpose().map_err(|_| invalid("a swarm key that isn't text"))?;
        Ok(Opened { node, swarm })
    }

    pub fn encode(&self) -> io::Result<Vec<u8>> {
        let text = |s: &str| Ipld::String(s.to_owned());
        let volumes = self.volumes.iter().map(|volume| Ipld::Map(BTreeMap::from([
            ("name".to_owned(), text(&volume.name)),
            ("kind".to_owned(), text(&volume.kind)),
            ("label".to_owned(), Ipld::Bytes(volume.label.clone())),
        ]))).collect();
        let members = self.members.iter().map(|(peer, addrs)| (peer.clone(), Ipld::List(addrs.iter().map(|addr| text(addr)).collect()))).collect();
        let map = BTreeMap::from([
            ("format".to_owned(), text(FORMAT)),
            ("node".to_owned(), text(&self.node)),
            ("sealedNode".to_owned(), Ipld::Bytes(self.sealed_node.clone())),
            ("roots".to_owned(), Ipld::List(self.roots.iter().cloned().map(Ipld::Bytes).collect())),
            ("config".to_owned(), text(&self.config)),
            ("volumes".to_owned(), Ipld::List(volumes)),
            ("members".to_owned(), Ipld::Map(members)),
            ("this".to_owned(), text(&self.this)),
        ]);
        crate::dagcbor::to_vec(&Ipld::Map(map)).map_err(|e| invalid(format!("{e:?}")))
    }

    pub fn decode(data: &[u8]) -> io::Result<Self> {
        let Ok(Ipld::Map(mut map)) = crate::dagcbor::from_slice(data) else {
            return Err(invalid("a superblock that isn't a dag-cbor map"));
        };
        let mut take = |key: &str| map.remove(key).ok_or_else(|| invalid(format!("a superblock with no {key}")));
        let string = |ipld: Ipld| match ipld {
            Ipld::String(s) => Ok(s),
            _ => Err(invalid("a superblock with a field that should be text")),
        };
        let bytes = |ipld: Ipld| match ipld {
            Ipld::Bytes(b) => Ok(b),
            _ => Err(invalid("a superblock with a field that should be bytes")),
        };
        let list = |ipld: Ipld| match ipld {
            Ipld::List(items) => Ok(items),
            _ => Err(invalid("a superblock with a field that should be a list")),
        };
        if string(take("format")?)? != FORMAT {
            return Err(invalid("not a superblock this build can read"));
        }
        let node = string(take("node")?)?;
        let sealed_node = bytes(take("sealedNode")?)?;
        let roots = list(take("roots")?)?.into_iter().map(bytes).collect::<io::Result<_>>()?;
        let config = string(take("config")?)?;
        let mut volumes = Vec::new();
        for volume in list(take("volumes")?)? {
            let Ipld::Map(mut volume) = volume else {
                return Err(invalid("a superblock's volume that isn't a map"));
            };
            let mut field = |key: &str| volume.remove(key).ok_or_else(|| invalid(format!("a superblock's volume with no {key}")));
            volumes.push(VolumeEntry { name: string(field("name")?)?, kind: string(field("kind")?)?, label: bytes(field("label")?)? });
        }
        let Ipld::Map(members) = take("members")? else {
            return Err(invalid("a superblock's members that aren't a map"));
        };
        let members = members.into_iter().map(|(peer, addrs)| Ok((peer, list(addrs)?.into_iter().map(string).collect::<io::Result<_>>()?))).collect::<io::Result<_>>()?;
        let this = string(take("this")?)?;
        Ok(Self { node, sealed_node, roots, config, volumes, members, this })
    }

    /// Write it on a volume, the one named `this`, replacing what's there,
    /// readable only by its owner, as a key file is.
    pub fn write_to(&self, this: &str, volume: &Path) -> io::Result<PathBuf> {
        use std::io::Write as _;
        use std::os::unix::fs::OpenOptionsExt as _;
        let block = Self { this: this.to_owned(), ..self.clone() };
        let dir = dir_of(volume);
        std::fs::create_dir_all(&dir)?;
        let path = dir.join(&self.node);
        let mut temp = path.as_os_str().to_owned();
        temp.push(".new");
        let temp = PathBuf::from(temp);
        let mut file = std::fs::OpenOptions::new().write(true).create(true).truncate(true).mode(0o600).open(&temp)?;
        file.write_all(&block.encode()?)?;
        file.sync_all()?;
        std::fs::rename(&temp, &path)?;
        Ok(path)
    }

    /// Read a volume's superblock: the node's, or the only one there.
    pub fn read_from(volume: &Path, node: Option<&str>) -> io::Result<Self> {
        let nodes = nodes_on(volume)?;
        let node = match (node, nodes.as_slice()) {
            (Some(node), _) => node.to_owned(),
            (None, [only]) => only.clone(),
            (None, []) => return Err(io::Error::new(io::ErrorKind::NotFound, format!("{} has no superblock", volume.display()))),
            (None, _) => return Err(invalid(format!("{} has superblocks of several nodes, so say which: {}", volume.display(), nodes.join(", ")))),
        };
        let path = dir_of(volume).join(node);
        let data = std::fs::read(&path).map_err(|e| io::Error::new(e.kind(), format!("{}: {e}", path.display())))?;
        Self::decode(&data)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_superblock_reads_back_and_opens_only_with_its_passphrase() {
        let node = Key::generate().expect("key");
        let volumes = vec![VolumeEntry { name: "usb".into(), kind: "flatfs".into(), label: vec![1, 2, 3] }];
        let members = BTreeMap::from([("12D3Koo".to_owned(), vec!["/ip4/10.0.0.1/tcp/4011".to_owned()])]);
        let swarm = "/key/swarm/psk/1.0.0/\n/base16/\n00";
        let block = Superblock::seal(&node, Some(swarm), b"correct horse", Cost::NONE, vec![vec![9; 4]], "[node]\n".into(), volumes.clone(), members.clone()).expect("seal");
        let scratch = crate::testutil::Scratch::new("superblock");
        let path = block.write_to("usb", scratch.path()).expect("write");
        assert_eq!(path, scratch.path().join(DIR).join(crate::keys::peer_id(&node.id())));
        let read = Superblock::read_from(scratch.path(), None).expect("read");
        assert_eq!((read.node.as_str(), read.config.as_str(), &read.volumes, &read.members, &read.roots), (crate::keys::peer_id(&node.id()).as_str(), "[node]\n", &volumes, &members, &vec![vec![9; 4]]));
        assert_eq!(read.this, "usb");
        assert!(read.open(b"wrong").is_err());
        let opened = read.open(b"correct horse").expect("open");
        assert_eq!(opened.node.id(), node.id());
        assert_eq!(opened.swarm.as_deref(), Some(swarm));
        // Beside a database file, not in it
        assert_eq!(dir_of(&scratch.path().join("more.db")), scratch.path().join("more.db.superblocks"));
        // Another node's beside it, so which is to be said
        let other = Key::generate().expect("key");
        Superblock::seal(&other, None, b"pass", Cost::NONE, Vec::new(), String::new(), Vec::new(), BTreeMap::new()).expect("seal").write_to("usb", scratch.path()).expect("write");
        assert!(Superblock::read_from(scratch.path(), None).is_err());
        let theirs = Superblock::read_from(scratch.path(), Some(&crate::keys::peer_id(&other.id()))).expect("read");
        assert!(theirs.open(b"pass").expect("open").swarm.is_none());
    }
}
