A repo (a node's storage directory) is configured by the file `config.toml` inside it:
`~/.holokeep/config.toml` by default; `hk config path` prints the location. The file
holds the settings for the repo's nodes (the background processes started with
`hk node run`) and the directories they mount. With these in the file, a system service
can run `hk node run` without any flags. A repo without the file uses the defaults. A
repo is made with mode 700, open to its owner alone; services in the file are only served
if no one else can write it (see [[Servers#Services]]).

## How the file is read

- Each key corresponds to a flag of `hk node run`. A flag overrides the file, and the
  file overrides the default.
- An unrecognized key, or a value that can't be parsed, is an error for anything that
  reads the file. So a typo stops a service when it starts, instead of being silently
  ignored.
- `hk config show` prints the file as Holokeep understands it, or explains why it can't.
  It prints every key of `[node]` under a comment explaining its purpose. Keys the file
  doesn't set are commented out, showing their default values. It also prints a
  commented-out example of each other section that the file doesn't have. The output
  reads back with the same meaning, so you can use it as a starting file:

```sh
hk config show > ~/.holokeep/config.toml
```

An example:

```toml
[node]              # the main mesh's node, and every other's defaults
copies = 3
cooperative = "20%"
ping = "30s"
door = true

[mesh.work]         # the node of `hk node run --mesh work`, over [node]
listen = "/ip4/0.0.0.0/tcp/4111"

[volume.default]    # the repo's own database and shards
capacity = "50%"    # half the room on their filesystem

[volume.backup]     # a volume added with `hk volume add`
capacity = "500G"

[[mount]]           # kept mounted by the main mesh's node
dir = "~/soup"
```

## Nodes

A repo can belong to several [[Mesh|meshes]] (groups of machines sharing data), with one
node for each. The `[node]` section configures the main mesh's node, and also provides
the defaults for every other mesh's node. A `[mesh.<name>]` section configures the node
for `--mesh <name>`, overriding `[node]` one key at a time. There's no `[mesh.main]`.

The keys `listen`, `clients`, `door`, `gateway` and `amino` in `[node]` apply only to
the main mesh, since two nodes can't share a network port.

| Key          | Type                    | Default                         | Meaning                                                                                                    |
| ------------ | ----------------------- | ------------------------------- | ---------------------------------------------------------------------------------------------------------- |
| `listen`     | multiaddr (a libp2p network address) | port 4011 (main), any port (others) | The address on which to listen for mesh members (`--listen`).                                    |
| `copies`     | integer                 | 2                               | How many failures it takes to lose a block, at the level blocks settle at while members are half full (`--copies`); see [[Replication as a Balance]]. |
| `cooperative` | share (`"20%"` or `0.2`) | 10%                           | The share of every volume's capacity, added up, given to what peers on Amino (the public IPFS network) ask for, taken out of the capacity. It's also the credit (standing) of a stranger who asks; see [[Cooperation]]. |
| `copy-loss`  | number                  | 0.1                             | The chance that a copy is lost, used to weigh what each copy is worth (`--copy-loss`); see [[Replication as a Balance]]. |
| `ttl`        | duration                | `"7d"`                          | How long a sighting (a report that another member holds a copy) is believed. This is how long a member may be away before the data it holds is copied again elsewhere. It's also how long condemned data (marked for deletion) waits before it may be deleted; see [[Replication and Retention]]. |
| `low-water`, `high-water` | size       | none                            | These no longer do anything. They're still accepted, with a warning, so that an older file can be read.    |
| `capacity`, `target` | capacity         | none                            | What `capacity` under `[volume.default]` used to be (see [[#Volumes]]). Still read as that, with a warning, when `[volume.default]` doesn't set one. |
| `collect`    | boolean                 | true                            | Whether to collect garbage, that is, delete unneeded data (`--no-collect` if false).                       |
| `lost-scan`  | boolean                 | true                            | Whether to check daily for lost blocks (`--no-lost-scan` if false).                                        |
| `shared`     | boolean                 | false                           | Whether other users of this computer may connect (`--shared`); see [[Sharing]].                            |
| `clients`    | boolean or multiaddr    | off                             | Listen for clients (devices that visit without being mesh members): `true` uses port 4012, or give an address (`--clients`). Main mesh only. |
| `door`       | boolean or multiaddr    | off                             | Open a door (an entry point for people holding capabilities): `true` uses port 4013, or give an address (`--door`); see [[Capabilities]]. |
| `ping`       | duration                | `"10s"`                         | How often a connection is pinged, and also how long to wait for a reply before closing the connection and dialling again. |
| `idle`       | duration                | `"1h"`                          | How long an inactive connection is kept open.                                                              |
| `amino`      | boolean or multiaddr    | off                             | Take part in Amino, the public IPFS network: `true` uses port 4015, or give an address (`--amino`). It listens over TCP, and over QUIC on the same port number over UDP; see [[Claims#Amino]]. Main mesh only. |
| `amino-bootstrap` | list of multiaddrs | Amino's own                     | The peers used to join Amino while fewer than 20 peers were kept from last time, dropped once enough others are known (see [[Claims#Joining Amino]]). An empty list means none, for example for a private test network. |
| `amino-routers` | list of URLs        | `delegated-ipfs.dev`, unless `amino-bootstrap` is set | The routers (servers with the Routing V1 HTTP API) asked who has a block when a fetch stalls; an empty list means none. A router learns what it's asked about; see [[Claims#Amino]]. |
| `amino-gateway-requests` | number      | 8                               | The most blocks requested at once from each trustless gateway (a server providing blocks over HTTP) that a router finds, each as a separate HTTP request. 0 means fetch nothing over HTTP. |
| `amino-server` | boolean              | false                           | Act as a server of Amino's DHT (distributed directory), reachable at the addresses the node listens on, regardless of how it's seen from outside. Intended for a local network or a test; a node with a public address becomes a server anyway. |
| `gateway`    | boolean or address      | off                             | Serve public data over HTTP: `true` uses `127.0.0.1:4014`, or give an address as `host:port` (`--gateway`); see [[Claims#Gateway]]. Main mesh only. |
| `relay`      | boolean                 | false                           | Relay traffic between members that can't reach each other, as a member that all of them can reach; see [[Mesh#Relays]]. |

A **size** is a number of bytes, or a string with the suffix `K`, `M`, `G` or `T`
(powers of 1024). A **duration** is a string with the suffix `ms`, `s`, `m`, `h` or `d`,
such as `"250ms"`, `"30s"` or `"7d"`. `ping` and `idle` have no command-line flags; they
apply to any node the repo opens, including the one used by `hk node join`.

## Volumes

A `[volume.<name>]` section states the capacity of a volume (see [[Storage]]).
`[volume.default]` is the repo's own database and shards, `blocks.db` and
`shards/`, which the repo is made with. They count as one volume, so there's no
`[volume.db]` or `[volume.shards]`. Any other name is a volume added with
`hk volume add`, which can't be called `default`. Apart from being made with the
repo, the default volume is like any other: without a capacity, it takes no
copies.

| Key        | Type     | Default | Meaning |
| ---------- | -------- | ------- | ------- |
| `capacity` | capacity | none    | The most data to keep on the volume. Without it, the volume takes no copies, and `hk node run` warns. For the default volume, `hk node run --capacity` overrides it. |

A **capacity** is either a size, such as `"200G"`, or a share of the room on the
volume's filesystem, such as `"50%"`. The room is what holokeep keeps on that
filesystem plus what's free there, measured at most once a minute. What it keeps
is counted as blocks come and go, by triggers in the database, so measuring
never looks at every block (since 0.23.0); `hk node trim`, which looks at
everything anyway, counts it again from scratch. Each byte
holokeep keeps takes a byte from free space, so the room stays the same as the
volume fills. It changes only when something else on the filesystem grows or
shrinks, so a share shrinks when other programs need the disk. `"100%"` lets
holokeep use the whole disk, while space gets dearer the fuller it is. A size
suits a fixed limit, such as a quota.

A capacity is always stated, never guessed, since only you know how much of a
disk is meant for holokeep. A repo opened with no `config.toml` is given one
that sets `[volume.default]` to `"50%"`, so it's stated in the file, where you
can see and change it. A file that's already there is never rewritten.

Volumes on one filesystem share one fill (how full they are), measured against
their capacities added up: sizes added to sizes, and shares to shares, at most
100% of the room. See [[Replication as a Balance#Choosing a volume]].

`hk node run` warns about a volume with no capacity, and about a section naming
a volume that isn't attached. With no volume that has a capacity, it refuses to
start.

## Mounts

Each `[[mount]]` section names a directory where the main mesh's node keeps the soup
mounted as a filesystem while it runs (see [[Mount]]).

| Key         | Type    | Default | Meaning                                       |
| ----------- | ------- | ------- | --------------------------------------------- |
| `dir`       | path    |         | Where to mount. A leading `~/` means the home directory. |
| `read-only` | boolean | false   | Make anchors read-only too (`--read-only`).   |

Each mount runs as a separate `hk mount` process, in its own process group. This way a
failing mount affects nothing else, and an interrupt typed at the terminal reaches only
the node. The node manages these processes as follows:

- If a mount process ends, it's restarted after a second. While it keeps ending within
  30 seconds of starting, the delay doubles, up to a minute.
- Before mounting, a dead mount at the target directory
  (`Transport endpoint is not connected`) is cleared with `fusermount3 -u -z`, and a
  missing directory is created. A live Holokeep mount there that the node didn't start,
  such as one started by hand, is left alone and checked again every 30 seconds.
- When the node stops, it interrupts each mount process so that it unmounts, and kills
  it if it hasn't exited within 10 seconds.

Running `hk mount` without a directory mounts on the configured `[[mount]]`, if there's
exactly one.

## Users

Each `[[user]]` section says which of this machine's users a mesh user acts as here. It
adds to, or overrides, what the repo's accounts say (see
[[Keys and Users#Who a user is on each machine]]).

| Key   | Type   | Meaning                                                                 |
| ----- | ------ | ----------------------------------------------------------------------- |
| `key` | string | The user, as a peer ID (`hk whoami` prints it as `user`), or their root key. |
| `as`  | string | One of this machine's users, by login name or uid.                      |

A key may appear only once. An entry naming root (`as = "root"` or `"0"`) counts only in
a repo that root owns, in the same way as `/root/.ssh/authorized_keys`; anywhere else, the
user is nobody. An entry naming no user of the host also makes the user nobody, rather than
falling back to its account.

## Asking a model

The `[ask]` section says where jobs on this machine ask a model through `hk.ask`
(see [[Jobs#Asking a model]]), and which model plays each role a job may ask for.
It's this machine's alone. Two machines saying the same URL needn't be reaching the
same server, so it isn't kept in the soup.

```toml
[ask]
url = "http://127.0.0.1:11434/v1"           # an API speaking OpenAI's chat completions
key-file = "~/.config/holokeep/ask.key"     # its bearer token, if it wants one
models = { fast = "qwen3:8b", smart = "anthropic/claude-sonnet-4" }
```

| Key        | Type   | Meaning                                                              |
| ---------- | ------ | -------------------------------------------------------------------- |
| `url`      | string | The API's base, before `/chat/completions`: usually ending in `/v1`. |
| `key-file` | path   | A file holding its bearer token, read at each ask; `~/` is the home directory. |
| `models`   | table  | The model playing each role, by the role's name.                     |

The token goes in a file of its own rather than this one, since a volume's superblock
carries a copy of this file. A machine with no `[ask]`, or none playing the role
asked for, asks through the user's other machines (see
[[Jobs#Asked through another machine]]), so one machine with a key or a GPU can
answer for all of them. A gateway with virtual keys, such as a
LiteLLM proxy, can stand in front, as any other server can.

## As a service

`hk node run` stops cleanly on `SIGINT` or `SIGTERM`. `hk node service` prints a systemd
user unit (a service definition for Linux's service manager) for it. It runs as the
repo's owner, because FUSE mounts belong to individual users:

```sh
hk node service > ~/.config/systemd/user/holokeep.service
systemctl --user enable --now holokeep
```

The unit runs `hk node run --repo <repo>` (with `--mesh` for another mesh), restarts it
if it fails, and stops it with `KillMode=mixed`: `SIGTERM` is sent only to the node,
which unmounts its mounts before exiting. To keep it running while you're logged out, use
`loginctl enable-linger`.

Source: `src/config.rs`, `src/mounts.rs`, `src/main.rs`
(`node_run`, `node_service`), `src/net/daemon.rs` (`open_node`).
