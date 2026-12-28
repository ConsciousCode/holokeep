**Implemented**, in the four slices (stages of the plan) described under [[#Slices]]:

- `serve` claims;
- `[[serve]]` services in the configuration;
- the mount reaching an anchor served by its own node, or, through that node, by another
  machine, belonging either to the same user or, as grants permit, to another user;
- persistence; and
- the machine's shell, served by the node itself (see [[#The shell]]).

This page also says where something isn't built yet.

## Served anchors

An [[Anchors and Names|anchor]] is a permanent identity whose value changes. Normally its
value is a tree of stored blocks. A **served anchor** is one whose tree is instead
produced live by a running process, which answers requests over **9P** (a network file
protocol).

A served anchor appears wherever the anchor is linked, as any anchor does at its
[[Anchors and Names#Mount points|mount points]]. A mount point names an anchor, not a
value, so a directory containing one doesn't care whether the anchor's state comes from
`set` claims or from a server. A server is simply one more source of changes to an
anchor, alongside the people writing through the [[Mount]]. With persistence turned on,
the server is a writer whose states are saved as sets, like anyone else's.

Possible uses:

- sockets, which are meeting places rather than data, so there's nothing to store;
- a machine's shell;
- status information, in the style of Linux's `/proc`; and
- gateways to other systems (feeds, APIs, other filesystems), whose fetched state is
  worth keeping.

## Bindings

A **binding** connects an anchor to the process that serves it. It has two halves, which
are deliberately kept separate.

- **Where to route requests is a claim.** A `serve` [[Claims|claim]] says that an anchor
  is served by a particular node under a service name. The claim is public, is replicated
  like any claim, and tells every machine's mount where to send requests about the anchor.
  It's withdrawn with a tomb (a retraction), as a keep is.
- **How the service is implemented is local configuration.** Which socket implements a
  service, and which user it runs as, is stated only in the serving node's own
  [[Configuration]], never in a claim.

So a claim can never cause a node to run, open or connect to anything. A node only serves
the services listed in its own configuration, and a claim naming a service that the node
doesn't have does nothing.

### The `serve` claim

It's encoded in dag-cbor, like all claims:

| Key       | Type        | Meaning                                                                    |
| --------- | ----------- | -------------------------------------------------------------------------- |
| `claim`   | `"serve"`   | The claim's type.                                                          |
| `target`  | [anchor]    | The served anchor; there's exactly one.                                    |
| `node`    | bytes       | The peer ID of the serving node.                                           |
| `service` | string      | The service's name in that node's configuration.                           |
| `persist` | bool        | Whether the server's states are saved as sets (see [[#Persistence]]).      |
| `at`      | integer     | When the binding was made, in milliseconds since the epoch, so that binding again produces a new claim. |

The claim only counts if it's signed by a key that's allowed to set the anchor, judged
the way [[Grants]] judge sets. If several bindings count for an anchor, the latest one
wins. Tombing it restores the previous one, if any.

### Services

Services are listed in the serving node's `config.toml`:

```toml
[[serve]]
name = "notes"                        # what serve claims name
socket = "/run/user/1000/notes.9p"    # a Unix socket speaking 9P2000.L
```

Or, for the machine's shell, which the node serves itself (see [[#The shell]]):

```toml
[[serve]]
name = "shell"
shell = true                          # in place of a socket
```

Or, for tunnels to the machine's own ports (see [[#Tunnels]]):

```toml
[[serve]]
name = "tunnel"
tunnel = true
```

A service runs as the owner of the configuration that defines it. A user's services are
defined in their repo's `config.toml` and run as that user. A service running as root
(the system administrator) must be defined in a configuration that only root can write,
and a node refuses one that isn't, just as sshd (the SSH server) refuses key files with
loose permissions.

A file's own mode only matters when others can reach it. A configuration or socket that
others could write by its mode is still accepted when a directory above it is **closed**:
owned by the user or root, with neither its group nor anyone else allowed to enter it, and
every directory above that one owned by the user or root and writable by no one else
(unless it's sticky, as `/tmp` is, where only an entry's owner can move it). A repo is
made closed (mode 700), so its files are the user's whatever the umask makes them. A node
whose repo others can enter says so when it starts, since keys and private blocks are in
it too.

## The protocol

The protocol is **9P2000.L**, the variant of 9P used by Linux's v9fs, QEMU's virtio-9p
and diod. The variant 9P2000.u isn't supported: it's an older Unix extension that .L
replaced, and little software speaks only .u. Plain 9P2000, used by Plan 9, plan9port and
Inferno servers, may be added later; it uses a different set of messages (`Topen`,
`Tstat`, `Twstat` instead of `Tlopen`, `Tgetattr`, `Tsetattr`).

The `Tattach` message (which opens a connection to a file tree) states who is asking.
Holokeep fills this in; it's never taken from the caller:

| Field     | Value                                                                 |
| --------- | --------------------------------------------------------------------- |
| `uname`   | The CID of the asking user's root key, as text.                       |
| `n_uname` | The asking user's numeric user ID on the serving machine, if the user is local; otherwise `~0`. |
| `aname`   | The anchor's CID, as text, so that one service can serve several anchors. |

A service can trust these values because only Holokeep can connect to its socket: the node
refuses to use a socket that isn't owned by the service's user, or that's in a directory
that others can write to and reach.

## Through the mount

- A served anchor's mount point is a directory containing the server's entries. Lookups
  walk the server's tree, listings use `Treaddir`, and reads, writes, creation, removal,
  renames, symlinks and attribute changes are sent as the 9P2000.L messages of the same
  names.
- Nothing served is cached. Entries and attributes have no time-to-live, and files are
  opened with direct I/O, so a file whose size changes, or isn't known in advance, is read
  as it actually is.
- Requests to a server time out after 10 s, failing with `ETIMEDOUT`. They're handled by
  a separate set of threads (16), apart from the mount's own (8), so a slow server only
  delays requests made to it. The served anchor itself is known to be a directory without
  asking, since whatever a server is attached to is one, so looking it up never waits for
  the server either.
- If a server can't be reached (its socket is missing, or the connection has hung up),
  requests fail with `ENOTCONN` (not connected), and the next request tries to connect
  again. Not yet implemented: showing a persisted anchor's last set in the meantime (see
  [[#Persistence]]).
- Renaming between a served anchor and anything else fails with `EXDEV`, as between
  separate filesystems, so `mv` copies instead.
- An anchor served by another node is reached through the local node (see
  [[#Across the mesh]]). While the local node isn't running, requests fail with
  `ENOTCONN`.

## Across the mesh

When another node serves an anchor, the mount reaches it through its own node.

### From the mount to its node

The mount connects to the repo's socket `serve.sock`. If that path is too long for a Unix
socket, the socket is `$XDG_RUNTIME_DIR/hk-<hash>-serve.sock` instead; it's never placed
anywhere others can write. Only the node's own user may connect, as checked by the
socket's peer credentials, and the mount only connects to a socket owned by its user. The
first line sent on the connection states its purpose, and after that the connection speaks
9P2000.L:

```
<anchor> <service> <node's peer ID>\n
```

### From node to node

The local node answers the `Tversion` message itself. It forwards every other message to
the serving node over the protocol `/holokeep/serve/1.0.0`, one request per message, and
the answer comes back as the response. Each connection has its own **session**. Sessions
are numbered starting from the time the node started, in nanoseconds, so a session from
before a restart can't be mistaken for a new one.

| Request field | Type        | Meaning                                                  |
| ------------- | ----------- | -------------------------------------------------------- |
| `user`        | bytes, opt. | The CID of the root key of the asking node's user, as that node states it. |
| `session`     | integer     | The session.                                             |
| `anchor`      | bytes       | The anchor's CID.                                        |
| `service`     | string      | The service name given in the `serve` claim.             |
| `message`     | bytes       | One complete 9P2000.L message; an empty one ends the session. |

The response is `{message}`, holding the answer. Requests time out after 30 s (the mount
itself waits only 10 s).

### Who is allowed

The serving node answers with `EACCES` (access denied) unless all of the following hold:
the anchor belongs to the node's own account; the anchor's `serve` claim names this node
and the service; and the asker is one of:

- a machine hosting the anchor's owner (a machine belonging to that user, as for anything
  of theirs; see [[Sharing]]), which may do anything; or
- a machine hosting another user who is a **guest** of this node (see
  [[Mesh#Users sharing a mesh]]), asking about the owner's view of the anchor, where
  [[Grants#Grants on anchors|grants on the anchor]] allow that user to read or write it.

A user who may only read can do nothing but read: any request that would change something
(opening for writing or truncating, creating, writing, removing, renaming, setting
attributes) is answered with `EROFS` (read-only filesystem).

- Grants are checked on every message, so removing them shuts a session out immediately.
- Only messages that decode as 9P2000.L filesystem requests are passed on; others get
  `EOPNOTSUPP`.
- An attach is rewritten to state the truth: `uname` is the asking user's root key,
  `n_uname` is the uid that user acts as on this machine (see
  [[Keys and Users#Who a user is on each machine]]), nobody's unless the machine knows
  them, and `aname` is the anchor itself, whichever view of it was asked about. Whatever
  the asker put in the attach is ignored.
- A session belongs to the user and anchor that it was first used for, as its attach was.
  A request in that session for a different one gets `EACCES`.
- Each session has its own connection to the service, made as the node's own user. So
  several users share one server, which tells them apart by `uname`.
- A session ends when the asker says so, when the asker disconnects, or when the service
  hangs up. Any requests still waiting are answered with `ENOTCONN`.

Other answers say what went wrong, so the asker can say it too, and the mount shows the
same errors:

| Error             | Meaning                                                                 |
| ----------------- | ----------------------------------------------------------------------- |
| `EPERM`           | The asker is let in, but its device isn't given what the service needs in its user's name: `/serve/shell`, for the shell (see [[#Who gets one]]). |
| `ECONNREFUSED`    | The serving node has no such service, or its configuration isn't fit to say what's served (see [[#Services]]); its log says which. |
| `ENOTCONN`        | The service isn't running, or hung up.                                  |
| `EHOSTUNREACH`    | The asker's node isn't connected to the serving node.                   |
| `EPROTONOSUPPORT` | The serving node is too old to serve anchors.                           |
| `ETIMEDOUT`       | No answer within 30 s.                                                  |

A `serve` claim is shared with guests in the same way as an anchor's sets: a claim that
counts in a view the guests may read reaches their machines, so their mounts also show
the anchor as served.

Not yet implemented: a node serving accounts other than its own, and visitors (keys from
outside the mesh).

## Persistence

With `persist` turned on (`hk serve add --persist`), the serving node's daemon saves the
server's tree as sets of the anchor, as though someone had written it through the mount,
signed by the node's own account. The server's files become blocks as `hk add` would make
them, and the anchor is set when what's being served has changed. The daemon checks every
minute, so that's the most often the anchor is set.

- A file or directory whose *qid* (9P's identifier for a file) has the `QTTMP` flag
  (`0x04`), which Plan 9 used for files left out of its archive, is never saved. A server
  uses this to mark things that mustn't be saved, such as handshakes or a clock, and
  everything else is saved.
- Every directory is listed each time, costing about one message per directory. A file is
  only read again if it appears to have changed: its qid's version number moved, or, for a
  server that doesn't keep versions (reporting zero), its size or modification time did. If
  a server provides neither, every file is read every time.
- The daemon attaches as the anchor's owner: `uname` is the user's root key, and
  `n_uname` is the node's own user ID.
- A server that can't be reached is skipped, with one message saying so. Saving resumes
  when it's reachable again.

The saved sets are ordinary history: `hk fs log`, replication, trimming and everything else
treat them like any other sets. The mount still shows the live server, never the last saved
set. Not yet implemented: showing the last set while the server can't be reached.

## The shell

A `[[serve]]` service with `shell = true` is the machine's shell. It's named `shell`, as
its grant is (`/serve/shell`), and no other service may have that name. The node serves it
itself, on a socket of the repo's (`shell.sock`, placed as `serve.sock` is), so there's no
other process to run, and keeps an anchor for it (see [[#Machine anchors]]). Any other
anchor can be served as the shell too (`hk serve add <anchor> shell`).

With no machine named, `hk shell` runs your shell here, watched (see [[Claims#Derive]]).
`hk shell <machine>` opens a shell on a machine, by the name `machines/` gives it or its
peer ID, and `hk shell <machine> <command>` runs a command there instead. In place of a
machine it takes the shell's anchor, or a path of the soup mounting it, as
`~/soup/machines/theseus/shell` (`machines/theseus` is what `hk shell theseus` opens).

### Machine anchors

A machine that serves its shell or tunnels keeps a **machine anchor**: a directory naming
what the machine serves of its own, each as a mount point of its anchor: `shell`, the
anchor the node serves as its shell, and `tunnel`, the one it serves as its tunnels. Both anchors are derived from the machine's
device key, as a user's root anchor is derived from theirs (the nonce is the first 16
bytes of SHA-256 of `holokeep machine anchor\0`, the key's CID, `\0` and the entry's
name, empty for the machine anchor). So anyone who knows the machine can work them out,
no claim needs to say which they are, and each machine has exactly one of each. The node
sets them when it starts serving each, and says nothing that's already said: the
machine anchor's entry, and the anchor's `serve` claim naming this node.
Turning the shell off leaves both; the node refuses the service (`ECONNREFUSED`).
Revoking a machine's device retracts the serve claims naming it, and `machines/` no
longer lists it (see [[Keys and Users#Revocation]]).

Not yet implemented: reaching another user's machines by name (as a guest).

### Who gets one

- Whoever may write the anchor may ask, as for any served anchor (see [[#Who is allowed]]):
  the anchor owner's own machines, and other users whom grants on the anchor allow to
  write it.
- The asking device must also hold `/serve/shell` in its user's name, which only the
  user's root key gives (see [[Grants#What devices may do in a user's name]]).
  Otherwise the answer is `EPERM` (operation not permitted), and `hk shell` says
  which `hk device grant` would give it. So a stolen device gets no shell unless it
  was given one, and each user decides for their own devices, while the serving
  machine still decides who each one acts as.
- The shell runs as the uid the asker acts as on the serving machine (see
  [[Keys and Users#Who a user is on each machine]]), which the attach's `n_uname` states.
  **Nobody gets no shell**, and neither does a uid that isn't a user of the host. Nobody is
  shared by every unmapped user and by system services, whose shells could then reach each
  other's processes.
- A node running as root becomes the user before the shell starts: their groups from
  `/etc/group`, then their gid, then their uid, in the order that leaves no way back. It
  then changes to their home directory, as them. A node running as anyone else gives
  shells only as its own user, since it can't become anyone else, and refuses everyone
  else.
- A root shell comes only from a `[[user]]` entry in a repo root owns, as root is never had
  from an account.
- The shell gets a clean environment: `HOME`, `USER`, `LOGNAME`, `SHELL`, `PATH`, and
  `TERM` if a terminal was asked for. It's the user's login shell from `/etc/passwd`, as a
  login shell unless it's running a command. Not yet implemented: PAM sessions (limits,
  logind), which sshd sets up.
- `XDG_RUNTIME_DIR` too, as `/run/user/<uid>`, if that directory exists and is the user's
  (since 0.22.1). It's there while they're logged in or lingering, and holds their systemd's
  bus, so `systemctl --user` works in the shell as it does over ssh. PAM's systemd module
  would say it; this stands in for that module, and goes once shells have PAM sessions.

### The files

Sessions are in the style of the clone files in Plan 9's `/net`:

| File       | What it does                                                                     |
| ---------- | -------------------------------------------------------------------------------- |
| `clone`    | Opening it starts a session, and the opened file is then that session's `ctl`.   |
| `<n>/ctl`  | Reading it gives the session's number. Written lines: `term <TERM>`, `size <rows> <cols>`, `pipes`, `start` or `start <command>`, `eof`, `hangup`. A command is everything written after `start `, over as many lines as it takes. |
| `<n>/data` | Reading it gives what the shell writes; writing to it types at the shell.        |
| `<n>/status` | `not started`, `running`, `exited <code>` or `killed <signal>`.                |

- A read of `data` waits up to 5 s for output, then answers `EAGAIN` (try again), so that
  neither the mount's 10 s timeout nor the mesh's 30 s cuts it off. It returns nothing (the
  end) once the shell has exited and all its output has been read.
- At most 1 MiB of output waits unread. Beyond that the shell waits too, as it would on a
  slow terminal.
- A session lasts while its `ctl` is open. Closing it, which happens when the connection
  ends, hangs up the shell's session with `SIGHUP`.
- A connection belongs to one user, and each user sees only their own sessions.
- Everything is `QTTMP`, so a shell anchor with persistence on keeps nothing.

`start` gives the shell a terminal of its own, which leads a new session with the terminal
as its controlling terminal, so job control and `^C` work. With no `term` said, the
terminal neither echoes nor turns newlines into `\r\n`, so a command's output comes back
as it was written.

With `pipes` said before `start`, the shell gets pipes instead of a terminal: one for its
input, and one for its output, which its errors share. Nothing it's given is taken as
typing, so lines may be any length and programs such as `bash -s` or `python3 -` don't
take themselves to be interactive. `eof` closes its input. Without pipes, `eof` sends
`^D`, which a terminal takes as the end of input only at the start of a line.

### `hk shell`

`hk shell` reaches the anchor as the mount does: directly if this node serves it, or
otherwise through this node's `serve.sock`. With no command, and a terminal on both stdin
and stdout, it asks for a terminal of the local one's type and size, puts the local one
in raw mode while the shell runs, and passes size changes on (looked at every 250 ms).
Given a command, it asks for no terminal, as ssh does. When its stdin isn't a terminal, as
when a script is piped in, it asks for `pipes`, and when its stdin ends it sends `eof`.
A machine on a build older than 0.22.24 refuses both, so then it falls back to a terminal
that doesn't echo, and sends `^D`.
It exits as the shell did: its exit code, or 128 plus the signal that killed it. With a
terminal, it takes ssh's escapes, typed at the start of a line: `~.` leaves at once,
ending its connection to the node, for when a dropped connection has left the shell
frozen, and exits 255; `~~` sends one `~`. When it
gets no shell, it names the machine serving the anchor (as `machines/` does) and says
why, from the errors in [[#Who is allowed]].

## Tunnels

A `[[serve]]` service with `tunnel = true`, named `tunnel`, carries connections to the
machine's own ports, the way `ssh -L` does. The node serves it itself, on a socket of
the repo's (`tunnel.sock`), and names it in the machine anchor as `tunnel`.

- Its sessions are the shell's (see [[#The files]]), with a connection at the far end
  in place of a terminal. A session's `ctl` takes `connect <port>`, which connects to
  that port on `127.0.0.1`, else `::1`, within 10 s, and nowhere else; `eof`, which
  ends what's sent but not what's heard (a TCP half-close); and `hangup`. `data`
  carries the connection both ways, and `status` says `not connected`, `connected`
  or `closed`.
- Who gets one is as for the shell (see [[#Who gets one]]), with `/serve/tunnel` in
  place of `/serve/shell`. They're separate grants, so a device can have tunnels
  without a shell, or the reverse. A connection from localhost carries whatever the
  machine trusts of itself (many servers let localhost in without a password), so
  tunnels go only to those who could open the same connection from a shell there:
  never nobody, and from a node not running as root, only its own user. The
  connection is made by the node, as the node's user.
- Only the machine's own ports for now: reaching other hosts through it isn't
  implemented.

`hk tunnel <machine> <port> [--here <port>]` listens on `127.0.0.1` here, on the same
port unless `--here` says another. Each connection to it opens a session of its own
there and connects it to `<port>`. When the local side stops sending, the session is
sent `eof`. When the far side ends, the local connection is closed. The machine is
named as for `hk shell`, so its tunnels are `machines/<name>/tunnel`. It runs till
interrupted, and refusals are worded as for `hk shell`.

## Privilege

A node only forwards requests. It never acts on a caller's behalf using privileges of its
own. A node running as root must not give any user a way to act as root, or as anyone else,
without authenticating as them, just as sshd doesn't. The rules are:

1. **The identity of the asker comes from the kernel or from a key**: the user ID attached
   to a FUSE request, the peer credentials of a Unix socket, or a mesh peer's
   authenticated device key, mapped to its user. Nothing a message says about its sender is
   believed.
2. **Grants are checked at attach time**, for that identity.
3. **A service is defined by whoever it runs as** (see [[#Services]]).
4. **No confused deputy** (a privileged program tricked into misusing its privileges). A
   user's service sockets are connected to using that user's credentials, either by the
   user's own mount or by a helper process that has switched to that user. A root daemon
   never connects on their behalf, since that would bypass the socket's permissions.
5. **Nothing is enabled by default**: no services, no persistence, no shell. The node
   serves a shell only if its own configuration says `shell = true`.

## Slices

1. **On one machine** (implemented). The `serve` claim (`hk serve add`, `rm`, `show`), the
   `[[serve]]` configuration, and a 9P2000.L client in the mount for a socket belonging to
   the mount's own user. Live only, with the rules in [[#Privilege]] and tests for them.
2. **Across the mesh** (implemented). A protocol between nodes that carries 9P to the
   serving node, which connects to the service as its own user (see
   [[#Across the mesh]]). It works for the user's own machines, and for other users whom
   grants on the anchor allow to read or write it.
3. **Persistence** (implemented), as described above.
4. **A shell** (implemented), served by the node itself as described in [[#The shell]]:
   only as the uid the authenticated user acts as on that machine (see
   [[Keys and Users#Who a user is on each machine]]), never as nobody, and only for those
   who may write its anchor. A root shell only if root's own configuration allows it, as
   with `/root/.ssh/authorized_keys`.

Source: `src/claim.rs`, `src/store/claims.rs`, `src/served.rs`,
`src/served/persist.rs`,
`src/ninep.rs`, `src/ninep/client.rs`, `src/mount/served.rs`,
`src/net/serve.rs`, `src/net/node/serving.rs`, `src/net/daemon.rs`, `src/shell.rs`,
`src/shell/pty.rs`, `src/shell/client.rs`, `src/runas.rs`, `src/machine.rs`, `src/private.rs`.
