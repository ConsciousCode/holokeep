//! Starting a shell on a pseudo-terminal, as one of the host's users.
//!
//! The shell leads a session of its own, with the terminal as its
//! controlling one, so job control and `^C` work as in any login. A node
//! running as root becomes the user first: their groups, then their gid,
//! then their uid, the order that leaves no way back. One running as
//! anyone else starts shells only as itself (see `Shells`).

use std::fs::File;
use std::io;
use std::os::fd::{AsFd as _, BorrowedFd, OwnedFd};
use std::os::unix::process::CommandExt as _;
use std::process::{Child, Command, Stdio};

use rustix::fs::{Mode, OFlags};
use rustix::process::{Gid, Uid};
use rustix::pty::OpenptFlags;
use rustix::termios::{LocalModes, OptionalActions, OutputModes, Winsize};

use crate::runas::Login;

/// What's kept on the system's path for a shell, as `login` gives it.
const PATH: &str = "/usr/local/bin:/usr/bin:/bin";
const ROOT_PATH: &str = "/usr/local/sbin:/usr/local/bin:/usr/sbin:/usr/bin:/sbin:/bin";

/// A shell started: the terminal's other end, to talk to it through, and
/// the shell.
#[derive(Debug)]
pub struct Started {
    pub pty: File,
    pub child: Child,
}

/// How a shell's to be started.
#[derive(Debug, Clone, Default)]
pub struct Asked {
    /// The terminal's type, as `TERM`: none for no terminal at the other
    /// end, so nothing's echoed or turned into `\r\n`.
    pub term: Option<String>,
    /// Rows and columns.
    pub size: (u16, u16),
    /// A command for the shell to run, `-c`, in place of a login shell.
    pub command: Option<String>,
}

/// A window of `rows` by `cols`.
pub const fn winsize((rows, cols): (u16, u16)) -> Winsize {
    Winsize { ws_row: rows, ws_col: cols, ws_xpixel: 0, ws_ypixel: 0 }
}

/// Start `login`'s shell on a new terminal, becoming them first if
/// `become_them` (which takes root).
pub fn start(login: &Login, become_them: bool, asked: &Asked) -> io::Result<Started> {
    let pty = rustix::pty::openpt(OpenptFlags::RDWR | OpenptFlags::NOCTTY | OpenptFlags::CLOEXEC)?;
    rustix::pty::grantpt(&pty)?;
    rustix::pty::unlockpt(&pty)?;
    let name = rustix::pty::ptsname(&pty, Vec::new())?;
    let tty: OwnedFd = rustix::fs::open(name.as_c_str(), OFlags::RDWR | OFlags::NOCTTY | OFlags::CLOEXEC, Mode::empty())?;
    if asked.size != (0, 0) {
        rustix::termios::tcsetwinsize(&pty, winsize(asked.size))?;
    }
    if asked.term.is_none() {
        let mut modes = rustix::termios::tcgetattr(&tty)?;
        modes.local_modes.remove(LocalModes::ECHO);
        modes.output_modes.remove(OutputModes::OPOST);
        rustix::termios::tcsetattr(&tty, OptionalActions::Now, &modes)?;
    }
    let mut command = Command::new(&login.shell);
    match &asked.command {
        Some(line) => command.arg("-c").arg(line),
        // A leading `-` makes it a login shell
        None => command.arg0(format!("-{}", login.shell.rsplit('/').next().unwrap_or("sh"))),
    };
    let home = if login.home.is_empty() { "/" } else { login.home.as_str() };
    command
        .env_clear()
        .env("HOME", home)
        .env("USER", &login.name)
        .env("LOGNAME", &login.name)
        .env("SHELL", &login.shell)
        .env("PATH", if login.uid == 0 { ROOT_PATH } else { PATH })
        .stdin(Stdio::from(tty.try_clone()?))
        .stdout(Stdio::from(tty.try_clone()?))
        .stderr(Stdio::from(tty));
    if let Some(term) = &asked.term {
        command.env("TERM", term);
    }
    let groups: Vec<Gid> = login.groups.iter().copied().map(Gid::from_raw).collect();
    let (uid, gid) = (Uid::from_raw(login.uid), Gid::from_raw(login.gid));
    let home = std::ffi::CString::new(home).map_err(io::Error::other)?;
    // SAFETY: between fork and exec, only system calls, nothing that
    // allocates or takes a lock: the groups were collected before
    unsafe {
        command.pre_exec(move || {
            rustix::process::setsid()?;
            // SAFETY: stdin is the terminal, put there before this runs
            rustix::process::ioctl_tiocsctty(BorrowedFd::borrow_raw(0))?;
            if become_them {
                rustix::thread::set_thread_groups(&groups)?;
                rustix::thread::set_thread_res_gid(gid, gid, gid)?;
                rustix::thread::set_thread_res_uid(uid, uid, uid)?;
            }
            // As them, so a home only they may enter is entered; else /
            if rustix::process::chdir(home.as_c_str()).is_err() {
                rustix::process::chdir(c"/")?;
            }
            Ok(())
        });
    }
    let child = command.spawn()?;
    Ok(Started { pty: File::from(pty), child })
}

/// Set a terminal's window.
pub fn resize(pty: &File, size: (u16, u16)) -> io::Result<()> {
    Ok(rustix::termios::tcsetwinsize(pty.as_fd(), winsize(size))?)
}
