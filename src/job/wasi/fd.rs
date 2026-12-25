//! The calls on what a program has a number for, and those of no file.

use std::fs;
use std::io::{Read as _, Seek as _, SeekFrom, Write as _};
use std::os::unix::fs::{FileExt as _, MetadataExt as _};

use super::{
    BADF, CHARACTER_DEVICE, DIRECTORY, Done, Errno, FAULT, Fd, In, INVAL, ISDIR, NOSYS, NOTSUP, REGULAR_FILE, SPIPE, Wasi, filestat, gathered, io_errno, len32,
    len64, number, put, put_u32, put_u64, room, scattered, slice,
};
use crate::cid::CidRef as _;
use crate::export;

/// The most read at once.
const READ_MOST: usize = 16 << 20;

/// Clocks, as WASI numbers them: the real one, the steady one, and how long
/// the process and the thread have run.
const CLOCKS: u32 = 4;

/// What `poll_oneoff` is waiting for, as WASI numbers it.
const EVENT_CLOCK: u8 = 0;

#[allow(clippy::too_many_arguments, reason = "each takes what the WASI call of its name does")]
impl Wasi {
    pub fn args_sizes_get(&mut self, mem: &mut [u8], count: u32, size: u32) -> Done {
        put_u32(mem, count, len32(self.args.len())?)?;
        put_u32(mem, size, len32(self.args.iter().fold(0usize, |sum, arg| sum.saturating_add(arg.len()).saturating_add(1)))?)
    }

    pub fn args_get(&mut self, mem: &mut [u8], mut argv: u32, mut buf: u32) -> Done {
        for arg in &self.args {
            put_u32(mem, argv, buf)?;
            put(mem, buf, arg)?;
            buf = buf.checked_add(len32(arg.len())?).ok_or(FAULT)?;
            put(mem, buf, &[0])?;
            buf = buf.checked_add(1).ok_or(FAULT)?;
            argv = argv.checked_add(4).ok_or(FAULT)?;
        }
        Ok(())
    }

    /// It has no environment.
    pub fn environ_sizes_get(&mut self, mem: &mut [u8], count: u32, size: u32) -> Done {
        put_u32(mem, count, 0)?;
        put_u32(mem, size, 0)
    }

    pub const fn environ_get(&mut self, _: &mut [u8], _: u32, _: u32) -> Done { Ok(()) }

    pub fn clock_res_get(&mut self, mem: &mut [u8], id: u32, res: u32) -> Done {
        if id >= CLOCKS {
            return Err(INVAL);
        }
        put_u64(mem, res, 1)
    }

    /// Always the epoch, as no job may know when it's run.
    pub fn clock_time_get(&mut self, mem: &mut [u8], id: u32, _: u64, time: u32) -> Done {
        if id >= CLOCKS {
            return Err(INVAL);
        }
        put_u64(mem, time, 0)
    }

    /// The same bytes each time the same job's run: splitmix64, from the seed.
    pub fn random_get(&mut self, mem: &mut [u8], buf: u32, len: u32) -> Done {
        let len = usize::try_from(len).map_err(|_| FAULT)?;
        let mut bytes = Vec::with_capacity(len);
        while bytes.len() < len {
            self.random = self.random.wrapping_add(0x9e37_79b9_7f4a_7c15);
            let mut num = self.random;
            num = (num ^ (num >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
            num = (num ^ (num >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
            bytes.extend_from_slice(&(num ^ (num >> 31)).to_le_bytes());
        }
        bytes.truncate(len);
        put(mem, buf, &bytes)
    }

    pub fn fd_write(&mut self, mem: &mut [u8], fd: u32, iovs: u32, count: u32, written: u32) -> Done {
        let bytes = gathered(mem, iovs, count)?;
        match self.fd(fd)? {
            Fd::Stdout => self.say(1, &bytes),
            Fd::Stderr => self.say(2, &bytes),
            Fd::OutFile(file) => file.write_all(&bytes).map_err(|e| io_errno(&e))?,
            _ => return Err(BADF),
        }
        put_u32(mem, written, len32(bytes.len())?)
    }

    pub fn fd_pwrite(&mut self, mem: &mut [u8], fd: u32, iovs: u32, count: u32, offset: u64, written: u32) -> Done {
        let bytes = gathered(mem, iovs, count)?;
        let Fd::OutFile(file) = self.fd(fd)? else {
            return Err(BADF);
        };
        file.write_all_at(&bytes, offset).map_err(|e| io_errno(&e))?;
        put_u32(mem, written, len32(bytes.len())?)
    }

    /// Up to so many bytes of a file from a place, and none of what's no file.
    fn read_from(&mut self, fd: u32, at: Option<u64>, most: usize) -> Result<Vec<u8>, Errno> {
        let most = most.min(READ_MOST);
        match self.fd(fd)? {
            Fd::Stdin => Ok(Vec::new()),
            &mut Fd::InFile { ref cid, size, at: now } => {
                let (cid, from) = (cid.clone(), at.unwrap_or(now));
                let bytes = if from >= size { Vec::new() } else { export::read_at(&self.catalog, &cid, from, most).map_err(|e| self.unreadable(&e))? };
                if at.is_none()
                    && let Fd::InFile { at, .. } = self.fd(fd)?
                {
                    *at = from.saturating_add(len64(bytes.len()));
                }
                Ok(bytes)
            },
            Fd::OutFile(file) => {
                let mut bytes = vec![0; most];
                let read = match at {
                    Some(at) => file.read_at(&mut bytes, at),
                    None => file.read(&mut bytes),
                }.map_err(|e| io_errno(&e))?;
                bytes.truncate(read);
                Ok(bytes)
            },
            Fd::InDir(_) | Fd::OutDir(_) => Err(ISDIR),
            Fd::Stdout | Fd::Stderr => Err(BADF),
        }
    }

    pub fn fd_read(&mut self, mem: &mut [u8], fd: u32, iovs: u32, count: u32, read: u32) -> Done {
        let bytes = self.read_from(fd, None, room(mem, iovs, count)?)?;
        let put_in = scattered(mem, iovs, count, &bytes)?;
        put_u32(mem, read, put_in)
    }

    pub fn fd_pread(&mut self, mem: &mut [u8], fd: u32, iovs: u32, count: u32, offset: u64, read: u32) -> Done {
        let bytes = self.read_from(fd, Some(offset), room(mem, iovs, count)?)?;
        let put_in = scattered(mem, iovs, count, &bytes)?;
        put_u32(mem, read, put_in)
    }

    /// `offset` is signed, as WASI has it.
    pub fn fd_seek(&mut self, mem: &mut [u8], fd: u32, offset: u64, whence: u32, at: u32) -> Done {
        let offset = offset.cast_signed();
        let now = match self.fd(fd)? {
            Fd::InFile { size, at, .. } => {
                let from = match whence {
                    0 => 0,
                    1 => *at,
                    2 => *size,
                    _ => return Err(INVAL),
                };
                *at = from.checked_add_signed(offset).ok_or(INVAL)?;
                *at
            },
            Fd::OutFile(file) => file.seek(match whence {
                0 => SeekFrom::Start(u64::try_from(offset).map_err(|_| INVAL)?),
                1 => SeekFrom::Current(offset),
                2 => SeekFrom::End(offset),
                _ => return Err(INVAL),
            }).map_err(|e| io_errno(&e))?,
            Fd::Stdin | Fd::Stdout | Fd::Stderr => return Err(SPIPE),
            Fd::InDir(_) | Fd::OutDir(_) => return Err(BADF),
        };
        put_u64(mem, at, now)
    }

    pub fn fd_tell(&mut self, mem: &mut [u8], fd: u32, at: u32) -> Done { self.fd_seek(mem, fd, 0, 1, at) }

    pub fn fd_close(&mut self, _: &mut [u8], fd: u32) -> Done {
        self.fds.get_mut(usize::try_from(fd).map_err(|_| BADF)?).and_then(Option::take).map(drop).ok_or(BADF)
    }

    pub fn fd_renumber(&mut self, _: &mut [u8], fd: u32, to: u32) -> Done {
        self.fd(to)?;
        let moved = self.fds.get_mut(usize::try_from(fd).map_err(|_| BADF)?).and_then(Option::take).ok_or(BADF)?;
        if let Some(slot) = self.fds.get_mut(usize::try_from(to).map_err(|_| BADF)?) {
            *slot = Some(moved);
        }
        Ok(())
    }

    /// What's had of `/out` is kept once it's done, so there's nothing to sync.
    pub fn fd_sync(&mut self, _: &mut [u8], fd: u32) -> Done { self.fd(fd).map(drop) }

    pub fn fd_datasync(&mut self, _: &mut [u8], fd: u32) -> Done { self.fd(fd).map(drop) }

    pub fn fd_advise(&mut self, _: &mut [u8], fd: u32, _: u64, _: u64, _: u32) -> Done { self.fd(fd).map(drop) }

    pub fn fd_allocate(&mut self, _: &mut [u8], fd: u32, offset: u64, len: u64) -> Done {
        let Fd::OutFile(file) = self.fd(fd)? else {
            return Err(BADF);
        };
        let end = offset.checked_add(len).ok_or(INVAL)?;
        if file.metadata().map_err(|e| io_errno(&e))?.len() < end {
            file.set_len(end).map_err(|e| io_errno(&e))?;
        }
        Ok(())
    }

    /// Every file says it may do all, and what it can't is refused as it's done.
    pub fn fd_fdstat_get(&mut self, mem: &mut [u8], fd: u32, stat: u32) -> Done {
        let kind = match self.fd(fd)? {
            Fd::Stdin | Fd::Stdout | Fd::Stderr => CHARACTER_DEVICE,
            Fd::InDir(_) | Fd::OutDir(_) => DIRECTORY,
            Fd::InFile { .. } | Fd::OutFile(_) => REGULAR_FILE,
        };
        let mut said = [0u8; 24];
        said[0] = kind;
        if let Some(rights) = said.get_mut(8..24) {
            rights.fill(0xff);
        }
        put(mem, stat, &said)
    }

    pub fn fd_fdstat_set_flags(&mut self, _: &mut [u8], fd: u32, _: u32) -> Done { self.fd(fd).map(drop) }

    pub fn fd_fdstat_set_rights(&mut self, _: &mut [u8], fd: u32, _: u64, _: u64) -> Done { self.fd(fd).map(drop) }

    pub fn fd_filestat_get(&mut self, mem: &mut [u8], fd: u32, stat: u32) -> Done {
        let (ino, kind, size) = match self.fd(fd)? {
            Fd::Stdin | Fd::Stdout | Fd::Stderr => (0, CHARACTER_DEVICE, 0),
            Fd::InFile { cid, size, .. } => (number(&cid.to_bytes()), REGULAR_FILE, *size),
            Fd::OutFile(file) => {
                let meta = file.metadata().map_err(|e| io_errno(&e))?;
                (meta.ino(), REGULAR_FILE, meta.len())
            },
            Fd::InDir(path) => {
                let path = path.clone();
                match self.find(&path)? {
                    In::Top => (0, DIRECTORY, 0),
                    In::At(cid) => (number(&cid.to_bytes()), DIRECTORY, 0),
                }
            },
            Fd::OutDir(path) => {
                let path = path.clone();
                (fs::symlink_metadata(self.real(&path)).map_err(|e| io_errno(&e))?.ino(), DIRECTORY, 0)
            },
        };
        filestat(mem, stat, ino, kind, size)
    }

    pub fn fd_filestat_set_size(&mut self, _: &mut [u8], fd: u32, size: u64) -> Done {
        let Fd::OutFile(file) = self.fd(fd)? else {
            return Err(BADF);
        };
        file.set_len(size).map_err(|e| io_errno(&e))
    }

    /// Every time is the epoch, so setting one does nothing, where it may be done.
    pub fn fd_filestat_set_times(&mut self, _: &mut [u8], fd: u32, _: u64, _: u64, _: u32) -> Done {
        match self.fd(fd)? {
            Fd::OutFile(_) | Fd::OutDir(_) => Ok(()),
            _ => Err(BADF),
        }
    }

    /// What's open at the start: `/in` and `/out`.
    fn preopened(&mut self, fd: u32) -> Result<&'static [u8], Errno> {
        match (fd, self.fd(fd)?) {
            (3, Fd::InDir(path)) if path.is_empty() => Ok(b"/in"),
            (4, Fd::OutDir(path)) if path.is_empty() => Ok(b"/out"),
            _ => Err(BADF),
        }
    }

    pub fn fd_prestat_get(&mut self, mem: &mut [u8], fd: u32, stat: u32) -> Done {
        let name = self.preopened(fd)?;
        put(mem, stat, &[0; 4])?;
        put_u32(mem, stat.checked_add(4).ok_or(FAULT)?, len32(name.len())?)
    }

    pub fn fd_prestat_dir_name(&mut self, mem: &mut [u8], fd: u32, path: u32, len: u32) -> Done {
        let name = self.preopened(fd)?;
        put(mem, path, name.get(..usize::try_from(len).map_err(|_| FAULT)?).unwrap_or(name))
    }

    /// Nothing's waited for: a sleep is over at once, and what's read or
    /// written is ready.
    pub fn poll_oneoff(&mut self, mem: &mut [u8], subs: u32, events: u32, count: u32, done: u32) -> Done {
        for n in 0..count {
            let sub = n.checked_mul(48).and_then(|off| subs.checked_add(off)).ok_or(FAULT)?;
            let said = slice(mem, sub, 48)?;
            let (userdata, kind) = (said.get(..8).ok_or(FAULT)?.to_vec(), *said.get(8).ok_or(FAULT)?);
            let mut event = [0u8; 32];
            event.get_mut(..8).ok_or(FAULT)?.copy_from_slice(&userdata);
            event[10] = kind;
            if kind != EVENT_CLOCK {
                // As much as one may read or write: some
                event.get_mut(16..24).ok_or(FAULT)?.copy_from_slice(&1u64.to_le_bytes());
            }
            put(mem, n.checked_mul(32).and_then(|off| events.checked_add(off)).ok_or(FAULT)?, &event)?;
        }
        put_u32(mem, done, count)
    }

    pub const fn sched_yield(&mut self, _: &mut [u8]) -> Done { Ok(()) }

    pub const fn proc_raise(&mut self, _: &mut [u8], _: u32) -> Done { Err(NOSYS) }

    pub const fn sock_accept(&mut self, _: &mut [u8], _: u32, _: u32, _: u32) -> Done { Err(NOTSUP) }

    pub const fn sock_recv(&mut self, _: &mut [u8], _: u32, _: u32, _: u32, _: u32, _: u32, _: u32) -> Done { Err(NOTSUP) }

    pub const fn sock_send(&mut self, _: &mut [u8], _: u32, _: u32, _: u32, _: u32, _: u32) -> Done { Err(NOTSUP) }

    pub const fn sock_shutdown(&mut self, _: &mut [u8], _: u32, _: u32) -> Done { Err(NOTSUP) }
}
