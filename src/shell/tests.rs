use super::*;
use crate::ninep::client::Client;

/// A passwd with this process's user, `/bin/sh` its shell, and nobody.
fn passwd(me: u32) -> Passwd {
    let home = std::env::temp_dir();
    Passwd::parse(&format!("nobody:x:65534:65534::/nonexistent:/usr/sbin/nologin\nme:x:{me}:{me}::{}:/bin/sh\nother:x:4242:4242::/:/bin/sh\n", home.display()))
}

fn me() -> u32 {
    rustix::process::geteuid().as_raw()
}

/// A client of shells served as this process's user, waiting `hold` on
/// a read.
fn connected(hold: Duration) -> Client {
    connected_to(&Arc::new(Shells::holding(Kind::Shell, passwd(me()), me(), hold)))
}

fn connected_to(shells: &Arc<Shells>) -> Client {
    let shells = Arc::clone(shells);
    let (ours, theirs) = UnixStream::pair().expect("pair");
    std::thread::spawn(move || serve(shells, theirs));
    Client::over_unix(ours, crate::ninep::client::TIMEOUT).expect("client")
}

/// Open a session: its number and its open ctl.
fn session(client: &Client, root: u32) -> (String, u32) {
    let (ctl, _) = client.walk(root, &[b"clone"]).expect("walk");
    let (qid, _) = client.lopen(ctl, 2).expect("open clone");
    assert!(qid.is_tmp(), "nothing of it kept");
    let n = String::from_utf8(client.read(ctl, 0, 64).expect("read ctl")).expect("utf-8");
    (n.trim().to_owned(), ctl)
}

fn open(client: &Client, root: u32, path: &[&[u8]], flags: u32) -> u32 {
    let (fid, _) = client.walk(root, path).expect("walk");
    client.lopen(fid, flags).expect("open");
    fid
}

/// All a session's data says, till it ends.
fn said(client: &Client, data: u32) -> Vec<u8> {
    let mut said = Vec::new();
    loop {
        match client.read(data, 0, 4096) {
            Ok(read) if read.is_empty() => return said,
            Ok(read) => said.extend(read),
            Err(e) if e.raw_os_error() == Some(EAGAIN) => {},
            Err(e) => panic!("reading: {e}"),
        }
    }
}

#[test]
fn a_command_runs_as_the_user_and_says_how_it_ended() {
    let client = connected(HOLD);
    let (root, _) = client.attach(b"someone", b"", me()).expect("attach");
    let (n, ctl) = session(&client, root);
    let data = open(&client, root, &[n.as_bytes(), b"data"], 2);
    let status = open(&client, root, &[n.as_bytes(), b"status"], 0);
    assert_eq!(client.read(status, 0, 64).expect("status"), b"not started\n");
    client.write(ctl, 0, b"start echo \"$USER in $HOME\"; id -u; exit 3\n").expect("start");
    let out = String::from_utf8(said(&client, data)).expect("utf-8");
    assert_eq!(out, format!("me in {}\n{}\n", std::env::temp_dir().display(), me()), "no terminal asked for, so no \\r");
    assert_eq!(client.read(status, 0, 64).expect("status"), b"exited 3\n");
    assert!(client.write(ctl, 0, b"start\n").is_err(), "one shell a session");
}

/// A shell's told where the user's runtime directory is, as a session sshd
/// starts is, so `systemctl --user` finds the user's systemd; and nothing
/// where they have none, as on a machine they've no session on.
#[test]
fn a_shell_is_told_the_user_s_runtime_directory_if_they_have_one() {
    use std::os::unix::fs::MetadataExt as _;
    let client = connected(HOLD);
    let (root, _) = client.attach(b"someone", b"", me()).expect("attach");
    let (n, ctl) = session(&client, root);
    let data = open(&client, root, &[n.as_bytes(), b"data"], 2);
    client.write(ctl, 0, b"start echo \"[$XDG_RUNTIME_DIR]\"\n").expect("start");
    let runtime = format!("/run/user/{}", me());
    let theirs = std::fs::symlink_metadata(&runtime).is_ok_and(|meta| meta.is_dir() && meta.uid() == me());
    let out = String::from_utf8(said(&client, data)).expect("utf-8");
    assert_eq!(out, if theirs { format!("[{runtime}]\n") } else { "[]\n".to_owned() });
}

#[test]
fn whats_typed_reaches_the_shell_on_its_terminal() {
    let client = connected(HOLD);
    let (root, _) = client.attach(b"someone", b"", me()).expect("attach");
    let (n, ctl) = session(&client, root);
    let data = open(&client, root, &[n.as_bytes(), b"data"], 2);
    client.write(ctl, 0, b"term dumb\nsize 30 100\nstart\n").expect("start");
    client.write(data, 0, b"stty size; tty; echo $TERM; exit\n").expect("type");
    let out = String::from_utf8(said(&client, data)).expect("utf-8");
    assert!(out.contains("30 100\r\n") && out.contains("/dev/pts/") && out.contains("dumb\r\n"), "{out:?}");
}

/// Typed at the start of a line, `~.` leaves, as in ssh, and `~~` is a
/// `~`; anywhere else a `~` is only that.
#[test]
fn a_tilde_dot_at_the_start_of_a_line_leaves() {
    let typed = |chunks: &[&[u8]]| {
        let mut escapes = client::Escapes::default();
        let mut out = Vec::new();
        for chunk in chunks {
            let (send, leave) = escapes.typed(chunk);
            out.extend(send);
            if leave {
                return (out, true);
            }
        }
        (out, false)
    };
    assert_eq!(typed(&[b"~."]), (Vec::new(), true), "first of all");
    assert_eq!(typed(&[b"ls\r~.rest"]), (b"ls\r".to_vec(), true), "after a return");
    assert_eq!(typed(&[b"ls\r~", b"."]), (b"ls\r".to_vec(), true), "however it's read");
    assert_eq!(typed(&[b"a~.b"]), (b"a~.b".to_vec(), false), "not mid-line");
    assert_eq!(typed(&[b"~~.\r"]), (b"~.\r".to_vec(), false), "a doubled ~ is one");
    assert_eq!(typed(&[b"~/bin\r"]), (b"~/bin\r".to_vec(), false), "a ~ before anything else is itself");
}

/// Hung up from here, a read waiting on an answer ends at once, not when
/// it would have given up.
#[test]
fn hanging_up_ends_a_read_waiting_at_once() {
    let client = Arc::new(connected(Duration::from_mins(1)));
    let (root, _) = client.attach(b"someone", b"", me()).expect("attach");
    let (n, ctl) = session(&client, root);
    let data = open(&client, root, &[n.as_bytes(), b"data"], 2);
    client.write(ctl, 0, b"start sleep 30\n").expect("start");
    let hanging = Arc::clone(&client);
    std::thread::spawn(move || {
        std::thread::sleep(Duration::from_millis(300));
        hanging.hang_up();
    });
    let asked = Instant::now();
    let read = client.read(data, 0, 64).map_err(|e| e.raw_os_error());
    assert!(read.is_err() && read != Err(Some(crate::ninep::client::libc_errno::ETIMEDOUT)), "{read:?}");
    assert!(asked.elapsed() < Duration::from_secs(3), "{:?}", asked.elapsed());
    client.clunk(ctl).ok();
}

#[test]
fn a_read_waits_no_longer_than_its_hold() {
    let client = connected(Duration::from_millis(200));
    let (root, _) = client.attach(b"someone", b"", me()).expect("attach");
    let (n, ctl) = session(&client, root);
    let data = open(&client, root, &[n.as_bytes(), b"data"], 2);
    client.write(ctl, 0, b"start sleep 5\n").expect("start");
    let asked = Instant::now();
    assert_eq!(client.read(data, 0, 64).map_err(|e| e.raw_os_error()), Err(Some(EAGAIN)));
    assert!(asked.elapsed() < Duration::from_secs(2));
    // Closing its ctl hangs it up
    let status = open(&client, root, &[n.as_bytes(), b"status"], 0);
    client.clunk(ctl).expect("clunk");
    assert!(client.walk(root, &[n.as_bytes()]).is_err(), "the session's gone");
    assert!(client.read(status, 0, 64).is_err());
}

#[test]
fn nobody_and_strangers_get_no_shell_and_no_one_sees_anothers() {
    let shells = Arc::new(Shells::new(Kind::Shell, passwd(me()), me()));
    let client = connected_to(&shells);
    for uid in [NONUNAME, 65_534, 4_000_000, 4242] {
        assert_eq!(client.attach(b"someone", b"", uid).map_err(|e| e.raw_os_error()), Err(Some(EACCES)), "{uid}: nobody, no user here, or one this isn't");
    }
    let (root, _) = client.attach(b"someone", b"", me()).expect("attach");
    let (n, _ctl) = session(&client, root);
    assert!(client.attach(b"someone else", b"", me()).is_err(), "a connection's one user's");
    let other = connected_to(&shells);
    let (theirs, _) = other.attach(b"someone else", b"", me()).expect("attach");
    assert!(other.walk(theirs, &[n.as_bytes()]).is_err());
    let listed = |client: &Client, root: u32| {
        let fid = open(client, root, &[], 0);
        client.readdir_all(fid).expect("readdir").into_iter().map(|entry| String::from_utf8_lossy(&entry.name).into_owned()).collect::<Vec<_>>()
    };
    assert_eq!(listed(&client, root), vec!["clone".to_owned(), n]);
    assert_eq!(listed(&other, theirs), vec!["clone".to_owned()]);
    // Its connection gone, its shell's hung up and its session with it
    drop(client);
    std::thread::sleep(Duration::from_millis(100));
    assert!(lock(&shells.sessions).is_empty());
}

#[test]
fn root_gives_shells_to_the_hosts_users_and_others_only_as_themselves() {
    let shells = Shells::new(Kind::Shell, passwd(1000), 0);
    assert!(shells.may(1000) && shells.may(4242));
    assert!(!shells.may(65_534) && !shells.may(NONUNAME) && !shells.may(7));
    let shells = Shells::new(Kind::Shell, passwd(1000), 1000);
    assert!(shells.may(1000) && !shells.may(4242));
}

#[test]
fn hk_shell_runs_a_command_and_ends_as_it_did() {
    let client = Arc::new(connected(HOLD));
    let (root, _) = client.attach(b"someone", b"", me()).expect("attach");
    let mut out = Vec::new();
    let code = client::run(&client, root, Some("printf 'a\\nb\\n'; exit 7"), &mut out).expect("run");
    assert_eq!((code, out.as_slice()), (7, b"a\nb\n".as_slice()));
    let code = client::run(&client, root, Some("kill -TERM $$"), &mut Vec::new()).expect("run");
    assert_eq!(code, 128 + 15);
}

/// A tunnel connects to a port of this machine's own: what's written
/// reaches it, what it says is read, `eof` ends only what's sent, and its
/// end is the connection's. A port no one's listening on is refused, and
/// a shell's words aren't a tunnel's.
#[test]
fn a_tunnel_reaches_a_port_of_this_machines_own() {
    use std::io::{Read as _, Write as _};
    let listener = std::net::TcpListener::bind("127.0.0.1:0").expect("listen");
    let port = listener.local_addr().expect("addr").port();
    // Says back what it hears, upper-cased, once it's heard all of it
    let server = std::thread::spawn(move || {
        let (mut stream, _) = listener.accept().expect("accept");
        let mut heard = Vec::new();
        stream.read_to_end(&mut heard).expect("read");
        stream.write_all(&heard.to_ascii_uppercase()).expect("write");
    });
    let client = connected_to(&Arc::new(Shells::new(Kind::Tunnel, passwd(me()), me())));
    let (root, _) = client.attach(b"someone", b"", me()).expect("attach");
    let (n, ctl) = session(&client, root);
    let status = open(&client, root, &[n.as_bytes(), b"status"], 0);
    assert_eq!(client.read(status, 0, 64).expect("status"), b"not connected\n");
    assert!(client.write(ctl, 0, b"start\n").is_err(), "no shell here");
    client.write(ctl, 0, format!("connect {port}\n").as_bytes()).expect("connect");
    assert_eq!(client.read(status, 0, 64).expect("status"), b"connected\n");
    let data = open(&client, root, &[n.as_bytes(), b"data"], 2);
    client.write(data, 0, b"hello, ").expect("write");
    client.write(data, 0, b"hoard").expect("write");
    client.write(ctl, 0, b"eof\n").expect("eof");
    assert_eq!(said(&client, data), b"HELLO, HOARD", "heard after it was sent all");
    server.join().expect("server");
    assert_eq!(client.read(status, 0, 64).expect("status"), b"closed\n");

    // Nothing listening there now
    let (n, ctl) = session(&client, root);
    let _ = n;
    assert_eq!(client.write(ctl, 0, format!("connect {port}\n").as_bytes()).map_err(|e| e.raw_os_error()), Err(Some(ECONNREFUSED)));
    assert!(client.write(ctl, 0, b"connect 0\n").is_err() && client.write(ctl, 0, b"connect http\n").is_err(), "a port, by number");
}

/// `hk tunnel` carries each connection to a port here to the port there,
/// both ways, a session each, and ends it when the far end does.
#[test]
fn hk_tunnel_carries_connections_both_ways() {
    use std::io::{Read as _, Write as _};
    let there = std::net::TcpListener::bind("127.0.0.1:0").expect("listen");
    let port = there.local_addr().expect("addr").port();
    // Says back each line it's sent, as it's sent it, till it's sent "bye"
    std::thread::spawn(move || {
        for stream in there.incoming().take(2) {
            let mut stream = stream.expect("accept");
            std::thread::spawn(move || {
                let mut reader = std::io::BufReader::new(stream.try_clone().expect("clone"));
                let mut line = String::new();
                while std::io::BufRead::read_line(&mut reader, &mut line).is_ok_and(|read| read > 0) && line != "bye\n" {
                    stream.write_all(format!("heard {line}").as_bytes()).expect("write");
                    line.clear();
                }
            });
        }
    });
    let client = Arc::new(connected_to(&Arc::new(Shells::new(Kind::Tunnel, passwd(me()), me()))));
    let (root, _) = client.attach(b"someone", b"", me()).expect("attach");
    let here = std::net::TcpListener::bind("127.0.0.1:0").expect("listen");
    let here_port = here.local_addr().expect("addr").port();
    std::thread::spawn(move || client::tunnel(&client, root, &here, port));
    // Two at once, each its own
    let mut a = std::net::TcpStream::connect(("127.0.0.1", here_port)).expect("connect");
    let mut b = std::net::TcpStream::connect(("127.0.0.1", here_port)).expect("connect");
    let says = |stream: &mut std::net::TcpStream, said: &str| {
        let mut heard = [0; 64];
        stream.write_all(said.as_bytes()).expect("write");
        let read = stream.read(&mut heard).expect("read");
        assert_eq!(heard.get(..read), Some(format!("heard {said}").as_bytes()));
    };
    says(&mut a, "one\n");
    says(&mut b, "two\n");
    says(&mut a, "three\n");
    // The far end hangs up: so does the connection here
    a.write_all(b"bye\n").expect("write");
    let mut rest = Vec::new();
    a.read_to_end(&mut rest).expect("read");
    assert!(rest.is_empty(), "{rest:?}");
}

/// A command may run over lines: the rest of what's written after
/// `start` is the command, newlines and all.
#[test]
fn a_command_of_many_lines_is_one_command() {
    let client = connected(HOLD);
    let (root, _) = client.attach(b"someone", b"", me()).expect("attach");
    let (n, ctl) = session(&client, root);
    let data = open(&client, root, &[n.as_bytes(), b"data"], 2);
    client.write(ctl, 0, b"start echo a\nfor x in b c; do\n  echo $x\ndone\n").expect("start");
    assert_eq!(said(&client, data), b"a\nb\nc\n");
}

/// Asked for `pipes`, a shell's input and output are pipes, not a
/// terminal: nothing's taken as a terminal's, however long its lines,
/// and `eof` ends its input.
#[test]
fn a_piped_shell_has_no_terminal_and_eof_ends_its_input() {
    let client = connected(HOLD);
    let (root, _) = client.attach(b"someone", b"", me()).expect("attach");
    let (n, ctl) = session(&client, root);
    let data = open(&client, root, &[n.as_bytes(), b"data"], 2);
    let status = open(&client, root, &[n.as_bytes(), b"status"], 0);
    client.write(ctl, 0, b"pipes\nstart test -t 0 || echo piped; wc -c; echo to stderr >&2\n").expect("start");
    let line = [vec![b'x'; 10_000], vec![4, b'\n']].concat();
    client.write(data, 0, &line).expect("send");
    client.write(ctl, 0, b"eof\n").expect("eof");
    let out = String::from_utf8(said(&client, data)).expect("utf-8");
    assert_eq!(out.split_whitespace().collect::<Vec<_>>(), ["piped", "10002", "to", "stderr"]);
    assert_eq!(client.read(status, 0, 64).expect("status"), b"exited 0\n");
}
