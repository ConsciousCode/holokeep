//! A sharded directory for blobs too large to be worth keeping in `SQLite`:
//! blocks over `THRESHOLD`, and whole files kept so their leaves are
//! contiguous, which the offset store indexes into.
//!
//! The layout is Kubo's flatfs: each blob is named by its multihash in
//! base32upper with no multibase prefix, sharded `next-to-last/2`, so a
//! blob's name checks its bytes without the database. A directory made
//! since 0.24 nests the shards two levels down, by their two characters
//! (`AB` in `A/B`), so no directory holds more than 32 of them: on a
//! remote volume a directory's listed by asking a server, a page of names
//! at a time, and the top one had over a thousand (see `Layout`). `shard_files` caches
//! what's there, so reads needn't touch the filesystem to find a blob, and
//! a rescan rebuilds it.
//!
//! The directory is a volume of its own, labelled by its `VOLUME` file,
//! and may be shared: a drive other nodes write to as well. So the cache
//! catches up with the directory by each shard's mtime, which changes
//! whenever a blob is added to it or removed: only shards whose mtime
//! isn't the one recorded when they were last listed are listed again.
//! Comparing the writer's own timestamps, rather than this machine's
//! clock, keeps that right across machines whose clocks disagree.
//!
//! Not every filesystem changes a directory's mtime as files come and go:
//! Google Drive's, through rclone, doesn't. So a writer also rewrites a
//! stamp of each shard it changed, and a shard counts as changed if either
//! mtime has. Nested, a shard's stamp is beside it, `A/.B.stamp`, so the
//! listing of `A` that finds its shards says how their stamps stand; flat,
//! they're all in `.stamps`, so one listing says how all of them do.
//!
//! A kept file's multihash is a second name for the content its UnixFS
//! root names. `shard_roots` records which roots each kept file was
//! imported as, which is what lets its ranges be rebuilt from the roots'
//! `blocksizes`. It's known here alone, whatever's said, so ranges never
//! hang on a claim that may stop counting; the catalog says it too, as a
//! `Same` claim, for anyone. A kept file still isn't a block anyone can
//! get.
//!
//! A dissolved claim's multihash is the claim itself, up to 128 bytes, so
//! its name would be some 180 characters: more than rclone's encrypted
//! names leave room for on a filesystem allowing 255 bytes. So it's filed
//! in `.identity`, named by the SHA-256 of its bytes, and read back as
//! what its bytes are. It's still that dissolved claim, by its own CID:
//! the name is only where it's filed.
//!
//! A kept file some of whose ranges were let go of is a part: the file it
//! was, with holes where they were, which take no space. Its bytes aren't
//! what its multihash says any more, so it goes by a name of its own, the
//! same digest by the code `PART`, in `.parts`, where nothing reading
//! flatfs looks. Moving what's left of a big file out to be blocks of
//! their own would write all of it to let go of a little.

use std::cell::OnceCell;
use std::collections::{BTreeMap, HashMap};
use std::fs::{self, File};
use std::io;
use std::os::unix::fs::{MetadataExt, PermissionsExt};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, Instant, SystemTime};

use multibase::Base;
use rusqlite::{OptionalExtension, params};
use tempfile::NamedTempFile;

use crate::block::Block;
use crate::cid::CidRef;
use crate::multihash::Multihash;

use rustix::fs::{FallocateFlags, fallocate};

use super::volume::{Label, dir_label, read_dir_label};
use super::{BlockIndex, BlockSource, BlockStore, Changes, Db, Error, Id, Key, Put, Result, Store};

const NAME: &str = "flatfs";

/// How many blocks `put_many` writes at once. Through rclone a block's
/// time is mostly waiting on the remote, a lookup of its shard's listing,
/// which others in other shards needn't wait behind: on Drive, 8 at once
/// wrote 1 MiB files into their shards 2.7 times as fast as one at a time.
const WRITERS: usize = 8;

/// Blobs larger than this are kept here rather than in `SQLite`, which is
/// faster for smaller ones at its default 4 KiB pages
/// (<https://sqlite.org/intern-v-extern-blob.html>).
pub const THRESHOLD: usize = 64 * 1024;

/// What flatfs writes to say how a directory is sharded.
const SHARDING: &str = "/repo/flatfs/shard/v1/next-to-last/2\n";

/// What says a directory's shards are nested (see `Layout`).
const NESTED: &str = "/holokeep/flatfs/shard/v1/next-to-last/2/nested\n";

/// How a directory's shards are laid out, as its `SHARDING` says.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Layout {
    /// Each shard a directory at the top, as Kubo's flatfs has them, and
    /// their stamps all in `.stamps`: a directory made before 0.24.
    Flat,
    /// Each shard two levels down, by its two characters, `AB` in `A/B`,
    /// and its stamp beside it, `A/.B.stamp`.
    Nested,
}

impl Layout {
    /// How a directory's laid out: as its `SHARDING` says, or flat without
    /// one, as no directory made nested is.
    fn of(dir: &Path) -> Result<Self> {
        match fs::read_to_string(dir.join("SHARDING")) {
            Ok(said) => Ok(if said == NESTED { Self::Nested } else { Self::Flat }),
            Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(Self::Flat),
            Err(e) => Err(e.into()),
        }
    }

    /// Where a shard is under the directory, by its name: `AB`, or under
    /// `.identity` or `.parts`.
    fn within(self, shard: &str) -> String {
        let (under, name) = shard.rsplit_once('/').map_or(("", shard), |(under, name)| (under, name));
        match (self, name.get(..1), name.get(1..)) {
            (Self::Nested, Some(first), Some(rest)) if !rest.is_empty() => {
                if under.is_empty() { format!("{first}/{rest}") } else { format!("{under}/{first}/{rest}") }
            },
            _ => shard.to_owned(),
        }
    }

    /// Where a shard's stamp is under the directory.
    fn stamp(self, shard: &str) -> String {
        match self {
            Self::Flat => format!("{STAMPS}/{}", shard.replace('/', "-")),
            Self::Nested => {
                let within = self.within(shard);
                match within.rsplit_once('/') {
                    Some((parent, name)) => format!("{parent}/.{name}.stamp"),
                    None => format!(".{within}.stamp"),
                }
            },
        }
    }
}

/// A blob's mode: its owner's to read alone, as what's kept never changes,
/// and the repo's closed to others anyway.
pub const MODE: u32 = 0o400;

/// A shard changed this recently may change again within its mtime's
/// granularity (two seconds, on FAT) without its mtime changing, so it's
/// listed again next time.
const SETTLED: Duration = Duration::from_secs(2);

/// What names a part of a kept file: the whole file's digest, by a code of
/// multicodec's private range, so it passes for no multihash of anything.
const PART: u64 = 0x30_7061;

/// Where parts are, in shards of their own.
const PARTS: &str = ".parts";

/// Where dissolved claims are, in shards of their own.
const IDENTITIES: &str = ".identity";

/// Where each shard's stamp is, rewritten as it changes.
const STAMPS: &str = ".stamps";

/// A stamp rewritten this recently isn't rewritten again: until it's
/// `SETTLED`, it's too recent to trust, so whatever's added meanwhile is
/// listed by anyone who looks.
const RESTAMP: Duration = Duration::from_secs(1);

/// The name what's left of a kept file goes by.
pub fn part_of(blob: Key<'_>) -> Result<Multihash> {
    super::owned(Multihash::wrap(PART, blob.digest_ref()))
}

/// Whether a blob's what's left of a kept file.
pub const fn is_part(blob: Key<'_>) -> bool {
    blob.code() == PART
}

/// The shard a blob belongs in.
fn home(blob: Key<'_>) -> String {
    let name = filed_as(blob);
    let shard = shard_of(&name);
    if is_part(blob) {
        format!("{PARTS}/{shard}")
    } else if is_identity(blob) {
        format!("{IDENTITIES}/{shard}")
    } else {
        shard.to_owned()
    }
}

/// Whether a blob's a dissolved claim, or anything else its own CID holds.
const fn is_identity(blob: Key<'_>) -> bool {
    blob.code() == crate::block::IDENTITY
}

/// What a blob's file is named, without `.data`: its multihash, or for one
/// that holds its bytes, the multihash of their SHA-256, as any block's.
fn filed_as(blob: Key<'_>) -> String {
    if is_identity(blob) {
        let digest = <sha2::Sha256 as sha2::Digest>::digest(blob.digest_ref());
        return Base::Base32Upper.encode(Multihash::wrap(SHA2_256, &digest).to_bytes());
    }
    key(blob)
}

/// The code of SHA-256 multihashes.
const SHA2_256: u64 = 0x12;

/// What a file in `.identity` is, by its name and bytes: what the bytes
/// are, if the name's theirs.
fn identity_of(name: &str, bytes: &[u8]) -> Option<Multihash> {
    let blob = super::owned(Multihash::wrap(crate::block::IDENTITY, bytes)).ok()?;
    (name.strip_suffix(".data")? == filed_as(blob.as_ref())).then_some(blob)
}

/// Admits blocks larger than its threshold, keeping each as a file.
pub struct ShardStore {
    dir: PathBuf,
    label: Label,
    /// The directory's id in `shard_dirs`.
    id: Id,
    db: Db,
    /// Blobs larger than this are kept here, or any if there's none; see
    /// `THRESHOLD`.
    pub threshold: Option<usize>,
    /// Whether files here can have holes made in them, once it's known.
    holes: OnceCell<bool>,
    /// What it shares with its writers.
    shared: Arc<Shared>,
    layout: Layout,
}

/// What a store shares with the threads writing into its directory.
#[derive(Debug, Default)]
struct Shared {
    /// When each shard's stamp was last rewritten here, by the store or
    /// its writers.
    stamped: Mutex<HashMap<String, Instant>>,
    /// Whether the directory was found missing the last time anything was
    /// written, so that's said once, and its coming back once.
    gone: AtomicBool,
}

/// A store's directory, apart from its index, which isn't to be shared
/// between threads: what's needed to write blobs into it, which several
/// threads can do at once.
#[derive(Clone, Copy)]
struct Files<'a> {
    dir: &'a Path,
    layout: Layout,
    shared: &'a Shared,
}

impl Files<'_> {
    /// Where the blob with this multihash is kept.
    fn path(self, blob: Key<'_>) -> PathBuf {
        self.shard_dir(&home(blob)).join(format!("{}.data", filed_as(blob)))
    }

    /// Where a shard's directory is.
    fn shard_dir(self, shard: &str) -> PathBuf {
        self.dir.join(self.layout.within(shard))
    }

    /// Where a shard's stamp is.
    fn stamp_path(self, shard: &str) -> PathBuf {
        self.dir.join(self.layout.stamp(shard))
    }

    /// Make a directory within this one, and those it's in, but never this
    /// one: that it's gone is its drive or mount gone, and what's written
    /// in its place would be on whatever's under it, where the mount won't
    /// come back over it. That's said once as it's found, and again once
    /// it's back.
    fn make_dir(self, within: &Path) -> Result<()> {
        let made = make_dir_within(self.dir, within);
        let gone = matches!(&made, Err(super::Error::VolumeGone(_)));
        if self.shared.gone.swap(gone, Ordering::Relaxed) != gone {
            if gone {
                eprintln!("warning: the volume at {} is missing, as if its drive or mount is gone: nothing's written to it or read from it till it's back", self.dir.display());
            } else {
                eprintln!("the volume at {} is back", self.dir.display());
            }
        }
        made
    }

    /// A shard's stamp's mtime now, however recent, to be given to `stamp`
    /// as what it was before the shard's changed.
    fn stamp_raw(self, shard: &str) -> i64 {
        stamp_mtime(&self.stamp_path(shard), raw_mtime)
    }

    /// Say a shard's changed, for those whose filesystem doesn't change
    /// its mtime: rewrite its stamp, with what's in it different, so it's
    /// a new file to anything that copies files. Returns the stamp's mtime
    /// before the shard was changed, `was`, and after, unless it was
    /// stamped too lately to be again.
    fn stamp(self, shard: &str, was: i64) -> Result<Option<Stamped>> {
        let now = Instant::now();
        {
            let mut stamped = self.shared.stamped.lock().unwrap_or_else(PoisonError::into_inner);
            if stamped.get(shard).is_some_and(|&when| now.duration_since(when) < RESTAMP) {
                return Ok(None);
            }
            stamped.insert(shard.to_owned(), now);
        }
        let path = self.stamp_path(shard);
        self.make_dir(path.parent().unwrap_or(self.dir))?;
        let nanos = SystemTime::now().duration_since(SystemTime::UNIX_EPOCH).unwrap_or_default().as_nanos();
        fs::write(&path, nanos.to_string())?;
        Ok(Some(Stamped { was, is: self.stamp_raw(shard), dir: raw_mtime(&self.shard_dir(shard)).unwrap_or(0) }))
    }

    /// A temporary file in the directory, to become a blob.
    fn temp(self) -> Result<NamedTempFile> {
        Ok(tempfile::Builder::new().prefix("put-").tempfile_in(self.dir.join(".temp"))?)
    }

    /// Make a temporary file the blob with this multihash, unless it's
    /// already here. Returns its size.
    fn persist(self, file: NamedTempFile, blob: Key<'_>) -> Result<Written> {
        let size = file.as_file().metadata()?.len();
        file.as_file().set_permissions(fs::Permissions::from_mode(MODE))?;
        file.as_file().sync_all()?;
        let dest = self.path(blob);
        let shard = dest.parent().unwrap_or(self.dir);
        self.make_dir(shard)?;
        let was = self.stamp_raw(&home(blob));
        let stamped = match file.persist_noclobber(&dest) {
            Ok(_) => self.persisted(shard, blob, was)?,
            // The temporary file is removed as it's dropped
            Err(e) if e.error.kind() == io::ErrorKind::AlreadyExists => None,
            // Not persisted without a hard link, which some filesystems
            // haven't, as rclone's: a blob's bytes are what its name says,
            // so one renamed over another of the same name changes nothing
            Err(e) if unlinkable(&e.error) => {
                e.file.persist(&dest).map_err(|e| e.error)?;
                self.persisted(shard, blob, was)?
            },
            Err(e) => return Err(e.error.into()),
        };
        Ok((size, stamped))
    }

    /// A blob's there for good, in its shard, and the shard's stamped.
    fn persisted(self, shard: &Path, blob: Key<'_>, was: i64) -> Result<Option<Stamped>> {
        File::open(shard)?.sync_all()?;
        self.stamp(&home(blob), was)
    }

    /// Write a block's bytes in as its blob. Returns their size. Written
    /// first beside where it goes, not in `.temp`: through rclone a file
    /// made or renamed in a folder waits on others there, so writes all
    /// through `.temp` went one at a time. Named with a dot, as nothing a
    /// shard is listed for, should one be left.
    fn write(self, block: &Block) -> Result<Written> {
        let dest = self.path(block.cid().multihash());
        let shard = dest.parent().unwrap_or(self.dir);
        self.make_dir(shard)?;
        let mut file = tempfile::Builder::new().prefix(".put-").tempfile_in(shard)?;
        io::Write::write_all(&mut file, block.data())?;
        self.persist(file, block.cid().multihash())
    }
}

/// What writes blobs into a store's directory, from any thread, with
/// nothing of its index: what it writes is recorded by the store's
/// `wrote`, back in the thread that has the index.
#[derive(Clone)]
pub struct Writer {
    dir: PathBuf,
    layout: Layout,
    shared: Arc<Shared>,
}

impl Writer {
    fn files(&self) -> Files<'_> {
        Files { dir: &self.dir, layout: self.layout, shared: &self.shared }
    }
}

/// What a writer wrote of a block, for its store to record.
pub struct Wrote(Result<Written>);

/// Write each block with its writer, several at once, as through rclone
/// most of a block's time is waiting on the remote. Returns what each
/// wrote, in order.
pub fn write_all(writing: &[(&Writer, &Block)]) -> Vec<Wrote> {
    let next = AtomicUsize::new(0);
    let written: Vec<(usize, Result<Written>)> = std::thread::scope(|scope| {
        let writers: Vec<_> = (0..WRITERS.min(writing.len())).map(|_| scope.spawn(|| {
            let mut done = Vec::new();
            loop {
                let i = next.fetch_add(1, Ordering::Relaxed);
                let Some(&(writer, block)) = writing.get(i) else {
                    break done;
                };
                done.push((i, writer.files().write(block)));
            }
        })).collect();
        writers.into_iter().flat_map(|writer| writer.join().unwrap_or_default()).collect()
    });
    let mut wrote: Vec<Wrote> = writing.iter().map(|_| Wrote(Err(Error::Io(io::Error::other("a writer thread was lost"))))).collect();
    for (i, written) in written {
        if let Some(slot) = wrote.get_mut(i) {
            *slot = Wrote(written);
        }
    }
    wrote
}

/// Make a directory and those it's in, up to `top`, which has to be there
/// already: if it isn't, the volume it is is gone.
fn make_dir_within(top: &Path, dir: &Path) -> Result<()> {
    if dir == top || !dir.starts_with(top) {
        return if top.is_dir() { Ok(()) } else { Err(super::Error::VolumeGone(top.to_owned())) };
    }
    match fs::create_dir(dir) {
        Err(e) if e.kind() == io::ErrorKind::NotFound => {
            make_dir_within(top, dir.parent().unwrap_or(top))?;
            match fs::create_dir(dir) {
                Err(e) if e.kind() != io::ErrorKind::AlreadyExists => Err(e.into()),
                _ => Ok(()),
            }
        },
        Err(e) if e.kind() != io::ErrorKind::AlreadyExists => Err(e.into()),
        _ => Ok(()),
    }
}

/// The directories in a directory, by name, but those holokeep keeps
/// beside the blocks (`.temp`, superblocks, stamps), whose names start
/// with a dot; none if it's gone and that's to be expected.
fn dirs_in(dir: &Path, may_be_gone: bool) -> Result<Option<Vec<(String, PathBuf)>>> {
    let entries = match fs::read_dir(dir) {
        Err(e) if e.kind() == io::ErrorKind::NotFound && may_be_gone => return Ok(None),
        entries => entries?,
    };
    let mut dirs = Vec::new();
    for entry in entries {
        let entry = entry?;
        if let Some(name) = entry.file_name().to_str()
            && !name.starts_with('.')
            && entry.file_type()?.is_dir()
        {
            dirs.push((name.to_owned(), entry.path()));
        }
    }
    Ok(Some(dirs))
}

/// Whether a directory has shards at the top, as one laid out flat does:
/// a directory with a name of two characters.
fn has_shards_at_top(dir: &Path) -> Result<bool> {
    Ok(dirs_in(dir, false)?.unwrap_or_default().iter().any(|(name, _)| name.len() == 2))
}

/// A blob's name in the directory.
fn key(blob: Key<'_>) -> String {
    Base::Base32Upper.encode(blob.to_bytes())
}

/// The shard a blob's name belongs in.
fn shard_of(key: &str) -> &str {
    key.len().checked_sub(3).and_then(|start| key.get(start..start.saturating_add(2))).unwrap_or("_")
}

/// A blob's name back as its multihash, if it's one.
fn blob_of(name: &str) -> Option<Multihash> {
    let key = name.strip_suffix(".data")?;
    let bytes = Base::Base32Upper.decode(key).ok()?;
    let blob = Multihash::decode(&bytes).ok()?;
    // Only the canonical name counts
    (self::key(blob.as_ref()) == key).then_some(blob)
}

/// Whether an error says the filesystem can't make hard links.
fn unlinkable(error: &io::Error) -> bool {
    [rustix::io::Errno::PERM, rustix::io::Errno::NOTSUP, rustix::io::Errno::NOSYS, rustix::io::Errno::XDEV].iter().any(|errno| error.raw_os_error() == Some(errno.raw_os_error()))
}

/// A file's mtime in nanoseconds, or zero if it's too recent to trust.
fn mtime(path: &Path) -> Result<i64> {
    let modified = fs::metadata(path)?.modified()?;
    if SystemTime::now().duration_since(modified).unwrap_or_default() < SETTLED {
        return Ok(0);
    }
    raw_mtime(path)
}

/// A file's mtime in nanoseconds, however recent.
fn raw_mtime(path: &Path) -> Result<i64> {
    let nanos = fs::metadata(path)?.modified()?.duration_since(SystemTime::UNIX_EPOCH).unwrap_or_default().as_nanos();
    Ok(i64::try_from(nanos).unwrap_or(i64::MAX))
}

/// A stamp's mtime as `read` has it: one if there's none, and zero if it
/// can't be told.
fn stamp_mtime(stamp: &Path, read: fn(&Path) -> Result<i64>) -> i64 {
    match read(stamp) {
        Ok(stamp) => stamp,
        Err(Error::Io(e)) if e.kind() == io::ErrorKind::NotFound => 1,
        Err(_) => 0,
    }
}

/// What says whether a shard's changed, from its mtime and its stamp's,
/// each as `read` has it: zero if either's zero. A shard never stamped
/// goes by its mtime alone.
fn seen_by(path: &Path, stamp: &Path, read: fn(&Path) -> Result<i64>) -> i64 {
    let dir = read(path).unwrap_or(0);
    let stamp = stamp_mtime(stamp, read);
    if dir == 0 || stamp == 0 {
        return 0;
    }
    match dir ^ stamp.rotate_left(32) {
        0 => 1,
        seen => seen,
    }
}

/// A blob written: its size, and its shard as stamped.
type Written = (u64, Option<Stamped>);

/// A shard's stamp's mtime as it was before this node changed the shard
/// and as it is after it's stamped, however recent, so a change of its own
/// is known as one; and the shard's directory's mtime after. That isn't
/// kept by every filesystem: Google Drive's through rclone changes it as
/// this node writes, and it's back to what Drive has seconds after.
#[derive(Debug, Clone, Copy)]
struct Stamped {
    was: i64,
    is: i64,
    dir: i64,
}

impl ShardStore {
    /// Open a directory, making it a volume if it isn't one.
    pub fn open(db: Db, dir: &Path) -> Result<Self> {
        // Its blocks may be private: a volume made here is its owner's
        crate::private::make_dir(dir)?;
        fs::create_dir_all(dir.join(".temp"))?;
        // Made since 0.24, nested; one with shards at the top and no
        // `SHARDING`, as it was
        let sharding = dir.join("SHARDING");
        if !sharding.exists() {
            fs::write(sharding, if has_shards_at_top(dir)? { SHARDING } else { NESTED })?;
        }
        let label = dir_label(dir)?;
        Self::with_label(db, dir, label)
    }

    /// Open a directory if it's the volume with this label, and not
    /// otherwise: a drive that isn't mounted, or something else mounted
    /// in its place.
    pub fn attach(db: Db, dir: &Path, label: Label) -> Result<Option<Self>> {
        // One that can't be read, as through a mount whose rclone has died
        // ("Transport endpoint is not connected"), isn't there to attach,
        // as one that's gone isn't; a label that isn't one still says so
        let found = match read_dir_label(dir) {
            Err(Error::Io(e)) if e.kind() != io::ErrorKind::InvalidData => None,
            found => found?,
        };
        if found != Some(label) {
            return Ok(None);
        }
        fs::create_dir_all(dir.join(".temp"))?;
        Self::with_label(db, dir, label).map(Some)
    }

    fn with_label(db: Db, dir: &Path, label: Label) -> Result<Self> {
        super::offset::schema(&db)?;
        // Only if it's new: opening a repo as it was doesn't wait for a writer
        let known: Option<Id> = db.conn()
            .prepare_cached("SELECT id FROM shard_dirs WHERE label = ?1")?
            .query_row([label.as_slice()], |row| row.get(0))
            .optional()?;
        let id: Id = match known {
            Some(id) => id,
            None => db.conn()
                .prepare_cached("INSERT INTO shard_dirs (label) VALUES (?1) ON CONFLICT (label) DO UPDATE SET label = label RETURNING id")?
                .query_row([label.as_slice()], |row| row.get(0))?,
        };
        Ok(Self { dir: fs::canonicalize(dir)?, label, id, db, threshold: Some(THRESHOLD), holes: OnceCell::new(), shared: Arc::default(), layout: Layout::of(dir)? })
    }

    /// The directory's identity as a volume.
    pub const fn label(&self) -> Label { self.label }

    pub fn dir(&self) -> &Path { &self.dir }

    /// The directory's id in `shard_dirs`, which `shard_files` are under.
    pub const fn id(&self) -> Id { self.id }

    /// Where the blob with this multihash is kept.
    pub fn path(&self, blob: Key<'_>) -> PathBuf {
        self.files().path(blob)
    }

    /// The directory's files, apart from its index, for threads to write.
    fn files(&self) -> Files<'_> {
        Files { dir: &self.dir, layout: self.layout, shared: &self.shared }
    }

    /// What writes into the directory from another thread.
    fn writer(&self) -> Writer {
        Writer { dir: self.dir.clone(), layout: self.layout, shared: Arc::clone(&self.shared) }
    }

    fn stamp_path(&self, shard: &str) -> PathBuf {
        self.files().stamp_path(shard)
    }

    /// Where the stamp of a blob's shard is.
    #[cfg(test)]
    pub(super) fn stamp_of(&self, blob: Key<'_>) -> PathBuf {
        self.stamp_path(&home(blob))
    }

    /// Stamp a shard this node changed, which was seen as `was` before.
    fn stamp(&self, shard: &str, was: i64) -> Result<()> {
        let stamped = self.files().stamp(shard, was)?;
        self.stamped(shard, stamped)
    }

    /// A shard's stamp's mtime now, to stamp it with once it's changed.
    fn stamp_raw(&self, shard: &str) -> i64 {
        self.files().stamp_raw(shard)
    }

    /// Note a shard this node changed, and stamped: if its stamp was as
    /// when the cache last said all that's in it, no one else has changed
    /// it since, and as it's cached as this node changed it, the cache
    /// still does. One changed by another meanwhile is listed again.
    fn stamped(&self, shard: &str, stamped: Option<Stamped>) -> Result<()> {
        let Some(Stamped { was, is, dir }) = stamped else {
            return Ok(());
        };
        match self.known(shard)? {
            Some(known) if was != 0 && is != 0 && known.stamp == was => {
                self.db.conn().prepare_cached("UPDATE shard_known SET stamp = ?3, ours = ?4 WHERE dir = ?1 AND shard = ?2")?.execute(params![self.id, shard, is, dir])?;
                Ok(())
            },
            _ => self.forget_known(shard),
        }
    }

    /// What a shard was when its cache last said all that's in it, if it's
    /// still believed to.
    fn known(&self, shard: &str) -> Result<Option<Known>> {
        Ok(self.db.conn()
            .prepare_cached("SELECT stamp, listed, ours FROM shard_known WHERE dir = ?1 AND shard = ?2")?
            .query_row(params![self.id, shard], |row| Ok(Known { stamp: row.get(0)?, listed: row.get(1)?, ours: row.get(2)? }))
            .optional()?)
    }

    /// Whether a shard's as when its cache last said all that's in it: its
    /// stamp unchanged, and its directory's mtime as listed or as this node
    /// left it. A writer that doesn't stamp changes the one; another node
    /// that does, the other.
    fn still_known(&self, shard: &str, path: &Path) -> Result<bool> {
        let (stamp, dir) = (stamp_mtime(&self.stamp_path(shard), mtime), mtime(path).unwrap_or(0));
        Ok(stamp != 0 && dir != 0 && self.known(shard)?.is_some_and(|known| known.stamp == stamp && (known.listed == dir || known.ours == Some(dir))))
    }

    fn forget_known(&self, shard: &str) -> Result<()> {
        self.db.conn().prepare_cached("DELETE FROM shard_known WHERE dir = ?1 AND shard = ?2")?.execute(params![self.id, shard])?;
        Ok(())
    }

    /// What says whether a shard's changed: its mtime and its stamp's,
    /// together, or zero if either's too recent to trust. A shard never
    /// stamped goes by its mtime alone.
    fn seen(&self, shard: &str, path: &Path) -> i64 {
        seen_by(path, &self.stamp_path(shard), mtime)
    }

    /// A temporary file in the directory, to become a blob.
    pub fn temp(&self) -> Result<NamedTempFile> {
        self.files().temp()
    }

    /// Make a temporary file the blob with this multihash, unless it's
    /// already here.
    pub fn persist(&self, file: NamedTempFile, blob: Key<'_>) -> Result<()> {
        let (size, stamped) = self.files().persist(file, blob)?;
        self.cache(blob, size)?;
        self.stamped(&home(blob), stamped)
    }

    /// Make a file the blob with this multihash, kept whole, by moving it
    /// here, as it is, read-only: whether it could be, which it can't from
    /// another filesystem or over a blob already here. Its roots are for
    /// the caller to record.
    pub fn adopt(&self, path: &Path, blob: Key<'_>) -> Result<bool> {
        let meta = fs::symlink_metadata(path)?;
        let dest = self.path(blob);
        let shard = dest.parent().unwrap_or(&self.dir);
        self.files().make_dir(shard)?;
        let mode = meta.permissions();
        // Only its ctime changes, so as imported in place it's unchanged
        fs::set_permissions(path, fs::Permissions::from_mode(MODE))?;
        let cwd = rustix::fs::CWD;
        let was = self.stamp_raw(&home(blob));
        if rustix::fs::renameat_with(cwd, path, cwd, &dest, rustix::fs::RenameFlags::NOREPLACE).is_err() {
            let _ = fs::set_permissions(path, mode);
            return Ok(false);
        }
        File::open(shard)?.sync_all()?;
        self.stamp(&home(blob), was)?;
        self.cache(blob, meta.len())?;
        Ok(true)
    }

    /// Give every blob here the mode blobs are given, as those kept before
    /// had other modes, returning how many were changed.
    pub fn give_modes(&self) -> Result<usize> {
        let mut changed = 0usize;
        for (_, shard) in self.shards()? {
            for entry in fs::read_dir(&shard)? {
                let entry = entry?;
                let meta = entry.metadata()?;
                if meta.is_file() && blob_of(&entry.file_name().to_string_lossy()).is_some() && meta.permissions().mode() & 0o7777 != MODE {
                    fs::set_permissions(entry.path(), fs::Permissions::from_mode(MODE))?;
                    changed = changed.saturating_add(1);
                }
            }
        }
        Ok(changed)
    }

    fn cache(&self, blob: Key<'_>, size: u64) -> Result<()> {
        let size = i64::try_from(size).map_err(|_| Error::Invalid { store: NAME, reason: "blob too large".into() })?;
        self.db.conn()
            .prepare_cached("INSERT OR REPLACE INTO shard_files (dir, blob, shard, size) VALUES (?1, ?2, ?3, ?4)")?
            .execute(params![self.id, self.db.intern(blob)?, home(blob), size])?;
        Ok(())
    }

    fn uncache(&self, blob: Id) -> Result<()> {
        self.db.conn()
            .prepare_cached("DELETE FROM shard_files WHERE dir = ?1 AND blob = ?2")?
            .execute([self.id, blob])?;
        Ok(())
    }

    /// A kept file was imported as `root`.
    pub fn record_root(&self, blob: Key<'_>, root: Key<'_>) -> Result<()> {
        self.db.conn()
            .prepare_cached("INSERT OR IGNORE INTO shard_roots (blob, root) VALUES (?1, ?2)")?
            .execute(params![self.db.intern(blob)?, self.db.intern(root)?])?;
        Ok(())
    }

    /// Whether files here can have holes made in them, which takes a
    /// filesystem that can, and another name, so the file's still by its
    /// own till what's made of it is settled: tried once, on a file of
    /// its own.
    pub fn makes_holes(&self) -> bool {
        *self.holes.get_or_init(|| {
            let Ok(mut file) = self.temp() else {
                return false;
            };
            let beside = file.path().with_extension("link");
            let linked = fs::hard_link(file.path(), &beside).is_ok();
            let _ = fs::remove_file(&beside);
            linked
                && io::Write::write_all(&mut file, &[1; 8192]).is_ok()
                && fallocate(file.as_file(), FallocateFlags::PUNCH_HOLE | FallocateFlags::KEEP_SIZE, 0, 4096).is_ok()
        })
    }

    /// Take files here to be unable to have holes, as on some filesystems.
    #[cfg(test)]
    pub fn without_holes(&self) {
        self.holes.set(false).expect("not yet tried");
    }

    /// Give a kept file the name of a part as well, which it's known by
    /// from here on, `left` bytes of it. Its own name stays till
    /// `make_holes`, once that's committed. A part of it there already had
    /// nothing this hasn't.
    pub fn set_apart(&self, blob: Key<'_>, part: Key<'_>, left: u64) -> Result<()> {
        if blob != part {
            let dest = self.path(part);
            self.files().make_dir(dest.parent().unwrap_or(&self.dir))?;
            let beside = self.dir.join(".temp").join(format!("{}.part", key(part)));
            let _ = fs::remove_file(&beside);
            fs::hard_link(self.path(blob), &beside)?;
            let was = self.stamp_raw(&home(part));
            fs::rename(&beside, &dest)?;
            // Renamed over another name of the same file, it stays
            let _ = fs::remove_file(&beside);
            // There for good before its other name's taken away
            File::open(dest.parent().unwrap_or(&self.dir))?.sync_all()?;
            self.stamp(&home(part), was)?;
            if let Some(id) = self.db.lookup(blob)? {
                self.uncache(id)?;
            }
        }
        self.cache(part, left)
    }

    /// Take away the whole file's name from a part, and the space of all
    /// of it but these ranges, each an offset and a length, in order.
    pub fn make_holes(&self, blob: Key<'_>, part: Key<'_>, ranges: impl IntoIterator<Item = (u64, u64)>) -> Result<()> {
        if blob != part {
            let was = self.stamp_raw(&home(blob));
            fs::remove_file(self.path(blob))?;
            self.stamp(&home(blob), was)?;
        }
        let path = self.path(part);
        let size = fs::metadata(&path)?.len();
        fs::set_permissions(&path, fs::Permissions::from_mode(0o600))?;
        let file = fs::OpenOptions::new().write(true).open(&path);
        fs::set_permissions(&path, fs::Permissions::from_mode(MODE))?;
        let file = file?;
        let mut at = 0u64;
        for (offset, len) in ranges.into_iter().chain([(size, 0)]) {
            if let Some(gap) = offset.checked_sub(at).filter(|&gap| gap > 0) {
                fallocate(&file, FallocateFlags::PUNCH_HOLE | FallocateFlags::KEEP_SIZE, at, gap).map_err(io::Error::from)?;
            }
            at = at.max(offset.saturating_add(len));
        }
        Ok(())
    }

    /// Let a blob go.
    pub fn forget(&self, blob: Key<'_>) -> Result<()> {
        if let Some(id) = self.db.lookup(blob)? {
            self.uncache(id)?;
        }
        let was = self.stamp_raw(&home(blob));
        match fs::remove_file(self.path(blob)) {
            Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(()),
            Err(e) => Err(e.into()),
            Ok(()) => self.stamp(&home(blob), was),
        }
    }

    /// Whether a blob is a kept file rather than a block.
    fn is_kept_file(&self, blob: Id) -> Result<bool> {
        Ok(self.db.conn().prepare_cached("SELECT 1 FROM shard_roots WHERE blob = ?1")?.exists([blob])?)
    }

    /// The shard directories, by name.
    fn shards(&self) -> Result<Vec<(String, PathBuf)>> {
        let mut shards = Vec::new();
        self.shards_in("", &mut shards)?;
        self.shards_in(&format!("{PARTS}/"), &mut shards)?;
        self.shards_in(&format!("{IDENTITIES}/"), &mut shards)?;
        Ok(shards)
    }

    /// The shards in one of the directories they're in, each named from
    /// the top. There are no parts till there's a part.
    fn shards_in(&self, within: &str, shards: &mut Vec<(String, PathBuf)>) -> Result<()> {
        let Some(found) = dirs_in(&self.dir.join(within), !within.is_empty())? else {
            return Ok(());
        };
        for (name, path) in found {
            match self.layout {
                Layout::Flat => shards.push((format!("{within}{name}"), path)),
                // Each a level of its own: `A`, holding `A/B`
                Layout::Nested => {
                    for (rest, path) in dirs_in(&path, true)?.unwrap_or_default() {
                        shards.push((format!("{within}{name}{rest}"), path));
                    }
                },
            }
        }
        Ok(())
    }

    /// Move a dissolved claim filed by its own name to where it's filed
    /// now: renamed over one there already, which has the same bytes.
    fn refile(&self, blob: Key<'_>, from: &Path) -> Result<()> {
        let dest = self.path(blob);
        self.files().make_dir(dest.parent().unwrap_or(&self.dir))?;
        let was = self.stamp_raw(&home(blob));
        fs::rename(from, &dest)?;
        self.stamp(&home(blob), was)
    }

    /// List a shard again and bring the cache up to date with it, adding
    /// the blocks it gained and lost to `changes`.
    fn relist(&self, shard: &str, path: &Path, changes: &mut Changes) -> Result<()> {
        let listing = self.list(shard, path)?;
        self.record(listing, changes)
    }

    /// List a shard, writing nothing to the database: on a remote volume
    /// each look is a round trip, which mustn't hold the write lock. Its
    /// mtime is as of before it was listed, and what's cached as of before
    /// that, so a block this node adds or lets go meanwhile isn't mistaken
    /// for one another node did. A shard that's gone lists as empty.
    fn list(&self, shard: &str, path: &Path) -> Result<Listing> {
        let mut found = BTreeMap::new();
        let cached: Vec<(Id, Vec<u8>)> = self.db.conn()
            .prepare_cached("SELECT s.blob, m.multihash FROM shard_files s JOIN multihashes m ON m.id = s.blob WHERE s.dir = ?1 AND s.shard = ?2")?
            .query_map(params![self.id, shard], |row| Ok((row.get(0)?, row.get(1)?)))?
            .collect::<rusqlite::Result<_>>()?;
        let filed = shard.starts_with(IDENTITIES);
        // What's filed by the digest of its bytes is read to be told, which
        // on a remote is a download each: only what isn't known by its name
        // already is
        let known: HashMap<String, Multihash> = if filed {
            cached.iter()
                .filter_map(|(_, bytes)| super::decode_key(NAME, bytes).ok())
                .map(|blob| (format!("{}.data", filed_as(blob.as_ref())), blob))
                .collect()
        } else {
            HashMap::new()
        };
        // As of before it's listed, so what changes meanwhile is listed again
        let (stamp, dir) = (stamp_mtime(&self.stamp_path(shard), mtime), mtime(path).unwrap_or(0));
        let seen = match fs::read_dir(path) {
            Ok(entries) => {
                let seen = self.seen(shard, path);
                for entry in entries {
                    let path = entry?.path();
                    let Some(name) = path.file_name().and_then(|name| name.to_str()) else {
                        continue;
                    };
                    let blob = if filed {
                        known.get(name).cloned().or_else(|| fs::read(&path).ok().and_then(|bytes| identity_of(name, &bytes)))
                    } else {
                        blob_of(name)
                    };
                    // As builds before 0.22.14 filed a dissolved claim:
                    // moved to where it's filed now, to be listed there
                    if let Some(old) = blob.as_ref().filter(|blob| !filed && is_identity(blob.as_ref())) {
                        self.refile(old.as_ref(), &path)?;
                        continue;
                    }
                    // Anything else isn't ours
                    if let Some(blob) = blob
                        && home(blob.as_ref()) == shard
                    {
                        let meta = fs::metadata(&path)?;
                        // Holes take nothing
                        let size = if is_part(blob.as_ref()) { meta.len().min(meta.blocks().saturating_mul(512)) } else { meta.len() };
                        found.insert(blob.to_bytes(), (blob, size));
                    }
                }
                Some(seen)
            },
            Err(e) if e.kind() == io::ErrorKind::NotFound => None,
            Err(e) => return Err(e.into()),
        };
        Ok(Listing { shard: shard.to_owned(), cached, found, seen, stamp, dir })
    }

    /// Bring the cache up to date with a shard as listed, adding the
    /// blocks it gained and lost to `changes`. What this node cached or
    /// let go since the listing stands: only what's still as it was when
    /// listed is changed.
    fn record(&self, listing: Listing, changes: &mut Changes) -> Result<()> {
        let Listing { shard, cached, mut found, seen, stamp, dir } = listing;
        for (id, bytes) in cached {
            if found.remove(&bytes).is_none() && self.is_cached(id)? {
                self.uncache(id)?;
                let blob = super::decode_key(NAME, &bytes)?;
                if !is_part(blob.as_ref()) && !self.is_kept_file(id)? {
                    changes.removed.push(blob);
                }
            }
        }
        for (blob, size) in found.into_values() {
            let id = self.db.intern(blob.as_ref())?;
            if self.is_cached(id)? {
                continue;
            }
            self.cache(blob.as_ref(), size)?;
            if !is_part(blob.as_ref()) && !self.is_kept_file(id)? {
                changes.added.push(blob);
            }
        }
        // Listed, the cache says all that's in it, till the shard changes
        if seen.is_some() && stamp != 0 && dir != 0 {
            self.db.conn()
                .prepare_cached("INSERT OR REPLACE INTO shard_known (dir, shard, stamp, listed, ours) VALUES (?1, ?2, ?3, ?4, NULL)")?
                .execute(params![self.id, shard, stamp, dir])?;
        } else {
            self.forget_known(&shard)?;
        }
        match seen {
            Some(seen) => self.db.conn()
                .prepare_cached("INSERT OR REPLACE INTO shard_mtimes (dir, shard, mtime) VALUES (?1, ?2, ?3)")?
                .execute(params![self.id, shard, seen])?,
            None => self.db.conn()
                .prepare_cached("DELETE FROM shard_mtimes WHERE dir = ?1 AND shard = ?2")?
                .execute(params![self.id, shard])?,
        };
        Ok(())
    }

    /// Whether a blob's cached as here.
    fn is_cached(&self, blob: Id) -> Result<bool> {
        Ok(self.db.conn().prepare_cached("SELECT 1 FROM shard_files WHERE dir = ?1 AND blob = ?2")?.exists([self.id, blob])?)
    }

    /// List a shard, then record it and hand on what it gained and lost,
    /// together, in a transaction of their own.
    fn catch_up_shard(&self, shard: &str, path: &Path, take: &mut dyn FnMut(Changes) -> Result<()>) -> Result<()> {
        let listing = self.list(shard, path)?;
        self.db.atomically(|| {
            let mut changes = Changes::default();
            self.record(listing, &mut changes)?;
            take(changes)
        })
    }
}

/// What went wrong, unless it was the database being busy: what was
/// being done is left for the next time.
fn unless_busy(done: Result<()>) -> Result<()> {
    match done {
        Err(e) if e.is_busy() => Ok(()),
        done => done,
    }
}

/// A shard as listed, before it's recorded.
struct Listing {
    shard: String,
    /// What was cached of it just before.
    cached: Vec<(Id, Vec<u8>)>,
    /// What's in it, by multihash, with each one's size.
    found: BTreeMap<Vec<u8>, (Multihash, u64)>,
    /// Its mtime, or none if it's gone.
    seen: Option<i64>,
    /// Its stamp's mtime and its directory's, or zero if too recent to
    /// trust, as of before it was listed.
    stamp: i64,
    dir: i64,
}

/// What a shard was when its cache last said all that's in it: its stamp's
/// mtime, its directory's as listed, and as this node's change left it.
struct Known {
    stamp: i64,
    listed: i64,
    ours: Option<i64>,
}

impl Store for ShardStore {
    fn name(&self) -> &'static str { NAME }

    /// A blob other blocks are ranges of stays: it's theirs too.
    fn remove(&self, key: Key<'_>) -> Result<Option<u64>> {
        let Some(id) = self.db.lookup(key)? else {
            return Ok(Some(0));
        };
        let conn = self.db.conn();
        if conn.prepare_cached("SELECT 1 FROM offset_ranges WHERE blob = ?1 AND block != ?1")?.exists([id])? {
            return Ok(None);
        }
        let size: Option<i64> = conn
            .prepare_cached("SELECT size FROM shard_files WHERE dir = ?1 AND blob = ?2")?
            .query_row([self.id, id], |row| row.get(0))
            .optional()?;
        self.forget(key)?;
        Ok(Some(size.map_or(0, |size| u64::try_from(size).unwrap_or_default())))
    }

    /// List again only the shards whose mtime or stamp has changed since
    /// they were last listed, and forget those which are gone: each shard
    /// listed with no transaction open, then recorded in one of its own.
    ///
    /// A shard whose recording finds the database busy is left for the
    /// next time, and the rest go on: given up on whole, each time's
    /// listings went with it, and on miny the next listed them all again,
    /// each time longer, up to three minutes.
    fn catch_up(&self, take: &mut dyn FnMut(Changes) -> Result<()>) -> Result<()> {
        let mut listed = Vec::new();
        for (shard, path) in self.shards()? {
            let seen: Option<i64> = self.db.conn()
                .prepare_cached("SELECT mtime FROM shard_mtimes WHERE dir = ?1 AND shard = ?2")?
                .query_row(params![self.id, shard], |row| row.get(0))
                .optional()?;
            // Zero is a shard that was too recent to trust
            let now = self.seen(&shard, &path);
            if seen.is_none_or(|seen| seen == 0 || seen != now) {
                // As when its cache last said all that's in it, as no one
                // but this node has changed it since: no listing, which on
                // a remote volume is a round trip each
                let caught_up = if now != 0 && self.still_known(&shard, &path)? {
                    self.db.conn().prepare_cached("INSERT OR REPLACE INTO shard_mtimes (dir, shard, mtime) VALUES (?1, ?2, ?3)")?.execute(params![self.id, shard, now]).map(drop).map_err(Error::from)
                } else {
                    self.catch_up_shard(&shard, &path, take)
                };
                unless_busy(caught_up)?;
            }
            listed.push(shard);
        }
        let known: Vec<String> = self.db.conn()
            .prepare_cached("SELECT DISTINCT shard FROM shard_files WHERE dir = ?1")?
            .query_map([self.id], |row| row.get(0))?
            .collect::<rusqlite::Result<_>>()?;
        for shard in known.iter().filter(|shard| !listed.contains(shard)) {
            unless_busy(self.catch_up_shard(shard, &self.files().shard_dir(shard), take))?;
        }
        Ok(())
    }

    fn size_of(&self, key: Key<'_>) -> Result<Option<u64>> {
        self.listed_size(key)
    }

    /// List every shard again.
    fn rescan(&self) -> Result<()> {
        self.db.atomically(|| {
            self.db.conn().execute("DELETE FROM shard_files WHERE dir = ?1", [self.id])?;
            self.db.conn().execute("DELETE FROM shard_mtimes WHERE dir = ?1", [self.id])?;
            self.db.conn().execute("DELETE FROM shard_known WHERE dir = ?1", [self.id])?;
            let mut changes = Changes::default();
            for (shard, path) in self.shards()? {
                self.relist(&shard, &path, &mut changes)?;
            }
            Ok(())
        })
    }
}

impl ShardStore {
    /// A blob's size, as last listed.
    fn listed_size(&self, key: Key<'_>) -> Result<Option<u64>> {
        let size: Option<i64> = self.db.conn()
            .prepare_cached("SELECT s.size FROM multihashes m JOIN shard_files s ON s.blob = m.id WHERE m.multihash = ?1 AND s.dir = ?2")?
            .query_row(params![key.to_bytes(), self.id], |row| row.get(0))
            .optional()?;
        Ok(size.and_then(|size| u64::try_from(size).ok()))
    }
}

impl BlockIndex for ShardStore {
    fn has(&self, key: Key<'_>) -> Result<bool> {
        Ok(self.db.conn()
            .prepare_cached(
                "SELECT 1 FROM multihashes m JOIN shard_files s ON s.blob = m.id WHERE m.multihash = ?1 AND s.dir = ?2",
            )?
            .exists(params![key.to_bytes(), self.id])?)
    }

    /// Every blob but kept files, whole or in part, which aren't blocks.
    fn keys(&self) -> Result<Vec<Multihash>> {
        let mut stmt = self.db.conn().prepare_cached(
            "SELECT m.multihash FROM shard_files s JOIN multihashes m ON m.id = s.blob
             WHERE s.dir = ?1 AND s.blob NOT IN (SELECT blob FROM shard_roots)",
        )?;
        let rows = stmt.query_map([self.id], |row| row.get::<_, Vec<u8>>(0))?;
        rows.map(|bytes| super::decode_key(NAME, &bytes?)).filter(|blob| !blob.as_ref().is_ok_and(|blob| is_part(blob.as_ref()))).collect()
    }
}

impl BlockSource for ShardStore {
    fn get(&self, key: Key<'_>) -> Result<Option<Vec<u8>>> {
        if !self.has(key)? {
            return Ok(None);
        }
        let path = self.path(key);
        match fs::read(&path) {
            Ok(data) => Ok(Some(data)),
            Err(e) if e.kind() == io::ErrorKind::NotFound => Err(Error::Missing(path)),
            Err(e) => Err(e.into()),
        }
    }
}

impl BlockStore for ShardStore {
    fn put(&self, block: &Block) -> Result<Put> {
        if let Some(put) = self.to_write(block)? {
            return Ok(put);
        }
        self.wrote(block, Wrote(self.files().write(block)))
    }

    /// Several written at once, as where each waits on a remote, through
    /// rclone, most of a block's time is waiting.
    fn put_many(&self, blocks: &[&Block]) -> Vec<Result<Put>> {
        let mut puts: Vec<Option<Result<Put>>> = Vec::with_capacity(blocks.len());
        let mut writing = Vec::new();
        for (i, &block) in blocks.iter().enumerate() {
            match self.to_write(block) {
                Ok(None) => {
                    writing.push((i, block));
                    puts.push(None);
                },
                settled => puts.push(Some(settled.map(|put| put.unwrap_or(Put::Stored)))),
            }
        }
        let writer = self.writer();
        let wrote = write_all(&writing.iter().map(|&(_, block)| (&writer, block)).collect::<Vec<_>>());
        for ((i, block), wrote) in writing.into_iter().zip(wrote) {
            if let Some(slot) = puts.get_mut(i) {
                *slot = Some(self.wrote(block, wrote));
            }
        }
        puts.into_iter().map(|put| put.unwrap_or_else(|| Err(Error::Io(io::Error::other("a block was never written"))))).collect()
    }

    fn to_write(&self, block: &Block) -> Result<Option<Put>> {
        if self.threshold.is_some_and(|threshold| block.data().len() <= threshold) {
            return Ok(Some(Put::Declined));
        }
        Ok(self.has(block.cid().multihash())?.then_some(Put::Stored))
    }

    fn writer(&self) -> Option<Writer> {
        Some(Self::writer(self))
    }

    fn wrote(&self, block: &Block, wrote: Wrote) -> Result<Put> {
        let (size, stamped) = wrote.0?;
        let blob = block.cid().multihash();
        self.cache(blob, size)?;
        self.stamped(&home(blob), stamped)?;
        Ok(Put::Stored)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::cid::Cidv1Spec;
    use crate::testutil::Scratch;

    /// A volume whose directory's gone, as when the mount it's on went
    /// away, isn't made again where it was: on miny, rclone was killed and
    /// the node went on writing blocks under the empty mount point, onto
    /// the machine's own disk, where rclone then wouldn't mount over them.
    /// Writes fail as the volume's gone, and go on once it's back.
    #[test]
    fn a_volume_whose_directory_is_gone_isnt_made_again() {
        let scratch = Scratch::new("shards-gone");
        let dir = scratch.path().join("mount/volume");
        let mut store = ShardStore::open(Db::memory().expect("db"), &dir).expect("shards");
        store.threshold = None;
        let made = |n: u32| Block::hash(Cidv1Spec::default(), format!("block {n}").into_bytes().into());
        assert!(matches!(store.put(&made(0)).expect("put"), Put::Stored));
        let away = scratch.path().join("away");
        fs::rename(&dir, &away).expect("unmounted");
        assert!(matches!(store.put(&made(1)), Err(crate::store::Error::VolumeGone(_))));
        let puts = store.put_many(&[&made(2), &made(3)]);
        assert!(puts.iter().all(|put| matches!(put, Err(crate::store::Error::VolumeGone(_)))), "{puts:?}");
        assert!(!dir.exists(), "nothing made where it was");
        fs::rename(&away, &dir).expect("mounted again");
        assert!(matches!(store.put(&made(1)).expect("put"), Put::Stored));
        assert!(store.has(made(0).cid().multihash()).expect("has") && store.has(made(1).cid().multihash()).expect("has"));
    }

    /// A directory made now nests its shards, `AB` in `A/B`, each stamp
    /// beside its shard; one made before stays flat, as its `SHARDING`
    /// says, or as its shards at the top do without one. Another store
    /// opening either finds what's there.
    #[test]
    fn shards_are_nested_in_a_new_directory_and_flat_in_an_old_one() {
        let scratch = Scratch::new("shards-layout");
        let block = Block::hash(Cidv1Spec::default(), b"laid out".to_vec().into());
        let key = block.cid().multihash();
        let shard = home(key);
        let (first, second) = shard.split_at(1);
        let put_and_find = |dir: &Path| {
            let mut store = ShardStore::open(Db::memory().expect("db"), dir).expect("shards");
            store.threshold = None;
            assert!(matches!(store.put(&block).expect("put"), Put::Stored));
            let other = ShardStore::open(Db::memory().expect("db"), dir).expect("again");
            std::thread::sleep(SETTLED + Duration::from_millis(100));
            let mut added = Vec::new();
            other.catch_up(&mut |changes| { added.extend(changes.added); Ok(()) }).expect("catch up");
            assert_eq!(added.iter().map(Multihash::to_bytes).collect::<Vec<_>>(), [key.to_bytes()], "{}", dir.display());
            store
        };
        let new = scratch.path().join("new");
        let store = put_and_find(&new);
        assert_eq!(fs::read_to_string(new.join("SHARDING")).expect("sharding"), NESTED);
        assert_eq!(store.path(key).parent(), Some(new.canonicalize().expect("dir").join(first).join(second).as_path()));
        assert!(new.join(first).join(format!(".{second}.stamp")).exists());
        assert!(!new.join(STAMPS).exists());

        let old = scratch.path().join("old");
        fs::create_dir_all(&old).expect("mkdir");
        fs::write(old.join("SHARDING"), SHARDING).expect("sharding");
        let store = put_and_find(&old);
        assert_eq!(store.path(key).parent(), Some(old.canonicalize().expect("dir").join(&shard).as_path()));
        assert!(old.join(STAMPS).join(&shard).exists());

        let unsaid = scratch.path().join("unsaid");
        fs::create_dir_all(unsaid.join("AB")).expect("a shard");
        let store = put_and_find(&unsaid);
        assert_eq!(fs::read_to_string(unsaid.join("SHARDING")).expect("sharding"), SHARDING);
        assert_eq!(store.path(key).parent(), Some(unsaid.canonicalize().expect("dir").join(&shard).as_path()));
    }

    /// What this node adds or lets go while a shard's being listed, with
    /// no transaction open, isn't taken for what another node did.
    #[test]
    fn whats_done_here_while_a_shard_is_listed_stands() {
        let scratch = Scratch::new("shards-listed-meanwhile");
        let mut store = ShardStore::open(Db::memory().expect("db"), &scratch.path().join("shards")).expect("shards");
        store.threshold = None;
        let block = Block::hash(Cidv1Spec::default(), b"added meanwhile".to_vec().into());
        let key = block.cid().multihash();
        let shard = home(key);
        let path = store.files().shard_dir(&shard);
        // A listing takes what's cached, then reads the shard: here a
        // block's added between the two
        let before = store.list(&shard, &path).expect("list");
        assert!(matches!(store.put(&block).expect("put"), Put::Stored));
        let after = store.list(&shard, &path).expect("list");
        let mut changes = Changes::default();
        store.record(Listing { cached: before.cached, ..after }, &mut changes).expect("record");
        assert!(store.has(key).expect("has"), "still cached");
        assert!(changes.added.is_empty() && changes.removed.is_empty(), "nothing anyone else did: {changes:?}");
        // And here one's let go between the two
        let before = store.list(&shard, &path).expect("list");
        store.forget(key).expect("forget");
        let after = store.list(&shard, &path).expect("list");
        let mut changes = Changes::default();
        store.record(Listing { cached: before.cached, ..after }, &mut changes).expect("record");
        assert!(!store.has(key).expect("has"), "not cached again");
        assert!(changes.added.is_empty() && changes.removed.is_empty(), "nothing anyone else did: {changes:?}");
    }

    /// A shard this node changed, as no one else did since it was listed,
    /// isn't listed again to catch up: its cache is what it did. On Drive a
    /// node starting listed every shard it had written to, for 24 minutes,
    /// and Drive keeps no directory's mtime, so it's by the stamp alone.
    /// One that another node changed since is listed all the same.
    #[test]
    fn a_shard_changed_only_here_isnt_listed_again() {
        use std::os::unix::fs::PermissionsExt as _;
        let scratch = Scratch::new("shards-ours");
        let dir = scratch.path().join("shards");
        let mut store = ShardStore::open(Db::memory().expect("db"), &dir).expect("shards");
        store.threshold = None;
        let made = |n: u32| Block::hash(Cidv1Spec::default(), format!("block {n}").into_bytes().into());
        let first = made(0);
        let shard = home(first.cid().multihash());
        let path = store.files().shard_dir(&shard);
        // Another in the same shard, for another node to write
        let theirs = (1..200_000).map(made).find(|block| home(block.cid().multihash()) == shard).expect("one in the shard");
        assert!(matches!(store.put(&first).expect("put"), Put::Stored));
        std::thread::sleep(SETTLED + Duration::from_millis(100));
        store.catch_up(&mut |_| Ok(())).expect("listed");
        // Let go of here, then caught up with, unreadable: it isn't listed,
        // whether its directory's mtime is as this node's change left it,
        // or back to what it was, as on Google Drive through rclone
        let was = fs::metadata(&path).and_then(|meta| meta.modified()).expect("mtime");
        store.forget(first.cid().multihash()).expect("forget");
        std::thread::sleep(SETTLED + Duration::from_millis(100));
        File::open(&path).expect("shard").set_modified(was).expect("touch");
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o000)).expect("chmod");
        let caught_up = store.catch_up(&mut |_| Ok(()));
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)).expect("chmod");
        caught_up.expect("not listed");
        assert!(!store.has(first.cid().multihash()).expect("has"));
        // Put back, its directory's mtime as that left it, as on a disk
        assert!(matches!(store.put(&first).expect("put"), Put::Stored));
        std::thread::sleep(SETTLED + Duration::from_millis(100));
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o000)).expect("chmod");
        let caught_up = store.catch_up(&mut |_| Ok(()));
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)).expect("chmod");
        caught_up.expect("not listed");
        assert!(store.has(first.cid().multihash()).expect("has"));
        // Then changed by another node: listed, and what it wrote is found
        let mut other = ShardStore::open(Db::memory().expect("db"), &dir).expect("shards");
        other.threshold = None;
        assert!(matches!(other.put(&theirs).expect("put"), Put::Stored));
        std::thread::sleep(SETTLED + Duration::from_millis(100));
        let mut added = Vec::new();
        store.catch_up(&mut |changes| {
            added.extend(changes.added);
            Ok(())
        }).expect("catch up");
        assert_eq!(added, vec![theirs.cid().multihash()], "the other node's block, found");
    }

}
