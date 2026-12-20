//! The links in a block, read by its codec.

use crate::cid::{DAG_CBOR_CODEC, DAG_JSON_CODEC, DAG_PB_CODEC, GIT_RAW_CODEC, RAW_CODEC};
use crate::model::{Ipld, Link};
use crate::pb::PbNode;
use crate::unixfs::{DataBuf, DataType};
use crate::{dagcbor, dagjson};

/// The CIDv1 codec of `libp2p-key`, which links to nothing.
const LIBP2P_KEY_CODEC: u64 = 0x72;

#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error("codec 0x{0:x} isn't one that can be read")]
    Codec(u64),

    #[error("{0}")]
    Invalid(String),
}

/// Every link in a block, in order.
///
/// A UnixFS symlink that's a view of some contents (see `view::linked`)
/// links to them, and to the view if that's a program, though only its
/// target says so: whatever keeps, copies or fetches it does those.
pub fn links(codec: u64, data: &[u8]) -> Result<Vec<Link>, Error> {
    fn walk(value: Ipld, out: &mut Vec<Link>) {
        match value {
            Ipld::Link(link) => out.push(link),
            Ipld::List(items) => items.into_iter().for_each(|item| walk(item, out)),
            Ipld::Map(map) => map.into_values().for_each(|item| walk(item, out)),
            _ => {},
        }
    }
    let invalid = |e: &dyn std::fmt::Display| Error::Invalid(e.to_string());
    let mut out = Vec::new();
    match codec {
        RAW_CODEC | LIBP2P_KEY_CODEC => {},
        DAG_PB_CODEC => {
            let node = PbNode::decode(data).map_err(|e| invalid(&e))?;
            if node.links.is_empty() {
                out.extend(node.data.map(viewed).unwrap_or_default().into_iter().filter(|of| !crate::claim::is_anchor(of)));
            }
            for link in node.links {
                out.push(link.cid().map_err(|e| invalid(&format!("{e:?}")))?);
            }
        },
        DAG_CBOR_CODEC => walk(dagcbor::from_slice(data).map_err(|e| invalid(&e))?, &mut out),
        DAG_JSON_CODEC => walk(dagjson::from_slice(data).map_err(|e| invalid(&e))?, &mut out),
        GIT_RAW_CODEC => out = crate::git::links(data).map_err(|e| invalid(&e))?,
        codec => return Err(Error::Codec(codec)),
    }
    Ok(out)
}

/// What a symlink that's a view needs, if some UnixFS data is one: what
/// it's of, contents or an anchor, and the view, if that's a program.
fn viewed(unixfs: &[u8]) -> Vec<Link> {
    let target = DataBuf::decode(unixfs).ok().filter(|data| data.data_type == DataType::Symlink).and_then(|data| data.data);
    target.as_deref().map(crate::view::needs).unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_view_of_contents_links_to_them_and_no_other_symlink_to_anything() {
        let of = crate::claim::tag("some contents").expect("cid");
        let links_of = |target: String| {
            let mut catalog = crate::store::Catalog::standard(crate::store::Db::memory().expect("db")).expect("catalog");
            let made = crate::dag::symlink_node(target.as_bytes(), &mut catalog).expect("symlink");
            let block = catalog.get_block(&made.cid.into()).expect("get").expect("made");
            links(DAG_PB_CODEC, block.data()).expect("links")
        };
        assert_eq!(links_of(format!("/cid/{of}@zip")), std::slice::from_ref(&of));
        assert_eq!(links_of(format!("/cid/{of}@later")), std::slice::from_ref(&of), "a view this build hasn't");
        let view = crate::claim::tag("a program").expect("cid");
        assert_eq!(links_of(format!("/cid/{of}@{view}")), [of.clone(), view]);
        for other in [format!("/cid/{of}"), format!("/cid/{of}@zip/in"), format!("cid/{of}@zip"), format!("/anchors/{of}@zip"), "/cid/x@zip".to_owned(), format!("/cid/{of}@")] {
            assert!(links_of(other.clone()).is_empty(), "{other}");
        }
    }

    #[test]
    fn follows_links_in_known_codecs_only() {
        assert!(links(RAW_CODEC, b"anything").expect("raw").is_empty());
        assert_eq!(links(DAG_JSON_CODEC, br#"[{"/":"bafkqaaa"}, {"a": {"/":"bafkqaaa"}}]"#).expect("json").len(), 2);
        assert!(matches!(links(DAG_CBOR_CODEC, b"\xff"), Err(Error::Invalid(_))));
        assert!(matches!(links(0x78, b""), Err(Error::Invalid(_))));
        assert!(matches!(links(0x7b, b""), Err(Error::Codec(0x7b))));
    }
}
