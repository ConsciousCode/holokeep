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
    connected_to(&Arc::new(Shells::holding(passwd(me()), me(), hold)))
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
    let shells = Arc::new(Shells::new(passwd(me()), me()));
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
    let shells = Shells::new(passwd(1000), 0);
    assert!(shells.may(1000) && shells.may(4242));
    assert!(!shells.may(65_534) && !shells.may(NONUNAME) && !shells.may(7));
    let shells = Shells::new(passwd(1000), 1000);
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
