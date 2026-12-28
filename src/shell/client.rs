//! Using a served shell or tunnels from here, as `hk shell` and
//! `hk tunnel` do.
//!
//! A shell's session is opened by its `clone`, what's typed sent to its
//! `data`, what it says written out, and how it ended said back. Tunnels
//! take a session for each connection to a port here, carrying it to a
//! port there.
//!
//! With no command and a terminal here, the shell gets a terminal too, of
//! this one's type and size, kept in step when this one's resized, and
//! this one's raw while it runs, so every key reaches it as typed. Given a
//! command, it gets no terminal, as with ssh, so what it says comes back
//! as it said it. Typed at the start of a line, as in ssh, `~.` leaves the
//! session from here, as when a connection that's dropped leaves it
//! frozen, and `~~` sends a `~`.

use std::io::{self, IsTerminal as _, Read as _};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use crate::ninep::client::Client;
use crate::ninep::client::libc_errno::ETIMEDOUT;

const EAGAIN: i32 = 11;
/// How often the window's looked at for a change of size.
const LOOK: Duration = Duration::from_millis(250);

/// What `hk shell` ends as when it's left by `~.`, as ssh does.
pub const LEFT: i32 = 255;

/// ssh's escapes, in what's typed: at the start of a line, `~.` leaves,
/// and `~~` is a `~`. A `~` before anything else is sent as it was.
pub struct Escapes {
    /// At the start of a line, where an escape may begin.
    fresh: bool,
    /// A `~` begins one, not yet sent.
    tilde: bool,
}

impl Default for Escapes {
    fn default() -> Self {
        Self { fresh: true, tilde: false }
    }
}

impl Escapes {
    /// What of what's typed to send on, and whether it says to leave.
    pub fn typed(&mut self, typed: &[u8]) -> (Vec<u8>, bool) {
        let mut send = Vec::with_capacity(typed.len());
        for &byte in typed {
            if std::mem::take(&mut self.tilde) {
                match byte {
                    b'.' => return (send, true),
                    b'~' => {
                        send.push(b'~');
                        self.fresh = false;
                        continue;
                    },
                    _ => send.push(b'~'),
                }
            }
            if self.fresh && byte == b'~' {
                self.tilde = true;
                continue;
            }
            send.push(byte);
            self.fresh = matches!(byte, b'\r' | b'\n');
        }
        (send, false)
    }
}

/// A session opened: its `ctl`, `data` and `status`, open.
struct Opened {
    ctl: u32,
    data: u32,
    status: u32,
}

fn open(client: &Client, root: u32, names: &[&[u8]], flags: u32) -> io::Result<u32> {
    let (fid, _) = client.walk(root, names)?;
    client.lopen(fid, flags)?;
    Ok(fid)
}

fn opened(client: &Client, root: u32) -> io::Result<Opened> {
    let ctl = open(client, root, &[b"clone"], 2)?;
    let n = String::from_utf8_lossy(&client.read(ctl, 0, 64)?).trim().to_owned();
    Ok(Opened { ctl, data: open(client, root, &[n.as_bytes(), b"data"], 2)?, status: open(client, root, &[n.as_bytes(), b"status"], 0)? })
}

/// This terminal raw till it's dropped, then as it was.
struct Raw(rustix::termios::Termios);

impl Raw {
    fn new() -> io::Result<Self> {
        let was = rustix::termios::tcgetattr(io::stdin())?;
        let mut raw = was.clone();
        raw.make_raw();
        rustix::termios::tcsetattr(io::stdin(), rustix::termios::OptionalActions::Now, &raw)?;
        Ok(Self(was))
    }
}

impl Drop for Raw {
    fn drop(&mut self) {
        let _ = rustix::termios::tcsetattr(io::stdin(), rustix::termios::OptionalActions::Now, &self.0);
    }
}

/// This terminal's rows and columns.
fn size() -> Option<(u16, u16)> {
    rustix::termios::tcgetwinsize(io::stdout()).ok().map(|size| (size.ws_row, size.ws_col))
}

/// Run a shell, or a command, on a served shell attached at `root`, what
/// it says written to `out`, returning its exit code, or 128 and the
/// signal that killed it.
pub fn run(client: &Arc<Client>, root: u32, command: Option<&str>, out: &mut impl io::Write) -> io::Result<i32> {
    let session = opened(client, root)?;
    let terminal = command.is_none() && io::stdin().is_terminal() && io::stdout().is_terminal();
    // Input from no terminal goes through pipes, if the far end's new
    // enough to have them; else a terminal that echoes nothing, as before
    if !io::stdin().is_terminal() {
        let _ = client.write(session.ctl, 0, b"pipes");
    }
    let mut asked = Vec::new();
    if terminal {
        asked.push(format!("term {}", std::env::var("TERM").unwrap_or_else(|_| "dumb".into())));
        asked.extend(size().map(|(rows, cols)| format!("size {rows} {cols}")));
    }
    asked.push(command.map_or_else(|| "start".to_owned(), |command| format!("start {command}")));
    let asked = asked.join("\n");
    client.write(session.ctl, 0, asked.as_bytes())?;
    let raw = if terminal { Some(Raw::new()?) } else { None };
    let left = Arc::new(AtomicBool::new(false));
    typed(Arc::clone(client), (session.ctl, session.data), terminal.then(|| Arc::clone(&left)));
    if terminal {
        resized(Arc::clone(client), session.ctl);
    }
    let said = said(client, session.data, out);
    drop(raw);
    if left.load(Ordering::SeqCst) {
        eprintln!("left the shell, as asked by ~.");
        return Ok(LEFT);
    }
    said?;
    let status = String::from_utf8_lossy(&client.read(session.status, 0, 64)?).trim().to_owned();
    Ok(match status.split_once(' ') {
        Some(("exited", code)) => code.parse().unwrap_or(1),
        Some(("killed", signal)) => signal.parse::<i32>().map_or(1, |signal| signal.saturating_add(128)),
        _ => 1,
    })
}

/// Write out what the shell says till it's said all it will.
fn said(client: &Client, data: u32, out: &mut impl io::Write) -> io::Result<()> {
    loop {
        match client.read(data, 0, 1 << 16) {
            Ok(read) if read.is_empty() => return Ok(()),
            Ok(read) => {
                out.write_all(&read)?;
                out.flush()?;
            },
            Err(e) if matches!(e.raw_os_error(), Some(EAGAIN | ETIMEDOUT)) => {},
            Err(e) => return Err(e),
        }
    }
}

/// Send what's typed here to the shell, and at its end, an end of input.
/// Given `left`, a terminal's escapes are heeded: leaving says so there,
/// and hangs up.
fn typed(client: Arc<Client>, (ctl, data): (u32, u32), left: Option<Arc<AtomicBool>>) {
    let spawned = std::thread::Builder::new().name("shell-typed".into()).spawn(move || {
        let mut buf = vec![0; 4096];
        let mut stdin = io::stdin();
        let mut escapes = Escapes::default();
        while let Ok(read) = stdin.read(&mut buf) {
            let Some(typed) = buf.get(..read).filter(|typed| !typed.is_empty()) else { break };
            let (send, leave) = match &left {
                Some(_) => escapes.typed(typed),
                None => (typed.to_vec(), false),
            };
            if !send.is_empty() && client.write(data, 0, &send).is_err() {
                return;
            }
            if let Some(left) = left.as_ref().filter(|_| leave) {
                left.store(true, Ordering::SeqCst);
                client.hang_up();
                return;
            }
        }
        // A far end too old to know `eof` is sent ^D, an end of input to
        // a terminal as it's set
        if client.write(ctl, 0, b"eof").is_err() {
            let _ = client.write(data, 0, &[4]);
        }
    });
    if spawned.is_err() {
        eprintln!("shell: no thread to send what's typed");
    }
}

/// Carry each connection to a port here to a port of the machine served
/// tunnels attached at `root` are of, a session each, till the tunnels
/// can't be reached.
pub fn tunnel(client: &Arc<Client>, root: u32, listener: &std::net::TcpListener, port: u16) -> io::Result<()> {
    for stream in listener.incoming() {
        let stream = stream?;
        if client.closed() {
            return Err(io::Error::from_raw_os_error(crate::ninep::client::libc_errno::ENOTCONN));
        }
        let client = Arc::clone(client);
        let spawned = std::thread::Builder::new().name("tunnel".into()).spawn(move || {
            let peer = stream.peer_addr().map_or_else(|_| "a connection".to_owned(), |addr| addr.to_string());
            if let Err(e) = carry(&client, root, &stream, port) {
                eprintln!("{peer}: {e}");
            }
        });
        if spawned.is_err() {
            eprintln!("tunnel: no thread to carry a connection");
        }
    }
    Ok(())
}

/// Carry one connection through a session of its own: what it sends to
/// the session's `data`, and what's read there back, till both have
/// ended. Its end of sending is the session's `eof`.
fn carry(client: &Arc<Client>, root: u32, stream: &std::net::TcpStream, port: u16) -> io::Result<()> {
    use std::io::Write as _;
    let session = opened(client, root)?;
    let ended = (|| {
        client.write(session.ctl, 0, format!("connect {port}\n").as_bytes())?;
        let mut from = stream.try_clone()?;
        let (sender, ctl, data) = (Arc::clone(client), session.ctl, session.data);
        let sent = std::thread::Builder::new().name("tunnel-sent".into()).spawn(move || -> io::Result<()> {
            let mut buf = vec![0; 1 << 16];
            loop {
                let read = from.read(&mut buf)?;
                let Some(chunk) = buf.get(..read).filter(|chunk| !chunk.is_empty()) else { break };
                sender.write(data, 0, chunk)?;
            }
            sender.write(ctl, 0, b"eof\n").map(drop)
        })?;
        let mut to = stream.try_clone()?;
        said(client, session.data, &mut to)?;
        to.flush()?;
        let _ = stream.shutdown(std::net::Shutdown::Write);
        sent.join().unwrap_or(Ok(()))
    })();
    for fid in [session.data, session.status, session.ctl] {
        let _ = client.clunk(fid);
    }
    ended
}

/// Tell the shell when this terminal's window changes size.
fn resized(client: Arc<Client>, ctl: u32) {
    let spawned = std::thread::Builder::new().name("shell-resized".into()).spawn(move || {
        let mut was = size();
        while !client.closed() {
            std::thread::sleep(LOOK);
            let now = size();
            if let Some((rows, cols)) = now.filter(|_| now != was) {
                let _ = client.write(ctl, 0, format!("size {rows} {cols}\n").as_bytes());
            }
            was = now;
        }
    });
    if spawned.is_err() {
        eprintln!("shell: no thread to follow the window's size");
    }
}
