//! Minimal encoder for dag-pb nodes carrying UnixFSv1 data.
//!
//! This only writes, and only the canonical form: dag-pb Links (field 2)
//! before Data (field 1), UnixFS fields in ascending order. That's exactly
//! what Kubo produces, so byte-identical blocks give identical CIDs. A
//! file's mode and mtime are written only when asked for (see [`Meta`]), as
//! Kubo's `--preserve-mode` and `--preserve-mtime` do. The dag-pb framing
//! itself is in `pb`.
//!
//! <https://specs.ipfs.tech/unixfs/>

use num_enum::{IntoPrimitive, TryFromPrimitive};

use crate::block::Block;
use crate::cid::{CidRef, Cidv1, Cidv1Spec, DAG_PB_CODEC};
use crate::multihash::MultihashFunc;
use crate::pb::{self, put_bytes, put_uint, DecodeError, PbLink, PbNode};
use crate::varint;

/// UnixFSv1 `Data.Type`.
#[derive(Debug, Copy, Clone, PartialEq, Eq, IntoPrimitive, TryFromPrimitive)]
#[repr(u64)]
pub enum DataType {
    Raw = 0,
    Directory = 1,
    File = 2,
    Metadata = 3,
    Symlink = 4,
    HAMTShard = 5,
}

/// A file's mode and mtime, or a directory's mtime, as UnixFS 1.5 has them.
///
/// The mode's permission bits are 0644 when it's left out. The mtime's in
/// seconds since the epoch, and the nanoseconds past them if there are any.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Meta {
    pub mode: Option<u32>,
    pub mtime: Option<(i64, u32)>,
}

impl Meta {
    /// A file's mode when none is said.
    pub const FILE_MODE: u32 = 0o644;

    /// What a file's metadata says of its mode and mtime: permission bits
    /// only, the default too, as Kubo's `--preserve-mode` says it.
    pub fn of_file(meta: &std::fs::Metadata) -> Self {
        use std::os::unix::fs::MetadataExt;
        let nanos = u32::try_from(meta.mtime_nsec()).ok().filter(|&nanos| nanos < 1_000_000_000).unwrap_or_default();
        Self { mode: Some(meta.mode() & 0o7777), mtime: Some((meta.mtime(), nanos)) }
    }

    /// What's kept of a directory's metadata: its mtime alone.
    pub fn of_dir(meta: &std::fs::Metadata) -> Self {
        Self { mode: None, ..Self::of_file(meta) }
    }

    /// An mtime of now, and no mode.
    pub fn now() -> Self {
        let since = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap_or_default();
        Self { mode: None, mtime: i64::try_from(since.as_secs()).ok().map(|seconds| (seconds, since.subsec_nanos())) }
    }

    /// The mode, or the default if none is said.
    pub fn mode_or_default(&self) -> u32 {
        self.mode.unwrap_or(Self::FILE_MODE)
    }

    /// The mtime as a time, if one is said and it's one a `SystemTime` can be.
    pub fn time(&self) -> Option<std::time::SystemTime> {
        let (seconds, nanos) = self.mtime?;
        let since = std::time::Duration::new(seconds.unsigned_abs(), nanos);
        if seconds < 0 { std::time::UNIX_EPOCH.checked_sub(since) } else { std::time::UNIX_EPOCH.checked_add(since) }
    }

    /// Whether it says anything.
    pub const fn is_none(&self) -> bool {
        self.mode.is_none() && self.mtime.is_none()
    }
}

/// The UnixFSv1 `Data` message, carried in `PBNode.Data`.
#[derive(Debug, Clone)]
#[allow(clippy::struct_field_names, reason = "names mirror the spec")]
pub struct Data<'a> {
    pub data_type: DataType,
    pub data: Option<&'a [u8]>,
    pub filesize: Option<u64>,
    pub blocksizes: &'a [u64],
    pub hash_type: Option<u64>,
    pub fanout: Option<u64>,
    pub meta: Meta,
}

impl<'a> Data<'a> {
    const fn new(data_type: DataType) -> Self {
        Self {
            data_type,
            data: None,
            filesize: None,
            blocksizes: &[],
            hash_type: None,
            fanout: None,
            meta: Meta { mode: None, mtime: None },
        }
    }

    /// Interior node of a chunked file.
    pub const fn file(filesize: u64, blocksizes: &'a [u64]) -> Self {
        Self { filesize: Some(filesize), blocksizes, ..Self::new(DataType::File) }
    }

    /// The same, with a mode and mtime.
    #[must_use]
    pub const fn with_meta(self, meta: Meta) -> Self {
        Self { meta, ..self }
    }

    /// Basic (unsharded) directory.
    pub const fn directory() -> Self {
        Self::new(DataType::Directory)
    }

    /// Symlink; Kubo stores the target without a filesize.
    pub const fn symlink(target: &'a [u8]) -> Self {
        Self { data: Some(target), ..Self::new(DataType::Symlink) }
    }

    /// One node of a HAMT-sharded directory.
    pub const fn hamt_shard(bitfield: &'a [u8], hash_type: u64, fanout: u64) -> Self {
        Self {
            data: Some(bitfield),
            hash_type: Some(hash_type),
            fanout: Some(fanout),
            ..Self::new(DataType::HAMTShard)
        }
    }

    pub fn encode(&self, buf: &mut Vec<u8>) {
        put_uint(buf, 1, self.data_type.into());
        if let Some(data) = self.data {
            put_bytes(buf, 2, data);
        }
        if let Some(filesize) = self.filesize {
            put_uint(buf, 3, filesize);
        }
        // proto2 `repeated uint64` is unpacked, one tag per element
        for &size in self.blocksizes {
            put_uint(buf, 4, size);
        }
        if let Some(hash_type) = self.hash_type {
            put_uint(buf, 5, hash_type);
        }
        if let Some(fanout) = self.fanout {
            put_uint(buf, 6, fanout);
        }
        if let Some(mode) = self.meta.mode {
            put_uint(buf, 7, u64::from(mode));
        }
        if let Some((seconds, nanos)) = self.meta.mtime {
            // A UnixTime: int64 seconds, as two's complement, and fixed32
            // nanoseconds only if there are any
            let mut time = Vec::new();
            put_uint(&mut time, 1, u64::from_ne_bytes(seconds.to_ne_bytes()));
            if nanos > 0 {
                time.push(0x15);
                time.extend_from_slice(&nanos.to_le_bytes());
            }
            put_bytes(buf, 8, &time);
        }
    }
}

/// An owned, decoded UnixFS `Data` message.
#[derive(Debug, Clone, PartialEq, Eq)]
#[allow(clippy::struct_field_names, reason = "names mirror the spec")]
pub struct DataBuf {
    pub data_type: DataType,
    pub data: Option<Vec<u8>>,
    pub filesize: Option<u64>,
    pub blocksizes: Vec<u64>,
    pub hash_type: Option<u64>,
    pub fanout: Option<u64>,
    pub meta: Meta,
}

impl DataBuf {
    /// Decode leniently, the way readers must: fields in any order, packed
    /// or unpacked blocksizes, and unknown fields skipped.
    /// Whether it re-encodes to the same bytes is for the caller to check.
    pub fn decode(mut buf: &[u8]) -> Result<Self, DecodeError> {
        let mut data_type = None;
        let mut data = None;
        let mut filesize = None;
        let mut blocksizes = Vec::new();
        let mut hash_type = None;
        let mut fanout = None;
        let mut meta = Meta::default();
        while !buf.is_empty() {
            match pb::read_tag(&mut buf)? {
                (1, pb::VARINT) => {
                    let code = varint::read(&mut buf)?;
                    data_type = Some(DataType::try_from(code)
                        .map_err(|_| DecodeError::Unixfs("unknown Type"))?);
                },
                (2, pb::LEN) => data = Some(pb::read_bytes(&mut buf)?.to_vec()),
                (3, pb::VARINT) => filesize = Some(varint::read(&mut buf)?),
                (4, pb::VARINT) => blocksizes.push(varint::read(&mut buf)?),
                (4, pb::LEN) => {
                    let mut packed = pb::read_bytes(&mut buf)?;
                    while !packed.is_empty() {
                        blocksizes.push(varint::read(&mut packed)?);
                    }
                },
                (5, pb::VARINT) => hash_type = Some(varint::read(&mut buf)?),
                (6, pb::VARINT) => fanout = Some(varint::read(&mut buf)?),
                (7, pb::VARINT) => meta.mode = Some(u32::try_from(varint::read(&mut buf)?).map_err(|_| DecodeError::Unixfs("mode too big"))?),
                (8, pb::LEN) => meta.mtime = Some(unix_time(pb::read_bytes(&mut buf)?)?),
                // Anything newer
                (_, pb::VARINT) => drop(varint::read(&mut buf)?),
                (_, pb::LEN) => drop(pb::read_bytes(&mut buf)?),
                (_, pb::FIXED64) => buf = buf.get(8..).ok_or(DecodeError::Truncated)?,
                (_, pb::FIXED32) => buf = buf.get(4..).ok_or(DecodeError::Truncated)?,
                (field, wire) => return Err(DecodeError::Field { message: "Data", field, wire }),
            }
        }
        Ok(Self {
            data_type: data_type.ok_or(DecodeError::Unixfs("missing Type"))?,
            data,
            filesize,
            blocksizes,
            hash_type,
            fanout,
            meta,
        })
    }

    /// Borrow it for encoding.
    pub fn as_data(&self) -> Data<'_> {
        Data {
            data_type: self.data_type,
            data: self.data.as_deref(),
            filesize: self.filesize,
            blocksizes: &self.blocksizes,
            hash_type: self.hash_type,
            fanout: self.fanout,
            meta: self.meta,
        }
    }

    /// Serialize it canonically.
    pub fn encode(&self) -> Vec<u8> {
        let mut buf = Vec::new();
        self.as_data().encode(&mut buf);
        buf
    }
}

/// A `UnixTime` message: seconds, and nanoseconds past them, or none.
fn unix_time(mut buf: &[u8]) -> Result<(i64, u32), DecodeError> {
    let (mut seconds, mut nanos) = (0, 0);
    while !buf.is_empty() {
        match pb::read_tag(&mut buf)? {
            (1, pb::VARINT) => seconds = i64::from_ne_bytes(varint::read(&mut buf)?.to_ne_bytes()),
            (2, pb::FIXED32) => {
                let (bytes, rest) = buf.split_first_chunk::<4>().ok_or(DecodeError::Truncated)?;
                nanos = u32::from_le_bytes(*bytes);
                buf = rest;
            },
            (_, pb::VARINT) => drop(varint::read(&mut buf)?),
            (_, pb::LEN) => drop(pb::read_bytes(&mut buf)?),
            (_, pb::FIXED64) => buf = buf.get(8..).ok_or(DecodeError::Truncated)?,
            (_, pb::FIXED32) => buf = buf.get(4..).ok_or(DecodeError::Truncated)?,
            (field, wire) => return Err(DecodeError::Field { message: "UnixTime", field, wire }),
        }
    }
    Ok((seconds, nanos))
}

/// A dag-pb `PBLink`.
#[derive(Debug, Clone)]
pub struct Link<'a> {
    pub hash: &'a Cidv1,
    pub name: &'a [u8],
    /// Cumulative serialized size of the linked DAG.
    pub tsize: u64,
}

/// Serialize a dag-pb node.
pub fn encode_node(links: &[Link<'_>], data: &Data<'_>) -> Vec<u8> {
    let mut buf = Vec::new();
    data.encode(&mut buf);
    PbNode {
        // Kubo always writes Name and Tsize, even when empty or zero
        links: links
            .iter()
            .map(|link| PbLink {
                hash: link.hash.to_bytes().into(),
                name: Some(link.name),
                tsize: Some(link.tsize),
            })
            .collect(),
        data: Some(&buf),
    }
    .encode()
}

/// Serialize a dag-pb node and wrap it in a block with a CIDv1.
pub fn node_block(links: &[Link<'_>], data: &Data<'_>) -> Block {
    let spec = Cidv1Spec::new(DAG_PB_CODEC, MultihashFunc::Sha2_256);
    Block::hash(spec, encode_node(links, data).into_boxed_slice())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn directory_data() {
        // Empty directory as Kubo writes it: Data{Type: Directory}
        assert_eq!(encode_node(&[], &Data::directory()), [0x0a, 0x02, 0x08, 0x01]);
    }

    #[test]
    fn symlink_data() {
        // Dumped from Kubo: a symlink to "../empty"
        assert_eq!(
            encode_node(&[], &Data::symlink(b"../empty")),
            b"\x0a\x0c\x08\x04\x12\x08../empty"
        );
    }

    #[test]
    fn file_data() {
        // Type File, filesize 10, unpacked blocksizes 4, 4, 2
        let mut buf = Vec::new();
        Data::file(10, &[4, 4, 2]).encode(&mut buf);
        assert_eq!(buf, [0x08, 0x02, 0x18, 0x0a, 0x20, 0x04, 0x20, 0x04, 0x20, 0x02]);
    }

    #[test]
    fn hamt_data() {
        // Type HAMTShard, bitfield, hashType murmur3-x64-64, fanout 256
        let mut buf = Vec::new();
        Data::hamt_shard(&[0x01, 0xff], 0x22, 256).encode(&mut buf);
        assert_eq!(buf, [0x08, 0x05, 0x12, 0x02, 0x01, 0xff, 0x28, 0x22, 0x30, 0x80, 0x02]);
    }

    #[test]
    fn links_before_data() {
        let cid: Cidv1 = Cidv1Spec::default().hash(b"hello world");
        let link = Link { hash: &cid, name: b"a", tsize: 300 };
        let node = encode_node(&[link.clone(), Link { name: b"", ..link }], &Data::directory());

        let named = [&[0x0a, 0x24][..], &cid.to_bytes(), &[0x12, 0x01, b'a', 0x18, 0xac, 0x02]].concat();
        // An empty name is still written
        let unnamed = [&[0x0a, 0x24][..], &cid.to_bytes(), &[0x12, 0x00, 0x18, 0xac, 0x02]].concat();
        let expected = [
            &[0x12, 0x2c][..], &named,
            &[0x12, 0x2b], &unnamed,
            &[0x0a, 0x02, 0x08, 0x01],
        ].concat();
        assert_eq!(node, expected);
    }

    #[test]
    fn decode_round_trips() {
        let bitfield = [0x01, 0xff];
        for data in [
            Data::directory(),
            Data::file(10, &[4, 4, 2]),
            Data::symlink(b"../empty"),
            Data::hamt_shard(&bitfield, 0x22, 256),
        ] {
            let mut bytes = Vec::new();
            data.encode(&mut bytes);
            let decoded = DataBuf::decode(&bytes).expect("decode");
            assert_eq!(decoded.encode(), bytes, "{data:?}");
        }
    }

    #[test]
    fn decode_leniently() {
        // Fields out of order, packed blocksizes, a mode and an mtime
        let bytes = [
            0x18, 0x0a,             // filesize 10
            0x08, 0x02,             // Type File
            0x22, 0x03, 4, 4, 2,    // packed blocksizes
            0x38, 0xa4, 0x03,       // mode 0o644
            0x42, 0x02, 0x08, 0x01, // mtime {Seconds: 1}
        ];
        let decoded = DataBuf::decode(&bytes).expect("decode");
        assert_eq!(decoded.data_type, DataType::File);
        assert_eq!(decoded.filesize, Some(10));
        assert_eq!(decoded.blocksizes, [4, 4, 2]);
        assert_eq!(decoded.meta, Meta { mode: Some(0o644), mtime: Some((1, 0)) });
        // ...which isn't how it re-encodes
        assert_ne!(decoded.encode(), bytes);

        assert!(DataBuf::decode(&[0x18, 0x0a]).is_err(), "no Type");
        assert!(DataBuf::decode(&[0x08, 0x09]).is_err(), "unknown Type");
        assert!(DataBuf::decode(&[0x12, 0x05, 0x00]).is_err(), "truncated");
    }

    /// A mode and mtime written as Kubo's `--preserve-mode` and
    /// `--preserve-mtime` write them, and read back as they were: before
    /// the epoch too, and with nanoseconds or without.
    #[test]
    fn a_files_mode_and_mtime_are_written_and_read_back() {
        let meta = Meta { mode: Some(0o755), mtime: Some((1_700_000_000, 5)) };
        let data = Data::file(10, &[10]).with_meta(meta);
        let mut bytes = Vec::new();
        data.encode(&mut bytes);
        assert_eq!(bytes, [
            0x08, 0x02, 0x18, 0x0a, 0x20, 0x0a,
            0x38, 0xed, 0x03,                                         // mode 0o755
            0x42, 0x0b, 0x08, 0x80, 0xe2, 0xcf, 0xaa, 0x06, 0x15, 5, 0, 0, 0, // mtime
        ]);
        let decoded = DataBuf::decode(&bytes).expect("decode");
        assert_eq!(decoded.meta, meta);
        assert_eq!(decoded.encode(), bytes, "canonical");
        for meta in [Meta { mode: None, mtime: Some((-1, 0)) }, Meta { mode: Some(0o600), mtime: None }, Meta::default()] {
            let mut bytes = Vec::new();
            Data::file(0, &[]).with_meta(meta).encode(&mut bytes);
            assert_eq!(DataBuf::decode(&bytes).expect("decode").meta, meta);
        }
    }

    #[test]
    fn empty_directory_cid() {
        let block = node_block(&[], &Data::directory());
        assert_eq!(
            block.cid().to_string(),
            "bafybeiczsscdsbs7ffqz55asqdf3smv6klcw3gofszvwlyarci47bgf354"
        );
    }
}
