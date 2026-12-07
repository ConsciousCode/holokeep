//! What one of the host's users asks of a repo another user owns.
//!
//! They ask through its daemon's socket (`hk node run --shared`), as their
//! own account: as a thin client asks its member, without the mesh between.
//!
//! Their `hk` reads and imports their files itself, as them, and puts the
//! blocks; it gets blocks to read and writes out files itself. So the
//! daemon, running as the repo's owner, reads and writes nothing of theirs,
//! and what they can add is just what they can read. What they get is what
//! their account may see, the daemon fetching it first from the user's
//! other machines (see `crate::account::answer_local`).

use std::cell::RefCell;
use std::collections::HashMap;
use std::io;

use super::daemon;
use super::mesh::{Error, Place, Result};
use crate::block::Block;
use crate::cid::CidRef as _;
use crate::model::Link;

/// The most blocks one `get` asks for.
const AHEAD: usize = 64;

/// A repo another user owns, asked through its daemon.
pub struct Local {
    place: Place,
    /// Blocks read ahead, by multihash bytes.
    ahead: RefCell<HashMap<Vec<u8>, Block>>,
}

impl Local {
    pub fn new(place: Place) -> Self {
        Self { place, ahead: RefCell::new(HashMap::new()) }
    }

    /// Ask as this account, by words; an error for an answer that's one.
    pub fn ask(&self, words: &[String]) -> Result<Vec<String>> {
        if words.iter().any(|word| word.contains(['\t', '\n'])) {
            return Err(Error::Invalid("what an account asks can't have tabs or newlines in it".into()));
        }
        let lines = daemon::ask_patiently(&self.place, &format!("as\t{}", words.join("\t")))?
            .ok_or_else(|| Error::Invalid("this repo is another user's, and its node isn't running to act for you: its owner can `hk node run --shared`".into()))?;
        if let Some(error) = lines.first().and_then(|line| line.strip_prefix("error: ")) {
            return Err(Error::Invalid(error.to_owned()));
        }
        Ok(lines)
    }

    /// Blocks this account may see there; those it may not, or that aren't
    /// there, left out.
    pub fn get(&self, cids: &[Link]) -> Result<Vec<Block>> {
        let words: Vec<String> = std::iter::once("get".to_owned()).chain(cids.iter().map(ToString::to_string)).collect();
        let mut found = Vec::new();
        for line in self.ask(&words)? {
            let Some((cid, data)) = line.split_once('\t').filter(|(cid, _)| *cid != "missing") else {
                continue;
            };
            let (Ok(cid), Ok(data)) = (cid.parse::<Link>(), multibase::Base::Base64.decode(data)) else {
                continue;
            };
            if let Ok(block) = Block::verify(cid.into(), data.into_boxed_slice()) {
                found.push(block);
            }
        }
        Ok(found)
    }

    /// Have the daemon fetch the DAG under a root from the user's other
    /// machines, for this account, what of it isn't there already.
    pub fn fetch_dag(&self, root: &Link) -> Result<()> {
        daemon::fetch(&self.place, root)?;
        Ok(())
    }
}

impl super::thin::Pushes for Local {
    fn push(&self, blocks: Vec<Block>) -> Result<()> {
        if blocks.is_empty() {
            return Ok(());
        }
        let mut words = vec!["put".to_owned()];
        for block in &blocks {
            words.push(Link::from(block.cid().clone()).to_string());
            words.push(multibase::Base::Base64.encode(block.data()));
        }
        self.ask(&words).map(drop)
    }
}

impl crate::export::Fetch for Local {
    fn fetch(&self, cid: &Link) -> io::Result<Vec<u8>> {
        if let Some(block) = self.ahead.borrow_mut().remove(&cid.multihash().to_bytes()) {
            return Ok(block.data().to_vec());
        }
        let blocks = self.get(std::slice::from_ref(cid)).map_err(io::Error::other)?;
        blocks.into_iter().next().map(|block| block.data().to_vec()).ok_or_else(|| io::Error::new(io::ErrorKind::NotFound, format!("block {cid} not found")))
    }

    /// Read ahead what's next, so it comes in one answer rather than one
    /// each.
    fn prefetch(&self, cids: &[Link]) {
        let next: Vec<Link> = {
            let ahead = self.ahead.borrow();
            cids.iter().filter(|cid| !ahead.contains_key(&cid.multihash().to_bytes())).take(AHEAD.saturating_sub(ahead.len())).cloned().collect()
        };
        if next.is_empty() {
            return;
        }
        if let Ok(blocks) = self.get(&next) {
            self.ahead.borrow_mut().extend(blocks.into_iter().map(|block| (block.cid().multihash().to_bytes(), block)));
        }
    }
}
