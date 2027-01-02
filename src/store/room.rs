//! Room for leaves: the volumes that take copies, each with the capacity
//! stated of it, and what space costs on each.
//!
//! A volume takes copies only once its capacity is stated, never guessed,
//! as `[volume.<name>] capacity`: the repo's own database and shards are
//! one volume, `default`, and the rest are added with `hk volume add`. A
//! capacity is a size, or a share of the room on the volume's filesystem,
//! which is what's kept there and what's free. Volumes on one filesystem
//! share one fill, their capacities summed, as the database and the
//! shards do. New
//! leaves go on whichever filesystem space costs least on, with the leaf;
//! structure stays in the repo's own database, where it's queried. With
//! no capacity stated anywhere, as for a command run with no config,
//! blocks go where they always have. See the wiki's "Replication as a
//! Balance", "Choosing a volume".

use std::cell::Cell;
use std::collections::BTreeMap;
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};

use crate::balance::Fill;
use crate::config::Capacity;
use crate::block::Block;
use crate::cid::{BaseCid as _, CidRef as _};
use crate::dag::Provenance;
use super::volume::Label;
use super::{Catalog, Id, Key, Offer, Placement, Put, Result, Writer, Wrote, free_space};

/// How long what's stored on each filesystem is believed, as measured
/// and placed since, before it's measured again: others write to the
/// repo too, and let go of what's in it.
const MEASURED: std::time::Duration = std::time::Duration::from_mins(1);

/// What's stored on each volume, in bytes: each block there counts as the
/// most any account's holding of it says it is, as `count_stored` would
/// find, but kept as blocks come and go and holdings change, by whatever
/// build or process changes them, so it's never counted by looking at
/// every block. And the few blocks held for the public, indexed.
const STORED: &str = "
    CREATE TABLE IF NOT EXISTS stored (
        volume INTEGER PRIMARY KEY,
        bytes INTEGER NOT NULL DEFAULT 0
    );
    CREATE TRIGGER IF NOT EXISTS stored_added AFTER INSERT ON blocks BEGIN
        INSERT OR IGNORE INTO stored (volume) VALUES (NEW.volume);
        UPDATE stored SET bytes = bytes + coalesce((SELECT max(size) FROM holdings WHERE block = NEW.block), 0) WHERE volume = NEW.volume;
    END;
    CREATE TRIGGER IF NOT EXISTS stored_removed AFTER DELETE ON blocks BEGIN
        UPDATE stored SET bytes = bytes - coalesce((SELECT max(size) FROM holdings WHERE block = OLD.block), 0) WHERE volume = OLD.volume;
    END;
    -- A holding changes what its block counts as only if it's the biggest
    CREATE TRIGGER IF NOT EXISTS stored_held AFTER INSERT ON holdings BEGIN
        UPDATE stored SET bytes = bytes + (SELECT max(NEW.size, m) - m FROM (SELECT coalesce(max(size), 0) AS m FROM holdings WHERE block = NEW.block AND uid != NEW.uid))
            WHERE volume IN (SELECT volume FROM blocks WHERE block = NEW.block);
    END;
    CREATE TRIGGER IF NOT EXISTS stored_resized AFTER UPDATE OF size ON holdings WHEN NEW.size != OLD.size BEGIN
        UPDATE stored SET bytes = bytes + (SELECT max(NEW.size, m) - max(OLD.size, m) FROM (SELECT coalesce(max(size), 0) AS m FROM holdings WHERE block = NEW.block AND uid != NEW.uid))
            WHERE volume IN (SELECT volume FROM blocks WHERE block = NEW.block);
    END;
    CREATE TRIGGER IF NOT EXISTS stored_unheld AFTER DELETE ON holdings BEGIN
        UPDATE stored SET bytes = bytes + (SELECT m - max(OLD.size, m) FROM (SELECT coalesce(max(size), 0) AS m FROM holdings WHERE block = OLD.block AND uid != OLD.uid))
            WHERE volume IN (SELECT volume FROM blocks WHERE block = OLD.block);
    END;
    CREATE INDEX IF NOT EXISTS uses_public ON uses (lease) WHERE public;";

/// The capacities stated: the repo's own volumes', its database and its
/// shards, as one, and each other volume's, by name.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Capacities {
    pub own: Option<Capacity>,
    pub volumes: BTreeMap<String, Capacity>,
}

impl Capacities {
    /// As a repo's config states them, with `[volume.default]` the repo's
    /// own; unsaid, what a node's `capacity` or `target` once said of
    /// them. `over` says over the config, as a flag does.
    pub fn of(config: &crate::config::Config, node: &crate::config::Node, over: Option<Capacity>) -> Self {
        let mut volumes: BTreeMap<String, Capacity> = config.volume.iter().filter_map(|(name, volume)| Some((name.clone(), volume.capacity?))).collect();
        let said = volumes.remove(crate::config::DEFAULT_VOLUME);
        Self { own: over.or(said).or(node.capacity).or(node.target), volumes }
    }
}

/// What came of loading volumes by their capacities.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Loading {
    /// Whether the repo's own volumes take copies, having a capacity.
    pub own: bool,
    /// The attached volumes which take no copies, having none.
    pub unstated: Vec<String>,
    /// The volumes a capacity's stated for which aren't attached.
    pub missing: Vec<String>,
    /// How many volumes take copies, the repo's own counting as one.
    pub loaded: usize,
}

/// The volumes on one filesystem that take copies: what they may hold
/// together, and what they hold, as last measured and placed since.
#[derive(Debug)]
pub struct Filesystem {
    pub names: Vec<String>,
    /// The volumes, by index in the catalog's.
    volumes: Vec<usize>,
    /// Their capacities: in bytes, and as shares of the room, summed.
    bytes: u64,
    share: f64,
    /// The room on it, what's kept and what's free, as last measured:
    /// what a share is of. It holds as the volumes fill, each byte kept
    /// one less free.
    room_measured: Cell<u64>,
    /// Its device, if it's mounted somewhere: what volumes sharing it are
    /// known by.
    dev: Option<u64>,
    path: Option<PathBuf>,
    stored: Cell<u64>,
    /// Of what's stored, what's held only for the public.
    public: Cell<u64>,
}

impl Filesystem {
    /// The most to keep here: the sizes stated, and the shares of the room
    /// as last measured, at most all of it.
    pub fn capacity(&self) -> u64 {
        Capacity::Share(self.share.min(1.0)).of(self.room_measured.get()).saturating_add(self.bytes)
    }

    /// What's stored here, as last measured and placed since.
    pub const fn stored(&self) -> u64 {
        self.stored.get()
    }

    /// Of that, what's held for the public.
    pub const fn public(&self) -> u64 {
        self.public.get()
    }

    /// How full it is for the node's own copies: as if what's held for
    /// the public weren't there, so it costs `(S − P)/(C − S)`.
    pub fn fill(&self) -> Fill {
        let public = self.public().min(self.stored());
        Fill { stored: self.stored().saturating_sub(public), capacity: self.capacity().saturating_sub(public) }
    }

    /// The space others may fill: what's under the capacity, and free on
    /// the disk, if that's known.
    pub fn room(&self) -> u64 {
        let under = self.capacity().saturating_sub(self.stored());
        self.path.as_deref().and_then(free_space).map_or(under, |free| free.min(under))
    }

    /// Count a volume's capacity in.
    fn add(&mut self, capacity: Capacity) {
        match capacity {
            Capacity::Bytes(bytes) => self.bytes = self.bytes.saturating_add(bytes),
            Capacity::Share(share) => self.share += share,
        }
    }

    fn took(&self, bytes: u64) {
        self.stored.set(self.stored().saturating_add(bytes));
    }

    fn gave(&self, bytes: u64) {
        self.stored.set(self.stored().saturating_sub(bytes));
    }
}

/// A volume's device, if it's mounted somewhere.
fn dev_of(path: Option<&Path>) -> Option<u64> {
    std::fs::metadata(path?).ok().map(|meta| meta.dev())
}

impl Catalog {
    /// Take copies on the volumes these capacities are stated for, and on
    /// no others. Volumes on one filesystem share one fill.
    pub fn load_volumes(&mut self, capacities: &Capacities) -> Loading {
        let own = self.placed_volumes();
        let mut loading = Loading { own: capacities.own.is_some(), ..Loading::default() };
        let mut units: Vec<(Vec<usize>, Capacity)> = capacities.own.map(|capacity| (own.clone(), capacity)).into_iter().collect();
        for (v, volume) in self.volumes.iter().enumerate() {
            if own.contains(&v) {
                continue;
            }
            match capacities.volumes.get(&volume.name) {
                Some(&capacity) => units.push((vec![v], capacity)),
                None => loading.unstated.push(volume.name.clone()),
            }
        }
        loading.missing = capacities.volumes.keys().filter(|name| !self.volumes.iter().any(|volume| volume.name == **name)).cloned().collect();
        loading.loaded = units.len();
        let mut filesystems: Vec<Filesystem> = Vec::new();
        for (volumes, capacity) in units {
            let path = volumes.first().and_then(|&v| self.volumes.get(v)?.path()).map(Path::to_owned);
            let dev = dev_of(path.as_deref());
            let names: Vec<String> = volumes.iter().filter_map(|&v| Some(self.volumes.get(v)?.name.clone())).collect();
            if let Some(filesystem) = filesystems.iter_mut().find(|filesystem| dev.is_some() && filesystem.dev == dev) {
                filesystem.volumes.extend(volumes);
                filesystem.names.extend(names);
                filesystem.add(capacity);
            }
            else {
                let mut filesystem = Filesystem { names, volumes, bytes: 0, share: 0.0, room_measured: Cell::new(0), dev, path, stored: Cell::new(0), public: Cell::new(0) };
                filesystem.add(capacity);
                filesystems.push(filesystem);
            }
        }
        self.filesystems = filesystems;
        self.measured.set(None);
        loading
    }

    /// The filesystems that take copies.
    pub fn filesystems(&self) -> Result<&[Filesystem]> {
        self.measure_if_stale()?;
        Ok(&self.filesystems)
    }

    /// The repo's own volumes, the database and the shards: those new
    /// blocks are placed in as they always were.
    pub(super) fn placed_volumes(&self) -> Vec<usize> {
        let mut own: Vec<usize> = self.placement.iter().map(|&(v, _)| v).collect();
        own.sort_unstable();
        own.dedup();
        own
    }

    /// The repo's own volumes, and those that take copies: those whose
    /// copies this node may let go of.
    pub(super) fn own_volumes(&self) -> Vec<usize> {
        let mut own = self.placed_volumes();
        own.extend(self.filesystems.iter().flat_map(|filesystem| filesystem.volumes.iter().copied()));
        own.sort_unstable();
        own.dedup();
        own
    }

    /// Keep count of what's stored on each volume (`STORED`), counted
    /// first from scratch.
    pub(super) fn keep_count_of_stored(&self) -> Result<()> {
        self.db.conn().execute_batch(STORED)?;
        self.migrate("what's stored on each volume is counted", Self::count_stored)
    }

    /// Count what's stored on each volume from scratch, by looking at
    /// every block: once, when the count's first kept (`STORED`), and when
    /// everything's looked at anyway, as `hk node trim` does.
    pub fn count_stored(&self) -> Result<()> {
        self.db.conn().execute_batch(
            "DELETE FROM stored;
             INSERT INTO stored (volume, bytes)
                 SELECT b.volume, coalesce(sum((SELECT max(size) FROM holdings h WHERE h.block = b.block)), 0) FROM blocks b GROUP BY b.volume;",
        )?;
        Ok(())
    }

    /// Measure what's stored on each filesystem again, as counted, and
    /// what of it's held for the public, as trim last found.
    pub fn measure(&self) -> Result<()> {
        for filesystem in &self.filesystems {
            let ids: Vec<String> = filesystem.volumes.iter().filter_map(|&v| self.ids.get(v)).map(ToString::to_string).collect();
            let ids = ids.join(", ");
            let stored: i64 = self.db.conn().prepare_cached(&format!("SELECT coalesce(sum(bytes), 0) FROM stored WHERE volume IN ({ids})"))?.query_row([], |row| row.get(0))?;
            let public: i64 = self.db.conn()
                .prepare_cached(&format!(
                    "SELECT coalesce(sum((SELECT max(size) FROM holdings h WHERE h.block = u.block)), 0) FROM uses u
                     WHERE u.public AND u.lease > ?1 AND EXISTS (SELECT 1 FROM blocks b WHERE b.block = u.block AND b.volume IN ({ids}))"
                ))?
                .query_row([i64::try_from(super::now()).unwrap_or(i64::MAX)], |row| row.get(0))?;
            let stored = u64::try_from(stored).unwrap_or_default();
            filesystem.stored.set(stored);
            filesystem.public.set(u64::try_from(public).unwrap_or_default());
            let free = filesystem.path.as_deref().and_then(free_space).unwrap_or_default();
            filesystem.room_measured.set(stored.saturating_add(free));
        }
        self.measured.set(Some(std::time::Instant::now()));
        Ok(())
    }

    fn measure_if_stale(&self) -> Result<()> {
        if self.measured.get().is_none_or(|at| at.elapsed() >= MEASURED) {
            self.measure()?;
        }
        Ok(())
    }

    /// The filesystems with room for this much, cheapest with it first.
    fn cheapest_for(&self, size: u64) -> Vec<usize> {
        let mut found: Vec<(f64, usize)> = self.filesystems.iter().enumerate().filter(|(_, filesystem)| filesystem.room() >= size).map(|(f, filesystem)| (filesystem.fill().cost_with(size), f)).collect();
        found.sort_by(|(a, _), (b, _)| a.total_cmp(b));
        found.into_iter().map(|(_, f)| f).collect()
    }

    /// The filesystem space costs least on, if any take copies.
    fn cheapest(&self) -> Result<Option<&Filesystem>> {
        Ok(self.filesystems()?.iter().min_by(|a, b| a.fill().cost().total_cmp(&b.fill().cost())))
    }

    /// The filesystem a volume's on, if it takes copies.
    fn filesystem_of(&self, v: usize) -> Option<&Filesystem> {
        self.filesystems.iter().find(|filesystem| filesystem.volumes.contains(&v))
    }

    /// Note bytes let go of on a volume, till what's stored is measured
    /// again.
    pub(super) fn gave(&self, v: usize, bytes: u64) {
        if let Some(filesystem) = self.filesystem_of(v) {
            filesystem.gave(bytes);
        }
    }

    /// How full this node is for its own copies, if that's known: where
    /// space costs least, which is where a block it's sent would go.
    pub fn fill(&self) -> Result<Option<Fill>> {
        Ok(self.cheapest()?.map(Filesystem::fill))
    }

    /// Where this catalog would keep a block another node sends it: the
    /// filesystem space costs least on, with its room and how full it is;
    /// with none taking copies, its own volume, or failing that its first.
    pub fn offer(&self) -> Result<Offer> {
        if let Some(filesystem) = self.cheapest()?
            && let Some(&id) = filesystem.volumes.first().and_then(|&v| self.ids.get(v))
        {
            return Ok(Offer { risks: self.risks(id)?, free: Some(filesystem.room()), fill: Some(filesystem.fill()) });
        }
        let v = self.own().unwrap_or_default();
        let (Some(&id), Some(volume)) = (self.ids.get(v), self.volumes.get(v)) else {
            return Ok(Offer { risks: Vec::new(), free: None, fill: None });
        };
        Ok(Offer { risks: self.risks(id)?, free: volume.path().and_then(free_space), fill: None })
    }

    /// The most room for a block on any filesystem that takes copies; with
    /// none, what's free on the catalog's own volume, if that's known.
    pub fn room(&self) -> Result<Option<u64>> {
        if self.filesystems.is_empty() {
            return Ok(self.offer()?.free);
        }
        Ok(self.filesystems()?.iter().map(Filesystem::room).max())
    }

    /// How full the public's share is, if what it's of is known: what's
    /// held for the public, of `share` of every capacity together. The
    /// public's share is the node's, whatever volume its copies are on.
    pub fn public_fill(&self, share: f64) -> Result<Option<Fill>> {
        let filesystems = self.filesystems()?;
        if filesystems.is_empty() {
            return Ok(None);
        }
        let capacity = filesystems.iter().fold(0u64, |sum, filesystem| sum.saturating_add(filesystem.capacity()));
        let public = filesystems.iter().fold(0u64, |sum, filesystem| sum.saturating_add(filesystem.public()));
        Ok(Some(Fill { stored: public, capacity: crate::balance::share_of(capacity, share) }))
    }

    /// What space costs the copies of a block on these volumes, by label:
    /// the most it costs on any of them, as all of them would go; full for
    /// a copy on a volume that takes none. None if no volume takes copies,
    /// so how full this node is isn't known.
    pub fn copy_cost(&self, labels: &[Vec<u8>]) -> Result<Option<f64>> {
        if self.filesystems()?.is_empty() {
            return Ok(None);
        }
        let cost = labels
            .iter()
            .map(|label| {
                let v = self.volumes.iter().position(|volume| volume.label().as_slice() == label.as_slice());
                v.and_then(|v| self.filesystem_of(v)).map_or(f64::INFINITY, |filesystem| filesystem.fill().cost())
            })
            .fold(0.0, f64::max);
        Ok(Some(cost))
    }

    /// Put a leaf on whichever filesystem space costs least on with it,
    /// of those with room; or as a range of the file it's from, if it's
    /// kept in place, which takes no room. None if no volume takes copies
    /// or has room, to place it as blocks always were.
    pub(super) fn place_leaf(&self, block: &Block, provenance: Provenance<'_>) -> Result<Option<Placement>> {
        if self.filesystems.is_empty() {
            return Ok(None);
        }
        for &(v, s) in &self.placement {
            let Some(store) = self.volumes.get(v).and_then(|volume| volume.stores().get(s)) else {
                continue;
            };
            if store.name() == "offset" && store.put_from(block, provenance)? == Put::Stored {
                return Ok(Some((v, store.name().to_owned())));
            }
        }
        self.measure_if_stale()?;
        for f in self.cheapest_for(crate::dag::len64(block.data())) {
            if let Some(placed) = self.place_on(f, block, provenance)? {
                return Ok(Some(placed));
            }
        }
        Ok(None)
    }

    /// Put a block on a filesystem: in the repo's own volumes as their
    /// stores are offered blocks, if it holds them, then in each other
    /// volume's stores in turn. None if none takes it.
    fn place_on(&self, f: usize, block: &Block, provenance: Provenance<'_>) -> Result<Option<Placement>> {
        let Some(filesystem) = self.filesystems.get(f) else {
            return Ok(None);
        };
        for (v, s) in self.stores_on(f) {
            let Some(store) = self.volumes.get(v).and_then(|volume| volume.stores().get(s)) else {
                continue;
            };
            if store.name() != "offset" && store.put_from(block, provenance)? == Put::Stored {
                filesystem.took(crate::dag::len64(block.data()));
                return Ok(Some((v, store.name().to_owned())));
            }
        }
        Ok(None)
    }

    /// The stores of a filesystem, as volume and store, in the order a
    /// block's offered to them: the repo's own volumes' as they're offered
    /// blocks, if it holds them, then each other volume's in turn.
    fn stores_on(&self, f: usize) -> Vec<(usize, usize)> {
        let Some(filesystem) = self.filesystems.get(f) else {
            return Vec::new();
        };
        let placed = self.placed_volumes();
        let theirs = self.placement.iter().copied().filter(|(v, _)| filesystem.volumes.contains(v));
        let others = filesystem.volumes.iter().copied().filter(|v| !placed.contains(v)).flat_map(|v| (0..self.volumes.get(v).map_or(0, |volume| volume.stores().len())).map(move |s| (v, s)));
        theirs.chain(others).collect()
    }

    /// Begin placing leaves where space costs least, as `place_leaf` does
    /// each, settling here whatever needs no writing, as they're had, or
    /// go to a store that's quick, and leaving what's slow to write, as on
    /// a remote volume, to an `Upload`, for any thread. Each that isn't a
    /// leaf, is placed already, or isn't taken is none, to be placed as any
    /// other block is. Nothing's recorded.
    pub fn start_putting(&self, blocks: &[&Block]) -> Result<(Placed, Upload)> {
        let (mut placed, mut upload): (Vec<Option<Placement>>, Upload) = (vec![None; blocks.len()], Upload::default());
        if self.filesystems.is_empty() {
            return Ok((Placed(placed), upload));
        }
        self.measure_if_stale()?;
        for (at, block) in blocks.iter().enumerate() {
            let key = block.cid().multihash();
            if block.cid().codec() != crate::cid::RAW_CODEC || key.code() == crate::block::IDENTITY || !self.placements(key)?.is_empty() {
                continue;
            }
            let Some(&f) = self.cheapest_for(crate::dag::len64(block.data())).first() else {
                continue;
            };
            for (v, s) in self.stores_on(f) {
                let Some((volume, store)) = self.volumes.get(v).and_then(|volume| Some((volume, volume.stores().get(s)?))).filter(|(_, store)| store.name() != "offset") else {
                    continue;
                };
                // One that fails is placed as any other block is, and fails there
                match store.to_write(block) {
                    Ok(Some(Put::Declined)) => continue,
                    Ok(Some(Put::Stored)) => {
                        self.took_on(v, block);
                        if let Some(slot) = placed.get_mut(at) {
                            *slot = Some((v, store.name().to_owned()));
                        }
                    },
                    Ok(None) => {
                        if let Some(writer) = store.writer() {
                            upload.writing.push(Writing { at, volume: volume.label(), store: store.name(), writer, block: (*block).clone() });
                        }
                    },
                    Err(_) => {},
                }
                break;
            }
        }
        Ok((Placed(placed), upload))
    }

    /// Record what an upload wrote, each with the store it was written
    /// to, where it's to be placed: found again by its volume's label, as
    /// volumes may have been loaded again meanwhile. One that wasn't
    /// written stays none, to be placed as any other block is.
    pub(super) fn finish_putting(&self, placed: &mut Placed, uploaded: Uploaded) {
        for (writing, wrote) in uploaded.wrote {
            let found = self.volumes.iter().enumerate().find(|(_, volume)| volume.label() == writing.volume).and_then(|(v, volume)| Some((v, volume.stores().iter().find(|store| store.name() == writing.store)?)));
            let Some((v, store)) = found else {
                continue;
            };
            if let (Ok(Put::Stored), Some(slot)) = (store.wrote(&writing.block, wrote), placed.0.get_mut(writing.at)) {
                self.took_on(v, &writing.block);
                *slot = Some((v, store.name().to_owned()));
            }
        }
    }

    /// Note a block's bytes taken on a volume, till what's stored is
    /// measured again.
    fn took_on(&self, v: usize, block: &Block) {
        if let Some(filesystem) = self.filesystem_of(v) {
            filesystem.took(crate::dag::len64(block.data()));
        }
    }

    /// Whether two volumes are on one filesystem, or one disk, so that two
    /// copies on them would be lost together: the same device, or a
    /// `disk:` risk in common, which also catches btrfs subvolumes and LVM
    /// volumes of one disk, which are distinct devices.
    fn same_filesystem(&self, a: usize, b: usize) -> Result<bool> {
        let dev = |v: usize| dev_of(self.volumes.get(v).and_then(|volume| volume.path()));
        if let (Some(x), Some(y)) = (dev(a), dev(b))
            && x == y
        {
            return Ok(true);
        }
        let (Some(&x), Some(&y)) = (self.ids.get(a), self.ids.get(b)) else {
            return Ok(false);
        };
        let disks = |id: Id| -> Result<Vec<String>> { Ok(self.risks(id)?.into_iter().filter(|risk| risk.starts_with("disk:")).collect()) };
        let theirs = disks(y)?;
        Ok(disks(x)?.iter().any(|risk| theirs.contains(risk)))
    }

    /// A filesystem of this node's that a leaf's copies here could move
    /// to, worth `value` to the node, being `size` bytes: the cheapest
    /// that has room for it and costs no more than that with it, holds no
    /// copy of it, and shares no filesystem with a copy here that stays.
    /// None for a leaf that's a range of a file kept in place. Asked of a
    /// copy worth less than its space where it is, what's found is
    /// cheaper.
    pub fn cheaper_for(&self, key: Key<'_>, size: u64, value: f64) -> Result<Option<usize>> {
        let placed = self.placements(key)?;
        if placed.iter().any(|(_, form)| form == "offset") {
            return Ok(None);
        }
        let own = self.droppable_volumes()?;
        let (mine, staying): (Vec<usize>, Vec<usize>) = placed.iter().map(|&(v, _)| v).partition(|v| own.contains(v));
        self.measure_if_stale()?;
        for f in self.cheapest_for(size) {
            let Some(filesystem) = self.filesystems.get(f) else {
                continue;
            };
            if filesystem.fill().cost_with(size) > value {
                break;
            }
            if mine.iter().any(|v| filesystem.volumes.contains(v)) {
                continue;
            }
            let mut apart = true;
            for &here in &filesystem.volumes {
                for &stays in &staying {
                    apart &= !self.same_filesystem(here, stays)?;
                }
            }
            if apart {
                return Ok(Some(f));
            }
        }
        Ok(None)
    }

    /// A filesystem of this node's that another copy of a leaf could go
    /// on, worth `value` to the node, being `size` bytes: the cheapest
    /// that has room for it and costs no more than that with it, and
    /// shares no filesystem or disk with any copy here, which all stay.
    /// None for a leaf that's a range of a file kept in place, or one no
    /// copy of is here.
    pub fn second_for(&self, key: Key<'_>, size: u64, value: f64) -> Result<Option<usize>> {
        let placed: Vec<usize> = self.placements(key)?.iter().map(|&(v, _)| v).collect();
        if placed.is_empty() || self.placements(key)?.iter().any(|(_, form)| form == "offset") {
            return Ok(None);
        }
        self.measure_if_stale()?;
        for f in self.cheapest_for(size) {
            let Some(filesystem) = self.filesystems.get(f) else {
                continue;
            };
            if filesystem.fill().cost_with(size) > value {
                break;
            }
            if placed.iter().any(|v| filesystem.volumes.contains(v)) {
                continue;
            }
            let mut apart = true;
            for &here in &filesystem.volumes {
                for &held in &placed {
                    apart &= !self.same_filesystem(here, held)?;
                }
            }
            if apart {
                return Ok(Some(f));
            }
        }
        Ok(None)
    }

    /// Have copies onto another disk here, as audits settle for, made by
    /// this thread's, not as they're decided.
    pub fn set_copying_here(&mut self, copier: super::copying_here::Copier) {
        self.copying_here = Some(copier);
    }

    /// Put another copy of a block on a filesystem of this node's, as
    /// `second_for` found: handed to the thread making them, if there's
    /// one, or else made now. Returns whether it's there, or on its way.
    pub fn second_copy(&self, key: Key<'_>, f: usize) -> Result<bool> {
        let Some(copier) = &self.copying_here else {
            return self.copy_onto(key, f);
        };
        let Some(label) = self.filesystems.get(f).and_then(|filesystem| filesystem.volumes.first()).and_then(|&v| self.volumes.get(v)).map(super::volume::Volume::label) else {
            return Ok(false);
        };
        Ok(copier.hand(key.to_bytes(), label))
    }

    /// Put another copy of a block on the filesystem of the volume with
    /// this label, as another catalog's `second_copy` handed it, unless
    /// that filesystem has it already or isn't one copies go on. Returns
    /// whether it was copied.
    pub fn copy_by_label(&self, multihash: &[u8], label: super::volume::Label) -> Result<bool> {
        let Ok(key) = crate::multihash::Multihash::<crate::multihash::DefaultDigest>::decode(multihash) else {
            return Ok(false);
        };
        let Some(v) = self.volumes.iter().position(|volume| volume.label() == label) else {
            return Ok(false);
        };
        let Some((f, filesystem)) = self.filesystems.iter().enumerate().find(|(_, filesystem)| filesystem.volumes.contains(&v)) else {
            return Ok(false);
        };
        if self.placements(key.as_ref())?.iter().any(|(placed, _)| filesystem.volumes.contains(placed)) {
            return Ok(false);
        }
        self.copy_onto(key.as_ref(), f)
    }

    /// Put another copy of a block on a filesystem of this node's, as
    /// `second_for` found. Returns whether it's there.
    pub fn copy_onto(&self, key: Key<'_>, f: usize) -> Result<bool> {
        let (Some(block), Some(id)) = (self.readable(key)?, self.db.lookup(key)?) else {
            return Ok(false);
        };
        // Written before the transaction, not in it: on a remote volume
        // it's an upload, which every other writer would wait out. If what
        // follows fails, the copy's there to be recorded next time
        let Some(placed) = self.place_on(f, &block, Provenance::Unknown)? else {
            return Ok(false);
        };
        // Its claims too
        let claims = self.carry_claims(key, placed.0)?;
        self.db.atomically(|| {
            self.record(id, &placed)?;
            for (claim, placement) in &claims {
                self.record(*claim, placement)?;
            }
            Ok(true)
        })
    }

    /// Let go of a block's copy on one of this node's own volumes, by its
    /// label, as long as another's here. Returns whether it went.
    pub fn drop_on(&self, key: Key<'_>, label: &[u8]) -> Result<bool> {
        let Some(id) = self.db.lookup(key)? else {
            return Ok(false);
        };
        let own = self.droppable_volumes()?;
        let placed = self.placements(key)?;
        let Some(placement) = placed.iter().find(|(v, _)| own.contains(v) && self.volumes.get(*v).is_some_and(|volume| volume.label().as_slice() == label)).cloned() else {
            return Ok(false);
        };
        // Nor the catalog's own copy of structure, which is its index
        let index = Some(placement.0) == self.own() && placement.1 != "raw";
        if placed.len() < 2 || placement.1 == "offset" || index {
            return Ok(false);
        }
        self.db.atomically(|| {
            let Some(bytes) = self.named(&placement)?.remove(key)? else {
                return Ok(false);
            };
            self.gave(placement.0, bytes);
            self.unrecord(id, placement.0)?;
            Ok(true)
        })
    }

    /// Move a leaf's copies in this node's own volumes to a filesystem of
    /// its, as `cheaper_for` found: placed there first, then let go of
    /// where they were. Returns whether it moved.
    pub fn move_to(&self, key: Key<'_>, f: usize) -> Result<bool> {
        let (Some(block), Some(id), Some(filesystem)) = (self.readable(key)?, self.db.lookup(key)?, self.filesystems.get(f)) else {
            return Ok(false);
        };
        let own = self.droppable_volumes()?;
        let from: Vec<Placement> = self.placements(key)?.into_iter().filter(|(v, _)| own.contains(v) && !filesystem.volumes.contains(v)).collect();
        // Written before the transaction, not in it: on a remote volume
        // it's an upload, which every other writer would wait out. If what
        // follows fails, the copy's there to be recorded next time
        let Some(placed) = self.place_on(f, &block, Provenance::Unknown)? else {
            return Ok(false);
        };
        // Its claims too
        let claims = self.carry_claims(key, placed.0)?;
        self.db.atomically(|| {
            self.record(id, &placed)?;
            for (claim, placement) in &claims {
                self.record(*claim, placement)?;
            }
            for placement in &from {
                if let Some(bytes) = self.named(placement)?.remove(key)? {
                    self.gave(placement.0, bytes);
                    self.unrecord(id, placement.0)?;
                }
            }
            Ok(true)
        })
    }
}

/// Blocks to be written to stores where writing's slow, as on a remote
/// volume.
///
/// It holds nothing of the catalog, so any thread can write them while the
/// one with the catalog goes on. What it wrote is recorded by
/// `Catalog::finish_putting`.
#[derive(Default)]
pub struct Upload {
    writing: Vec<Writing>,
}

/// A block to be written by a store's writer, and where it's to be placed.
struct Writing {
    /// Its place among the blocks being put.
    at: usize,
    volume: Label,
    store: &'static str,
    writer: Writer,
    block: Block,
}

/// Where blocks being put went that needed no uploading, by their place
/// among them; none for those that did, or are to be placed as any other
/// block is.
pub struct Placed(pub(super) Vec<Option<Placement>>);

/// What an upload wrote.
pub struct Uploaded {
    wrote: Vec<(Writing, Wrote)>,
}

impl Upload {
    /// Whether there's nothing to write.
    pub const fn is_empty(&self) -> bool {
        self.writing.is_empty()
    }

    /// How many blocks it's to write, and their bytes.
    pub fn size(&self) -> (usize, u64) {
        (self.writing.len(), self.writing.iter().map(|writing| crate::dag::len64(writing.block.data())).sum())
    }

    /// Write it all, several at once.
    pub fn run(self) -> Uploaded {
        let wrote = super::shards::write_all(&self.writing.iter().map(|writing| (&writing.writer, &writing.block)).collect::<Vec<_>>());
        Uploaded { wrote: self.writing.into_iter().zip(wrote).collect() }
    }
}
