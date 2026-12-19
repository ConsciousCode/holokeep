//! What type a file is, as `file` makes of its first bytes, and which files
//! are new in a directory, to be sniffed.
//!
//! Where there's no `file`, nothing
//! has a type, which is no error: they're only hints to find things by.

use std::collections::HashMap;
use std::ffi::OsStr;
use std::io;
use std::os::unix::ffi::OsStrExt as _;
use std::path::PathBuf;
use std::process::{Command, Stdio};

use crate::export::{self, Fetch, Kind};
use crate::model::Link;
use crate::store::Catalog;

/// How much of a file is sniffed: its first bytes, or so many of them.
pub const SNIFFED: usize = 64 << 10;

/// How many files are sniffed at a time.
pub const BATCH: usize = 200;

/// What begins the tags worked out of a file's contents.
pub const MIME: &str = "mime:";

/// The tags of what `file --mime` says of a file, as `image/png;
/// charset=binary`: `mime:image/png`, and `mime:image/*` for the kind.
///
/// What it reads as text is `mime:text/plain` and `mime:text/*` too,
/// whatever its type, as JSON or SVG. None if it doesn't know.
#[must_use]
pub fn mimes(said: &str) -> Vec<String> {
    let (kind, rest) = said.split_once(';').unwrap_or((said, ""));
    let kind = kind.trim().to_ascii_lowercase();
    let Some((major, _)) = kind.split_once('/').filter(|(major, _)| !major.contains(char::is_whitespace)) else {
        return Vec::new();
    };
    if kind == "application/octet-stream" || major == "inode" {
        return Vec::new();
    }
    let mut tags = vec![format!("{MIME}{kind}"), format!("{MIME}{major}/*")];
    let charset = rest.trim().trim_start_matches("charset=");
    if major != "text" && !charset.is_empty() && charset != "binary" {
        tags.extend([format!("{MIME}text/plain"), format!("{MIME}text/*")]);
    }
    tags
}

/// How many `file`s are run at once: each takes a processor whole, about
/// 2 ms for a text file, which is most of what an import of small files
/// takes.
const AT_ONCE: usize = 4;

/// The `mime:` tags of files that begin with each of these, in order: none
/// of any if there's no `file` here to ask.
pub fn sniff(heads: &[Vec<u8>]) -> io::Result<Vec<Vec<String>>> {
    let at_once = std::thread::available_parallelism().map_or(1, |many| many.get().min(AT_ONCE));
    let each = heads.len().div_ceil(at_once).max(1);
    std::thread::scope(|scope| {
        // All are started before any is waited for
        let mut asked = Vec::new();
        for heads in heads.chunks(each) {
            asked.push(scope.spawn(|| ask(heads)));
        }
        let mut said = Vec::with_capacity(heads.len());
        for asked in asked {
            said.extend(asked.join().unwrap_or_else(|_| Err(io::Error::other("sniffing stopped short")))?);
        }
        Ok(said)
    })
}

/// As `sniff`, with one `file`.
fn ask(heads: &[Vec<u8>]) -> io::Result<Vec<Vec<String>>> {
    // Given as files of its own, named by no one else: what `file` says is
    // of these bytes, whatever's become of what they're from
    let dir = tempfile::tempdir()?;
    let mut command = Command::new("file");
    command.args(["--mime", "-b", "-P", &format!("bytes={SNIFFED}"), "--"]).stdin(Stdio::null()).stderr(Stdio::null());
    for (n, head) in heads.iter().enumerate() {
        let path = dir.path().join(n.to_string());
        std::fs::write(&path, head)?;
        command.arg(path);
    }
    let said = match command.output() {
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(vec![Vec::new(); heads.len()]),
        said => said?.stdout,
    };
    let said = String::from_utf8_lossy(&said);
    let tags: Vec<Vec<String>> = said.lines().map(mimes).collect();
    if tags.len() != heads.len() {
        return Err(io::Error::other(format!("`file` said {} lines of {} files", tags.len(), heads.len())));
    }
    Ok(tags)
}

/// A catalog's own blocks, fetching none: what isn't here isn't sniffed.
pub(super) struct Here<'a>(pub(super) &'a Catalog);

impl Fetch for Here<'_> {
    fn fetch(&self, cid: &Link) -> io::Result<Vec<u8>> {
        let block = self.0.get_block(cid).map_err(io::Error::other)?.ok_or(io::ErrorKind::NotFound)?;
        Ok(block.into_data().into_vec())
    }
}

/// The files under a name in a directory that had none there, or had
/// something else, each with its name, wherever in it they are.
///
/// Where what was there isn't held here, what's new can't be told, so
/// nothing is.
#[must_use]
pub fn fresh(catalog: &Catalog, was: Option<&Link>, now: &Link) -> Vec<(PathBuf, Link)> {
    let here = Here(catalog);
    let mut files = Vec::new();
    let mut ahead = vec![(was.cloned(), now.clone())];
    while let Some((was, now)) = ahead.pop() {
        if was.as_ref() == Some(&now) {
            continue;
        }
        let had = match was.map(|was| export::list(&here, &was)) {
            Some(Err(e)) if e.kind() == io::ErrorKind::NotFound => continue,
            Some(Ok(had)) => had,
            // Nothing was there, or what's no directory
            _ => Vec::new(),
        };
        let had: HashMap<Vec<u8>, Link> = had.into_iter().map(|entry| (entry.name, entry.cid)).collect();
        for entry in export::list(&here, &now).unwrap_or_default() {
            let was = had.get(&entry.name);
            if was == Some(&entry.cid) {
                continue;
            }
            match export::stat(&here, &entry.cid) {
                Ok(Kind::Directory(_)) => ahead.push((was.cloned(), entry.cid)),
                Ok(Kind::File(size, _)) if size > 0 => files.push((PathBuf::from(OsStr::from_bytes(&entry.name)), entry.cid)),
                _ => {},
            }
        }
    }
    files
}
