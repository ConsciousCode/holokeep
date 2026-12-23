//! A repo's configuration: `config.toml` in the repo's directory.
//!
//! What's tunable of its nodes and what they mount, so a service runs
//! with no flags. A flag says over the file, and the file over the
//! defaults; a repo with no file has the defaults.
//!
//! ```toml
//! [node]              # the main mesh's node, and every other's defaults
//! copies = 3
//! copy-loss = 0.05   # the chance of a copy being lost
//! ttl = "14d"         # how long a member may be away
//! cooperative = "20%" # of every capacity, given to what Amino's peers ask for
//! ping = "30s"
//! relay = true        # relay between members which can't reach each other
//!
//! [mesh.work]         # the node of `--mesh work`, over [node]
//! listen = "/ip4/0.0.0.0/tcp/4111"
//!
//! [volume.default]    # the repo's own database and shards, beside this
//! capacity = "50%"    # of the room on its filesystem: what's kept and free
//!
//! [volume.backup]     # a volume from `hk volume add`
//! capacity = "500G"   # the most to keep on it
//!
//! [[mount]]           # mounted by `hk node run` while it runs
//! dir = "~/soup"
//!
//! [[serve]]           # a service anchors may be served from
//! name = "notes"
//! socket = "/run/user/1000/notes.9p"
//!
//! [[serve]]           # this machine's shell, served by the node itself
//! name = "shell"
//! shell = true
//!
//! [[user]]            # who a mesh user acts as on this machine
//! key = "12D3KooW…"   # its root key, by peer ID
//! as = "alice"        # one of the host's users, by name or uid
//!
//! [ask]               # the models jobs ask through `hk.ask`, here
//! url = "http://127.0.0.1:11434/v1"  # an OpenAI-compatible API
//! key-file = "~/.config/holokeep/ask.key"  # its bearer token, if any
//! models = { fast = "qwen3:8b" }     # what model each role is here
//! ```

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::time::Duration;

use ::serde::{Deserialize, Deserializer, Serialize};

/// The file's name in the repo's directory.
pub const FILE: &str = "config.toml";

/// What the repo's own volumes, its database and its shards, are called
/// under `[volume]`: the volume a repo's made with, beside its config and
/// keys, but otherwise a volume like any other.
pub const DEFAULT_VOLUME: &str = "default";

/// The file a repo's given when it has none: the default volume's
/// capacity, half the room on its filesystem, said rather than guessed.
pub const DEFAULT_FILE: &str = "\
# hk's configuration: `hk config show` shows every key and what it's for,
# and the wiki's \"Configuration\" page says more.

# The repo's own database and shards, in this directory.
[volume.default]
# The most to keep on it: a size, as \"200G\", or a share of the room on
# its filesystem, what's kept there and what's free, as that changes.
capacity = \"50%\"
";

/// The copies a block settles at, members half full, unless said.
pub const COPIES: usize = 2;

/// How long a sighting's believed by default, and so how long a member
/// may be away: `ttl`.
pub const TTL: Duration = Duration::from_hours(24 * 7);

/// How cooperative a node is with Amino by default: the share of its
/// capacity given to what Amino's peers ask for, and what a stranger's
/// credit is (see `net::credit`).
pub const COOPERATIVE: f64 = 0.1;

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Config {
    /// The main mesh's node, and the defaults of every other's.
    #[serde(default, skip_serializing_if = "Node::is_empty")]
    pub node: Node,
    /// Each other mesh's node, by name, over `node`.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub mesh: BTreeMap<String, Node>,
    /// Each volume, by name: `default` for the repo's own database and
    /// shards, and those added with `hk volume add`.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub volume: BTreeMap<String, Volume>,
    /// What the main mesh's node mounts while it runs.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub mount: Vec<Mount>,
    /// The services this node serves anchors from (see `served`).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub serve: Vec<Service>,
    /// Who mesh users act as on this machine, over what its accounts say
    /// (see `runas`).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub user: Vec<User>,
    /// The models jobs ask on this machine (see `job::ask`), if any.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ask: Option<Ask>,
}

/// Where jobs' asks of a model go from this machine, and which model
/// plays each role a job may ask for.
///
/// The API speaks `OpenAI`'s chat completions. It's this machine's alone,
/// never the soup's: two machines saying the same URL needn't mean the
/// same server.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields, rename_all = "kebab-case")]
pub struct Ask {
    /// The API's base, before `/chat/completions`: `…/v1`.
    pub url: String,
    /// A file holding the API's bearer token, if it wants one, with `~/`
    /// the home directory: kept out of this file, which a volume's
    /// superblock carries.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub key_file: Option<PathBuf>,
    /// The model playing each role, by the role's name: a job asks for a
    /// role, and what answers is whatever plays it here.
    #[serde(default)]
    pub models: BTreeMap<String, String>,
}

impl Ask {
    /// The API's bearer token, if it's said, read afresh.
    pub fn key(&self) -> Result<Option<String>, Error> {
        let Some(file) = &self.key_file else {
            return Ok(None);
        };
        let path = home(file);
        let text = std::fs::read_to_string(&path).map_err(|e| Error::Io(path, e))?;
        Ok(Some(text.trim().to_owned()))
    }
}

/// Who a mesh user acts as on this machine: one of the host's users.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct User {
    /// The user's root key, by peer ID.
    pub key: String,
    /// One of the host's users, by login name or uid.
    #[serde(rename = "as")]
    pub runs_as: String,
}

impl crate::runas::Said for User {
    fn key(&self) -> Option<crate::model::Link> {
        crate::keys::user_from_peer_id(&self.key)
    }

    fn runs_as(&self) -> &str {
        &self.runs_as
    }
}

/// A service anchors are served from, which serve claims name by `name`.
///
/// It's a socket speaking 9P2000.L, run as whoever owns this file, or the
/// machine's shell or tunnels, which the node serves itself (see `shell`
/// and `tunnel`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields, rename_all = "kebab-case")]
pub struct Service {
    pub name: String,
    /// Where: `~/` is the home directory.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub socket: Option<PathBuf>,
    /// Whether it's the machine's shell, in place of a socket.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub shell: bool,
    /// Whether it's tunnels to the machine's own ports, in place of a
    /// socket.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub tunnel: bool,
}


impl Service {
    /// What the node serves itself as it, if it does: the shell, or
    /// tunnels, named as their grants are.
    pub const fn own(&self) -> Option<&'static str> {
        match (self.shell, self.tunnel) {
            (true, false) => Some(crate::machine::SHELL),
            (false, true) => Some(crate::machine::TUNNEL),
            _ => None,
        }
    }

    /// Where its socket is, with `~/` the home directory: the shell's is
    /// the repo's (see `served::services`).
    pub fn socket(&self) -> PathBuf {
        self.socket.as_deref().map(home).unwrap_or_default()
    }
}

/// A path, with `~/` the home directory.
fn home(path: &Path) -> PathBuf {
    match (path.strip_prefix("~"), std::env::var_os("HOME")) {
        (Ok(rest), Some(home)) => PathBuf::from(home).join(rest),
        _ => path.to_path_buf(),
    }
}

/// A node's tunables, each as its flag of `hk node run` says, and those
/// with no flag. Unsaid, a flag or the default says.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields, rename_all = "kebab-case")]
pub struct Node {
    /// Where to listen: in `[node]`, the main mesh's alone, as with
    /// `clients` and `door`, since two nodes can't share a port.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub listen: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub copies: Option<usize>,
    /// No longer anything: what's kept is weighed against what space
    /// costs. Still read, so a file saying it opens.
    #[serde(default, skip_serializing_if = "Option::is_none", deserialize_with = "size", serialize_with = "show_size")]
    pub low_water: Option<u64>,
    /// As `low_water`.
    #[serde(default, skip_serializing_if = "Option::is_none", deserialize_with = "size", serialize_with = "show_size")]
    pub high_water: Option<u64>,
    /// The chance of a copy being lost, which weighs what copies are
    /// worth: 0.1 if unsaid.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub copy_loss: Option<f64>,
    /// What `[volume.default]`'s `capacity` once was. Still read, with a
    /// warning, as that if it's unsaid.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub capacity: Option<Capacity>,
    /// What `capacity` was called before that. Still read, with a warning.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub target: Option<Capacity>,
    /// The share of every volume's capacity given to what Amino's peers ask for, which
    /// is also what a stranger asking is worth: `"20%"`, or `0.2`; 10% if
    /// unsaid.
    #[serde(default, skip_serializing_if = "Option::is_none", deserialize_with = "share", serialize_with = "show_share")]
    pub cooperative: Option<f64>,
    /// How long a copy sighted on another member is believed in, so how
    /// long a member may be away before what it holds is copied again
    /// elsewhere: 7 days if unsaid.
    #[serde(default, skip_serializing_if = "Option::is_none", deserialize_with = "duration", serialize_with = "show_duration")]
    pub ttl: Option<Duration>,
    /// Whether to collect garbage (`--no-collect` if not).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub collect: Option<bool>,
    /// Whether to look for what's lost daily (`--no-lost-scan` if not).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub lost_scan: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub shared: Option<bool>,
    /// Whether to listen for clients, and where: `true` where `--clients`
    /// alone would.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub clients: Option<Listen>,
    /// Whether to open a door, and where: `true` where `--door` alone
    /// would.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub door: Option<Listen>,
    /// How often a connection's pinged, and how long an answer's waited
    /// for, before it's closed as dead and its peer dialled again.
    #[serde(default, skip_serializing_if = "Option::is_none", deserialize_with = "duration", serialize_with = "show_duration")]
    pub ping: Option<Duration>,
    /// How long a connection with nothing going on is kept open.
    #[serde(default, skip_serializing_if = "Option::is_none", deserialize_with = "duration", serialize_with = "show_duration")]
    pub idle: Option<Duration>,    /// Whether to take part in Amino, the public IPFS network, and where:
    /// `true` where `--amino` alone would.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub amino: Option<Listen>,
    /// The peers Amino's joined by, as multiaddrs: Amino's own bootstrap
    /// peers if unsaid, none if empty, as for a test of its own.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub amino_bootstrap: Option<Vec<String>>,
    /// The routers (`https://…`, the Routing V1 HTTP API) asked who
    /// provides what a fetch gets nothing of for a moment, from whoever
    /// the DHT finds or is connected:
    /// Kubo's, `delegated-ipfs.dev`, if unsaid, unless the bootstrap peers
    /// are said; none if empty. A router learns what's sought of it.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub amino_routers: Option<Vec<String>>,
    /// The most blocks wanted at once of a trustless gateway a router
    /// finds, each a request of its own over HTTP: 8 if unsaid, and 0 for
    /// none to be had over HTTP.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub amino_gateway_requests: Option<usize>,
    /// Whether to be a server of Amino's DHT, reached where it listens,
    /// whatever it's seen as: for a LAN, or a test, where that's no public
    /// address. One with a public address is taken for a server anyway.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub amino_server: Option<bool>,
    /// Whether to serve what's public over HTTP, as a trustless gateway,
    /// and where: `true` where `--gateway` alone would.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub gateway: Option<Listen>,
    /// Whether to relay between members which can't reach each other:
    /// for a member others reach where they can't reach each other, as a
    /// server with a public address.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub relay: Option<bool>,
}

/// Where to listen for something that's off unless asked for.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum Listen {
    /// On where it would be by default, or off.
    On(bool),
    /// On, here: a multiaddr.
    At(String),
}

impl Listen {
    /// Where to listen, if at all, `default` if it's merely on.
    pub fn at(&self, default: &str) -> Option<String> {
        match self {
            Self::On(true) => Some(default.to_owned()),
            Self::On(false) => None,
            Self::At(at) => Some(at.clone()),
        }
    }
}

/// A volume: the repo's own, `default`, or one added with `hk volume add`.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields, rename_all = "kebab-case")]
pub struct Volume {
    /// The most to keep on it. Unsaid, it takes no copies: a volume's
    /// capacity is stated, never guessed.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub capacity: Option<Capacity>,
}

/// The most to keep on a volume: so many bytes, or a share of the room
/// on its filesystem, which is what's kept there and what's free.
///
/// What the volume keeps moves bytes from free to kept, so a share stays
/// put as it fills, and moves only as the rest of the filesystem does.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Capacity {
    Bytes(u64),
    Share(f64),
}

impl Capacity {
    /// As written: a size, as `"200G"` or a number of bytes, or a share
    /// of the room, as `"50%"`.
    pub fn parse(text: &str) -> Result<Self, String> {
        if text.trim().ends_with('%') {
            let share = parse_share(text)?;
            if !(share > 0.0 && share <= 1.0) {
                return Err(format!("a share of the room is more than 0% and at most 100%: {text:?}"));
            }
            return Ok(Self::Share(share));
        }
        parse_size(text).map(Self::Bytes)
    }

    /// How many bytes it is, on a filesystem with this much room.
    pub fn of(self, room: u64) -> u64 {
        match self {
            Self::Bytes(bytes) => bytes,
            Self::Share(share) => crate::balance::share_of(room, share),
        }
    }
}

impl std::fmt::Display for Capacity {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match *self {
            Self::Bytes(bytes) => f.write_str(&size_text(bytes)),
            Self::Share(share) => write!(f, "{}%", share * 100.0),
        }
    }
}

impl<'de> Deserialize<'de> for Capacity {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        #[derive(Deserialize)]
        #[serde(untagged)]
        enum Written {
            Bytes(u64),
            Text(String),
        }
        match Written::deserialize(deserializer)? {
            Written::Bytes(bytes) => Ok(Self::Bytes(bytes)),
            Written::Text(text) => Self::parse(&text).map_err(::serde::de::Error::custom),
        }
    }
}

impl Serialize for Capacity {
    fn serialize<S: ::serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        match *self {
            Self::Bytes(bytes) if size_text(bytes).parse::<u64>().is_ok() => serializer.serialize_u64(bytes),
            _ => serializer.serialize_str(&self.to_string()),
        }
    }
}

/// A directory to mount the soup on.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields, rename_all = "kebab-case")]
pub struct Mount {
    /// Where: `~/` is the home directory.
    pub dir: PathBuf,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub read_only: bool,
}

impl Mount {
    /// Where, with `~/` the home directory.
    pub fn dir(&self) -> PathBuf {
        home(&self.dir)
    }
}

/// Why a configuration can't be had.
#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error("reading {0}: {1}")]
    Io(PathBuf, std::io::Error),
    #[error("{0}: {1}")]
    Invalid(PathBuf, String),
}

impl Config {
    /// Give the repo in `dir` the default file, if it has none, and it's
    /// this account's: returns whether it wrote one.
    pub fn write_default(dir: &Path) -> Result<bool, Error> {
        use std::os::unix::fs::MetadataExt;
        let path = dir.join(FILE);
        let mine = std::fs::metadata(dir).is_ok_and(|meta| meta.uid() == rustix::process::getuid().as_raw());
        if !mine {
            return Ok(false);
        }
        match std::fs::OpenOptions::new().write(true).create_new(true).open(&path) {
            Ok(mut file) => {
                std::io::Write::write_all(&mut file, DEFAULT_FILE.as_bytes()).map_err(|e| Error::Io(path, e))?;
                Ok(true)
            },
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => Ok(false),
            Err(e) => Err(Error::Io(path, e)),
        }
    }

    /// The configuration of the repo in `dir`: the defaults, if it has
    /// none.
    pub fn load(dir: &Path) -> Result<Self, Error> {
        let path = dir.join(FILE);
        match std::fs::read_to_string(&path) {
            Ok(text) => Self::parse(&text).map_err(|e| Error::Invalid(path, e)),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(Self::default()),
            Err(e) => Err(Error::Io(path, e)),
        }
    }

    pub fn parse(text: &str) -> Result<Self, String> {
        let config: Self = toml::from_str(text).map_err(|e| e.to_string())?;
        for (name, node) in &config.mesh {
            if name == "main" {
                return Err("the main mesh's node is [node], not [mesh.main]".into());
            }
            if node.clients.is_some() {
                return Err(format!("[mesh.{name}]: clients are of the main mesh"));
            }
        }
        for name in config.volume.keys() {
            if name == "db" || name == "shards" {
                return Err(format!("[volume.{name}]: the repo's own database and shards are one volume, [volume.{DEFAULT_VOLUME}]"));
            }
        }
        let mut names = std::collections::HashSet::new();
        for service in &config.serve {
            if service.name.is_empty() || !names.insert(service.name.as_str()) {
                return Err(format!("[[serve]]: each service needs a name of its own, not {:?}", service.name));
            }
            if [service.socket.is_some(), service.shell, service.tunnel].into_iter().filter(|&is| is).count() != 1 {
                return Err(format!("[[serve]]: {} is one of a socket, the shell (`shell = true`) or tunnels (`tunnel = true`)", service.name));
            }
            for own in crate::machine::OWN {
                if (service.own() == Some(own)) != (service.name == own) {
                    return Err(format!("[[serve]]: `{own} = true` is called {own:?}, as its grant is (`/serve/{own}`), and nothing else is; not {:?}", service.name));
                }
            }
        }
        let mut keys = std::collections::HashSet::new();
        for user in &config.user {
            let Some(key) = crate::keys::user_from_peer_id(&user.key) else {
                return Err(format!("[[user]]: {:?} isn't a user's peer ID", user.key));
            };
            if !keys.insert(crate::cid::CidRef::to_bytes(&key)) {
                return Err(format!("[[user]]: {} is said twice", user.key));
            }
            if user.runs_as.is_empty() {
                return Err(format!("[[user]]: {} acts as no one: say `as`", user.key));
            }
        }
        Ok(config)
    }

    /// As TOML, to read or to start a file from: `[node]`, each key of
    /// `unsaid` under what it's for, commented out as what it is unless
    /// said if this doesn't say it; then the rest, and, of `[mesh]`,
    /// `[volume]`, `[[mount]]` and `[[serve]]` not said, an example commented out.
    /// What it says is read back as this.
    pub fn show(&self, unsaid: &[Unsaid]) -> Result<String, String> {
        use std::fmt::Write as _;
        let said = toml::to_string(&self.node).map_err(|e| e.to_string())?;
        let mut said: Vec<(&str, &str)> = said.lines().filter_map(|line| line.split_once(" = ").map(|(key, _)| (key, line))).collect();
        let mut out = String::from("[node]");
        for unsaid in unsaid {
            let line = said.iter().position(|(key, _)| *key == unsaid.key).map_or_else(|| format!("# {} = {}", unsaid.key, unsaid.value), |at| said.remove(at).1.to_owned());
            let _ = write!(out, "\n\n# {}\n{line}", unsaid.note);
        }
        out.push('\n');
        for (_, line) in said {
            out.push_str(line);
            out.push('\n');
        }
        let rest = toml::to_string(&Self { node: Node::default(), ..self.clone() }).map_err(|e| e.to_string())?;
        if !rest.is_empty() {
            out.push('\n');
            out.push_str(&rest);
        }
        let examples = [
            (self.mesh.is_empty(), "# [mesh.work]          # the node of `--mesh work`, over [node]\n# listen = \"/ip4/0.0.0.0/tcp/4111\"\n"),
            (!self.volume.contains_key(DEFAULT_VOLUME), "# [volume.default]     # the repo's own database and shards, beside this\n# capacity = \"50%\"    # the most to keep on it: a size, or a share of the room on its filesystem; unsaid, it takes no copies\n"),
            (self.volume.keys().all(|name| name == DEFAULT_VOLUME), "# [volume.backup]      # a volume from `hk volume add`\n# capacity = \"500G\"   # the most to keep on it; unsaid, it takes no copies\n"),
            (self.mount.is_empty(), "# [[mount]]            # mounted by `hk node run` while it runs\n# dir = \"~/soup\"\n# read-only = false\n"),
            (self.serve.is_empty(), "# [[serve]]            # a service anchors may be served from\n# name = \"notes\"\n# socket = \"/run/user/1000/notes.9p\"\n# or, for this machine's shell: shell = true\n# or, for tunnels to its own ports: tunnel = true\n"),
            (self.user.is_empty(), "# [[user]]             # who a mesh user acts as here, over what accounts say; anyone else is nobody\n# key = \"12D3KooW...\" # its root key, by peer ID\n# as = \"alice\"        # one of this machine's users, by name or uid; root only in a repo root owns\n"),
            (self.ask.is_none(), "# [ask]                # the models jobs ask through `hk.ask` on this machine\n# url = \"http://127.0.0.1:11434/v1\" # an API speaking OpenAI's chat completions\n# key-file = \"~/.config/holokeep/ask.key\" # its bearer token, if it wants one\n# models = { fast = \"qwen3:8b\" } # the model playing each role a job asks for\n"),
        ];
        for (_, example) in examples.into_iter().filter(|(unsaid, _)| *unsaid) {
            out.push('\n');
            out.push_str(example);
        }
        Ok(out)
    }

    /// The node of a mesh: `[node]`, and over it the mesh's own, but for
    /// where `[node]` says to listen, which is the main mesh's alone.
    pub fn node(&self, mesh: &str) -> Node {
        if mesh == "main" {
            return self.node.clone();
        }
        let base = Node { listen: None, clients: None, door: None, gateway: None, amino: None, ..self.node.clone() };
        self.mesh.get(mesh).map_or_else(|| base.clone(), |own| own.over(&base))
    }
}

impl Node {
    fn is_empty(&self) -> bool {
        *self == Self::default()
    }

    /// These, and `base`'s where these say nothing.
    #[must_use]
    pub fn over(&self, base: &Self) -> Self {
        Self {
            listen: self.listen.clone().or_else(|| base.listen.clone()),
            copies: self.copies.or(base.copies),
            low_water: self.low_water.or(base.low_water),
            high_water: self.high_water.or(base.high_water),
            copy_loss: self.copy_loss.or(base.copy_loss),
            capacity: self.capacity.or(base.capacity),
            target: self.target.or(base.target),
            cooperative: self.cooperative.or(base.cooperative),
            ttl: self.ttl.or(base.ttl),
            collect: self.collect.or(base.collect),
            lost_scan: self.lost_scan.or(base.lost_scan),
            shared: self.shared.or(base.shared),
            clients: self.clients.clone().or_else(|| base.clients.clone()),
            door: self.door.clone().or_else(|| base.door.clone()),
            ping: self.ping.or(base.ping),
            idle: self.idle.or(base.idle),
            relay: self.relay.or(base.relay),
            gateway: self.gateway.clone().or_else(|| base.gateway.clone()),
            amino: self.amino.clone().or_else(|| base.amino.clone()),
            amino_bootstrap: self.amino_bootstrap.clone().or_else(|| base.amino_bootstrap.clone()),
            amino_routers: self.amino_routers.clone().or_else(|| base.amino_routers.clone()),
            amino_gateway_requests: self.amino_gateway_requests.or(base.amino_gateway_requests),
            amino_server: self.amino_server.or(base.amino_server),
        }
    }
}

/// A key of `[node]` as `Config::show` shows it unsaid: what it is
/// unless said, as TOML, and what it's for.
#[derive(Debug, Clone)]
pub struct Unsaid {
    pub key: &'static str,
    pub value: String,
    pub note: &'static str,
}

impl Unsaid {
    pub fn new(key: &'static str, value: impl Into<toml::Value>, note: &'static str) -> Self {
        Self { key, value: value.into().to_string(), note }
    }
}

/// A share, between 0 and 1: a number, or a string of one or a percentage.
fn share<'de, D: Deserializer<'de>>(deserializer: D) -> Result<Option<f64>, D::Error> {
    #[derive(Deserialize)]
    #[serde(untagged)]
    enum Share {
        Number(f64),
        Text(String),
    }
    let share = match Share::deserialize(deserializer)? {
        Share::Number(share) => share,
        Share::Text(text) => parse_share(&text).map_err(::serde::de::Error::custom)?,
    };
    if !(0.0..=1.0).contains(&share) {
        return Err(::serde::de::Error::custom(format!("a share is between 0 and 1, or 0% and 100%: {share}")));
    }
    Ok(Some(share))
}

/// A share as written: `"20%"`, or `"0.2"`.
pub fn parse_share(text: &str) -> Result<f64, String> {
    let text = text.trim();
    let (number, scale) = text.strip_suffix('%').map_or((text, 1.0), |number| (number.trim(), 100.0));
    number.parse::<f64>().map(|share| share / scale).map_err(|_| format!("not a share, as \"20%\" or 0.2: {text}"))
}

#[expect(clippy::ref_option, reason = "as serde's serialize_with passes it")]
fn show_share<S: ::serde::Serializer>(share: &Option<f64>, serializer: S) -> Result<S::Ok, S::Error> {
    serializer.serialize_str(&format!("{}%", share.unwrap_or_default() * 100.0))
}

/// A size, in bytes or with K, M, G or T: a number of bytes, or a string.
fn size<'de, D: Deserializer<'de>>(deserializer: D) -> Result<Option<u64>, D::Error> {
    #[derive(Deserialize)]
    #[serde(untagged)]
    enum Size {
        Bytes(u64),
        Text(String),
    }
    match Size::deserialize(deserializer)? {
        Size::Bytes(bytes) => Ok(Some(bytes)),
        Size::Text(text) => parse_size(&text).map(Some).map_err(::serde::de::Error::custom),
    }
}

#[expect(clippy::ref_option, reason = "as serde's serialize_with passes it")]
fn show_size<S: ::serde::Serializer>(size: &Option<u64>, serializer: S) -> Result<S::Ok, S::Error> {
    let text = size_text(size.unwrap_or_default());
    match text.parse::<u64>() {
        Ok(bytes) => serializer.serialize_u64(bytes),
        Err(_) => serializer.serialize_str(&text),
    }
}

/// A size as written, in the largest unit it's a whole number of.
fn size_text(size: u64) -> String {
    let (shift, unit) = [(40, "T"), (30, "G"), (20, "M"), (10, "K")]
        .into_iter()
        .find(|&(shift, _)| size != 0 && size.trailing_zeros() >= shift)
        .unwrap_or((0, ""));
    format!("{}{unit}", size >> shift)
}

/// A size, in bytes or with K, M, G or T (binary).
pub fn parse_size(text: &str) -> Result<u64, String> {
    let text = text.trim();
    let (number, shift) = match text.char_indices().last() {
        Some((at, unit)) if unit.is_ascii_alphabetic() => {
            let shift = match unit.to_ascii_uppercase() {
                'K' => 10,
                'M' => 20,
                'G' => 30,
                'T' => 40,
                _ => return Err(format!("unknown unit in {text:?}")),
            };
            (text.get(..at).unwrap_or_default(), shift)
        },
        _ => (text, 0),
    };
    let number: u64 = number.trim().parse().map_err(|_| format!("not a size: {text:?}"))?;
    number.checked_shl(shift).filter(|size| size >> shift == number).ok_or_else(|| format!("too large: {text:?}"))
}

/// A duration: a number with `ms`, `s`, `m`, `h` or `d`.
fn duration<'de, D: Deserializer<'de>>(deserializer: D) -> Result<Option<Duration>, D::Error> {
    parse_duration(&String::deserialize(deserializer)?).map(Some).map_err(::serde::de::Error::custom)
}

#[expect(clippy::ref_option, reason = "as serde's serialize_with passes it")]
fn show_duration<S: ::serde::Serializer>(duration: &Option<Duration>, serializer: S) -> Result<S::Ok, S::Error> {
    serializer.serialize_str(&duration_text(duration.unwrap_or_default()))
}

/// A duration as `parse_duration` reads it, in the biggest unit that's
/// whole: `7d`, `90m`.
pub fn duration_text(duration: Duration) -> String {
    let millis = duration.as_millis();
    [(86_400_000, "d"), (3_600_000, "h"), (60_000, "m"), (1000, "s")]
        .into_iter()
        .find(|&(unit, _)| millis != 0 && millis.is_multiple_of(unit))
        .map_or_else(|| format!("{millis}ms"), |(unit, name)| format!("{}{name}", millis.checked_div(unit).unwrap_or_default()))
}

/// A duration: a number with `ms`, `s`, `m`, `h` or `d`.
pub fn parse_duration(text: &str) -> Result<Duration, String> {
    let text = text.trim();
    let split = text.find(|c: char| !c.is_ascii_digit()).ok_or_else(|| format!("{text:?} needs a unit: ms, s, m, h or d"))?;
    let (number, unit) = text.split_at(split);
    let number: u64 = number.parse().map_err(|_| format!("not a duration: {text:?}"))?;
    let millis: u64 = match unit.trim() {
        "ms" => 1,
        "s" => 1000,
        "m" => 60_000,
        "h" => 3_600_000,
        "d" => 86_400_000,
        _ => return Err(format!("unknown unit in {text:?}: ms, s, m, h or d")),
    };
    number.checked_mul(millis).map(Duration::from_millis).ok_or_else(|| format!("too long: {text:?}"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn shown_its_read_back_as_it_was_with_whats_unsaid_commented_out() {
        let config = Config::parse("[node]\ncopies = 3\nlow-water = \"1G\"\n\n[[mount]]\ndir = \"~/soup\"").expect("parse");
        let unsaid = [Unsaid::new("copies", 2, "how many"), Unsaid::new("ttl", "7d", "how long")];
        let shown = config.show(&unsaid).expect("show");
        assert!(shown.contains("# how many\ncopies = 3\n"), "{shown}");
        assert!(shown.contains("# how long\n# ttl = \"7d\"\n"), "{shown}");
        assert!(shown.contains("low-water = \"1G\""), "what's said and not listed is shown too: {shown}");
        assert!(shown.contains("# [[serve]]") && !shown.contains("# [[mount]]"), "{shown}");
        assert_eq!(Config::parse(&shown), Ok(config));
        assert_eq!(Config::parse(&Config::default().show(&unsaid).expect("show")), Ok(Config::default()));
    }

    #[test]
    fn where_jobs_ask_a_model_is_said_and_its_example_is_one() {
        let shown = Config::default().show(&[]).expect("show");
        let example = shown.lines().skip_while(|line| !line.starts_with("# [ask]")).take_while(|line| line.starts_with("# ")).map(|line| line.trim_start_matches("# ")).collect::<Vec<_>>().join("\n");
        let config = Config::parse(&example).expect("the example parses");
        let ask = config.ask.clone().expect("an [ask]");
        assert_eq!((ask.url.as_str(), ask.models.get("fast").map(String::as_str)), ("http://127.0.0.1:11434/v1", Some("qwen3:8b")));
        assert_eq!(Config::parse(&config.show(&[]).expect("show")), Ok(config.clone()), "it's shown as it was");
        assert!(!config.show(&[]).expect("show").contains("# [ask]"));
        assert!(Config::parse("[ask]\nurl = \"http://x/v1\"\nkey = \"sk-1\"\n").is_err(), "a key is kept in a file of its own, not this");
    }

    #[test]
    fn a_file_says_over_defaults_and_a_mesh_over_node() {
        let config = Config::parse(
            r#"
            [node]
            listen = "/ip4/0.0.0.0/tcp/5011"
            copies = 3
            low-water = "10G"
            high-water = 21474836480
            ping = "30s"
            door = true
            relay = true
            amino-routers = []
            amino-gateway-requests = 16
            copy-loss = 0.05
            ttl = "14d"

            [mesh.work]
            copies = 4
            idle = "2h"
            capacity = "50G"
            target = "40G"
            cooperative = "25%"

            [volume.backup]
            capacity = "500G"

            [volume.default]
            capacity = "50%"

            [volume.usb]

            [[mount]]
            dir = "~/soup"

            [[mount]]
            dir = "/mnt/soup"
            read-only = true
            "#,
        )
        .expect("parse");
        let main = config.node("main");
        assert_eq!((main.listen.as_deref(), main.copies, main.low_water, main.high_water), (Some("/ip4/0.0.0.0/tcp/5011"), Some(3), Some(10 << 30), Some(20 << 30)));
        assert_eq!((main.ping, main.idle, main.door.and_then(|door| door.at("d"))), (Some(Duration::from_secs(30)), None, Some("d".into())));
        let work = config.node("work");
        assert_eq!((work.listen, work.door, work.copies, work.ping, work.idle), (None, None, Some(4), Some(Duration::from_secs(30)), Some(Duration::from_hours(2))), "where to listen is main's alone");
        assert_eq!((main.capacity, work.capacity, work.target), (None, Some(Capacity::Bytes(50 << 30)), Some(Capacity::Bytes(40 << 30))), "what capacity was called still read");
        assert_eq!((main.cooperative, work.cooperative), (None, Some(0.25)));
        assert_eq!(parse_share("0.2"), Ok(0.2));
        assert!(Config::parse("[node]\ncooperative = 2").is_err(), "a share is at most all");
        assert_eq!(config.node("other").copies, Some(3), "a mesh unsaid is [node]'s");
        assert_eq!((config.volume.get("backup").and_then(|volume| volume.capacity), config.volume.get("usb").map(|volume| volume.capacity)), (Some(Capacity::Bytes(500 << 30)), Some(None)));
        assert_eq!(config.volume.get("default").and_then(|volume| volume.capacity), Some(Capacity::Share(0.5)));
        assert_eq!((main.relay, work.relay), (Some(true), Some(true)));
        assert_eq!((main.amino_routers, main.amino_gateway_requests), (Some(Vec::new()), Some(16)));
        assert_eq!((main.copy_loss, work.copy_loss), (Some(0.05), Some(0.05)));
        assert_eq!((main.ttl, work.ttl), (Some(Duration::from_hours(24 * 14)), Some(Duration::from_hours(24 * 14))));
        assert!(config.mount.first().is_some_and(|mount| !mount.read_only && !mount.dir().starts_with("~")));
        assert!(config.mount.get(1).is_some_and(|mount| mount.read_only && mount.dir() == Path::new("/mnt/soup")));

        // What it says round-trips, as `hk config show` prints it
        let shown = toml::to_string(&config).expect("show");
        assert_eq!(Config::parse(&shown).expect("parse again"), config, "{shown}");
        assert!(shown.contains("low-water = \"10G\"") && shown.contains("ping = \"30s\"") && shown.contains("capacity = \"50%\""), "{shown}");
    }

    #[test]
    fn what_isnt_understood_is_refused() {
        for bad in [
            "[node]\ncopise = 3",
            "[node]\nping = \"10\"",
            "[node]\nping = \"10y\"",
            "[node]\nlow-water = \"2Q\"",
            "[mesh.main]\ncopies = 3",
            "[mesh.work]\nclients = true",
            "[[mount]]\nread-only = true",
            "[volume.backup]\ncapacty = \"1G\"",
            "[volume.db]\ncapacity = \"1G\"",
            "[volume.shards]\ncapacity = \"1G\"",
            "[volume.default]\ncapacity = \"0%\"",
            "[volume.default]\ncapacity = \"150%\"",
            "[volume.default]\ncapacity = \"half\"",
            "nodes = 1",
        ] {
            assert!(Config::parse(bad).is_err(), "{bad}");
        }
        assert_eq!(Config::parse("").expect("empty"), Config::default());
    }

    #[test]
    fn durations_and_sizes_read() {
        assert_eq!(parse_duration("250ms"), Ok(Duration::from_millis(250)));
        assert_eq!(parse_duration("7d"), Ok(Duration::from_hours(24 * 7)));
        assert_eq!(parse_size("2G"), Ok(2 << 30));
        assert_eq!(parse_size("17"), Ok(17));
        assert!(parse_size("99999999999T").is_err());
        assert_eq!(Capacity::parse("50%"), Ok(Capacity::Share(0.5)));
        assert_eq!(Capacity::parse("2G"), Ok(Capacity::Bytes(2 << 30)));
        assert_eq!(Capacity::Share(0.25).of(1000), 250);
        assert_eq!(Capacity::Bytes(7).of(1000), 7);
    }

    #[test]
    fn a_repo_with_no_file_is_given_one_saying_the_default_volumes_capacity() {
        let dir = tempfile::tempdir().expect("dir");
        assert!(Config::write_default(dir.path()).expect("write"));
        assert!(!Config::write_default(dir.path()).expect("again"), "a file there is left as it is");
        let config = Config::load(dir.path()).expect("load");
        assert_eq!(config.volume.get(DEFAULT_VOLUME).and_then(|volume| volume.capacity), Some(Capacity::Share(0.5)));
    }

    #[test]
    fn a_service_is_a_socket_the_shell_or_tunnels_and_one_of_them() {
        let config = Config::parse("[[serve]]\nname = \"shell\"\nshell = true\n\n[[serve]]\nname = \"notes\"\nsocket = \"/run/notes.9p\"\n").expect("parse");
        assert_eq!(config.serve.iter().map(|service| service.shell).collect::<Vec<_>>(), [true, false]);
        assert!(Config::parse("[[serve]]\nname = \"x\"\nshell = true\nsocket = \"/run/x.9p\"\n").is_err(), "both");
        assert!(Config::parse("[[serve]]\nname = \"sh\"\nshell = true\n").is_err(), "the shell by another name");
        assert!(Config::parse("[[serve]]\nname = \"shell\"\nsocket = \"/run/x.9p\"\n").is_err(), "another by the shell's");
        assert!(Config::parse("[[serve]]\nname = \"x\"\n").is_err(), "neither");
        let tunnel = Config::parse("[[serve]]\nname = \"tunnel\"\ntunnel = true\n").expect("parse");
        assert_eq!(tunnel.serve.first().and_then(Service::own), Some(crate::machine::TUNNEL));
        assert!(Config::parse("[[serve]]\nname = \"tunnel\"\ntunnel = true\nshell = true\n").is_err(), "the shell and tunnels at once");
        assert!(Config::parse("[[serve]]\nname = \"ports\"\ntunnel = true\n").is_err(), "tunnels by another name");
        assert!(config.show(&[]).is_ok_and(|shown| shown.contains("shell = true") && !shown.contains("shell = false")));
    }
}
