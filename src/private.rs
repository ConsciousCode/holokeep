//! Keeping a repo's files its owner's: directories made so only they may
//! enter them, and whether a file is out of everyone else's reach.
//!
//! A file is out of reach when some directory above it is closed: its
//! owner's (or root's), and neither its group nor anyone else may enter
//! it. Nothing under a closed directory can be read, written or put in
//! place of another by anyone else, whatever its own mode says, so a
//! file's mode only matters when nothing above it is closed. The closed
//! directory mustn't be replaceable either: every directory above it is
//! its owner's or root's, and no one else may write it, unless it's
//! sticky (as `/tmp` is), where only an entry's owner may move it.
//!
//! This is the door guarded, not every file in the room: a repo made
//! here is closed (mode 700), so what's in it is its owner's whatever
//! the umask made of each file.

use std::io;
use std::os::unix::fs::{DirBuilderExt as _, MetadataExt as _};
use std::path::Path;

/// A directory's owner and mode.
pub type Dir = (u32, u32);

/// Make a directory, and any above it that aren't there, that only its
/// owner may enter. One that's there already is left as it is.
pub fn make_dir(path: &Path) -> io::Result<()> {
    std::fs::DirBuilder::new().recursive(true).mode(0o700).create(path)
}

/// Whether nobody but `me` (and root) may reach what's in the first of
/// `dirs`.
///
/// `dirs` are each directory from there up to `/`: one of them must be
/// closed, and nothing above that one replaceable by anyone else.
pub fn closed(dirs: &[Dir], me: u32) -> bool {
    let ours = |&(uid, _): &Dir| uid == me || uid == 0;
    let Some(door) = dirs.iter().position(|&(_, mode)| mode & 0o011 == 0) else { return false };
    let (inside, above) = dirs.split_at(door);
    inside.iter().all(ours) && above.iter().all(|dir| ours(dir) && (dir.1 & 0o022 == 0 || dir.1 & 0o1000 != 0))
}

/// Each directory from `dir` up to `/`, its owner and mode.
pub fn dirs_up(dir: &Path) -> io::Result<Vec<Dir>> {
    let dir = std::fs::canonicalize(dir)?;
    dir.ancestors().map(|dir| std::fs::metadata(dir).map(|meta| (meta.uid(), meta.mode()))).collect()
}

/// Whether nobody but this user (and root) may reach what's in `dir`.
pub fn closed_to_others(dir: &Path) -> bool {
    dirs_up(dir).is_ok_and(|dirs| closed(&dirs, rustix::process::geteuid().as_raw()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_closed_directory_keeps_out_whats_under_it() {
        let root = (0, 0o40_755);
        let home = (1000, 0o40_750);
        assert!(closed(&[(1000, 0o40_700), home, root], 1000), "a repo of mode 700");
        assert!(closed(&[(1000, 0o40_777), (1000, 0o40_700), home, root], 1000), "anything under a closed one");
        assert!(!closed(&[(1000, 0o40_775), home, root], 1000), "its group may enter the home");
        assert!(!closed(&[(1000, 0o40_755), (1000, 0o40_755), root], 1000), "nothing's closed");
        assert!(!closed(&[(1001, 0o40_777), (1000, 0o40_700), root], 1000), "another's directory inside, made before it closed");
        assert!(!closed(&[(1000, 0o40_700), (1001, 0o40_755), root], 1000), "under another user's, who may move it");
        assert!(!closed(&[(1000, 0o40_700), (1000, 0o40_777), root], 1000), "where anyone may put another in its place");
        assert!(closed(&[(1000, 0o40_700), (0, 0o41_777), root], 1000), "in /tmp, where only its owner may move it");
        assert!(!closed(&[(1000, 0o40_700), home, root], 1001), "someone else's");
    }

    #[test]
    fn a_directory_made_is_closed() {
        let scratch = crate::testutil::Scratch::new("private");
        let dir = scratch.path().join("a/b");
        make_dir(&dir).expect("make");
        let dirs = dirs_up(&dir).expect("dirs");
        assert_eq!(dirs.iter().map(|&(_, mode)| mode & 0o777).take(2).collect::<Vec<_>>(), [0o700, 0o700], "and what was made above it");
        assert_eq!(dirs.len(), std::fs::canonicalize(&dir).expect("canonical").ancestors().count(), "up to /");
    }
}
