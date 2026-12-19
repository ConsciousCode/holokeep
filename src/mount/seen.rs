//! Noting what a watched command reads and writes (see `crate::making`).

use std::ffi::OsStr;
use std::path::{Path, PathBuf};

use super::{Inode, Soup};
use crate::making::{Asker, Event, Stamp, Was};
use crate::model::Link;

/// How the kernel says a file's opened to be run: what's run isn't read.
const TO_RUN: i32 = 0x20;

/// Where a path of an anchor is in the soup, whatever mounts the anchor.
fn under_anchors(anchor: &Link, rel: &Path) -> PathBuf {
    let top = Path::new("anchors").join(anchor.to_string());
    if rel.as_os_str().is_empty() { top } else { top.join(rel) }
}

/// How a file stands, as whoever asks the mount is told it does.
fn stamp(attr: &fuser::FileAttr) -> Option<Stamp> {
    let since = attr.mtime.duration_since(std::time::UNIX_EPOCH).ok()?;
    Some(Stamp::new(attr.size, i64::try_from(since.as_secs()).ok()?, i64::from(since.subsec_nanos())))
}

impl Soup {
    /// Where a file is, if it's one of an anchor or a block by itself.
    fn seen_at(&self, ino: u64) -> Option<PathBuf> {
        match self.inode(ino).ok()? {
            Inode::Path(anchor, rel, _) => {
                let mounted = self.through_mount_point(&*self.catalog().ok()?, &anchor, &rel).ok()?;
                let (anchor, rel) = mounted.unwrap_or((anchor, rel));
                Some(under_anchors(&anchor, &rel))
            },
            Inode::Root => Some(under_anchors(&Self::root(&*self.catalog().ok()?).ok()??, Path::new(""))),
            Inode::Node(cid, _) => Some(Path::new("cid").join(cid.to_string())),
            _ => None,
        }
    }

    /// A file was opened by a thread.
    pub(super) fn saw_opened(&self, thread: u32, ino: u64, fh: u64, flags: i32) {
        let Some(asker) = self.watching.asker(thread) else { return };
        if flags & TO_RUN != 0 {
            return;
        }
        let Some(path) = self.seen_at(ino) else { return };
        let write = flags & libc::O_ACCMODE != libc::O_RDONLY;
        // Opened to write, it may be to change what's there: if it's only
        // to replace it, the kernel has it emptied next (see `saw_emptied`)
        if flags & libc::O_TRUNC == 0 {
            let block = self.catalog().ok().and_then(|catalog| self.described(&catalog, ino).ok()).and_then(|(cid, _)| cid);
            let stamp = if block.is_some() { None } else { self.attr(ino).ok().and_then(|attr| stamp(&attr)) };
            asker.note(Event::Read { pid: asker.pid, path: path.clone(), was: Was { block: block.map(|cid| cid.to_string()), stamp } });
        }
        if write {
            self.watching.opened(&asker, fh, path, self.dir.as_deref().unwrap_or_else(|| Path::new("")));
        }
    }

    /// A file was made, open to write.
    pub(super) fn saw_made(&self, thread: u32, fh: u64) {
        let Some(asker) = self.watching.asker(thread) else { return };
        if let Some((anchor, rel)) = self.written_at(fh) {
            self.watching.opened(&asker, fh, under_anchors(&anchor, &rel), self.dir.as_deref().unwrap_or_else(|| Path::new("")));
        }
    }

    /// A file was emptied.
    pub(super) fn saw_emptied(&self, thread: u32, ino: u64) {
        if let Some(asker) = self.watching.asker(thread)
            && let Some(path) = self.seen_at(ino)
        {
            asker.note(Event::Emptied { pid: asker.pid, path });
        }
    }

    /// What to note of a rename once it's done, as what's moved is found
    /// where it was only before.
    pub(super) fn sees_moving(&self, thread: u32, from: (u64, &OsStr), to: (u64, &OsStr)) -> Option<(Asker, Event)> {
        let asker = self.watching.asker(thread)?;
        let at = |(dir, name): (u64, &OsStr)| self.seen_at(dir).map(|dir| dir.join(name));
        Some((asker, Event::Moved { from: at(from)?, to: at(to)? }))
    }
}
