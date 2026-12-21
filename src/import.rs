//! Import files and directories into UnixFSv1, like `ipfs add`.
//!
//! Defaults follow Kubo's unixfs-v1-2025 profile (IPIP-499): CIDv1,
//! sha2-256, raw leaves, 1 MiB chunks, balanced layout with 1024 links,
//! HAMT directories over 256 KiB with fanout 256.

use std::fs::{self, File};
use std::io::{self, Read};
use std::os::unix::ffi::OsStrExt;
use std::path::Path;

use bytes::Bytes;
use std::sync::Arc;

use crate::view::Bytes as _;
use crate::view::wasm::Program;

use crate::block::Block;
use crate::chunker::{Chunker, SizeChunker};
use crate::cid::{Cidv1Spec, RAW_CODEC};
use crate::dag::{
    self, BalancedLayout, BlockSink, DagLink, DirLayoutBuilder, DirLayoutStrategy,
    DynamicDirectory, FileLayoutBuilder, FileLayoutStrategy, Provenance,
};
use crate::multihash::MultihashFunc;

/// Kubo's unixfs-v1-2025 profile: fixed chunk size.
pub const CHUNK_SIZE: usize = 1024 * 1024;

const READ_BUF: usize = 64 * 1024;

pub struct Importer<F = BalancedLayout, D = DynamicDirectory> {
    pub chunk_size: usize,
    pub layout: F,
    pub directory: D,
    /// Include dotfiles (`ipfs add --hidden`).
    pub hidden: bool,
    /// Rules of what's left out of a directory imported, if any are to
    /// be heeded: these, from the directory, then each `.souprules` found
    /// in it and below, a nearer saying over a farther, as in the mount.
    pub rules: Option<std::sync::Arc<crate::rules::Rules>>,
    /// Record each file's mode and mtime, and each directory's mtime, on its root (`ipfs add
    /// --preserve-mode --preserve-mtime`), which gives it a CID of its own.
    pub preserve: bool,
    /// The programs that cut files and say something of them, and what
    /// they've said.
    pub programs: Programs,
}

/// The programs run on each file imported, and what they've said.
///
/// The chunker says where files are cut into leaves, as `hk add -s tar`
/// names one, unless rules name another (`chunker=`); extractors say
/// something of each file, besides any the rules name (`extract=`). What's
/// worked out so is kept by each file's root: the attributes `hk.chunker`
/// and those extractors give.
#[derive(Default)]
pub struct Programs {
    pub chunker: Option<Arc<Program>>,
    pub extractors: Vec<Arc<Program>>,
    said: std::sync::Mutex<Vec<(crate::model::Link, String, crate::claim::Value)>>,
}

impl Programs {
    pub fn cutting(program: Arc<Program>) -> Self {
        Self { chunker: Some(program), ..Self::default() }
    }

    /// What's been worked out of the files imported since this was last
    /// asked: each root, an attribute's name, and its value.
    pub fn said(&self) -> Vec<(crate::model::Link, String, crate::claim::Value)> {
        std::mem::take(&mut *self.said.lock().unwrap_or_else(std::sync::PoisonError::into_inner))
    }

    fn note(&self, root: &DagLink, name: String, value: crate::claim::Value) {
        self.said.lock().unwrap_or_else(std::sync::PoisonError::into_inner).push((root.cid.clone().into(), name, value));
    }
}

/// A file being imported, read by place, as a program cutting it asks.
struct Opened<'a>(&'a File, u64);

impl crate::view::Bytes for Opened<'_> {
    fn size(&self) -> io::Result<u64> { Ok(self.1) }

    fn read_at(&self, offset: u64, size: usize) -> io::Result<Vec<u8>> {
        use std::os::unix::fs::FileExt as _;
        let len = usize::try_from(self.1.saturating_sub(offset)).unwrap_or(usize::MAX).min(size);
        let mut out = vec![0; len];
        let mut had = 0;
        while let Some(rest) = out.get_mut(had..).filter(|rest| !rest.is_empty()) {
            match self.0.read_at(rest, offset.saturating_add(u64::try_from(had).unwrap_or(u64::MAX))) {
                Ok(0) => return Err(io::Error::new(io::ErrorKind::UnexpectedEof, "the file was made shorter while it was read")),
                Ok(n) => had = had.saturating_add(n),
                Err(e) if e.kind() == io::ErrorKind::Interrupted => {},
                Err(e) => return Err(e),
            }
        }
        Ok(out)
    }
}

/// The rules heeded in a directory being imported: each with the
/// directory its paths are from, farthest first.
type Ruled = Vec<(std::path::PathBuf, std::sync::Arc<crate::rules::Rules>)>;

impl Default for Importer {
    fn default() -> Self {
        Self {
            chunk_size: CHUNK_SIZE,
            layout: BalancedLayout::default(),
            directory: DynamicDirectory::default(),
            hidden: false,
            rules: None,
            preserve: false,
            programs: Programs::default(),
        }
    }
}

/// When a file or directory being imported was last modified, if it says.
///
/// It's in seconds since the epoch, to be said beside its block
/// (`Catalog::say_mtime`). None for an empty one: each is the same block,
/// whenever it's from.
#[must_use]
pub fn mtime(path: &Path) -> Option<i64> {
    use std::os::unix::fs::MetadataExt as _;
    let meta = fs::symlink_metadata(path).ok()?;
    let empty = if meta.is_dir() { fs::read_dir(path).is_ok_and(|mut within| within.next().is_none()) } else { meta.len() == 0 };
    ((meta.is_file() || meta.is_dir()) && !empty).then(|| meta.mtime())
}

impl<F: FileLayoutStrategy, D: DirLayoutStrategy> Importer<F, D> {
    /// Import whatever is at `path` without following symlinks. Every
    /// entry added is passed to `report` with its path. Returns None for
    /// things UnixFS can't represent (sockets, devices, ...).
    pub fn add_path(
        &self,
        path: &Path,
        sink: &mut impl BlockSink,
        report: &mut impl FnMut(&Path, &DagLink),
    ) -> io::Result<Option<DagLink>> {
        // A file alone is cut as the rules say of its name
        let name = path.file_name().map_or(path, Path::new);
        let settings = self.rules.as_ref().map(|rules| rules.apply(crate::rules::Settings::default(), name, false, None)).unwrap_or_default();
        self.add_path_by(path, sink, report, &settings)
    }

    /// As `add_path`, a file being cut by the chunker the rules name, if
    /// any, and said something of by the extractors they name.
    pub fn add_path_by(
        &self,
        path: &Path,
        sink: &mut impl BlockSink,
        report: &mut impl FnMut(&Path, &DagLink),
        settings: &crate::rules::Settings,
    ) -> io::Result<Option<DagLink>> {
        let kind = fs::symlink_metadata(path)?.file_type();
        let link = if kind.is_file() {
            self.import_file(path, sink, settings)?
        }
        else if kind.is_dir() {
            let ruled = self.rules.iter().map(|rules| (path.to_path_buf(), rules.clone())).collect();
            self.add_dir_in(path, sink, report, ruled)?
        }
        else if kind.is_symlink() {
            dag::symlink_node(fs::read_link(path)?.as_os_str().as_bytes(), sink)?
        }
        else {
            eprintln!("skipping {}: not a file, directory or symlink", path.display());
            return Ok(None);
        };
        report(path, &link);
        Ok(Some(link))
    }

    /// Import a file's contents.
    pub fn add_file(&self, reader: impl Read, sink: &mut impl BlockSink) -> io::Result<DagLink> {
        self.read_file(reader, None, crate::unixfs::Meta::default(), sink)
    }

    /// Import a file, telling the sink where each leaf came from.
    fn import_file(&self, path: &Path, sink: &mut impl BlockSink, settings: &crate::rules::Settings) -> io::Result<DagLink> {
        if let Some(link) = sink.unchanged(path)? {
            return Ok(link);
        }
        let program = match settings.chunker.as_deref() {
            Some(crate::rules::BY_SIZE) => None,
            Some(name) => sink.program(crate::fs::CHUNKERS, name)?,
            None => self.programs.chunker.clone(),
        };
        sink.begin_file(path)?;
        let file = File::open(path)?;
        let meta = if self.preserve { crate::unixfs::Meta::of_file(&file.metadata()?) } else { crate::unixfs::Meta::default() };
        let cut = match &program {
            Some(program) => self.cut_file(&file, path, meta, sink, program)?,
            None => None,
        };
        let root = match cut {
            Some(root) => root,
            None => self.read_file(&file, Some(path), meta, sink)?,
        };
        sink.end_file(path, &root)?;
        let mut extractors = self.programs.extractors.clone();
        for name in settings.extractors() {
            extractors.extend(sink.program(crate::fs::EXTRACTORS, name)?);
        }
        self.extract(&file, path, &root, &extractors)?;
        Ok(root)
    }

    /// Note what each extractor says of a file imported. One that can't
    /// read it is said, and the file's imported nonetheless.
    fn extract(&self, file: &File, path: &Path, root: &DagLink, extractors: &[Arc<Program>]) -> io::Result<()> {
        if extractors.is_empty() {
            return Ok(());
        }
        let src = Opened(file, file.metadata()?.len());
        for program in extractors {
            match program.extract(&src) {
                Ok(said) => {
                    for (name, value) in said {
                        self.programs.note(root, name, value);
                    }
                },
                Err(e) => eprintln!("{}: {e}", path.display()),
            }
        }
        Ok(())
    }

    /// Import a file where a program says, and by size between: none if
    /// it doesn't cut this.
    fn cut_file(&self, file: &File, path: &Path, meta: crate::unixfs::Meta, sink: &mut impl BlockSink, program: &Arc<Program>) -> io::Result<Option<DagLink>> {
        let size = file.metadata()?.len();
        let src = Opened(file, size);
        let Some(mut cuts) = (if size == 0 { None } else { program.cut(&src)? }) else {
            return Ok(None);
        };
        let chunk = u64::try_from(self.chunk_size).unwrap_or(u64::MAX);
        let mut layout = self.layout.builder();
        let (mut from, mut next) = (0, cuts.next_cut()?);
        while from < size {
            let to = next.unwrap_or(size).min(from.saturating_add(chunk));
            let bytes = src.read_at(from, usize::try_from(to.saturating_sub(from)).unwrap_or(usize::MAX))?;
            layout.add_chunk(leaf(&bytes, Provenance::FileRange { path, offset: from }, sink)?, sink)?;
            from = to;
            if next == Some(from) {
                next = cuts.next_cut()?;
            }
        }
        layout.set_meta(meta);
        let root = layout.finalize(sink)?;
        self.programs.note(&root, crate::claim::Attr::CHUNKER.to_owned(), crate::claim::Value::Link(program.cid().clone()));
        Ok(Some(root))
    }

    /// Import a file's contents, noting which part of `origin` each leaf
    /// came from if it's read from one.
    fn read_file(&self, mut reader: impl Read, origin: Option<&Path>, meta: crate::unixfs::Meta, sink: &mut impl BlockSink) -> io::Result<DagLink> {
        let mut offset = 0u64;
        let mut leaf = |chunk: &[u8], sink: &mut _| {
            let provenance = origin.map_or(Provenance::Unknown, |path| Provenance::FileRange { path, offset });
            offset = offset.saturating_add(dag::len64(chunk));
            leaf(chunk, provenance, sink)
        };
        let mut chunker = SizeChunker::with_size(self.chunk_size);
        let mut layout = self.layout.builder();
        let mut chunks: Vec<Bytes> = Vec::new();
        let mut buf = vec![0u8; READ_BUF];
        let mut any = false;

        loop {
            let n = match reader.read(&mut buf) {
                Ok(0) => break,
                Ok(n) => n,
                Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
                Err(e) => return Err(e),
            };
            chunker.push(buf.get(..n).unwrap_or_default(), |c| chunks.push(c));
            for chunk in std::mem::take(&mut chunks) {
                any = true;
                layout.add_chunk(leaf(&chunk, sink)?, sink)?;
            }
        }
        chunker.finish(|c| chunks.push(c));
        // An empty file is a single empty leaf
        if !any && chunks.is_empty() {
            chunks.push(Bytes::new());
        }
        for chunk in chunks {
            layout.add_chunk(leaf(&chunk, sink)?, sink)?;
        }

        layout.set_meta(meta);
        layout.finalize(sink)
    }

    /// Import a directory and everything in it.
    pub fn add_dir(
        &self,
        path: &Path,
        sink: &mut impl BlockSink,
        report: &mut impl FnMut(&Path, &DagLink),
    ) -> io::Result<DagLink> {
        let ruled = self.rules.iter().map(|rules| (path.to_path_buf(), rules.clone())).collect();
        self.add_dir_in(path, sink, report, ruled)
    }

    /// Import a directory, leaving out what the rules heeded in it say to,
    /// its own rules file's included.
    fn add_dir_in(
        &self,
        path: &Path,
        sink: &mut impl BlockSink,
        report: &mut impl FnMut(&Path, &DagLink),
        mut ruled: Ruled,
    ) -> io::Result<DagLink> {
        if self.rules.is_some()
            && let Some(rules) = rules_in(path)
        {
            ruled.push((path.to_path_buf(), std::sync::Arc::new(rules)));
        }
        let mut dir = self.directory.builder();
        for entry in fs::read_dir(path)? {
            let entry = entry?;
            let name = entry.file_name();
            if !self.hidden && name.as_bytes().starts_with(b".") {
                continue;
            }
            let entry_path = entry.path();
            let is_dir = entry.file_type()?.is_dir();
            let settings = settings(&ruled, &entry_path, is_dir);
            if settings.skipped() {
                continue;
            }
            let link = if is_dir {
                let link = self.add_dir_in(&entry_path, sink, report, ruled.clone())?;
                report(&entry_path, &link);
                Some(link)
            } else {
                self.add_path_by(&entry_path, sink, report, &settings)?
            };
            if let Some(link) = link {
                dir.add_link(name.as_bytes().to_vec(), link, sink)?;
            }
        }
        if self.preserve {
            dir.set_meta(crate::unixfs::Meta::of_dir(&fs::metadata(path)?));
        }
        dir.finalize(sink)
    }
}

/// A directory's own rules file, if it has one: what isn't a rule said,
/// and skipped.
fn rules_in(dir: &Path) -> Option<crate::rules::Rules> {
    let file = dir.join(crate::rules::FILE);
    let mut text = Vec::new();
    File::open(&file).ok()?.take(u64::try_from(crate::rules::MOST).unwrap_or(u64::MAX)).read_to_end(&mut text).ok()?;
    let (rules, errors) = crate::rules::Rules::parse(&String::from_utf8_lossy(&text));
    for e in errors {
        eprintln!("{}: {e}", file.display());
    }
    Some(rules)
}

/// What the rules heeded say of what's at `path`, a directory if `dir`.
fn settings(ruled: &Ruled, path: &Path, dir: bool) -> crate::rules::Settings {
    ruled.iter().fold(crate::rules::Settings::default(), |settings, (from, rules)| {
        rules.apply(settings, path.strip_prefix(from).unwrap_or(path), dir, None)
    })
}

/// Store a chunk as a raw leaf.
fn leaf(chunk: &[u8], provenance: Provenance<'_>, sink: &mut impl BlockSink) -> io::Result<DagLink> {
    let spec = Cidv1Spec::new(RAW_CODEC, MultihashFunc::Sha2_256);
    let block: Block = Block::hash(spec, chunk.into());
    let size = dag::len64(chunk);
    let cid = block.cid().clone();
    sink.put_from(block, provenance)?;
    Ok(DagLink { cid, tsize: size, filesize: size })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::BTreeMap;
    use std::os::unix::fs::symlink;
    use std::path::PathBuf;

    use crate::dag::NullSink;
    use crate::testutil::Scratch;

    const HELLO: &str = "bafkreifzjut3te2nhyekklss27nh3k72ysco7y32koao5eei66wof36n5e";
    const EMPTY: &str = "bafkreihdwdcefgh4dqkjv67uzcmw7ojee6xedzdetojuzjevtenxquvyku";
    /// `ipfs add --chunker=size-4 --max-file-links=3` of "hello world"
    const HELLO_SMALL: &str = "bafybeighmzuokpuzyho2ninhgybpych6atkhbn2o57c3hlyer2hntezxly";

    fn small() -> Importer {
        Importer { chunk_size: 4, layout: BalancedLayout { width: 3 }, ..Importer::default() }
    }

    fn add(importer: &Importer, reader: impl Read) -> String {
        importer.add_file(reader, &mut NullSink).expect("add").cid.to_string()
    }

    #[test]
    fn files_match_kubo() {
        assert_eq!(add(&Importer::default(), &b"hello world"[..]), HELLO);
        assert_eq!(add(&Importer::default(), &b""[..]), EMPTY);
        assert_eq!(add(&small(), &b"hello world"[..]), HELLO_SMALL);
    }

    /// A reader which dribbles out a byte at a time, interrupted between.
    struct Dribble<'a>(&'a [u8], bool);
    impl Read for Dribble<'_> {
        fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
            self.1 = !self.1;
            if self.1 {
                return Err(io::ErrorKind::Interrupted.into());
            }
            let Some((first, rest)) = self.0.split_first() else { return Ok(0) };
            buf[0] = *first;
            self.0 = rest;
            Ok(1)
        }
    }

    #[test]
    fn short_reads() {
        assert_eq!(add(&small(), Dribble(b"hello world", false)), HELLO_SMALL);
        assert_eq!(add(&Importer::default(), Dribble(b"", false)), EMPTY);
    }

    /// Build the tree Kubo's vectors were made from:
    /// t/hello, t/.hidden, t/sub/empty, t/sub/link -> hello
    fn tree(scratch: &Scratch) -> PathBuf {
        let t = scratch.0.join("t");
        fs::create_dir_all(t.join("sub")).expect("mkdir");
        fs::write(t.join("hello"), "hello world").expect("write");
        fs::write(t.join(".hidden"), "secret").expect("write");
        fs::write(t.join("sub/empty"), "").expect("write");
        symlink("hello", t.join("sub/link")).expect("symlink");
        t
    }

    fn add_tree(importer: &Importer, root: &Path) -> BTreeMap<PathBuf, String> {
        let mut added = BTreeMap::new();
        let base = root.parent().expect("parent");
        let link = importer
            .add_path(root, &mut NullSink, &mut |path, link| {
                let rel = path.strip_prefix(base).expect("under root").to_path_buf();
                added.insert(rel, link.cid.to_string());
            })
            .expect("add")
            .expect("representable");
        assert_eq!(added.get(Path::new("t")), Some(&link.cid.to_string()));
        added
    }

    #[test]
    fn directory_matches_kubo() {
        let scratch = Scratch::new("tree");
        let t = tree(&scratch);

        // `ipfs add -r t`
        let added = add_tree(&Importer::default(), &t);
        let expected = [
            ("t", "bafybeieln7fdrluiqxqnebxsxvajb2grwv7liien3aqu74iryolh4puri4"),
            ("t/hello", HELLO),
            ("t/sub", "bafybeifhwpoqs4s6hlqhnms5p5esn5jymudhmy3xpswph237qxeovkccli"),
            ("t/sub/empty", EMPTY),
            ("t/sub/link", "bafybeifmeeehxnbbwguvklqabzdq4choqqi7jdygi2egmgd5kaxxudojxi"),
        ];
        let expected: BTreeMap<PathBuf, String> =
            expected.iter().map(|(p, c)| (PathBuf::from(p), (*c).to_owned())).collect();
        assert_eq!(added, expected);

        // `ipfs add -r -H t`
        let hidden = Importer { hidden: true, ..Importer::default() };
        let added = add_tree(&hidden, &t);
        assert_eq!(
            added.get(Path::new("t")).map(String::as_str),
            Some("bafybeic2ctdqelmghewrn5cmqebegqlmanbutlym22tzbewrmtr5fm7k3q")
        );
        assert!(added.contains_key(Path::new("t/.hidden")));
    }

    #[test]
    fn missing_path_errors() {
        let scratch = Scratch::new("missing");
        let result = Importer::default().add_path(&scratch.0.join("nope"), &mut NullSink, &mut |_, _| {});
        assert!(result.is_err());
    }
}
