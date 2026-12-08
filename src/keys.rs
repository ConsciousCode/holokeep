//! Keys: who may say what.
//!
//! A user is a root key, which signs nothing but certificates: a `device`
//! claim, signed by the root, says a node's key acts for the user, and a
//! tomb of it, signed by the root, says it no longer does. Devices sign
//! everything else. A key is named by a CID, as libp2p names peers: an
//! identity multihash of its public key, protobuf-encoded, under the
//! `libp2p-key` codec, so a node's key and its peer ID are one.
//!
//! A node's secret is kept as libp2p keeps it, a protobuf-encoded ed25519
//! keypair, readable only by its owner. The user's root key is kept on no
//! machine: it's sealed with the user's passphrase, as a block the mesh
//! keeps like any other (see `Sealed`), and opened only to certify or
//! revoke a device. A device that's stolen has no more of the root than
//! anyone else.

use std::fs;
use std::io::{self, Write};
use std::os::unix::fs::OpenOptionsExt;
use std::path::Path;

use std::collections::BTreeMap;

use chacha20poly1305::aead::{Aead, Payload};
use chacha20poly1305::{KeyInit, XChaCha20Poly1305};
use ed25519_dalek::{Signature, Signer, SigningKey, Verifier, VerifyingKey};
use zeroize::Zeroizing;

use crate::block::{Block, IDENTITY};
use crate::cid::{AnyCid, BaseCid, CidRef, Cidv1, Cidv1Spec, DAG_CBOR_CODEC, LIBP2P_KEY_CODEC};
use crate::model::{Ipld, Link};
use crate::multihash::{Multihash, MultihashFunc};

/// This node's key, as libp2p keeps it.
pub const NODE_KEY: &str = "node.key";
/// Where a user's root key was kept, unsealed, before it was sealed.
pub const USER_KEY: &str = "user.key";

/// A public key's protobuf encoding: type ed25519, then 32 bytes.
const PUBLIC_PREFIX: [u8; 4] = [0x08, 0x01, 0x12, 0x20];
/// A keypair's: type ed25519, then the secret and public halves.
const SECRET_PREFIX: [u8; 4] = [0x08, 0x01, 0x12, 0x40];

/// A key which can sign.
#[derive(Clone)]
pub struct Key(SigningKey);

impl std::fmt::Debug for Key {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "Key({})", self.id())
    }
}

impl Key {
    /// A new random key.
    pub fn generate() -> io::Result<Self> {
        let mut secret = [0u8; 32];
        getrandom::getrandom(&mut secret).map_err(io::Error::other)?;
        Ok(Self(SigningKey::from_bytes(&secret)))
    }

    /// The key from a 32-byte seed, as derived ones are.
    pub fn from_seed(seed: &[u8; 32]) -> Self {
        Self(SigningKey::from_bytes(seed))
    }

    /// The key as libp2p encodes a keypair.
    pub fn to_protobuf(&self) -> Vec<u8> {
        [&SECRET_PREFIX[..], &self.0.to_keypair_bytes()].concat()
    }

    /// A key libp2p encoded, if it's an ed25519 keypair.
    pub fn from_protobuf(bytes: &[u8]) -> Option<Self> {
        let pair: &[u8; 64] = bytes.strip_prefix(&SECRET_PREFIX)?.try_into().ok()?;
        SigningKey::from_keypair_bytes(pair).ok().map(Self)
    }

    /// The key's name.
    pub fn id(&self) -> Link {
        id_of(&self.0.verifying_key())
    }

    pub fn sign(&self, message: &[u8]) -> Vec<u8> {
        self.0.sign(message).to_bytes().to_vec()
    }

    /// The key in a file, made there if there's none yet.
    pub fn load_or_make(path: &Path) -> io::Result<Self> {
        if let Some(key) = Self::load(path)? {
            return Ok(key);
        }
        let key = Self::generate()?;
        key.save(path)?;
        Ok(key)
    }

    /// The key in a file, if there is one.
    pub fn load(path: &Path) -> io::Result<Option<Self>> {
        match fs::read(path) {
            Ok(bytes) => Self::from_protobuf(&bytes)
                .map(Some)
                .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidData, format!("{}: not an ed25519 key", path.display()))),
            Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(None),
            Err(e) => Err(e),
        }
    }

    /// Keep the key in a file readable only by its owner, replacing what's
    /// there.
    pub fn save(&self, path: &Path) -> io::Result<()> {
        if let Some(dir) = path.parent() {
            crate::private::make_dir(dir)?;
        }
        let temp = path.with_extension("new");
        let mut file = fs::OpenOptions::new().write(true).create(true).truncate(true).mode(0o600).open(&temp)?;
        file.write_all(&self.to_protobuf())?;
        file.sync_all()?;
        fs::rename(&temp, path)
    }
}

/// The key a repo signs with for one of the host's accounts.
///
/// It's one of the account's own in `accounts/`, made the first time it's
/// needed; for its owner, the node's, till `hk device split` gives them
/// one of their own there (see `own_key`).
pub fn account_key(repo: &Path, uid: u32) -> io::Result<Key> {
    let own = own_key(repo, uid);
    if uid == rustix::process::getuid().as_raw() && !own.exists() {
        return Key::load_or_make(&repo.join(NODE_KEY));
    }
    Key::load_or_make(&own)
}

/// Where an account's own device key is kept: in `accounts/`, by uid.
pub fn own_key(repo: &Path, uid: u32) -> std::path::PathBuf {
    repo.join("accounts").join(format!("{uid}.key"))
}

/// A public key's name.
fn id_of(key: &VerifyingKey) -> Link {
    let encoded = [&PUBLIC_PREFIX[..], key.as_bytes()].concat();
    // 36 bytes, more than fit inline
    let hash = Multihash::new(IDENTITY, crate::multihash::Spill::Heap(encoded.into()));
    AnyCid::V1(Cidv1::new(LIBP2P_KEY_CODEC, hash))
}

/// A key's hidden name, which says nothing of it till the key's shown.
///
/// It's the sha2-256 of its public key, protobuf-encoded, under the
/// `libp2p-key` codec, as libp2p names keys too long to inline; shown, the
/// key it names is that one alone, of the type the encoding says.
pub fn hidden(id: &Link) -> Option<Link> {
    (id.codec() == LIBP2P_KEY_CODEC && id.hashcode() == IDENTITY).then_some(())?;
    let block = Block::hash(Cidv1Spec::new(LIBP2P_KEY_CODEC, MultihashFunc::Sha2_256), id.digest_ref().to_vec().into());
    Some(AnyCid::V1(block.cid().clone()))
}

/// The name of the user whose first event is this claim (see
/// `claim::User`): its multihash under the `libp2p-key` codec, written as
/// a key's name, as a peer ID, wherever a user's is.
pub fn user_name(event: &Link) -> Link {
    let hash = event.multihash();
    AnyCid::V1(Cidv1::new(LIBP2P_KEY_CODEC, Multihash::new(hash.code(), crate::multihash::Spill::Heap(hash.digest_ref().to_vec().into()))))
}

/// A user's name or a key's from a peer ID: a key, or a user named by
/// their first event (see `user_name`).
pub fn user_from_peer_id(peer: &str) -> Option<Link> {
    from_peer_id(peer).or_else(|| {
        let (_, multihash) = multibase::decode(format!("z{peer}")).ok()?;
        let hash = Multihash::<Vec<u8>>::decode(&multihash).ok()?;
        (hash.code() == MultihashFunc::Sha2_256.value())
            .then(|| AnyCid::V1(Cidv1::new(LIBP2P_KEY_CODEC, Multihash::new(hash.code(), crate::multihash::Spill::Heap(hash.into_digest().into())))))
    })
}

/// Whether a CID names a user: a key, or a user named by their first event
/// (see `user_name`), as a key's hidden name is written.
pub fn is_user(id: &Link) -> bool {
    is_key(id) || is_hidden(id)
}

/// Whether a CID is a key's hidden name (see `hidden`).
pub fn is_hidden(id: &Link) -> bool {
    id.codec() == LIBP2P_KEY_CODEC && id.hashcode() == MultihashFunc::Sha2_256.value()
}

/// The public key a name is, if it's one.
fn public(id: &Link) -> Option<VerifyingKey> {
    (id.codec() == LIBP2P_KEY_CODEC && id.hashcode() == IDENTITY).then_some(())?;
    let bytes: &[u8; 32] = id.digest_ref().strip_prefix(&PUBLIC_PREFIX)?.try_into().ok()?;
    VerifyingKey::from_bytes(bytes).ok()
}

/// A key's name as a libp2p peer ID: its multihash, in base58.
pub fn peer_id(id: &Link) -> String {
    let encoded = multibase::encode(multibase::Base::Base58Btc, id.multihash().to_bytes());
    encoded.strip_prefix('z').map_or_else(|| encoded.clone(), str::to_owned)
}

/// The key a peer ID names, if it's an ed25519 key's.
pub fn from_peer_id(peer: &str) -> Option<Link> {
    let (_, multihash) = multibase::decode(format!("z{peer}")).ok()?;
    Some(Multihash::<Vec<u8>>::decode(&multihash).ok()?)
        .map(|hash| AnyCid::V1(Cidv1::new(LIBP2P_KEY_CODEC, Multihash::new(hash.code(), crate::multihash::Spill::Heap(hash.into_digest().into())))))
        .filter(is_key)
}

/// Whether a CID names a key.
pub fn is_key(id: &Link) -> bool {
    public(id).is_some()
}

/// Whether `signature` is the named key's of `message`.
pub fn verify(id: &Link, message: &[u8], signature: &[u8]) -> bool {
    let (Some(key), Ok(signature)) = (public(id), Signature::from_slice(signature)) else {
        return false;
    };
    key.verify(message, &signature).is_ok()
}

/// What a sealed key says it is when it's the one to succeed a root key
/// (see `claim::User`), sealed with a recovery code.
pub const NEXT: &str = "next";

/// A new recovery code: 160 random bits, as 32 letters and digits in eight
/// groups of four, for a person to write down.
pub fn recovery_code() -> io::Result<Zeroizing<String>> {
    let bytes = Zeroizing::new(random::<20>()?);
    let encoded = Zeroizing::new(multibase::Base::Base32Lower.encode(bytes.as_ref()));
    let groups: Vec<&str> = encoded.as_bytes().chunks(4).filter_map(|group| std::str::from_utf8(group).ok()).collect();
    Ok(Zeroizing::new(groups.join("-")))
}

/// A recovery code as it's sealed with: as written, but for case, spaces
/// and dashes.
pub fn recovery_secret(code: &str) -> Zeroizing<String> {
    Zeroizing::new(code.chars().filter(|c| !c.is_whitespace() && *c != '-').map(|c| c.to_ascii_lowercase()).collect())
}

/// How costly a passphrase is to guess at: argon2id's memory, in KiB,
/// its passes, and its lanes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Cost {
    pub memory: u32,
    pub passes: u32,
    pub lanes: u32,
}

impl Cost {
    /// RFC 9106's second recommendation: 64 MiB, three passes, four lanes.
    pub const RECOMMENDED: Self = Self { memory: 64 * 1024, passes: 3, lanes: 4 };
    /// As cheap as argon2id goes, for tests: no protection at all.
    pub const NONE: Self = Self { memory: 8, passes: 1, lanes: 1 };
}

/// A key sealed with a passphrase: a block anyone may hold, which only
/// someone with the passphrase can open.
///
/// The key's name is bound to it, so it opens only as the key it says: its
/// name, or its hidden name, for a key not to be shown till it's used (see
/// `hidden`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Sealed {
    key: Link,
    /// What else it seals besides a key, if anything: `vault`, a vault's
    /// key and its secret.
    what: Option<String>,
    cost: Cost,
    salt: Vec<u8>,
    nonce: [u8; 24],
    ciphertext: Vec<u8>,
}

const KDF: &str = "argon2id";
const CIPHER: &str = "xchacha20poly1305";

/// A passphrase stretched into a key to seal with.
fn stretch(passphrase: &[u8], salt: &[u8], cost: Cost) -> Option<Zeroizing<[u8; 32]>> {
    let params = argon2::Params::new(cost.memory, cost.passes, cost.lanes, Some(32)).ok()?;
    let mut key = Zeroizing::new([0u8; 32]);
    argon2::Argon2::new(argon2::Algorithm::Argon2id, argon2::Version::V0x13, params)
        .hash_password_into(passphrase, salt, key.as_mut())
        .ok()?;
    Some(key)
}

fn random<const N: usize>() -> io::Result<[u8; N]> {
    let mut bytes = [0u8; N];
    getrandom::getrandom(&mut bytes).map_err(io::Error::other)?;
    Ok(bytes)
}

impl Sealed {
    /// Seal a key with a passphrase, at a cost to anyone guessing it.
    pub fn seal(key: &Key, passphrase: &[u8], cost: Cost) -> io::Result<Self> {
        Self::seal_with(key, None, &[], passphrase, cost)
    }

    /// Seal a key, and more after it, saying what it is.
    pub fn seal_with(key: &Key, what: Option<&str>, more: &[u8], passphrase: &[u8], cost: Cost) -> io::Result<Self> {
        Self::seal_as(key, key.id(), what, more, passphrase, cost)
    }

    /// Seal a key by its hidden name, saying what it is.
    pub fn seal_hidden(key: &Key, what: &str, passphrase: &[u8], cost: Cost) -> io::Result<Self> {
        let id = hidden(&key.id()).ok_or_else(|| io::Error::other("a key with no hidden name"))?;
        Self::seal_as(key, id, Some(what), &[], passphrase, cost)
    }

    fn seal_as(key: &Key, id: Link, what: Option<&str>, more: &[u8], passphrase: &[u8], cost: Cost) -> io::Result<Self> {
        let salt = random::<16>()?.to_vec();
        let nonce = random::<24>()?;
        let secret = stretch(passphrase, &salt, cost).ok_or_else(|| io::Error::other("argon2id won't take that cost"))?;
        let cipher = XChaCha20Poly1305::new_from_slice(secret.as_ref()).map_err(io::Error::other)?;
        let what = what.map(str::to_owned);
        let plain = Zeroizing::new([key.to_protobuf().as_slice(), more].concat());
        let ciphertext = cipher
            .encrypt(&nonce.into(), Payload { msg: &plain, aad: &Self::bound(&id, what.as_deref()) })
            .map_err(|_| io::Error::other("sealing failed"))?;
        Ok(Self { key: id, what, cost, salt, nonce, ciphertext })
    }

    /// What the ciphertext is bound to: the key's name, and what it says
    /// it is.
    fn bound(key: &Link, what: Option<&str>) -> Vec<u8> {
        let mut bound = key.to_bytes();
        if let Some(what) = what {
            bound.push(0);
            bound.extend_from_slice(what.as_bytes());
        }
        bound
    }

    /// The key, if the passphrase is the one it was sealed with and it
    /// seals a key alone.
    pub fn open(&self, passphrase: &[u8]) -> Option<Key> {
        self.what.is_none().then_some(())?;
        self.open_with(passphrase).filter(|(_, more)| more.is_empty()).map(|(key, _)| key)
    }

    /// The key and what's sealed after it, if the passphrase is the one it
    /// was sealed with.
    pub fn open_with(&self, passphrase: &[u8]) -> Option<(Key, Zeroizing<Vec<u8>>)> {
        let secret = stretch(passphrase, &self.salt, self.cost)?;
        let cipher = XChaCha20Poly1305::new_from_slice(secret.as_ref()).ok()?;
        let aad = Self::bound(&self.key, self.what.as_deref());
        let plain = Zeroizing::new(cipher.decrypt(&self.nonce.into(), Payload { msg: &self.ciphertext, aad: &aad }).ok()?);
        let (pair, more) = (plain.get(..SECRET_PREFIX.len().saturating_add(64))?, plain.get(SECRET_PREFIX.len().saturating_add(64)..)?);
        Key::from_protobuf(pair)
            .filter(|key| key.id() == self.key || hidden(&key.id()).as_ref() == Some(&self.key))
            .map(|key| (key, Zeroizing::new(more.to_vec())))
    }

    /// Which key it is, by its name or its hidden name.
    pub const fn key(&self) -> &Link {
        &self.key
    }

    /// What else it seals, if anything.
    pub fn what(&self) -> Option<&str> {
        self.what.as_deref()
    }

    fn to_ipld(&self) -> Ipld {
        let mut map = BTreeMap::from([
            ("cipher".to_owned(), Ipld::String(CIPHER.to_owned())),
            ("kdf".to_owned(), Ipld::String(KDF.to_owned())),
            ("key".to_owned(), Ipld::Link(self.key.clone())),
            ("lanes".to_owned(), Ipld::Integer(self.cost.lanes.into())),
            ("memory".to_owned(), Ipld::Integer(self.cost.memory.into())),
            ("nonce".to_owned(), Ipld::Bytes(self.nonce.to_vec())),
            ("passes".to_owned(), Ipld::Integer(self.cost.passes.into())),
            ("salt".to_owned(), Ipld::Bytes(self.salt.clone())),
            ("sealed".to_owned(), Ipld::Bytes(self.ciphertext.clone())),
        ]);
        if let Some(what) = &self.what {
            map.insert("what".to_owned(), Ipld::String(what.clone()));
        }
        Ipld::Map(map)
    }

    /// The sealed key as a dag-cbor block.
    pub fn block(&self) -> Block {
        let data = crate::dagcbor::to_vec(&self.to_ipld()).unwrap_or_default();
        Block::hash(Cidv1Spec::new(DAG_CBOR_CODEC, MultihashFunc::Sha2_256), data.into())
    }

    /// The sealed key a dag-cbor block is, if it's one.
    pub fn parse(data: &[u8]) -> Option<Self> {
        let Ipld::Map(mut map) = crate::dagcbor::from_slice(data).ok()? else {
            return None;
        };
        let mut take = |name: &str| map.remove(name);
        let integer = |value: Option<Ipld>| match value {
            Some(Ipld::Integer(n)) => u32::try_from(n).ok(),
            _ => None,
        };
        let bytes = |value: Option<Ipld>| match value {
            Some(Ipld::Bytes(bytes)) => Some(bytes),
            _ => None,
        };
        let (Some(Ipld::String(kdf)), Some(Ipld::String(cipher)), Some(Ipld::Link(key))) = (take("kdf"), take("cipher"), take("key")) else {
            return None;
        };
        (kdf == KDF && cipher == CIPHER && (is_key(&key) || is_hidden(&key))).then_some(())?;
        let cost = Cost { memory: integer(take("memory"))?, passes: integer(take("passes"))?, lanes: integer(take("lanes"))? };
        let (salt, nonce, ciphertext) = (bytes(take("salt"))?, bytes(take("nonce"))?, bytes(take("sealed"))?);
        let what = match take("what") {
            None => None,
            Some(Ipld::String(what)) => Some(what),
            Some(_) => return None,
        };
        let sealed = Self { key, what, cost, salt, nonce: nonce.as_slice().try_into().ok()?, ciphertext };
        map.is_empty().then_some(sealed)
    }
}

#[cfg(test)]
mod tests {
    use std::os::unix::fs::PermissionsExt;

    use super::*;

    #[test]
    fn signatures_check_out_only_for_their_key_and_message() {
        let key = Key::generate().unwrap();
        let other = Key::generate().unwrap();
        let signature = key.sign(b"keep this");
        assert!(verify(&key.id(), b"keep this", &signature));
        assert!(!verify(&key.id(), b"keep that", &signature));
        assert!(!verify(&other.id(), b"keep this", &signature));
        assert!(!verify(&key.id(), b"keep this", &signature[1..]));
    }

    #[test]
    fn keys_round_trip_through_files() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join(NODE_KEY);
        assert!(Key::load(&path).unwrap().is_none());
        let key = Key::load_or_make(&path).unwrap();
        assert_eq!(Key::load_or_make(&path).unwrap().id(), key.id());
        assert!(is_key(&key.id()));
        assert!(!is_key(&crate::claim::tag("not a key").unwrap()));
        assert_eq!(fs::metadata(&path).unwrap().permissions().mode() & 0o777, 0o600);
    }

    #[test]
    fn a_sealed_key_opens_only_with_its_passphrase() {
        let key = Key::generate().unwrap();
        let sealed = Sealed::seal(&key, b"correct horse", Cost::NONE).unwrap();
        let block = sealed.block();
        let parsed = Sealed::parse(block.data()).unwrap();
        assert_eq!(parsed, sealed);
        assert_eq!(parsed.open(b"correct horse").map(|key| key.id()), Some(key.id()));
        assert!(parsed.open(b"battery staple").is_none());
        // Bound to the key it says it is
        let other = Key::generate().unwrap();
        let swapped = Sealed { key: other.id(), ..sealed };
        assert!(swapped.open(b"correct horse").is_none());
        // More after the key, and saying so, which it's bound to
        let vault = Sealed::seal_with(&key, Some("vault"), &[7; 32], b"correct horse", Cost::NONE).unwrap();
        let parsed = Sealed::parse(vault.block().data()).unwrap();
        assert_eq!(parsed.what(), Some("vault"));
        assert!(parsed.open(b"correct horse").is_none(), "not a key alone");
        let (opened, more) = parsed.open_with(b"correct horse").unwrap();
        assert_eq!((opened.id(), more.as_slice()), (key.id(), &[7u8; 32][..]));
        assert!(Sealed { what: Some("other".into()), ..parsed }.open_with(b"correct horse").is_none());
        // By its hidden name, which it opens as and says nothing more of
        let hidden_name = hidden(&key.id()).unwrap();
        assert!(is_hidden(&hidden_name) && !is_key(&hidden_name) && !is_hidden(&key.id()));
        assert_ne!(hidden(&other.id()), Some(hidden_name.clone()));
        let hid = Sealed::parse(Sealed::seal_hidden(&key, "next", b"code", Cost::NONE).unwrap().block().data()).unwrap();
        assert_eq!(hid.key(), &hidden_name);
        assert_eq!(hid.open_with(b"code").map(|(opened, _)| opened.id()), Some(key.id()));
        assert!(!hid.block().data().windows(32).any(|window| key.id().digest_ref().ends_with(window)), "the key's not in it");
        assert!(Sealed { key: hidden(&other.id()).unwrap(), ..hid }.open_with(b"code").is_none());
        assert!(Sealed::parse(crate::claim::Claim::Tomb(crate::claim::Tomb::new([key.id()]).unwrap()).block().data()).is_none());
    }

    #[test]
    fn a_recovery_code_is_eight_groups_written_however() {
        let code = recovery_code().unwrap();
        let groups: Vec<&str> = code.split('-').collect();
        assert_eq!(groups.len(), 8);
        assert!(groups.iter().all(|group| group.len() == 4 && group.chars().all(|c| c.is_ascii_lowercase() || ('2'..='7').contains(&c))), "{}", *code);
        assert_ne!(*recovery_code().unwrap(), *code);
        let secret = recovery_secret(&code);
        assert_eq!(secret.len(), 32);
        assert_eq!(*recovery_secret(&format!(" {} ", code.to_uppercase().replace('-', " "))), *secret);
    }

    #[cfg(feature = "net")]
    #[test]
    fn keys_are_libp2p_keys() {
        let key = Key::generate().unwrap();
        let pair = libp2p::identity::Keypair::from_protobuf_encoding(&key.to_protobuf()).unwrap();
        assert_eq!(pair.public().to_peer_id().to_bytes(), key.id().multihash().to_bytes());
        let peer = pair.public().to_peer_id().to_string();
        assert_eq!(peer_id(&key.id()), peer);
        assert_eq!(from_peer_id(&peer), Some(key.id()));
        assert_eq!(from_peer_id("not a peer"), None);
        let back = Key::from_protobuf(&pair.to_protobuf_encoding().unwrap()).unwrap();
        assert_eq!(back.id(), key.id());
    }
}
