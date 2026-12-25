//! The calls by a path, from a directory the program has a number for:
//! what's in `/in` is only read, and only what's in `/out` changed.

use std::fs;
use std::os::unix::fs::{MetadataExt as _, OpenOptionsExt as _};

use super::{
    DIRECTORY, Done, Errno, FAULT, FD_APPEND, Fd, In, ISDIR, NOENT, NOTDIR, NOTSUP, O_CREAT, O_DIRECTORY, O_EXCL, O_TRUNC, REGULAR_FILE, RIGHT_READ, RIGHT_WRITE,
    ROFS, EXIST, INVAL, Wasi, filestat, io_errno, joined, len32, number, put, put_u32, slice,
};
use crate::cid::CidRef as _;
use crate::export::{self, Kind};

/// Where a path from a directory is.
enum Place {
    In(Vec<Vec<u8>>),
    Out(Vec<Vec<u8>>),
}

#[allow(clippy::too_many_arguments, reason = "each takes what the WASI call of its name does")]
impl Wasi {
    /// Where a path in memory is, from the directory `fd` is.
    fn place_of(&mut self, mem: &[u8], fd: u32, path: u32, len: u32) -> Result<Place, Errno> {
        let path = slice(mem, path, len)?.to_vec();
        match self.fd(fd)? {
            Fd::InDir(base) => Ok(Place::In(joined(base, &path)?)),
            Fd::OutDir(base) => Ok(Place::Out(joined(base, &path)?)),
            _ => Err(NOTDIR),
        }
    }

    /// Where a path is that's to be changed: in `/out`.
    fn out_of(&mut self, mem: &[u8], fd: u32, path: u32, len: u32) -> Result<std::path::PathBuf, Errno> {
        match self.place_of(mem, fd, path, len)? {
            Place::Out(path) => Ok(self.real(&path)),
            Place::In(_) => Err(ROFS),
        }
    }

    pub fn path_open(&mut self, mem: &mut [u8], fd: u32, _: u32, path: u32, len: u32, oflags: u32, base: u64, _: u64, fdflags: u32, opened: u32) -> Done {
        let writes = oflags & (O_CREAT | O_TRUNC | O_EXCL) != 0 || base & RIGHT_WRITE != 0 || fdflags & FD_APPEND != 0;
        let fd = match self.place_of(mem, fd, path, len)? {
            Place::In(path) => {
                let found = self.find(&path);
                if writes {
                    return Err(if found.is_err() && oflags & O_CREAT == 0 { NOENT } else { ROFS });
                }
                match found? {
                    In::Top => Fd::InDir(path),
                    In::At(cid) => match self.kind(&cid)? {
                        (DIRECTORY, _) => Fd::InDir(path),
                        _ if oflags & O_DIRECTORY != 0 => return Err(NOTDIR),
                        (REGULAR_FILE, size) => Fd::InFile { cid, size, at: 0 },
                        _ => return Err(super::LOOP),
                    },
                }
            },
            Place::Out(path) => self.open_out(path, oflags, base, fdflags)?,
        };
        let number = self.place(fd)?;
        put_u32(mem, opened, number)
    }

    fn open_out(&self, path: Vec<Vec<u8>>, oflags: u32, base: u64, fdflags: u32) -> Result<Fd, Errno> {
        let real = self.real(&path);
        let (create, exclusive, append) = (oflags & O_CREAT != 0, oflags & O_EXCL != 0, fdflags & FD_APPEND != 0);
        let write = base & RIGHT_WRITE != 0 || oflags & O_TRUNC != 0 || create;
        match fs::symlink_metadata(&real) {
            Ok(meta) if meta.is_dir() => {
                return match () {
                    () if create && exclusive => Err(EXIST),
                    () if write || append => Err(ISDIR),
                    () => Ok(Fd::OutDir(path)),
                };
            },
            Ok(_) if oflags & O_DIRECTORY != 0 => return Err(NOTDIR),
            Err(_) if oflags & O_DIRECTORY != 0 => return Err(NOENT),
            _ => {},
        }
        let file = fs::OpenOptions::new()
            .read(base & RIGHT_READ != 0 || !(write || append))
            .write(write && !append)
            .append(append)
            .create(create && !exclusive)
            .create_new(create && exclusive)
            .truncate(oflags & O_TRUNC != 0)
            .custom_flags(rustix::fs::OFlags::NOFOLLOW.bits().cast_signed())
            .open(&real)
            .map_err(|e| io_errno(&e))?;
        Ok(Fd::OutFile(file))
    }

    /// Entries from `cookie` on, each said whole till the buffer's full,
    /// the last as far as it goes, as WASI has it.
    pub fn fd_readdir(&mut self, mem: &mut [u8], fd: u32, buf: u32, len: u32, cookie: u64, used: u32) -> Done {
        let dir = match self.fd(fd)? {
            Fd::InDir(path) => Fd::InDir(path.clone()),
            Fd::OutDir(path) => Fd::OutDir(path.clone()),
            _ => return Err(NOTDIR),
        };
        let entries = self.entries(&dir)?;
        let mut said = Vec::new();
        let room = usize::try_from(len).map_err(|_| FAULT)?;
        let skip = usize::try_from(cookie).unwrap_or(usize::MAX);
        for (n, entry) in (1u64..).zip(&entries).skip(skip) {
            if said.len() >= room {
                break;
            }
            said.extend_from_slice(&n.to_le_bytes());
            said.extend_from_slice(&entry.ino.to_le_bytes());
            said.extend_from_slice(&len32(entry.name.len())?.to_le_bytes());
            said.extend_from_slice(&[entry.kind, 0, 0, 0]);
            said.extend_from_slice(&entry.name);
        }
        said.truncate(room);
        put(mem, buf, &said)?;
        put_u32(mem, used, len32(said.len())?)
    }

    pub fn path_filestat_get(&mut self, mem: &mut [u8], fd: u32, _: u32, path: u32, len: u32, stat: u32) -> Done {
        let (ino, kind, size) = match self.place_of(mem, fd, path, len)? {
            Place::In(path) => match self.find(&path)? {
                In::Top => (0, DIRECTORY, 0),
                In::At(cid) => {
                    let (kind, size) = self.kind(&cid)?;
                    (number(&cid.to_bytes()), kind, size)
                },
            },
            Place::Out(path) => {
                let meta = fs::symlink_metadata(self.real(&path)).map_err(|e| io_errno(&e))?;
                (meta.ino(), if meta.is_dir() { DIRECTORY } else { REGULAR_FILE }, meta.len())
            },
        };
        filestat(mem, stat, ino, kind, size)
    }

    /// Every time is the epoch, so setting one does nothing, where it may be done.
    pub fn path_filestat_set_times(&mut self, mem: &mut [u8], fd: u32, _: u32, path: u32, len: u32, _: u64, _: u64, _: u32) -> Done {
        let real = self.out_of(mem, fd, path, len)?;
        fs::symlink_metadata(real).map(drop).map_err(|e| io_errno(&e))
    }

    pub fn path_create_directory(&mut self, mem: &mut [u8], fd: u32, path: u32, len: u32) -> Done {
        let real = self.out_of(mem, fd, path, len)?;
        fs::create_dir(real).map_err(|e| io_errno(&e))
    }

    pub fn path_unlink_file(&mut self, mem: &mut [u8], fd: u32, path: u32, len: u32) -> Done {
        let real = self.out_of(mem, fd, path, len)?;
        fs::remove_file(real).map_err(|e| io_errno(&e))
    }

    pub fn path_remove_directory(&mut self, mem: &mut [u8], fd: u32, path: u32, len: u32) -> Done {
        let real = self.out_of(mem, fd, path, len)?;
        fs::remove_dir(real).map_err(|e| io_errno(&e))
    }

    pub fn path_rename(&mut self, mem: &mut [u8], fd: u32, path: u32, len: u32, to_fd: u32, to: u32, to_len: u32) -> Done {
        let from = self.out_of(mem, fd, path, len)?;
        let to = self.out_of(mem, to_fd, to, to_len)?;
        fs::rename(from, to).map_err(|e| io_errno(&e))
    }

    /// A link in `/in` says where it's to; there are none in `/out`.
    pub fn path_readlink(&mut self, mem: &mut [u8], fd: u32, path: u32, len: u32, buf: u32, buf_len: u32, used: u32) -> Done {
        let Place::In(path) = self.place_of(mem, fd, path, len)? else {
            return Err(INVAL);
        };
        let In::At(cid) = self.find(&path)? else {
            return Err(INVAL);
        };
        let Kind::Symlink(target) = export::stat(&self.catalog, &cid).map_err(|e| self.unreadable(&e))? else {
            return Err(INVAL);
        };
        let target = target.get(..usize::try_from(buf_len).map_err(|_| FAULT)?).unwrap_or(&target);
        put(mem, buf, target)?;
        put_u32(mem, used, len32(target.len())?)
    }

    /// No links are made: what's in `/out` is files and directories.
    pub const fn path_symlink(&mut self, _: &mut [u8], _: u32, _: u32, _: u32, _: u32, _: u32) -> Done { Err(NOTSUP) }

    pub const fn path_link(&mut self, _: &mut [u8], _: u32, _: u32, _: u32, _: u32, _: u32, _: u32, _: u32) -> Done { Err(NOTSUP) }
}
