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
}
