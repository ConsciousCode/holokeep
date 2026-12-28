//! Starting a shell on a pseudo-terminal, as one of the host's users, or
//! on pipes, when what it's given comes from no terminal.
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

/// A shell started: what's written to it (the terminal's other end, or
/// its input's pipe), what it says (the same terminal, or its output's
/// pipe, which its errors share), and the shell.
#[derive(Debug)]
pub struct Started {
    pub io: File,
    pub out: File,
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
    /// Pipes in place of a terminal, for input from no terminal: what's
    /// written is taken as it is, lines of any length, till it's ended.
    pub pipes: bool,
}

/// Where the user's runtime directories are, each by uid, as systemd makes
/// them.
const RUNTIME: &str = "/run/user";

/// The user's runtime directory, `XDG_RUNTIME_DIR`, if there's one under
/// `base` that's theirs: there while they're logged in, or lingering, with
/// their systemd's bus in it, which `systemctl --user` looks for.
///
/// PAM's systemd module says where it is to a session sshd starts. A shell
/// here has no PAM session yet, so it's found as that module would have
/// it; once shells have one (see the wiki's "Servers"), this goes.
fn runtime_dir(base: &std::path::Path, uid: u32) -> Option<std::path::PathBuf> {
    use std::os::unix::fs::MetadataExt as _;
    let dir = base.join(uid.to_string());
    std::fs::symlink_metadata(&dir).ok().filter(|meta| meta.is_dir() && meta.uid() == uid).map(|_| dir)
}

/// A window of `rows` by `cols`.
pub const fn winsize((rows, cols): (u16, u16)) -> Winsize {
    Winsize { ws_row: rows, ws_col: cols, ws_xpixel: 0, ws_ypixel: 0 }
}

/// Start `login`'s shell on a new terminal, or pipes if asked, becoming
/// them first if `become_them` (which takes root).
pub fn start(login: &Login, become_them: bool, asked: &Asked) -> io::Result<Started> {
    let mut command = Command::new(&login.shell);
    let (io, out) = if asked.pipes {
        let (out, said) = io::pipe()?;
        command.stdin(Stdio::piped()).stdout(said.try_clone()?).stderr(said);
        (None, File::from(OwnedFd::from(out)))
    } else {
        let (pty, tty) = terminal(asked)?;
        command.stdin(Stdio::from(tty.try_clone()?)).stdout(Stdio::from(tty.try_clone()?)).stderr(Stdio::from(tty));
        (Some(pty.try_clone()?), pty)
    };
    let mut child = shell(command, login, become_them, asked)?;
    let io = match io {
        Some(pty) => pty,
        None => File::from(OwnedFd::from(child.stdin.take().ok_or_else(|| io::Error::other("no pipe to the shell's input"))?)),
    };
    Ok(Started { io, out, child })
}

/// A new terminal, as asked: its other end, and the terminal itself.
fn terminal(asked: &Asked) -> io::Result<(File, OwnedFd)> {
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
    Ok((File::from(pty), tty))
}

/// Start `login`'s shell as `command`, its input and output already said.
fn shell(mut command: Command, login: &Login, become_them: bool, asked: &Asked) -> io::Result<Child> {
    let terminal = !asked.pipes;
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
        .env("PATH", if login.uid == 0 { ROOT_PATH } else { PATH });
    if let Some(term) = &asked.term {
        command.env("TERM", term);
    }
    if let Some(runtime) = runtime_dir(std::path::Path::new(RUNTIME), login.uid) {
        command.env("XDG_RUNTIME_DIR", runtime);
    }
    let groups: Vec<Gid> = login.groups.iter().copied().map(Gid::from_raw).collect();
    let (uid, gid) = (Uid::from_raw(login.uid), Gid::from_raw(login.gid));
    let home = std::ffi::CString::new(home).map_err(io::Error::other)?;
    // SAFETY: between fork and exec, only system calls, nothing that
    // allocates or takes a lock: the groups were collected before
    unsafe {
        command.pre_exec(move || {
            rustix::process::setsid()?;
            if terminal {
                // SAFETY: stdin is the terminal, put there before this runs
                rustix::process::ioctl_tiocsctty(BorrowedFd::borrow_raw(0))?;
            }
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
    command.spawn()
}

/// Set a terminal's window.
pub fn resize(pty: &File, size: (u16, u16)) -> io::Result<()> {
    Ok(rustix::termios::tcsetwinsize(pty.as_fd(), winsize(size))?)
}

#[cfg(test)]
mod tests {
    use super::runtime_dir;

    #[test]
    fn the_runtime_directory_is_said_only_if_it_s_the_user_s() {
        let base = tempfile::tempdir().expect("dir");
        let me = rustix::process::getuid().as_raw();
        assert_eq!(runtime_dir(base.path(), me), None, "none made");
        std::fs::create_dir(base.path().join(me.to_string())).expect("mkdir");
        assert_eq!(runtime_dir(base.path(), me), Some(base.path().join(me.to_string())));
        let other = me.saturating_add(1);
        std::fs::create_dir(base.path().join(other.to_string())).expect("mkdir");
        assert_eq!(runtime_dir(base.path(), other), None, "one of another's isn't theirs");
        let linked = other.saturating_add(1);
        std::os::unix::fs::symlink(base.path().join(me.to_string()), base.path().join(linked.to_string())).expect("symlink");
        assert_eq!(runtime_dir(base.path(), linked), None, "nor is a link");
    }
}
