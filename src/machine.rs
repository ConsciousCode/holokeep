//! Machines of the mesh, by name, and what each serves of its own.
//!
//! A machine that serves something of its own, as its shell, keeps a
//! *machine anchor*: a directory naming each thing, a mount point of the
//! anchor that is it (`shell`, and `tunnel`). Both anchors are derived
//! from the machine's device key, as a user's root anchor is from theirs,
//! so anyone who knows the machine finds them, no claim need say which
//! they are, and there's only ever one of each. Only the machine sets
//! them; it's the shell's serve claim, naming it, that lets it serve.
//!
//! Machines go by the names name claims give their keys (see `hk
//! device`). A name two machines share, or one that won't do as a file's,
//! is said as the machine's peer ID instead. The mount shows each machine
//! that keeps an anchor in `machines/`, by name, and `hk shell <name>`
//! opens `machines/<name>/shell`.

use crate::cid::CidRef as _;
use crate::model::Link;
use crate::store::overlay::Marks;
use crate::store::{Catalog, Error, Result};

/// What the machine's shell is called in its machine anchor, and the
/// service that serves it.
pub const SHELL: &str = "shell";
/// What tunnels to the machine's own ports are called there, and the
/// service.
pub const TUNNEL: &str = "tunnel";
/// What a machine serves itself, each named so in its machine anchor, as
/// its service, and as its grant (`/serve/<name>`).
pub const OWN: [&str; 2] = [SHELL, TUNNEL];

/// A machine's anchor for `what`, from its device key: its machine anchor
/// for "", else the anchor of what it serves by that name.
pub fn anchor(key: &Link, what: &str) -> std::io::Result<Link> {
    use sha2::Digest as _;
    let hash = sha2::Sha256::new().chain_update(b"holokeep machine anchor\0").chain_update(key.to_bytes()).chain_update(b"\0").chain_update(what.as_bytes()).finalize();
    crate::claim::anchor_of(hash.first_chunk::<16>().copied().unwrap_or_default())
}

/// A device key's node, as a serve claim names it: its peer ID's bytes.
pub fn node_of(key: &Link) -> Vec<u8> {
    key.multihash().to_bytes()
}

/// Whether a name will do as one directory entry's.
fn fit_name(name: &str) -> bool {
    !name.is_empty() && name != "." && name != ".." && !name.contains(['/', '\0'])
}

/// Every machine this account knows of by its device certificate, by the
/// name it goes by here, sorted by it: its name, unless another shares it
/// or it won't do as a file's, else its peer ID.
///
/// A revoked device is none of them, whatever it was called: revoking
/// takes away every anchor it served. A machine its user's device was
/// split from (`hk device split`) is no device either, but serves what it
/// served, and is one still.
pub fn known(catalog: &Catalog) -> Result<Vec<(String, Link)>> {
    let mut revoked = std::collections::HashSet::new();
    for (key, ok) in catalog.devices()? {
        let serving = match catalog.claims() {
            Some(claims) => !claims.served_by(&node_of(&key))?.is_empty(),
            None => false,
        };
        if !ok && !serving {
            revoked.insert(key.to_bytes());
        }
    }
    let mut named = catalog.device_names()?;
    named.retain(|(key, _)| !revoked.contains(&key.to_bytes()));
    let mut known: Vec<(String, Link)> = named
        .iter()
        .map(|(key, name)| {
            let shared = named.iter().filter(|(_, other)| other == name).count() > 1;
            let name = if fit_name(name) && !shared { name.clone() } else { crate::keys::peer_id(key) };
            (name, key.clone())
        })
        .collect();
    known.sort_by(|(a, a_key), (b, b_key)| a.cmp(b).then_with(|| a_key.to_bytes().cmp(&b_key.to_bytes())));
    known.dedup();
    Ok(known)
}

/// A machine's device key, by the name it goes by here or its peer ID.
pub fn named(catalog: &Catalog, name: &str) -> Result<Option<Link>> {
    Ok(known(catalog)?.into_iter().find(|(called, key)| called == name || crate::keys::peer_id(key) == name).map(|(_, key)| key))
}

/// The machines that keep a machine anchor, by name, and those anchors.
pub fn anchors(catalog: &Catalog) -> Result<Vec<(String, Link)>> {
    let mut found = Vec::new();
    for (name, key) in known(catalog)? {
        let machine = anchor(&key, "")?;
        if catalog.anchor_value(&machine)?.is_some() {
            found.push((name, machine));
        }
    }
    Ok(found)
}

/// Name this machine's key, and the acting account's own, if never named.
///
/// The machine's goes by its hostname, and the key the account signs with
/// here, if it's another (see `hk device split`), by `<login>@<hostname>`.
/// Once a key's named, renamed or unnamed, that's that. Returns the names
/// given.
pub fn name_own(catalog: &Catalog, machine: &Link, hostname: &str, login: &str) -> Result<Vec<String>> {
    let Some(claims) = catalog.claims() else {
        return Ok(Vec::new());
    };
    let device = catalog.signer().map(crate::keys::Key::id).filter(|device| device != machine);
    let due = std::iter::once((machine.clone(), hostname.to_owned())).chain(device.map(|device| (device, format!("{login}@{hostname}"))));
    let mut given = Vec::new();
    for (key, name) in due {
        if claims.naming(&key)?.1.is_none() && crate::claim::Name::new([key.clone()], &name).is_some() {
            catalog.name_device(&key, &name)?;
            given.push(name);
        }
    }
    Ok(given)
}

/// What keys are called in listings for someone to read.
///
/// Each goes by its name, but for a name two share and a revoked key's,
/// which might pass for another; those, and keys never named, go by the
/// end of their peer IDs. Names are labels only: nothing's let in by one.
pub struct Called {
    names: std::collections::HashMap<Vec<u8>, String>,
}

impl Called {
    /// The names that count here, for keys that aren't revoked, or are of
    /// `machines`, which a device was split from and serve still.
    pub fn of(catalog: &Catalog, machines: &[Link]) -> Result<Self> {
        let revoked: std::collections::HashSet<Vec<u8>> = catalog.devices()?.into_iter().filter(|(key, ok)| !ok && !machines.contains(key)).map(|(key, _)| key.to_bytes()).collect();
        let given = catalog.device_names()?;
        let names = given.iter()
            .filter(|(key, name)| !revoked.contains(&key.to_bytes()) && given.iter().filter(|(_, other)| other == name).count() == 1)
            .map(|(key, name)| (key.to_bytes(), name.clone()))
            .collect();
        Ok(Self { names })
    }

    /// What a key's called.
    pub fn one(&self, key: &Link) -> String {
        self.names.get(&key.to_bytes()).cloned().unwrap_or_else(|| {
            let id = crate::keys::peer_id(key);
            id.get(id.len().saturating_sub(crate::store::short::LEN)..).unwrap_or(&id).to_owned()
        })
    }

    /// What these keys, signing together, are called: a machine's name
    /// is left out beside its account's, `<login>@<machine>`.
    pub fn all(&self, keys: &[Link]) -> String {
        let called: Vec<String> = keys.iter().map(|key| self.one(key)).collect();
        let mut shown: Vec<&String> = called.iter().filter(|name| !called.iter().any(|other| other.ends_with(&format!("@{name}")))).collect();
        shown.dedup();
        shown.into_iter().map(String::as_str).collect::<Vec<_>>().join(",")
    }
}

/// Keep something this machine serves itself, `what` (`shell` or
/// `tunnel`), and return its anchor.
///
/// `key` is the machine's device key. Its anchor's served by it as
/// `what`, and its machine anchor names that. Nothing's said again that's
/// said already.
pub fn keep(catalog: &mut Catalog, key: &Link, what: &str) -> Result<Link> {
    let node = node_of(key);
    let shell = anchor(key, what)?;
    if !catalog.serving(&shell)?.is_some_and(|serve| serve.node() == node.as_slice() && serve.service() == what) {
        catalog.serve_anchor(&shell, &node, what, false)?;
    }
    let machine = anchor(key, "")?;
    let link = crate::dag::symlink_node(format!("/anchors/{shell}").as_bytes(), catalog)?;
    let point: Link = link.cid.into();
    let value = catalog.anchor_value(&machine)?;
    let named = match &value {
        Some(dir) => crate::export::list(catalog, dir).map_err(|e| Error::User(format!("{machine}: {e}")))?.into_iter().any(|entry| entry.name == what.as_bytes() && entry.cid == point),
        None => false,
    };
    if !named {
        let marks = Marks::from([(std::path::PathBuf::from(what), Some((point, link.tsize)))]);
        let now = catalog.edit_value(value, &marks)?;
        catalog.set_anchor(&machine, &now)?;
    }
    Ok(shell)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testutil::Scratch;

    #[test]
    fn a_machine_keeps_one_shell_named_in_its_anchor() {
        let scratch = Scratch::new("machine");
        let mut catalog = Catalog::open_repo(&scratch.path().join("repo")).expect("catalog");
        let key = crate::keys::Key::generate().expect("key").id();
        let shell = keep(&mut catalog, &key, SHELL).expect("keep");
        assert_eq!(shell, anchor(&key, SHELL).expect("anchor"), "the same anchor whoever works it out");
        let serving = catalog.serving(&shell).expect("serving").expect("served");
        assert_eq!((serving.node(), serving.service()), (node_of(&key).as_slice(), SHELL));
        let machine = anchor(&key, "").expect("anchor");
        let was = catalog.anchor_value(&machine).expect("value").expect("set");
        let found = crate::fs::find(&catalog, &std::path::Path::new("anchors").join(machine.to_string()).join(SHELL)).expect("find");
        assert_eq!(crate::fs::mount_point(&catalog, &found.at.expect("there")).expect("point"), Some(shell.clone()));
        // Kept again, nothing's said again
        assert_eq!(keep(&mut catalog, &key, SHELL).expect("keep"), shell);
        assert_eq!(catalog.anchor_value(&machine).expect("value"), Some(was));
        assert_eq!(catalog.claims().expect("claims").serves(shell.multihash()).expect("serves").len(), 1);
        assert_ne!(anchor(&crate::keys::Key::generate().expect("key").id(), SHELL).expect("anchor"), shell, "another machine's is another");
        // Tunnels, named beside it
        let tunnel = keep(&mut catalog, &key, TUNNEL).expect("keep");
        assert_ne!(tunnel, shell);
        for (what, anchor) in [(SHELL, &shell), (TUNNEL, &tunnel)] {
            let found = crate::fs::find(&catalog, &std::path::Path::new("anchors").join(machine.to_string()).join(what)).expect("find");
            assert_eq!(crate::fs::mount_point(&catalog, &found.at.expect("there")).expect("point").as_ref(), Some(anchor), "{what}");
        }
    }

    #[test]
    fn machines_go_by_their_names_unless_shared() {
        let scratch = Scratch::new("machine-names");
        let mut catalog = Catalog::open_repo(&scratch.path().join("repo")).expect("catalog");
        let [theseus, miny, other] = [(); 3].map(|()| crate::keys::Key::generate().expect("key").id());
        catalog.name_device(&theseus, "theseus").expect("name");
        catalog.name_device(&miny, "miny").expect("name");
        let shell = keep(&mut catalog, &theseus, SHELL).expect("keep");
        assert_eq!(named(&catalog, "theseus").expect("named"), Some(theseus.clone()));
        assert_eq!(named(&catalog, &crate::keys::peer_id(&theseus)).expect("named"), Some(theseus.clone()), "or by peer ID");
        assert_eq!(anchors(&catalog).expect("anchors"), [("theseus".to_owned(), anchor(&theseus, "").expect("anchor"))], "miny keeps none");
        let found = crate::fs::find(&catalog, std::path::Path::new("machines/theseus/shell")).expect("find");
        assert_eq!(crate::fs::mount_point(&catalog, &found.at.expect("there")).expect("point"), Some(shell));
        // Two of one name go by their peer IDs
        catalog.name_device(&other, "theseus").expect("name");
        assert_eq!(named(&catalog, "theseus").expect("named"), None);
        let names: Vec<String> = known(&catalog).expect("known").into_iter().map(|(name, _)| name).collect();
        assert!(names.contains(&crate::keys::peer_id(&theseus)) && names.contains(&"miny".to_owned()), "{names:?}");
    }

    /// A machine names itself, and the key its account signs with, once;
    /// listings call keys by those names, an account's alone beside its
    /// machine's, and by the end of their IDs what may pass for another.
    #[test]
    fn keys_go_by_their_names_in_listings() {
        let scratch = Scratch::new("called");
        let catalog = Catalog::open_repo(&scratch.path().join("repo")).expect("catalog");
        let machine = crate::keys::Key::generate().expect("key").id();
        let device = catalog.signer().expect("signer").id();
        assert_eq!(name_own(&catalog, &machine, "ender", "me").expect("name"), ["ender", "me@ender"]);
        assert_eq!(name_own(&catalog, &machine, "renamed", "me").expect("name"), Vec::<String>::new(), "named once");
        assert_eq!(name_own(&catalog, &device, "ender", "me").expect("name"), Vec::<String>::new(), "no other key to name");
        let called = Called::of(&catalog, &[]).expect("called");
        assert_eq!((called.one(&machine), called.one(&device)), ("ender".to_owned(), "me@ender".to_owned()));
        assert_eq!(called.all(&[device, machine.clone()]), "me@ender", "one machine signing twice");
        let stranger = crate::keys::Key::generate().expect("key").id();
        assert!(crate::keys::peer_id(&stranger).ends_with(&called.one(&stranger)));
        assert_eq!(called.one(&stranger).len(), crate::store::short::LEN);
        assert_eq!(called.all(&[stranger.clone(), machine.clone()]), format!("{},ender", called.one(&stranger)));
        // A name another takes too may pass for it
        catalog.name_device(&stranger, "ender").expect("name");
        let called = Called::of(&catalog, &[]).expect("called");
        assert!(crate::keys::peer_id(&machine).ends_with(&called.one(&machine)));
    }
}
