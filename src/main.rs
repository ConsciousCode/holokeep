use std::fmt::Write as _;
use std::io::{self, Write};
use std::path::{Path, PathBuf};

use anyhow::Context;
use clap::{CommandFactory as _, FromArgMatches as _, Parser, Subcommand};


use holokeep::{car, claim, dag, export, health, links};
use holokeep::chunker::ChunkerType;
use holokeep::dag::{BalancedLayout, BlockSink, NullSink};
use holokeep::import::Importer;
use holokeep::claim::{Attr, Value};
use holokeep::model::{Ipld, Link};
use holokeep::view::{Lens, Node};
use holokeep::cid::{BaseCid, CidRef};
use holokeep::store::names::{Names, Standing, may_be_now};
use holokeep::store::short::Short;
use holokeep::store::{Compact, Copying, InPlace, Outcome, RefIndex, Catalog};

#[derive(Parser, Debug)]
#[command(version, about, long_about = None)]
struct Args {
    /// The repo to use [default: ~/.holokeep]
    #[arg(long, global = true, env = "HOLOKEEP_REPO")]
    repo: Option<PathBuf>,

    /// List CIDs and times in full, as they are when piped: a terminal is
    /// shown the last 12 characters of each CID, which do for a CID in any
    /// command here, but mean nothing to another machine or program
    #[arg(long, global = true)]
    full: bool,

    #[command(subcommand)]
    command: Command,
}

#[derive(Subcommand, Debug)]
enum Command {
    /// Add a file or directory as UnixFS, like `ipfs add` with the
    /// unixfs-v1-2025 profile. Use "-" for stdin.
    Add {
        path: PathBuf,
        /// Only compute CIDs, storing nothing (`ipfs add --only-hash`)
        #[arg(short = 'n', long)]
        only_hash: bool,
        /// Include files and directories starting with "."
        #[arg(short = 'H', long)]
        hidden: bool,
        /// Only print the root CID
        #[arg(short, long)]
        quiet: bool,
        /// Where files are cut into leaves: every so many bytes, as
        /// size-[bytes]; or where a program says, and by size between, by
        /// its name in the soup's chunkers/ or its CID. Those of hk's
        /// chunkers/ are `tar` and `zip`, cutting where each file in them
        /// begins and ends, so it's the same leaves as the file alone, and
        /// `fastcdc`, cutting by what's in a file, so a change moves only the
        /// cuts near it
        #[arg(short = 's', long, default_value = "size-1048576")]
        chunker: String,
        /// Maximum links per file node
        #[arg(long, default_value_t = dag::FILE_WIDTH)]
        max_file_links: usize,
        /// Keep files' contents where they are rather than copying them
        /// into the repo, like Kubo's filestore. The blocks are only
        /// readable while the files are unchanged; to import what's there
        /// again as it changes, `hk watch add` it instead.
        #[arg(long, conflicts_with = "only_hash")]
        nocopy: bool,
        /// Don't keep what's added: without a keep, what nothing kept links
        /// to may in time be collected, and it's worth no copies meanwhile
        #[arg(long)]
        no_keep: bool,
        /// Keep what's added at this many copies, as `hk keep add --copies`
        /// would, rather than the copies the mesh runs with: said as it's
        /// added, so it's never weighed by the mesh's copies first
        #[arg(long, conflicts_with = "no_keep", value_parser = clap::value_parser!(u64).range(1..))]
        copies: Option<u64>,
    },
    /// Write a file's contents to stdout, like `ipfs cat`, or those of one in
    /// a zip, tar or gzip: `hk cat photos.zip@zip/notes.txt`
    Cat {
        cid: Named,
    },
    /// Write a file, directory or symlink out, like `ipfs get`, or what's in
    /// a zip, tar or gzip: `hk get photos.zip@zip/2019`
    Get {
        cid: Named,
        /// Where to write it [default: the CID, or the name of what's in an
        /// archive]
        #[arg(short, long)]
        output: Option<PathBuf>,
    },
    /// List the CIDs a block links to, like `ipfs refs`, or with --back,
    /// the CIDs of every block in the repo which links to it
    Refs {
        cid: Named,
        /// Blocks linking to this one, rather than those it links to
        #[arg(long)]
        back: bool,
    },
    /// Tag blocks, and find them by their tags
    #[command(subcommand)]
    Tag(TagCommand),
    /// Say something of a file or folder. It's said of its contents, so it's
    /// there under any name they have, and is said again of what they become
    /// when the file's saved. `hk find` finds it by its words, and `hk attr
    /// ls` and `hk fs stat` show it: it's the same as `hk attr set
    /// xdg.comment`, which Dolphin shows as its comment
    Note {
        /// A path of the soup, or a CID
        what: Named,
        /// The note, in place of any it has: one argument, so quoted
        #[arg(required_unless_present_any = ["from", "rm"])]
        text: Option<String>,
        /// Where it's from: a URL, or anything (its `xdg.origin.url`)
        #[arg(long, value_name = "SOURCE")]
        from: Option<String>,
        /// Take its note away
        #[arg(long, conflicts_with = "text")]
        rm: bool,
    },
    /// What's said of files and folders by name, as the mount's extended
    /// attributes say it, without their `user.`
    #[command(subcommand)]
    Attr(AttrCommand),
    /// Say of files what an extractor reads in them, as their attributes
    /// (`hk.exif.taken`): a program in the soup's extractors/, or one by its
    /// CID. Rules run them as files are imported (`extract=exif`); this is
    /// for what's in the soup already, as `find ~/soup/Photos -name '*.jpg'
    /// -exec hk extract exif {} +`
    Extract {
        /// The extractor
        name: String,
        /// Paths of the soup, or CIDs
        #[arg(required = true)]
        what: Vec<Named>,
    },
    /// Say what a file was made from, as a PDF from its Markdown, so what's
    /// out of date can be told. It's only said: it keeps nothing
    #[command(subcommand)]
    Derive(DeriveCommand),
    /// Run WASM programs over what they're given, each once: what one made
    /// is had again, never run again
    #[command(subcommand)]
    Job(JobCommand),
    /// Find what's in the soup by words: each in its path, in a note or
    /// anything else said of it, or in a tag it has, whatever its case, and
    /// one at least in its own name or said of it. Then the text files that
    /// have every word in their first 64 KiB, the hundred that have them most,
    /// best first; several words given as one are looked for in a row. What's mounted nowhere is looked through too
    Find {
        #[arg(required = true)]
        words: Vec<String>,
    },
    /// Keep blocks and what they link to, which `hk add` does for what it
    /// adds, or stop. A keep holds what's fixed by its CID; an anchor holds
    /// what it is and was by itself, and keeping one says how many copies
    /// of it are wanted
    #[command(subcommand)]
    Keep(KeepCommand),
    /// Say what's been lost, for what can't be found anywhere
    #[command(subcommand)]
    Lost(LostCommand),
    /// Say blocks are the same, read through a lens, and find what is: a
    /// file however it's chunked, a directory basic or a HAMT, a value in
    /// dag-cbor or dag-json, by any hash function
    #[command(subcommand)]
    Same(SameCommand),
    /// Make things anyone's to have: given to whoever asks for them by CID,
    /// and announced, or not. Everything else is private
    #[command(subcommand)]
    Public(PublicCommand),
    /// Watch directories and files where they are: each imported in place,
    /// as `hk add --nocopy` does, mounted on an anchor that's kept, and
    /// imported again whenever it changes while the node runs, moving the
    /// anchor. Where it's watched is this machine's alone, never in the
    /// soup. `.souprules` files say what's left out
    #[command(subcommand)]
    Watch(WatchCommand),
    /// What `hk mount` keeps in each anchor's work directory, written
    /// through it: an anchor's files as they are now, the one copy of them,
    /// which every version before is kept apart from
    #[command(subcommand)]
    Overlay(OverlayCommand),
    /// Keep things with friends, encrypted: in this account's vault, which
    /// joins their protected meshes
    #[command(subcommand)]
    Protect(ProtectCommand),
    /// Share by capability: a DAG sealed, which whoever holds its
    /// capability can read, and whoever holds only the ciphertext can't
    #[command(subcommand)]
    Cap(CapCommand),
    /// Paths of the soup as the mount shows them, from outside it: what's
    /// at one, and unlinking or promoting it in one set. A path's one
    /// under a running mount, or else of the soup itself: a name the root
    /// has, or anchors/<anchor>/…
    #[command(subcommand)]
    Fs(FsCommand),
    /// Link what's inside a file at a name of the soup, as a directory to
    /// read: `hk view zip photos.zip photos` is what `photos.zip@zip` is,
    /// but it's of the file's contents, which it keeps, so the file can be
    /// changed or removed. Of a file that's an anchor, it's of whatever
    /// that is now. `rmdir` or `hk fs rm` takes it away
    View {
        /// How to open it: zip, tar (gzipped or not), gzip, or a WASM view by
        /// its name in the soup's `views/`, or its CID
        view: String,
        /// The file, by its path in the soup
        file: PathBuf,
        /// Where to link it, where there's nothing yet
        name: PathBuf,
    },
    /// The repo's accounts
    #[command(subcommand)]
    Account(AccountCommand),
    /// Print the account this acts for: the host's uid, the key the repo
    /// signs with for it, and its user, if it's in a mesh. In a repo
    /// another user owns, `hk keep` and `hk tag` act for an account of
    /// your own, through its running node
    Whoami,
    /// Work with anchors: empty identities, which are whatever they were
    /// last set to, and hold everything they've been till `hk anchor rm`
    #[command(subcommand)]
    Anchor(AnchorCommand),
    /// The user's devices: the nodes its root key certified
    #[command(subcommand)]
    Device(DeviceCommand),
    /// Work with raw blocks
    #[command(subcommand)]
    Block(BlockCommand),
    /// Work with whole DAGs
    #[command(subcommand)]
    Dag(DagCommand),
    /// Work with git repositories' objects, as `git-raw` blocks
    #[command(subcommand)]
    Git(GitCommand),
    /// Work with the repo itself
    #[command(subcommand)]
    Repo(RepoCommand),
    /// Keep copies of blocks on other volumes, such as other drives
    #[command(subcommand)]
    Volume(VolumeCommand),
    /// The repo's configuration, `config.toml` in its directory: what its
    /// nodes are tuned to and what they mount, so a service runs with no
    /// flags
    #[command(subcommand)]
    Config(ConfigCommand),
    /// Link this repo's machines into a private mesh
    #[cfg(feature = "net")]
    Node(NodeArgs),
    /// Serve anchors live, from a node's services over 9P2000.L, rather
    /// than from blocks: see the wiki's Servers page. Only the route is
    /// said here; what a service is, a node's own config says
    #[cfg(feature = "net")]
    #[command(subcommand)]
    Serve(ServeCommand),
    /// Naming nothing, run your shell here, keeping what each command in it
    /// makes from what for `hk derive seen`. Or open a shell on a machine, as
    /// whoever you act as there (`hk account
    /// as` there says); or run a command there. The machine's named as the
    /// mount's machines/ names it, or by its peer ID, for its shell,
    /// machines/<name>/shell; or give the shell's anchor, or a path of the
    /// soup that mounts it
    #[cfg(feature = "net")]
    Shell {
        /// A machine, the shell's anchor, or a path of the soup mounting it
        target: Option<String>,
        /// A command to run there, in place of a login shell
        #[arg(trailing_var_arg = true, allow_hyphen_values = true)]
        command: Vec<String>,
    },
    /// Reach a port of a machine's own (localhost there) from a port here,
    /// till interrupted, as `ssh -L` does: each connection to 127.0.0.1
    /// here is one there. The machine's named as for `hk shell`, for its
    /// tunnels, machines/<name>/tunnel
    #[cfg(feature = "net")]
    Tunnel {
        /// A machine, the tunnels' anchor, or a path of the soup mounting it
        target: String,
        /// The port there
        port: u16,
        /// The port here [default: the same]
        #[arg(long)]
        here: Option<u16>,
    },
    /// Mount the soup as a filesystem until interrupted: the root anchor's
    /// names, beside cid/<cid>, anchors/<anchor> and tags/<tag or query>/<name>.
    /// What's written to an anchor is committed, setting it, once it's
    /// closed or synced and quiet a second, less often if it's written to
    /// often; a directory made at the top is a new anchor, and a link to
    /// an anchor mounts it.
    #[cfg(feature = "fuse")]
    Mount {
        /// An empty directory to mount it on [default: the one `[[mount]]`
        /// of `config.toml`, as it says]
        dir: Option<PathBuf>,
        /// Anchors too are read-only
        #[arg(long)]
        read_only: bool,
    },
}

#[cfg(feature = "net")]
#[derive(clap::Args, Debug)]
struct NodeArgs {
    /// Which of the meshes this node is in: each a swarm of its own, under
    /// its own key, for one of the host's accounts
    #[arg(long, global = true, default_value = holokeep::net::mesh::MAIN)]
    mesh: String,
    #[command(subcommand)]
    command: NodeCommand,
}

#[cfg(feature = "net")]
#[derive(Subcommand, Debug)]
enum NodeCommand {
    /// Print this node's peer id, for another node to invite
    Id {
        /// Print instead the key this repo signs with for one of its
        /// accounts, by uid, for an invite's --device: a host user's, or
        /// an unused number for a user this machine hosts who has no login
        /// here
        #[arg(long)]
        account: Option<u32>,
    },
    /// Let a machine into the mesh, printing a ticket for it to join with.
    /// The ticket holds the mesh's key: keep it secret
    Invite {
        peer: String,
        /// The key to certify as the user's device, by peer ID, if it isn't
        /// the peer's own: an account's on a shared host (`hk whoami`)
        #[arg(long)]
        device: Option<String>,
        /// Whose user certifies the machine, by uid [default: yours]. Of the
        /// main mesh, another account is served by this node too, a user
        /// sharing it, made now if it has none; a new mesh is its
        #[arg(long)]
        account: Option<u32>,
        /// Make a new mesh protected: a friend's, whose vault this node
        /// holds, encrypted, for an account of its own; --device names the
        /// vault (`hk protect id` on the friend's machine)
        #[arg(long)]
        protected: bool,
        /// The most a friend's vault may have here (bytes, or with K, M,
        /// G, T) [default: no limit]
        #[arg(long, value_parser = holokeep::net::daemon::parse_size)]
        quota: Option<u64>,
        /// Let in a client instead: a device of the user, by its peer ID
        /// (`hk node id` in its repo), which is no member, connecting where
        /// members listen for clients (`hk node run --clients`), seeing and
        /// saying only what the user may. With grants, it's given
        /// /mesh/client, which every member serving the user lets in;
        /// without, this node alone. Its ticket holds no mesh key
        #[arg(long, conflicts_with_all = ["device", "protected", "quota"])]
        client: bool,
        /// Let in a visitor instead: a key that's no user of the mesh, by
        /// its peer ID (`hk node id` in its directory), which a user here
        /// shares views of anchors with (`hk anchor share <anchor> <peer>
        /// read`, or `write`), reading and setting those and nothing else,
        /// as a thin client (`hk node join --thin`) where members listen
        /// for clients, signing its sets with its own key. Nothing's
        /// certified: what's shared with it is all it's let in for, till
        /// it's unshared
        #[arg(long, conflicts_with_all = ["device", "protected", "quota", "client"])]
        visitor: bool,
        /// Give the device, in the user's name, what only their root key
        /// may, as `hk device grant` does: /serve/shell, a shell on the
        /// user's machines, or /serve, every such service
        #[arg(long, conflicts_with_all = ["protected", "quota", "client", "visitor"])]
        grant: Vec<String>,
    },
    /// Join a mesh with a ticket from a node already in it
    Join {
        ticket: String,
        /// Which account joins, by uid [default: yours]: of the main mesh,
        /// another account, served by this node too, as a device of the
        /// user the ticket's for
        #[arg(long)]
        account: Option<u32>,
        /// Join as a thin client, with a client's ticket: this directory,
        /// --repo, holds no repo, just this key and the ticket, and `hk`
        /// commands here ask the member, reading, writing, keeping,
        /// tagging and setting anchors through it
        #[arg(long, conflicts_with = "account")]
        thin: bool,
    },
    /// List the meshes this node is in, and whose each is
    Meshes,
    /// Print a systemd user unit running this node, and the main mesh's
    /// mounts, as a service: save it as
    /// `~/.config/systemd/user/<name>.service`, then `systemctl --user
    /// enable --now <name>`. Its flags are `config.toml`'s to say
    Service,
    /// Run this node in the mesh until interrupted or terminated, and keep
    /// the main mesh's mounts while it runs. Each flag says over the
    /// repo's `config.toml` (see `hk config`), which says over the
    /// defaults
    Run(RunArgs),
    /// Let go now of every copy here the mesh can spare, short of space or
    /// not
    Trim,
    /// Have the running node condemn everything here nothing keeps now,
    /// ask members whether they keep it, and let go of what's due
    Collect,
    /// Have the running node look for what's been lost now, rather than
    /// when it next would, and report what no member has, a batch at a
    /// time; with members away, it only takes back reports of what the
    /// others hold. Says what it started; what it came to is in the node's
    /// log. See `hk lost ls`. What's recorded as ranges of kept files that
    /// are gone is forgotten first, to be fetched back
    ScanLost,
    /// No longer take a peer for a member, as one that's gone for good: it
    /// holds up nothing now, and members saying it is one aren't heeded, so
    /// say so on each node. Inviting it lets it back in. To stop what its key
    /// signs counting, `hk device revoke` too
    Forget { peer: libp2p::PeerId },
    /// Say where a member is reached, for one no member can find by
    /// itself, such as a relay with a public address that can't reach
    /// any of them: this node dials it there, and tells the members it's
    /// connected to, which tell the others, so saying it once, on any
    /// member, is enough. An address is a multiaddr, such as
    /// /ip4/203.0.113.7/tcp/4011 or /dns4/relay.example.com/tcp/4011
    Reach {
        peer: libp2p::PeerId,
        #[arg(required = true)]
        addrs: Vec<libp2p::Multiaddr>,
    },
    /// Call this device, or another of the user's, something: a label
    /// members show it by, never what it's let in by. A device names
    /// itself by its hostname when its node first runs; naming it again
    /// replaces that, everywhere. With no name, print what it's called
    Name {
        name: Option<String>,
        /// Name another device, by its peer ID, as two of one hostname
        /// might need
        #[arg(long)]
        peer: Option<libp2p::PeerId>,
        /// Call it nothing, rather than anything. Naming prints the name
        /// claim, this the tombs
        #[arg(long, conflicts_with = "name")]
        rm: bool,
    },
    /// List the mesh's members, and which are connected, then what each is
    /// called
    Peers,
    /// Give and take away what users and machines may do in the mesh. Once
    /// the mesh has grants, its machines are those given /mesh/machine, its
    /// users those given /mesh/user
    Grant {
        #[command(subcommand)]
        command: GrantCommand,
    },
    /// How the running node is: connected members, blocks, and the
    /// trickle's pace
    Status,
    /// This build's version, then the node and mounts running for the
    /// repo, and whether each runs this same build, or one that's been
    /// replaced since it started, as by an install, and wants restarting
    Version,
    /// What the node, mounts and other commands running for the repo are
    /// doing now: who's writing to the database; each one's threads,
    /// what of a core it uses and what it reads and writes over a second,
    /// and the repo's files it has open, as `/proc` shows them; and what
    /// it says it's busy with, and what found the database busy
    Activity,
    /// How far each connected member's clock is from this machine's, and
    /// the round trip it was measured over: advisory, as nothing's judged
    /// by it
    Clocks,
    /// How the running node is in Amino: where it's reached, whether it's
    /// a server of the DHT, how many peers it knows and is connected to,
    /// and the last dial that failed
    Amino {
        /// Each connected peer too: where, and as what
        #[arg(long)]
        peers: bool,
    },
    /// Have the running node audit every block now, not a few at a time:
    /// advertise those short of the copies it runs with, or of these, and
    /// copy them to other members
    Audit {
        #[arg(short, long)]
        copies: Option<usize>,
    },
}

#[cfg(feature = "net")]
#[derive(Subcommand, Debug)]
enum GrantCommand {
    /// Keep who's in the mesh as grants from now on: a first grant, which
    /// the user's root key signs, making them its founder, then grants of
    /// /mesh/machine to every member and /mesh/user to every other user
    /// served. The first invite of a new mesh does this itself
    Init,
    /// Give a user or machine, by peer ID, commands: /mesh/user,
    /// /mesh/machine, /mesh/grant (to give what one holds), or /mesh for an
    /// operator
    Add {
        who: String,
        #[arg(required = true)]
        commands: Vec<String>,
    },
    /// Take commands away from a user or machine, by peer ID; and from
    /// those they gave them to, unless someone else did too
    Rm {
        who: String,
        #[arg(required = true)]
        commands: Vec<String>,
    },
    /// List who holds what: the founder first, holding everything
    Ls,
}

#[derive(Subcommand, Debug)]
enum VolumeCommand {
    /// Add a directory as a volume, attached whenever it's found there
    Add {
        name: String,
        path: PathBuf,
        /// Make it a database file, holding structure in the forms the
        /// repo's own does, rather than a flatfs directory
        #[arg(long)]
        sqlite: bool,
    },
    /// List the volumes the repo knows of, attached or not
    Ls,
    /// Say what volumes risk together, beyond the disks and machines
    /// found: a building, a person, a cloud account
    #[command(subcommand)]
    Risk(RiskCommand),
    /// Copy blocks to a volume, wherever it is, such as to carry them to
    /// another machine: the DAGs under these CIDs, or every block
    Copy {
        name: String,
        cids: Vec<Named>,
    },
    /// Write each attached volume's superblock, or these volumes': what it
    /// takes to bring this node back from that volume alone, its key and
    /// the mesh's sealed with the user's passphrase (`hk volume add` writes
    /// the new volume's when the passphrase is at hand)
    Seal { names: Vec<String> },
    /// Make a repo from a volume's superblock: its config, the volume, and
    /// the user again with the passphrase, as a fresh node certified by the
    /// user's root key, which a member then invites
    Restore {
        path: PathBuf,
        /// Which node's superblock, by peer ID, where several nodes write to
        /// the volume
        #[arg(long)]
        node: Option<String>,
        /// Be the node the superblock was written by, in its mesh again as
        /// it was, for a machine that's gone for good: two machines can't
        /// both be one node
        #[arg(long)]
        same_node: bool,
    },
}

#[derive(Subcommand, Debug)]
enum RiskCommand {
    /// Say a volume shares these risks with whichever others do
    Add {
        name: String,
        risks: Vec<String>,
    },
    /// Unsay risks of a volume
    Rm {
        name: String,
        risks: Vec<String>,
    },
    /// List every volume's risks, found or said
    Ls,
}

#[derive(Subcommand, Debug)]
enum BlockCommand {
    /// Write a block's bytes to stdout, like `ipfs block get`
    Get {
        cid: Named,
    },
    /// Say where each block's copies are, here and on other members, what
    /// each risks, and how many failures it would take to lose them all,
    /// against how many its keeps say it should
    Where {
        #[arg(required = true)]
        cids: Vec<Named>,
        #[command(flatten)]
        ask: AskArgs,
    },
}

/// Whether to ask other members what they hold, rather than going by
/// what they've been seen holding (sightings) alone.
#[derive(clap::Args, Debug, Clone, Copy)]
struct AskArgs {
    /// Ask each connected member, through the running node, about what it
    /// hasn't been seen holding lately
    #[arg(long)]
    ask: bool,
    /// Ask each connected member about everything, whatever it's been seen
    /// holding
    #[arg(long, conflicts_with = "ask")]
    ask_all: bool,
}

impl AskArgs {
    const fn any(self) -> bool {
        self.ask || self.ask_all
    }
}

#[derive(Subcommand, Debug)]
enum JobCommand {
    /// Run a program built for WASI (wasm32-wasip1) over what it's given,
    /// read only in /in, and say what it left in /out; or, if it's been run
    /// with all the same, what it made then. It has no clock, network or
    /// randomness, so it makes the same each time. What it writes out is
    /// shown, and kept
    Run {
        /// The program: by its name in the soup's jobs/, a path of the soup,
        /// or a CID
        program: String,
        /// What it's given to read, as /in/<name>: `<name>=<path|cid>`, or a
        /// path alone, by its own name
        #[arg(long = "in", value_name = "NAME=PATH|CID")]
        inputs: Vec<String>,
        /// What it's asked, after `--`
        #[arg(last = true)]
        args: Vec<String>,
    },
    /// Write a standing job, to stand in the soup's jobs/ as <name>.job:
    /// its program and inputs are paths of the soup as they are now, or
    /// anchors, and it's run whenever what they are is something it hasn't
    /// run, setting --out to what it made. Paths that are CIDs stay as they
    /// are. With --every, it's run each while too; with --each, on each
    /// file of a folder. It's run by the machine it's pinned on (`hk keep
    /// add --on`), or by one of those holding it; it's stopped by removing
    /// the file
    Add {
        /// Its file, as the mount shows it: `<soup>/jobs/<name>.job`
        file: PathBuf,
        /// The program: by its name in the soup's jobs/, a path of the soup,
        /// or a CID
        program: String,
        /// What it's given to read, as /in/<name>: `<name>=<path|cid>`, or a
        /// path alone, by its own name
        #[arg(long = "in", value_name = "NAME=PATH|CID")]
        inputs: Vec<String>,
        /// Run it each while (`1h`, `1d`), from 1970 on in whiles of it,
        /// given /in/time: when the while it's in began, in seconds since
        /// 1970
        #[arg(long, value_name = "WHILE")]
        every: Option<String>,
        /// Run it on each file of a folder, as /in/<name>, with the file's
        /// path in the folder after what it's asked; what each made goes in
        /// --out under that path. A file it's run on once isn't run again
        #[arg(long, value_name = "NAME=PATH|CID")]
        each: Option<String>,
        /// The anchor set to what it makes: a directory that's an anchor,
        /// as one at the soup's top is, or an anchor's CID
        #[arg(long)]
        out: Option<String>,
        /// What it's asked, after `--`
        #[arg(last = true)]
        args: Vec<String>,
    },
    /// The standing jobs in the soup's jobs/, which machine runs each,
    /// and what each is now
    Ls,
}

#[derive(Subcommand, Debug)]
enum DeriveCommand {
    /// Say something was made from others, all of them together, as each is
    /// now, printing the claim. Changed, either's no longer what that's of
    Add {
        made: Named,
        #[arg(required = true)]
        from: Vec<Named>,
        /// What made it, or how, as `pandoc`
        #[arg(long)]
        by: Option<String>,
    },
    /// Run a command, and say what each file it wrote in the soup was made
    /// from, if what wrote it read only one file there. Nothing's said of
    /// what read several, as some may be settings, nor if the command fails
    #[cfg(feature = "fuse")]
    Run {
        /// What made it, if not the name of the program that did
        #[arg(long)]
        by: Option<String>,
        #[arg(required = true, trailing_var_arg = true, allow_hyphen_values = true)]
        command: Vec<std::ffi::OsString>,
    },
    /// List what commands in `hk shell` were seen to make, and from what, or
    /// from which of several. It's kept on this machine only and is a guess,
    /// till it's signed
    #[cfg(feature = "fuse")]
    Seen {
        /// Only these, and what's under them
        what: Vec<PathBuf>,
        /// Say so of each that's from one file, as `add` does
        #[arg(long, requires = "what", conflicts_with = "forget")]
        sign: bool,
        /// Take them off the list, saying nothing
        #[arg(long, requires = "what")]
        forget: bool,
    },
    /// Take back that something was made from others, or from anything if
    /// none's named, printing the tombs
    Rm { made: Named, from: Vec<Named> },
    /// List what something was made from (`from`) and what was made from it
    /// (`into`), and how; or, naming nothing, everything that's been made,
    /// a line for each thing it's from
    Ls {
        what: Option<Named>,
        /// Only what's made from something that's changed since
        #[arg(long, conflicts_with = "what")]
        stale: bool,
    },
}

#[derive(Subcommand, Debug)]
enum SameCommand {
    /// Say blocks are the same, once they're checked to be, printing the
    /// claim. What isn't here is fetched, but for raw blocks beside others,
    /// checked by their multihashes, as a kept file's whole one
    Add {
        /// What they're read as: `unixfs` for what the UnixFS ADL reads, a
        /// file's contents (a raw block's a file of its bytes), a
        /// directory's entries or a symlink's target; or `data`, each
        /// codec's data model
        #[arg(long = "as", default_value = "data")]
        lens: String,
        #[arg(required = true, num_args = 2..)]
        cids: Vec<Named>,
    },
    /// Take back saying two blocks are the same, printing the tombs. What
    /// else says so, by way of other blocks, stands
    Rm {
        #[arg(long = "as", default_value = "data")]
        lens: String,
        a: Named,
        b: Named,
    },
    /// List what's the same as a block, a line each: the lens, and its CID
    Ls { cid: Named },
}

#[derive(Subcommand, Debug)]
enum OverlayCommand {
    /// List each work directory: its anchor, files and size on disk, and
    /// whether the root as it is now names the anchor through mount points,
    /// a keep targets the anchor itself, it's behind what's been set
    /// elsewhere, or it's being let go of; then any directory there that's
    /// no overlay.
    /// The mount says the same of what may not need to be there when it
    /// starts
    Ls,
    /// Let go of an anchor's work directory: what's in it committed, then
    /// kept whole with the rest of its versions, and the directory
    /// removed, so the anchor is what it is, as anywhere else. With a
    /// mount running, the mount does it once nothing of the anchor's open
    /// or yet to be committed. What nothing names or keeps is then
    /// collected in time, like anything let go of
    Rm { anchor: Named },
}

#[derive(Subcommand, Debug)]
enum WatchCommand {
    /// Watch a directory or file: import it in place, mount it on an
    /// anchor, keep that, and print it. What the root's `.souprules` and
    /// the directory's own say to skip, such as downloads under way, isn't
    /// imported. Watching it again imports it
    /// again, onto the same anchor
    Add {
        path: PathBuf,
        /// Only print the root CID
        #[arg(short, long)]
        quiet: bool,
        /// Include dotfiles
        #[arg(short = 'H', long)]
        hidden: bool,
        /// Where files are cut into leaves: every so many bytes, as
        /// size-[bytes]
        #[arg(short = 's', long, default_value = "size-1048576")]
        chunker: String,
        /// Maximum links per file node
        #[arg(long, default_value_t = dag::FILE_WIDTH)]
        max_file_links: usize,
        /// Don't keep its anchor
        #[arg(long)]
        no_keep: bool,
    },
    /// List what's watched: path, anchor, what it is now, how many files
    /// it's read from, their size, and how many of them have changed or
    /// gone since, so what was imported of them can't be read
    Ls {
        /// List instead each file imported in place, with whether it's as
        /// it was (`ok`), `changed` or `gone`: of one watch, or all
        #[arg(long)]
        files: bool,
        path: Option<PathBuf>,
    },
    /// Stop watching a directory or file, by its path or its anchor,
    /// whatever state it's in. Its anchor stays as it was last imported,
    /// and kept; what's read from files where they are is readable while
    /// they're unchanged, as with `hk add --nocopy`
    Rm { which: String },
}

#[derive(Subcommand, Debug)]
enum PublicCommand {
    /// Make blocks, and whatever they link to, anyone's to have, printing
    /// each claim. An anchor is public as it is now, and what it mounts;
    /// a tag, as what it tags is now
    Add {
        /// Give them to whoever asks by CID, but never announce them;
        /// otherwise the blocks named are announced too
        #[arg(long)]
        serve: bool,
        /// A tag to make public, by name, as many as wanted
        #[arg(long)]
        tag: Vec<String>,
        #[arg(required_unless_present = "tag")]
        cids: Vec<Named>,
    },
    /// Make a block private again, in whatever mode it was made public,
    /// printing the tombs. What it links to stays public if something else
    /// public does too
    Rm { cid: Named },
    /// List what's been made public, a line each: the mode, and the CID,
    /// or `tag <name>` for a tag
    Ls,
    /// Say whether a block's anyone's to have, as what's public here,
    /// whichever account made it so, reaches it: `public` or `private`
    Check { cid: Named },
}

/// A lens as `hk same` takes it: `data` is none, each codec's data model.
fn lens_named(lens: &str) -> Option<&str> {
    (lens != holokeep::same::named(None)).then_some(lens)
}

#[derive(Subcommand, Debug)]
enum LostCommand {
    /// Look for what was here and still matters, without anyone having let
    /// go of it, asking the running node's members whether they hold it,
    /// and report what none of them does, each having answered; and take
    /// back reports of what one does. With members away, it only takes
    /// back reports, and says what it's still to ask
    Scan {
        /// Say what would be reported, and report nothing
        #[arg(long)]
        dry_run: bool,
    },
    /// Report blocks lost, as you know better than a scan: printing the claim
    /// for each, unless it's here or reported already
    Add {
        #[arg(required = true)]
        cids: Vec<Named>,
    },
    /// Take back reports of blocks lost, printing the tombs
    Rm {
        #[arg(required = true)]
        cids: Vec<Named>,
    },
    /// List what's reported lost and isn't here, and as of when, in seconds
    /// since the epoch, with the path in the soup of each file it's a
    /// piece of, a line for each. Only what's part of a file as it is now,
    /// or has no path to say, is listed: the rest is counted. Whatever's
    /// turned up since isn't listed
    Ls {
        /// List too what's only of an older version of what's there, or of
        /// something gone since, saying which
        #[arg(long)]
        all: bool,
    },
}

#[derive(Subcommand, Debug)]
enum AccountCommand {
    /// List the repo's accounts: the host's users it signs for, their
    /// vaults, accounts served for someone not on the host, and friends'
    /// vaults it holds in protected meshes. For each, its uid, what it is,
    /// the key the repo signs with for it, its user, the meshes it's in,
    /// how many keeps of its count, and the space what it holds takes here
    Ls,
    /// Say who a mesh user, by peer ID, acts as on this machine, and why:
    /// its one account here as one of the host's users, or what
    /// `config.toml`'s `[[user]]` entries say over that, or else nobody.
    /// With no user, every user this machine knows of
    As { user: Option<String> },
}

#[derive(Subcommand, Debug)]
enum KeepCommand {
    /// Keep DAGs, printing the claim keeping each. All of each must be
    /// here, or fetched through the running node
    Add {
        #[arg(required = true)]
        cids: Vec<Named>,
        /// How many failures it should take to lose what this is the
        /// nearest keep of, anchors under it that no keep of their own
        /// targets among them, rather than the copies the mesh runs with: 1
        /// for what's easily made again, more for what matters most
        #[arg(long, value_parser = clap::value_parser!(u64).range(1..))]
        copies: Option<u64>,
        /// Pin it on a machine, by its name in the soup's machines/: that
        /// machine holds a copy, fetching it, whatever space costs there,
        /// as long as it fits within its capacity beside what was pinned on
        /// it before. Pinned on this machine, one that wouldn't fit is
        /// refused now; on another, it's refused there, as `hk keep ls` and
        /// its log say
        #[arg(long, value_name = "MACHINE")]
        on: Vec<String>,
    },
    /// Stop keeping blocks, printing the tombs which retract their keeps
    Rm {
        #[arg(required = true)]
        cids: Vec<Named>,
    },
    /// List what's kept
    Ls,
}

#[cfg(feature = "net")]
#[derive(clap::Args, Debug)]
struct RunArgs {
    /// Where to listen [default: port 4011 for the main mesh, any
    /// other port for another]
    #[arg(long)]
    listen: Option<String>,
    /// The copies each block settles at while members are half full:
    /// more where space is spare, fewer where it's short, as each copy's
    /// worth is weighed against the space it takes [default: 2]
    #[arg(short, long)]
    copies: Option<usize>,
    /// No longer anything: space is weighed, not kept between marks
    #[arg(long, hide = true, value_parser = holokeep::net::daemon::parse_size)]
    low_water: Option<u64>,
    /// As --low-water
    #[arg(long, hide = true, value_parser = holokeep::net::daemon::parse_size)]
    high_water: Option<u64>,
    /// The most to keep on the repo's own volume, over `capacity` under
    /// [volume.default] in config.toml: bytes, or with K, M, G, T, or a
    /// share of the room on its filesystem, as 50%
    #[arg(long, alias = "target", value_parser = holokeep::config::Capacity::parse)]
    capacity: Option<holokeep::config::Capacity>,
    /// The chance of a copy being lost, which weighs what each copy's
    /// worth [default: 0.1]
    #[arg(long)]
    copy_loss: Option<f64>,
    /// Don't collect garbage. Otherwise leaves nothing keeps are let go
    /// of a week after they're condemned, once every member's said it
    /// doesn't keep them
    #[arg(long)]
    no_collect: bool,
    /// Don't look once a day for what's gone without being let go of,
    /// reporting what no member has as lost, as `hk lost scan` does
    #[arg(long)]
    no_lost_scan: bool,
    /// Let the host's other users connect, to keep and tag things here
    /// as accounts of their own, which this repo signs for with keys of
    /// their own (the repo's directory must let them reach the socket)
    #[arg(long)]
    shared: bool,
    /// Listen for clients too, those `hk node invite --client` let in,
    /// here [default: port 4012]. Clients connect without the mesh's
    /// key, so this is open to anyone who can reach it, though only
    /// the clients' keys get in
    #[arg(long, num_args = 0..=1, default_missing_value = holokeep::net::daemon::LISTEN_CLIENTS)]
    clients: Option<String>,
    /// Open a door too, here [default: port 4013]: where anyone, in no
    /// mesh, may read the sealed anchors this repo holds by capability
    /// (`hk cap import --from`), proving for each block they know its
    /// keys, and nothing else. It's a swarm of its own, apart from the
    /// mesh's, which no one let in there reaches
    #[arg(long, num_args = 0..=1, default_missing_value = holokeep::net::daemon::LISTEN_DOOR)]
    door: Option<String>,
    /// Serve what's public over HTTP too, here [default: 127.0.0.1:4014],
    /// as a trustless gateway: `/ipfs/<cid>?format=raw` or `format=car`,
    /// which whoever reads it checks. Plain HTTP, so on loopback by
    /// default, for a reverse proxy in front to give it HTTPS
    #[arg(long, num_args = 0..=1, default_missing_value = holokeep::gateway::LISTEN)]
    gateway: Option<String>,
    /// Take part in Amino, the public IPFS network, here [default: port
    /// 4015]: its DHT, and Bitswap, serving what's public and what was
    /// fetched from it to be shared, and nothing else. A swarm of its own,
    /// with a key of its own, so nothing there links to the mesh
    #[arg(long, num_args = 0..=1, default_missing_value = holokeep::net::amino::LISTEN)]
    amino: Option<String>,
}

#[derive(Subcommand, Debug, Clone, Copy)]
enum ConfigCommand {
    /// Print where the configuration is, whether or not it's there yet
    Path,
    /// Print the configuration as it's understood, or why it isn't: every
    /// key, those unsaid commented out as what they are unless said, so a
    /// file can be started from it (`hk config show > <hk config path>`)
    Show,
}

#[derive(Subcommand, Debug)]
enum FsCommand {
    /// List the names in a directory, one a line, or in a view of a file:
    /// `hk fs ls photos.zip@zip/2019`
    Ls { path: PathBuf },
    /// Say what's at each path: its CID and what it is, the anchor it's
    /// in and where (if any: one under `cid/` or `tags/` is in none until
    /// it's through a mount point), the anchor a mount point names, its
    /// tags, what's said to be the same as it (`hk same`), and whether it's
    /// public (`hk public`)
    Stat {
        #[arg(required = true)]
        paths: Vec<PathBuf>,
        /// Say too how safe what's at each path is, as `hk dag health`
        /// does: where the copies of its blocks are, and how many failures
        /// it would take to lose them
        #[arg(long)]
        copies: bool,
        /// With --copies, implied
        #[command(flatten)]
        ask: AskArgs,
    },
    /// Unlink each path from the anchor naming it, a directory whole, in
    /// one set for each anchor, reading nothing under it. What it held is
    /// collected only once nothing else keeps or references it
    Rm {
        #[arg(required = true)]
        paths: Vec<PathBuf>,
    },
    /// Make what's at a path an anchor of its own, mounted where it was,
    /// so it's versioned, kept and shared on its own; print the anchor
    Anchor { path: PathBuf },
    /// Give what's at a path another name, as `ln` does, a directory too,
    /// and from anywhere: an anchor's, or under `cid/` or `tags/`. Into a
    /// directory that's there, it's named by its own name. An anchor or
    /// mount point is linked by a mount point of its anchor, so changes
    /// show through both names; anything else as it is now, nothing
    /// copied, the two apart from then on, as copies are (what an anchor
    /// is now: --snapshot). Prints what's named, a CID or an anchor
    Ln {
        from: PathBuf,
        to: PathBuf,
        /// Link a folder by anchor too: it's made an anchor of its own
        /// first, mounted where it was as well
        #[arg(long, conflicts_with = "snapshot")]
        anchor: bool,
        /// Link an anchor or mount point as what it is now, apart from
        /// then on, as anything else is
        #[arg(long)]
        snapshot: bool,
    },
    /// List each version of what's at a path, oldest first: each set of
    /// the anchor naming it that changed it, when, by whom, and what it
    /// was then, which `hk cat` reads. A mount point's is its anchor's
    /// whole history. A file moved within the anchor is a removal and an
    /// addition
    Log { path: PathBuf },
}

#[derive(Subcommand, Debug)]
enum CapCommand {
    /// Seal the DAG under a CID with a fresh read key, write its
    /// ciphertext to a `CARv1`, and print a capability that reads it.
    /// Whoever has the capability can read all of it, and the CAR alone
    /// says only how many blocks there are, to a size class
    Export {
        cid: Named,
        /// Where to write the ciphertext
        output: PathBuf,
    },
    /// Publish what an anchor is now, sealed: what's changed of its tree
    /// since it was last published, and a head naming it, in a sealed
    /// anchor of its own whose owner key, derived from this account's
    /// vault, signs it. The vault keeps it, and the running node publishes
    /// it again as the anchor changes, till it's unpublished. Every anchor
    /// mounted in it is published too, for its readers to read. Print a
    /// capability that reads it as it is whenever it's read, the same each
    /// time
    Publish {
        /// The anchor, or a path of the soup that's one or a mount point
        /// of one (see `hk fs`). A folder that's neither is made an anchor
        /// of its own first, mounted where it was, as `hk fs anchor` does
        anchor: PathBuf,
        /// Write everything published of it, every head, to a `CARv1` too,
        /// for someone to read from nothing
        #[arg(short, long)]
        output: Option<PathBuf>,
        /// Say in the capability where a holder's door is, as a multiaddr
        /// ending in its peer ID (`hk node run --door` there), for readers
        /// to go to; as many as there are
        #[arg(long)]
        at: Vec<String>,
    },
    /// Stop publishing an anchor: the vault lets go of what's published of
    /// it, which is collected in time wherever it's held, and whoever has
    /// its capability reads its last head till then
    Unpublish { anchor: PathBuf },
    /// List the anchors published, each with its capability
    Ls,
    /// Read a capability's DAG into the repo, unsealing and checking every
    /// block, and print its root: a snapshot's, or a sealed anchor's latest
    /// head's. From a CAR of its ciphertext, or from a holder's door, where
    /// it's let in by proving it has the capability
    Import {
        capability: String,
        /// CARs of its ciphertext, read as one
        car: Vec<PathBuf>,
        /// A holder's door, as a multiaddr ending in its peer ID [default:
        /// those the capability says]
        #[arg(long, conflicts_with = "car")]
        from: Vec<String>,
    },
    /// Let a new writer write a published anchor: a writer key of its own,
    /// which the sealed anchor's owner key gives write, as the mesh's grants
    /// do on the anchor itself, if the mesh has grants. Print a capability
    /// that writes it, and reads it
    Grant {
        /// The anchor, or a path of the soup that's one or a mount point
        /// of one (see `hk fs`)
        anchor: PathBuf,
        /// Say in the capability where a holder's door is (see `hk cap
        /// publish --at`)
        #[arg(long)]
        at: Vec<String>,
    },
    /// Change a published anchor's read key: whoever has a capability with
    /// the old one reads nothing new, though what they've read they keep.
    /// What's unchanged keeps its ciphertext. Print a capability with the
    /// new key, for whoever's still to read it; writers need new
    /// capabilities too (`hk cap grant`)
    Rekey {
        anchor: PathBuf,
        #[arg(long)]
        at: Vec<String>,
    },
    /// Seal a published anchor again whole, under its read key, keeping
    /// nothing sealed under an old one. With --forget, let go of all that
    /// was published of it before too, so the old ciphertext's collected
    /// in time: its writers and readers go on, but its past can't be read
    /// back
    Reseal {
        anchor: PathBuf,
        #[arg(long)]
        forget: bool,
    },
    /// Let a new reader read a published anchor: a reader key of its own,
    /// whose box in the anchor's keyring has its read key, so it goes on
    /// reading as the read key changes, till it's taken away (`hk cap
    /// unread`). Print its capability
    Reader {
        anchor: PathBuf,
        #[arg(long)]
        at: Vec<String>,
    },
    /// List a published anchor's readers, by public key
    Readers { anchor: PathBuf },
    /// Take read away from a reader: a new read key, boxed to every other
    /// reader. Whoever has a capability with a read key in it needs a new
    /// one, as after `hk cap rekey`
    Unread {
        anchor: PathBuf,
        /// The reader, by public key, as `hk cap readers` lists it
        reader: String,
    },
    /// List who may write a published anchor, by key: this account's
    /// machines and capabilities' writers, whether each still may, and if
    /// not, how many of its sets stand
    Writers {
        /// The anchor, or a path of the soup that's one or a mount point
        anchor: PathBuf,
    },
    /// Take write on a published anchor away from a writer, as `hk cap
    /// writers` lists it: what it's written stands, and nothing after
    Revoke {
        anchor: PathBuf,
        /// The writer, by peer ID
        writer: String,
    },
    /// Take in what writers wrote of anchors this account publishes, from
    /// CARs `hk cap write` wrote: each anchor's set as they wrote it, and
    /// published again. A running node takes in what reaches it by itself
    Take {
        car: Vec<PathBuf>,
    },
    /// Write a sealed anchor with a write capability: a tree here, after
    /// its latest head, read from a CAR or at a holder's door. What's sealed
    /// of it, the head, and the writer's signs go to the first door that
    /// takes them, for the owner's node to take in, or to a `CARv1`
    Write {
        capability: String,
        /// What the anchor is to be: a tree here
        root: Named,
        /// Write it to a CAR, here, rather than to a holder's door
        #[arg(short, long)]
        output: Option<PathBuf>,
        /// CARs of its ciphertext, read as one, to read its latest head from
        car: Vec<PathBuf>,
        /// A holder's door to read its latest head at, and write to [default:
        /// those the capability says]
        #[arg(long, conflicts_with = "car")]
        from: Vec<String>,
    },
}

#[derive(Subcommand, Debug)]
enum ProtectCommand {
    /// Print the vault's key, by peer ID, for a friend to invite it with
    /// (`hk node invite --protected --device`)
    Id,
    /// Encrypt a DAG, all of which must be here, into the vault, keeping a
    /// manifest of it, which friends' nodes keep too; prints the manifest
    Add { cid: Link },
    /// List what the vault keeps: each manifest, and the root it protects
    Ls,
    /// Bring a DAG back from its manifest, fetching what isn't here
    /// through the vault's protected meshes, and keep it; prints its root
    Restore { manifest: Link },
    /// Protect the soup: publish the root anchor, and every anchor mounted
    /// in it, sealed, for no one but this account to read, kept current by
    /// the node as it changes and held by friends holding the vault
    Soup,
    /// Read back every anchor the vault publishes, after recovering it with
    /// the passphrase: fetch what it keeps through its protected meshes,
    /// and set each anchor that's nothing here to what it is sealed. Prints
    /// each anchor, its value, and whether it was set
    Recover,
}

#[derive(Subcommand, Debug)]
enum DeviceCommand {
    /// Print the user's root key, then each device by peer ID, whether
    /// it counts, and whether its chain of signs forks, a copy of its key
    /// having signed
    List,
    /// Print a device's signs, in the order they came: CID, the sign
    /// before it, when it says, and how many claims it signs
    Log {
        peer: String,
        /// And under each, a tab in: each claim's CID, its kind, its targets,
        /// and `alone` if nothing else authorized makes it count, `shared`
        /// if something does, or `retracted`
        #[arg(long)]
        claims: bool,
    },
    /// Become a device of the user whose root key's here, sealed, with their
    /// passphrase, as brought by `hk dag export --sealed-root`, when there's
    /// no device left to invite this one. What they've said counts here
    /// then. Their other devices stay certified until they're revoked
    Restore,
    /// Change the user's passphrase, asked for old then new, or from
    /// `HK_PASSPHRASE` and `HK_NEW_PASSPHRASE`: the root key's sealed again,
    /// and the vault, and this machine's superblocks are written again.
    /// The old seal's kept no more, so the old passphrase opens nothing
    /// here, nor on the user's other machines once they hear; copies taken
    /// already, as on a lost device or another machine's volumes, still
    /// open with it
    Passphrase,
    /// Name a user named by their root key by a first event instead, with
    /// their passphrase, committing the root to a new key to succeed it,
    /// sealed under a recovery code, printed once: write it down and keep
    /// it off these machines. Rotating the root will take that key, so a
    /// copy of the root or the passphrase can't. Users made now are named
    /// so from the start. Made once: a lost code can't be replaced, short
    /// of rotating
    Recovery {
        /// Ask for the code, or take `HK_RECOVERY_CODE`, and say whether
        /// it opens the key committed to, making nothing
        #[arg(long)]
        check: bool,
    },
    /// Rotate the user's root key to the key it committed to, opened with
    /// the recovery code (or `HK_RECOVERY_CODE`) and the passphrase: the
    /// new root signs again what the old one signed, up to its last sign
    /// here, so it counts still, and what the old root signs after doesn't.
    /// It commits in turn to a new key, under a new recovery code, printed
    /// once. The user keeps their name, and every root they've had still
    /// names them. Once for each commitment: two rotations from the same
    /// event, both signed by the key committed to, void each other
    Rotate {
        /// The old root's last signs to trust, one for each fork of its
        /// chain: needed if it forks, a copy of the old root having signed
        #[arg(long)]
        until: Vec<Named>,
        /// Seal the new root with a new passphrase, asked for, or from
        /// `HK_NEW_PASSPHRASE`, instead of the old one
        #[arg(long)]
        new_passphrase: bool,
    },
    /// Give this account a device key of its own, apart from the machine's,
    /// with the user's passphrase: the root certifies a new key, kept in
    /// accounts/, and retracts the machine key's certificate, the new key
    /// signing again what the machine key alone signed, up to its last
    /// sign here, so it counts still. The machine is still the mesh's, by
    /// its /mesh/machine grant, and serves what it served, but signs for
    /// the user no more, and revoking the new key leaves it a machine.
    /// Meshes made now are split so on the machine that makes them
    Split {
        /// The machine key's last signs to trust, one for each fork of its
        /// chain: needed if it forks, a copy of it having signed
        #[arg(long)]
        until: Vec<Named>,
    },
    /// Give devices, with the user's passphrase, what only the user's root
    /// key may give them in the user's name: /serve/shell, a shell on the
    /// user's machines, or /serve, every such service. A device holds none
    /// till it's given
    #[cfg(feature = "net")]
    Grant {
        /// What to give, as /serve/shell
        command: String,
        /// Devices, by name (`hk node name`) or peer ID
        #[arg(required = true)]
        devices: Vec<String>,
        /// Take it away instead
        #[arg(long)]
        rm: bool,
    },
    /// Revoke a device, with the user's passphrase. What it alone signed
    /// up to `--until` is signed again here, so it still counts; nothing
    /// else it signed does, and it says what that is and asks first. What
    /// keeps the user's sealed root and root anchor is always signed again
    Revoke {
        peer: String,
        /// One of its signs, to trust it and those before it in its chain,
        /// or seconds since the epoch, to trust its signs until then if
        /// its chain doesn't fork. A sign for each chain, if it forks
        /// [default: now]
        #[arg(long)]
        until: Vec<String>,
        /// Say what would stop counting, and revoke nothing
        #[arg(long)]
        dry_run: bool,
        /// Go ahead though claims would stop counting, without asking
        #[arg(long)]
        yes: bool,
    },
}

#[derive(Subcommand, Debug)]
enum AnchorCommand {
    /// Make a new anchor, printing it
    New,
    /// Say an anchor is a DAG now, which must all be here or fetched
    /// through the running node; prints the set
    Set {
        anchor: Named,
        cid: Named,
        /// Fetch none of it now: what isn't here is fetched as it's read,
        /// through `hk mount`, so what the anchor holds may then not all
        /// be here
        #[arg(long)]
        lazy: bool,
    },
    /// List the anchors held, each with what it is now and the path it's
    /// mounted at, a line for each. If it's mounted nowhere now, that's
    /// where it last was, and it says `gone since`, or `replaced since` if
    /// something else has the name now; a path under `anchors/`
    /// is in an anchor that's never been mounted itself
    Ls {
        /// Only those no path from the root anchor reaches now, which are
        /// held till `hk anchor rm` but easily forgotten
        #[arg(long)]
        unrooted: bool,
    },
    /// Print what an anchor is now, then every value it's had, oldest
    /// first, with when
    Show { anchor: Named },
    /// Forget what an anchor was before a time, seconds since the epoch as
    /// `show` prints it, printing what that lets go of. What only those
    /// versions refer to is then collected in time, deleted files and
    /// anchors nothing else names among them. History's kept until this says
    Forget {
        anchor: Named,
        /// Forget the versions from before this
        #[arg(long)]
        before: u64,
        /// Say which versions, and forget nothing
        #[arg(long)]
        dry_run: bool,
    },
    /// Let go of an anchor: tomb every set of it, so what it is and was
    /// is collected in time unless something else holds it. An anchor's
    /// held till this, whether or not anything keeps or links to it. A
    /// tomb is forever: holding it again takes a new anchor. Never the root
    /// anchor
    Rm { anchor: Named },
    /// Print this account's root anchor, the top of `hk mount`, and what
    /// it is now
    Root,
    /// Let a user of the mesh, by peer ID, read or write your view of an
    /// anchor, or one you've been let pass on (a view, as `view` prints
    /// it): `read`, `write`, `grant` (to pass on what they hold), or `all`.
    /// What they set counts in your view; their own view of it is apart
    #[cfg(feature = "net")]
    Share {
        anchor: Named,
        who: String,
        #[arg(required = true)]
        commands: Vec<String>,
        /// For only so long, by each machine's clock: `90s`, `30m`, `12h`,
        /// `7d` or `2w`. Then it's gone, and what they passed on with it;
        /// what they set till then still counts
        #[arg(long = "for", value_name = "DURATION", value_parser = parse_lasting)]
        lasting: Option<u64>,
    },
    /// Take back what a user may do with your view of an anchor; and from
    /// those they passed it on to, unless someone else did too. Taking
    /// write away, what they set before still counts, and nothing after
    #[cfg(feature = "net")]
    Unshare {
        anchor: Named,
        who: String,
        #[arg(required = true)]
        commands: Vec<String>,
    },
    /// List who may read and write views of anchors, yours and those
    /// shared with you, or one anchor's
    #[cfg(feature = "net")]
    Shared { anchor: Option<Named> },
    /// Print a user's view of an anchor, by their peer ID, as an anchor of
    /// its own: what to show or mount (`ln -s /anchors/<view>` in the
    /// mount) to see what they've shared, or set it if they let you
    View { anchor: Named, owner: String },
}

#[derive(Subcommand, Debug)]
enum AttrCommand {
    /// List what's said of something: each attribute, and what it says
    Ls { what: Named },
    /// Print what an attribute says, whole, and nothing else: several, the
    /// latest first, if machines have said different things
    Get { name: String, what: Named },
    /// Say an attribute, in place of what it was, printing the claim
    Set { name: String, what: Named, value: String },
    /// Take an attribute away, printing the claim saying so
    Rm { name: String, what: Named },
}

#[derive(Subcommand, Debug)]
enum TagCommand {
    /// Tag blocks with a name, or with each of several (`music,live`),
    /// printing the claims tagging them: each block by its CID or a path of
    /// the soup (`./` before a name that could be a CID)
    Add {
        #[arg(value_name = "NAME[,NAME…]")]
        name: String,
        #[arg(required = true)]
        cids: Vec<Named>,
        /// The tag is the block this CID names, not a name
        #[arg(long = "cid")]
        by_cid: bool,
        /// Tag the anchor a mount point at each path names, which stays
        /// it, not what it is now
        #[arg(long)]
        anchor: bool,
    },
    /// Untag blocks of a name, or of each of several, printing the tombs
    /// which retract their claims
    Rm {
        #[arg(value_name = "NAME[,NAME…]")]
        name: String,
        #[arg(required = true)]
        cids: Vec<Named>,
        /// The tag is the block this CID names, not a name
        #[arg(long = "cid")]
        by_cid: bool,
        /// Untag the anchor a mount point at each path names
        #[arg(long)]
        anchor: bool,
    },
    /// List a block's tags, by its CID or a path of the soup
    Ls {
        cid: Named,
        /// The tags of the anchor a mount point at the path names
        #[arg(long)]
        anchor: bool,
    },
    /// List the blocks with a tag
    Find {
        name: String,
        /// The tag is the block this CID names, not a name
        #[arg(long = "cid")]
        by_cid: bool,
    },
}

#[derive(Subcommand, Debug)]
enum DagCommand {
    /// Import the blocks of CAR files (v1 or v2), like `ipfs dag import`.
    /// Use "-" for stdin.
    Import {
        #[arg(required = true)]
        paths: Vec<PathBuf>,
    },
    /// Print what a block says as dag-json, like `ipfs dag get`, or what's at
    /// a path from it. A link on the way is followed, and one at the end:
    /// only the blocks the path goes through are fetched. A path goes by what
    /// blocks are read as, so by names in a directory only `--as unixfs`
    Get {
        cid: Named,
        /// Names in maps and places in lists, as `Links/0/Name`
        #[arg(default_value = "")]
        path: String,
        /// What blocks are read as: `data`, each codec's data model, or
        /// `unixfs`, a file as its bytes and a directory as a map of its
        /// names, however they're kept
        #[arg(long = "as", default_value = "data")]
        lens: String,
    },
    /// Write the DAG under a CID to a `CARv1`, like `ipfs dag export`, which
    /// claims about it are left out of, unless they're asked for
    Export {
        cid: Named,
        /// With the claims about it after it, tags, keeps and so on, dissolved
        /// or not, with their signatures and what makes those count, and
        /// following anchors to what they are: the rest of what it is here.
        /// These say what you've kept and tagged, and signed with which keys
        #[arg(long)]
        claims: bool,
        /// With all that anchors have been, as far as it's here, not only
        /// what they are now
        #[arg(long, requires = "claims")]
        history: bool,
        /// With the user's root key, sealed with their passphrase, so a repo
        /// with no devices left can become the user again (`hk device
        /// restore`). Whoever has this file can try passphrases offline, as
        /// long as they like, so its passphrase is all that protects the user
        #[arg(long, requires = "claims")]
        sealed_root: bool,
        /// Where to write it [default: stdout]
        #[arg(short, long)]
        output: Option<PathBuf>,
    },
    /// Fetch whatever of the DAG under a CID isn't here from other members
    /// of the mesh, through the running node; and what they haven't got,
    /// from Amino, if the node's in it (`hk node run --amino`) and nothing
    /// here links to the CID, so asking says nothing of what's private
    /// here. What's fetched from Amino is given back to whoever there asks,
    /// and never announced
    #[cfg(feature = "net")]
    Fetch {
        cid: Named,
        /// Ask Amino even though something here links to it
        #[arg(long)]
        amino: bool,
        /// Keep what's fetched from Amino to oneself: answered there as
        /// missing, as what's private is
        #[arg(long)]
        private: bool,
    },
    /// Say how safe the DAG under a CID is: of its blocks, how many failures
    /// it would take to lose the least safe, which are short of what their
    /// keeps say, and which one failure loses, and of what. Following
    /// anchors and keeps as keeping does, and walking nothing that isn't here
    Health {
        cid: Named,
        #[command(flatten)]
        ask: AskArgs,
    },
}

#[derive(Subcommand, Debug)]
enum GitCommand {
    /// Import every object of a git repository, loose or packed, as a
    /// `git-raw` block named by its git SHA-1, keeping what its refs name.
    /// Prints each ref's CID and name
    Import {
        /// The repository: a working tree, its `.git`, or a bare one
        #[arg(default_value = ".", value_name = "REPOSITORY")]
        git: PathBuf,
        /// Don't keep what the refs name
        #[arg(long)]
        no_keep: bool,
    },
}

#[derive(Subcommand, Debug)]
enum RepoCommand {
    /// How many blocks each volume holds, in each form, and each database's
    /// bytes on disk and free pages
    Stat,
    /// List what nothing keeps, which is collected in time: each thing with
    /// when it was condemned, in seconds since the epoch, or `-` if it isn't
    /// yet, and the paths in the soup it's had, a line for each. It may go
    /// once it's been condemned for `ttl`, a week unless set, and no member
    /// keeps it; `hk keep add` holds on to it
    Trash,
    /// Rebuild the block index from the stores
    Reindex,
    /// Give each database's free pages back to the filesystem. Prints each
    /// one's volume, bytes before, bytes after, and what became of it
    Compact {
        /// Only say what would be done: bytes after are the most it'd have
        #[arg(long)]
        dry_run: bool,
        /// Compact even a database big enough that writers might give up
        /// waiting for it; for when nothing else is writing to it
        #[arg(long)]
        long: bool,
    },
}

/// Print a line to stdout, like `println!`, except that a reader which has
/// stopped reading (`hk ls | head`) isn't an error: the command carries on
/// and finishes what it was doing, just without saying so.
macro_rules! out {
    ($($arg:tt)*) => { say(format_args!($($arg)*)) };
}

/// The first failure writing to stdout other than a closed pipe, such as a
/// full disk, which the command fails with once it's done
static UNSAID: std::sync::OnceLock<io::Error> = std::sync::OnceLock::new();

fn say(line: std::fmt::Arguments) {
    let mut stdout = io::stdout().lock();
    if let Err(e) = stdout.write_fmt(line).and_then(|()| stdout.write_all(b"\n"))
        && e.kind() != io::ErrorKind::BrokenPipe
    {
        let _ = UNSAID.set(e);
    }
}

/// Whether listings are for someone to read, at a terminal and without
/// `--full`, so shorten what they can.
static BRIEF: std::sync::OnceLock<bool> = std::sync::OnceLock::new();

/// A CID in a listing: its short name if it's for someone to read. What a
/// command's whole answer is, as a new anchor, is said in full, as it may
/// be taken elsewhere.
fn brief(cid: &Link) -> String {
    if BRIEF.get() == Some(&true) { Short(cid).to_string() } else { cid.to_string() }
}

/// A time in a listing, in seconds since the epoch, or how long ago that
/// was if it's for someone to read.
fn when(at: i64) -> String {
    if BRIEF.get() == Some(&true) { health::ago(at, health::now()) } else { at.to_string() }
}

/// The build's version, and the version of the repo database it makes,
/// which a repo made by a later build may be past.
static VERSION: std::sync::LazyLock<String> = std::sync::LazyLock::new(|| format!("{} (schema {})", env!("CARGO_PKG_VERSION"), holokeep::store::SCHEMA));

fn main() {
    let matches = Args::command().version(VERSION.as_str()).get_matches();
    let args = Args::from_arg_matches(&matches).unwrap_or_else(|e| e.exit());
    let result = run(args).and_then(|()| {
        UNSAID.get().map_or(Ok(()), |e| Err(anyhow::anyhow!("writing to stdout: {e}")))
    });
    if let Err(e) = result {
        // Streaming into a closed pipe (`hk cat big | head`) ends quietly
        if e.chain().any(|cause| cause.downcast_ref::<io::Error>().is_some_and(|e| e.kind() == io::ErrorKind::BrokenPipe)) {
            return;
        }
        eprintln!("Error: {e:#}");
        std::process::exit(1);
    }
    if let Some(&ended) = ENDED.get() {
        std::process::exit(ended);
    }
}

/// What `hk node version` says: this build, then each node and mount
/// running for the repo, and which build it runs.
#[cfg(feature = "net")]
fn running(repo: &Path) {
    use holokeep::running::{Build, Role};
    out!("this\t{}", VERSION.as_str());
    let home = std::env::var_os("HOME").map(PathBuf::from);
    let found = holokeep::running::for_repo(repo, home.as_deref());
    if !found.iter().any(|running| running.role == Role::Node) {
        out!("node\tnot running");
    }
    let now = holokeep::health::now();
    for running in found {
        let role = role_shown(&running.role);
        let started = running.started.map_or_else(|| "started when, unknown".to_owned(), |at| format!("started {}", holokeep::health::ago(at, now)));
        let build = match &running.build {
            Build::This => "this build".to_owned(),
            Build::Replaced => "a build replaced since it started: restart it".to_owned(),
            Build::Other(path) => format!("another build, {}", path.display()),
        };
        out!("{role}\tpid {}\t{started}\t{build}", running.pid);
    }
}

/// What a process found running is, as it's shown.
#[cfg(feature = "net")]
fn role_shown(role: &holokeep::running::Role) -> String {
    use holokeep::running::Role;
    match role {
        Role::Node => "node".to_owned(),
        Role::Mount(args) => format!("mount {}", args.join(" ")),
        Role::Command(args) => format!("hk {}", args.join(" ")),
    }
}

/// `hk node activity`: what the repo's node, mounts and commands are doing.
#[cfg(feature = "net")]
fn activity(repo: &Path) {
    use holokeep::doing;
    /// How many of a process's open files are shown.
    const OPEN: usize = 8;
    let home = std::env::var_os("HOME").map(PathBuf::from);
    let found = holokeep::running::for_repo(repo, home.as_deref());
    let who = |pid: u32| found.iter().find(|running| running.pid == pid).map_or_else(|| format!("pid {pid}"), |running| format!("{} (pid {pid})", role_shown(&running.role)));
    match doing::locks(&repo.join("blocks.db")) {
        Some(locks) => {
            out!("database\t{}", locks.writer.map_or_else(|| "no one's writing to it".to_owned(), |pid| format!("written to by {}", who(pid))));
            if let Some(pid) = locks.checkpointer {
                out!("checkpoint\tby {}", who(pid));
            }
        },
        None => out!("database\tnot open"),
    }
    if let Ok(wal) = std::fs::metadata(repo.join("blocks.db-wal")) {
        out!("wal\t{}, not yet copied into the database", health::bytes(wal.len()));
    }
    let pids: Vec<u32> = found.iter().map(|running| running.pid).collect();
    let seen = doing::look(&pids, repo, std::time::Duration::from_secs(1));
    let now = doing::now_millis();
    for running in &found {
        let Some(seen) = seen.get(&running.pid) else {
            continue;
        };
        out!("");
        out!("{}\tpid {}\tcpu {}%\treading {}/s\twriting {}/s", role_shown(&running.role), running.pid, seen.cpu, health::bytes(seen.read), health::bytes(seen.written));
        out!("threads\t{}", threads_shown(&seen.threads));
        if let Some(told) = doing::told(repo, running.pid, running.started) {
            for (since, what) in &told.doing {
                out!("doing\t{what}, for {}", doing::lasting(now.saturating_sub(*since)));
            }
            for (times, last, what) in &told.waited {
                out!("waited\t{what}: the database busy {times} times, last {} ago", doing::lasting(now.saturating_sub(*last)));
            }
        }
        for path in seen.open.iter().take(OPEN) {
            out!("open\t{}", path.display());
        }
        if seen.open.len() > OPEN {
            out!("open\tand {} more", seen.open.len().saturating_sub(OPEN));
        }
    }
}

/// A process's threads, as how many are in each state: those waiting on
/// the disk, with what in the kernel they wait in.
#[cfg(feature = "net")]
fn threads_shown(threads: &[holokeep::doing::Thread]) -> String {
    let mut states: std::collections::BTreeMap<String, usize> = std::collections::BTreeMap::new();
    for thread in threads {
        let state = match thread.state {
            'R' => "running".to_owned(),
            'S' | 'I' => "waiting".to_owned(),
            'D' if thread.wchan.is_empty() => "waiting on the disk".to_owned(),
            'D' => format!("waiting on the disk, in {}", thread.wchan),
            'T' | 't' => "stopped".to_owned(),
            'Z' => "gone".to_owned(),
            other => format!("in state {other}"),
        };
        let n = states.entry(state).or_default();
        *n = n.saturating_add(1);
    }
    let each: Vec<String> = states.into_iter().map(|(state, n)| format!("{n} {state}")).collect();
    format!("{}: {}", threads.len(), each.join(", "))
}

fn repo_dir(repo: Option<PathBuf>) -> anyhow::Result<PathBuf> {
    match repo {
        Some(dir) => Ok(dir),
        None => Ok(PathBuf::from(std::env::var_os("HOME").context("no HOME, so use --repo")?).join(".holokeep")),
    }
}

/// Fetch what isn't here of a DAG about to be read, if the node's running
/// to fetch it. What can't be is reported by the reading.
// Without the mesh there's nothing to fetch through
#[cfg_attr(not(feature = "net"), allow(clippy::unnecessary_wraps, clippy::missing_const_for_fn))]
fn fetch_first(repo: Option<&PathBuf>, cid: &Link) -> anyhow::Result<()> {
    #[cfg(feature = "net")]
    {
        let dir = repo_dir(repo.cloned())?;
        let place = holokeep::net::mesh::Place::main(&dir);
        if let Some((_, missing)) = holokeep::net::daemon::fetch(&place, cid)?
            && !missing.is_empty()
        {
            // Amino's asked only for what nothing here links to: what it
            // links to may be private, and asking would tell
            let foreign = open_repo(Some(dir)).is_ok_and(|repo| may_ask_amino(&repo, cid));
            match foreign.then(|| holokeep::net::daemon::amino_fetch(&place, std::slice::from_ref(cid), true, true)) {
                Some(Ok(Some((_, missing)))) if missing.is_empty() => {},
                Some(Ok(Some((_, missing)))) => eprintln!("warning: {} blocks aren't here, on any connected member, or on Amino", missing.len()),
                _ => eprintln!("warning: {} blocks aren't here or on any connected member", missing.len()),
            }
        }
    }
    #[cfg(not(feature = "net"))]
    let _ = (repo, cid);
    Ok(())
}

/// Whether Amino may be asked for a CID without being told it's asked: if
/// it's public, or nothing here links to it, so it's no part of what's
/// private here, as a CID from elsewhere isn't.
#[cfg(feature = "net")]
fn may_ask_amino(repo: &Catalog, cid: &Link) -> bool {
    use holokeep::store::RefIndex as _;
    repo.is_public(cid).unwrap_or(false) || repo.backrefs(cid.multihash()).is_ok_and(|backrefs| backrefs.is_empty())
}

/// Have a repo fetch blocks it wants through its running node, if there is one.
fn fetch_through_node(repo: &mut Catalog, dir: &Path) {
    if let Some(through) = node_fetcher(dir) {
        repo.fetch_through(through);
    }
}

/// What fetches blocks through the running node, if there is one.
#[cfg(feature = "net")]
#[allow(clippy::unnecessary_wraps, reason = "none without the feature")]
fn node_fetcher(dir: &Path) -> Option<holokeep::store::Fetcher> {
    use holokeep::net::{daemon, mesh::Place};
    let place = Place::main(dir);
    Some(std::sync::Arc::new(move |cids: &[Link]| daemon::fetch_blocks(&place, cids).is_ok_and(|fetched| fetched.is_some())))
}

#[cfg(not(feature = "net"))]
#[allow(clippy::missing_const_for_fn)]
fn node_fetcher(_: &Path) -> Option<holokeep::store::Fetcher> { None }

/// What a job's run through: the running node, if there is one.
#[cfg(feature = "net")]
#[allow(clippy::unnecessary_wraps, reason = "none without the feature")]
fn node_through(dir: &Path) -> Option<holokeep::job::Through> { Some(holokeep::net::daemon::through(&holokeep::net::mesh::Place::main(dir))) }

#[cfg(not(feature = "net"))]
#[allow(clippy::missing_const_for_fn)]
fn node_through(_: &Path) -> Option<holokeep::job::Through> { None }

/// The repo, having fetched what's under a CID through its running node,
/// if there is one, and made sure it's this account's to read. A whole
/// file's CID, which isn't a block, is the layout it's said to be the
/// same as (see `export::Fetch::same_file`), which is what's fetched,
/// whether here or members say so, and must be this account's: knowing a
/// file's whole CID isn't reading it.
fn fetched(repo: Option<PathBuf>, cid: &Link) -> anyhow::Result<Catalog> {
    fetch_first(repo.as_ref(), cid)?;
    let repo = open_repo(repo)?;
    let layout = export::Fetch::same_file(&repo, cid)?.unwrap_or_else(|| cid.clone());
    in_repo(&repo, &layout)?;
    Ok(repo)
}

/// What `hk cat` or `hk get` is to read.
enum ReadAt {
    Block(Link),
    /// What's in a file, through a view, and the name asked for
    View(Box<holokeep::fs::InView>, PathBuf),
}

/// What's named, and the repo to read it from: a block, with all under it
/// fetched, or what's through a view at a path, whose file is fetched only
/// as it's read.
fn read_at(repo: Option<PathBuf>, named: Named) -> anyhow::Result<(Catalog, ReadAt)> {
    let cid = match named {
        Named::Cid(cid) => cid,
        Named::Path(path) => {
            let dir = repo_dir(repo.clone())?;
            let mut catalog = open_repo(Some(dir.clone()))?;
            fetch_through_node(&mut catalog, &dir);
            commit_whats_written(&dir, &catalog);
            let path = holokeep::fs::soup_path(&path);
            if let Some(view) = holokeep::fs::in_view(&catalog, &path)? {
                let name = path.file_name().map(PathBuf::from).unwrap_or_default();
                return Ok((catalog, ReadAt::View(Box::new(view), name)));
            }
            Named::Path(path).block_in(&catalog)?
        },
    };
    Ok((fetched(repo, &cid)?, ReadAt::Block(cid)))
}

/// Refuse a block another of the host's accounts has here, but this one
/// doesn't: it's as good as not here.
fn in_repo(repo: &Catalog, cid: &Link) -> anyhow::Result<()> {
    anyhow::ensure!(repo.visible(cid.multihash())?, "block {cid} not found");
    Ok(())
}

/// Whether the repo is another of the host's users', so this one's to ask
/// its running node to act for it, rather than open it.
fn foreign(dir: &Path) -> bool {
    use std::os::unix::fs::MetadataExt as _;
    let me = rustix::process::getuid().as_raw();
    me != 0 && std::fs::metadata(dir.join("blocks.db")).is_ok_and(|meta| meta.uid() != me)
}

/// Ask the running node of a repo another user owns to act for this one,
/// printing what it answers.
#[cfg(feature = "net")]
fn as_account(dir: &Path, words: &[String]) -> anyhow::Result<()> {
    anyhow::ensure!(!words.iter().any(|word| word.contains(['\t', '\n'])), "what an account asks can't have tabs or newlines in it");
    let lines = holokeep::net::daemon::ask(&holokeep::net::mesh::Place::main(dir), &format!("as\t{}", words.join("\t")))?
        .context("this repo is another user's, and its node isn't running to act for you: its owner can `hk node run --shared`")?;
    for line in lines {
        if let Some(error) = line.strip_prefix("error: ") {
            anyhow::bail!("{error}");
        }
        out!("{line}");
    }
    Ok(())
}

#[cfg(not(feature = "net"))]
fn as_account(_: &Path, _: &[String]) -> anyhow::Result<()> {
    anyhow::bail!("this repo is another user's, and this hk has no node to ask to act for you")
}

/// `hk tag`, in a repo of one's own, or one another user owns.
fn tag_here_or_there(repo: Option<PathBuf>, command: TagCommand) -> anyhow::Result<()> {
    let dir = repo_dir(repo)?;
    if foreign(&dir) {
        return as_account(&dir, &tag_words(command, &|named, anchors| named_blocks(named, Some(&dir), anchors))?);
    }
    tag(open_repo(Some(dir))?, command)
}

/// `hk keep`, in a repo of one's own, or one another user owns.
fn keep_here_or_there(repo: Option<PathBuf>, command: KeepCommand) -> anyhow::Result<()> {
    let dir = repo_dir(repo)?;
    if foreign(&dir) {
        if let KeepCommand::Add { copies, on, .. } = &command {
            anyhow::ensure!(copies.is_none(), "this repo is another user's: how many copies to keep is its owner's to say");
            anyhow::ensure!(on.is_empty(), "this repo is another user's: where to pin what it keeps is its owner's to say");
        }
        let fetching = matches!(command, KeepCommand::Add { .. });
        let words = keep_words(command, &|named, anchors| named_blocks(named, Some(&dir), anchors))?;
        if fetching {
            for cid in words.iter().filter_map(|word| word.parse::<Link>().ok()) {
                fetch_first(Some(&dir), &cid)?;
            }
        }
        return as_account(&dir, &words);
    }
    keep(Some(&dir), open_repo(Some(dir.clone()))?, command)
}

fn protect(dir: &Path, command: ProtectCommand) -> anyhow::Result<()> {
    use holokeep::vault;
    let me = rustix::process::getuid().as_raw();
    match command {
        ProtectCommand::Id => out!("{}", holokeep::keys::peer_id(&vault::Vault::open(dir, me)?.key().id())),
        ProtectCommand::Add { cid } => {
            let mut repo = Catalog::open_repo(dir)?;
            out!("{}", vault::protect(&mut repo, dir, &cid)?);
            seal_vault(&mut repo, dir)?;
        },
        ProtectCommand::Soup => {
            let mut repo = Catalog::open_repo(dir)?;
            let root = repo.root_anchor()?.context("this account has no root anchor yet")?;
            let value = repo.anchor_value(&root)?.with_context(|| format!("the root anchor, {root}, is nothing yet"))?;
            fetch_first(Some(&dir.to_path_buf()), &value)?;
            let vault = vault::Vault::open(dir, me)?;
            let publications = holokeep::cap::publish_mounted(&mut repo, &vault, &root, &value)?;
            seal_vault(&mut repo, dir)?;
            eprintln!("protected the root anchor and {} anchors mounted in it: no one but this account reads them, and the node keeps them current", publications.len().saturating_sub(1));
            out!("{root}");
        },
        ProtectCommand::Recover => {
            let mut repo = Catalog::open_repo(dir)?;
            let vault = vault::Vault::open(dir, me)?;
            #[cfg(feature = "net")]
            for cid in holokeep::cap::vault_keeps(&mut repo, &vault)? {
                fetch_protected(dir, me, &cid)?;
            }
            let recovered = holokeep::cap::recover(&mut repo, &vault)?;
            for recovered in &recovered {
                let outcome = match recovered.outcome {
                    holokeep::cap::Recovery::Set => "set",
                    holokeep::cap::Recovery::Already => "already",
                    holokeep::cap::Recovery::Otherwise => "otherwise here: left be",
                };
                out!("{}\t{}\t{outcome}", brief(&recovered.anchor), brief(&recovered.value));
            }
            anyhow::ensure!(!recovered.is_empty(), "the vault publishes nothing here: is it recovered, and are its friends' nodes reachable?");
        },
        ProtectCommand::Ls => {
            let mut repo = Catalog::open_repo(dir)?;
            for (manifest, root) in vault::list(&mut repo, dir)? {
                out!("{manifest}\t{root}");
            }
        },
        ProtectCommand::Restore { manifest } => {
            #[cfg(feature = "net")]
            fetch_protected(dir, me, &manifest)?;
            let mut repo = Catalog::open_repo(dir)?;
            let (root, blocks) = vault::restore(&mut repo, dir, &manifest)?;
            eprintln!("restored {blocks} blocks");
            out!("{root}");
        },
    }
    Ok(())
}

/// Fetch a DAG of the vault's that isn't all here through its protected
/// meshes, the first that has it all.
#[cfg(feature = "net")]
fn fetch_protected(dir: &Path, me: u32, cid: &Link) -> anyhow::Result<()> {
    use holokeep::net::{daemon, mesh};
    let uid = holokeep::vault::vault_of(me);
    for (name, _) in daemon::members(&mesh::Place::main(dir))?.meshes()?.into_iter().filter(|&(_, account)| account == uid) {
        if let Some((_, missing)) = daemon::fetch(&mesh::Place::new(dir, &name), cid)?
            && missing.is_empty()
        {
            break;
        }
    }
    Ok(())
}

/// Seal the vault with the user's passphrase, if it isn't yet, to go where
/// it does, so the passphrase alone recovers it.
fn seal_vault(repo: &mut Catalog, dir: &Path) -> anyhow::Result<()> {
    if holokeep::vault::is_sealed(repo, dir)? {
        return Ok(());
    }
    let passphrase = if repo.user()?.is_some() {
        let passphrase = passphrase(false)?;
        repo.root(passphrase.as_bytes()).context("the vault is sealed with the user's passphrase")?;
        passphrase
    } else {
        passphrase(true)?
    };
    holokeep::vault::seal(repo, dir, passphrase.as_bytes(), holokeep::keys::Cost::RECOMMENDED)?;
    eprintln!("sealed the vault with the passphrase: friends holding it hold what it takes to recover it");
    Ok(())
}

fn whoami(repo: Option<PathBuf>) -> anyhow::Result<()> {
    let dir = repo_dir(repo)?;
    if foreign(&dir) {
        return as_account(&dir, &["whoami".to_owned()]);
    }
    for line in holokeep::account::answer(&mut open_repo(Some(dir))?, "whoami") {
        out!("{line}");
    }
    Ok(())
}

/// What `hk account ls` says: a line for each of the repo's accounts.
fn accounts(dir: &Path) -> anyhow::Result<()> {
    use std::os::unix::fs::MetadataExt as _;
    let owner = std::fs::metadata(dir.join("blocks.db")).map(|meta| meta.uid()).with_context(|| format!("no repo at {}", dir.display()))?;
    let passwd = holokeep::runas::Passwd::host();
    let name = |uid: u32| passwd.name(uid).map_or_else(|| format!("uid {uid}"), str::to_owned);
    let meshes = meshes_by_account(dir, owner)?;
    let mut repo = open_repo(Some(dir.to_path_buf()))?;
    let accounts = repo.claims().context("the repo has no claims")?.accounts()?;
    out!("uid\twhat\tdevice\tuser\tmeshes\tkeeps\tused");
    for account in accounts {
        let in_meshes = meshes.get(&account.uid).map_or(&[][..], Vec::as_slice);
        let what = match holokeep::vault::vault_owner(account.uid) {
            _ if account.uid == owner => format!("{}, the repo's owner", name(account.uid)),
            Some(uid) => format!("{}'s vault", name(uid)),
            None if in_meshes.iter().any(|&(_, protected)| protected) => "a friend's vault, held here".to_owned(),
            None => passwd.name(account.uid).map_or_else(|| "served for someone not on this host".to_owned(), |name| format!("{name}, served")),
        };
        let key = |key: Option<&Link>| key.map_or_else(|| "-".to_owned(), holokeep::keys::peer_id);
        let (keeps, used) = repo.viewing(account.uid, |repo| -> anyhow::Result<(usize, u64)> {
            Ok((repo.claims().map(holokeep::store::ClaimStore::keeps).transpose()?.map_or(0, |keeps| keeps.len()), repo.used()?))
        })??;
        let meshes = if in_meshes.is_empty() { "-".to_owned() } else { in_meshes.iter().map(|(name, _)| name.as_str()).collect::<Vec<_>>().join(",") };
        out!("{}\t{what}\t{}\t{}\t{meshes}\t{keeps}\t{}", account.uid, key(account.device.as_ref()), key(account.user.as_ref()), holokeep::health::bytes(used));
    }
    Ok(())
}

/// What `hk account as` says: who a user acts as here, or each user this
/// machine knows of, by its accounts and config.
fn runs_as(dir: &Path, user: Option<&str>) -> anyhow::Result<()> {
    use holokeep::runas::Why;
    let repo = open_repo(Some(dir.to_path_buf()))?;
    let passwd = holokeep::runas::Passwd::host();
    let users: Vec<Link> = if let Some(user) = user {
        vec![holokeep::keys::user_from_peer_id(user).context("not a user's peer ID")?]
    } else {
        let accounts = repo.claims().context("the repo has no claims")?.accounts()?;
        let said = holokeep::config::Config::load(dir)?.user;
        let mut users: Vec<Link> = accounts.into_iter().filter_map(|account| account.user.or(account.device)).chain(said.iter().filter_map(|entry| holokeep::keys::user_from_peer_id(&entry.key))).collect();
        users.sort_by_key(holokeep::keys::peer_id);
        users.dedup();
        users
    };
    for user in users {
        let runs = holokeep::runas::here(dir, &repo, &user)?;
        let why = match runs.why {
            Why::Said => "config.toml says".to_owned(),
            Why::Account => "its account here".to_owned(),
            Why::Unknown => "nobody: no account here as one of the host's users, nor config".to_owned(),
            Why::Several(uids) => format!("nobody: accounts as several of the host's users ({}), so say which in config.toml", uids.iter().map(ToString::to_string).collect::<Vec<_>>().join(", ")),
            Why::Root => "nobody: root only by config.toml in a repo root owns".to_owned(),
            Why::NoSuchUser(said) => format!("nobody: config.toml says {said:?}, no user of this host"),
        };
        out!("{}\t{} ({})\t{why}", holokeep::keys::peer_id(&user), passwd.name(runs.uid).unwrap_or("?"), runs.uid);
    }
    Ok(())
}

/// The meshes an account is in, and whether each is protected.
type InMeshes = std::collections::HashMap<u32, Vec<(String, bool)>>;

/// The meshes each account is in, by uid: the main one is the owner's,
/// and serves any others it's said to; each other mesh is one account's,
/// a protected one a friend's vault's.
#[cfg(feature = "net")]
fn meshes_by_account(dir: &Path, owner: u32) -> anyhow::Result<InMeshes> {
    use holokeep::net::{daemon, mesh};
    let mut meshes = InMeshes::new();
    let members = daemon::members(&mesh::Place::main(dir))?;
    if mesh::swarm_key(dir)?.is_some() {
        meshes.entry(owner).or_default().push((mesh::MAIN.to_owned(), false));
        for uid in members.others()? {
            meshes.entry(uid).or_default().push((mesh::MAIN.to_owned(), false));
        }
    }
    for (name, uid) in members.meshes()? {
        let protected = daemon::members(&mesh::Place::new(dir, &name))?.protected()?.is_some();
        meshes.entry(uid).or_default().push((name, protected));
    }
    Ok(meshes)
}

#[cfg(not(feature = "net"))]
#[allow(clippy::unnecessary_wraps, reason = "as the build with meshes, which can fail to read them")]
fn meshes_by_account(_: &Path, _: u32) -> anyhow::Result<InMeshes> {
    Ok(InMeshes::new())
}

/// How what's named on the command line is found, before it's passed on
/// to a node as words: the blocks, or the anchors if asked (`Named`).
type Resolve<'a> = &'a dyn Fn(Vec<Named>, bool) -> anyhow::Result<Vec<Link>>;

fn tag_words(command: TagCommand, resolve: Resolve) -> anyhow::Result<Vec<String>> {
    let cids = |cids: Vec<Named>, anchor: bool| -> anyhow::Result<Vec<String>> { Ok(resolve(cids, anchor)?.into_iter().map(|cid| cid.to_string()).collect()) };
    let flag = |by_cid: bool| by_cid.then(|| "--cid".to_owned());
    Ok(match command {
        TagCommand::Add { name, cids: list, by_cid, anchor } => ["tag".to_owned(), "add".to_owned()].into_iter().chain(flag(by_cid)).chain([name]).chain(cids(list, anchor)?).collect(),
        TagCommand::Rm { name, cids: list, by_cid, anchor } => ["tag".to_owned(), "rm".to_owned()].into_iter().chain(flag(by_cid)).chain([name]).chain(cids(list, anchor)?).collect(),
        TagCommand::Ls { cid, anchor } => ["tag".to_owned(), "ls".to_owned()].into_iter().chain(cids(vec![cid], anchor)?).collect(),
        TagCommand::Find { name, by_cid } => ["tag".to_owned(), "find".to_owned()].into_iter().chain(flag(by_cid)).chain([name]).collect(),
    })
}

fn keep_words(command: KeepCommand, resolve: Resolve) -> anyhow::Result<Vec<String>> {
    let cids = |cids: Vec<Named>| -> anyhow::Result<Vec<String>> { Ok(resolve(cids, false)?.into_iter().map(|cid| cid.to_string()).collect()) };
    Ok(match command {
        KeepCommand::Add { cids: list, copies, on: _ } => ["keep", "add"]
            .into_iter()
            .map(str::to_owned)
            .chain(copies.map(|copies| format!("--copies={copies}")))
            .chain(cids(list)?)
            .collect(),
        KeepCommand::Rm { cids: list } => ["keep".to_owned(), "rm".to_owned()].into_iter().chain(cids(list)?).collect(),
        KeepCommand::Ls => vec!["keep".to_owned(), "ls".to_owned()],
    })
}

fn open_repo(repo: Option<PathBuf>) -> anyhow::Result<Catalog> {
    let dir = repo_dir(repo)?;
    Catalog::open_repo(&dir).with_context(|| format!("opening repo {}", dir.display()))
}

/// What `hk add` imports with. A chunker that's a program is had from
/// `repo`, where there is one.
fn importer(chunker: &str, max_file_links: usize, hidden: bool, repo: Option<&Catalog>) -> anyhow::Result<Importer> {
    let (chunk_size, cut) = match ChunkerType::parse(chunker) {
        Some(ChunkerType::Size(chunk_size)) => (chunk_size, holokeep::import::Programs::default()),
        Some(ChunkerType::Rabin { .. }) => anyhow::bail!("unsupported chunker {chunker:?}: for cuts by what's in a file, there's `fastcdc`"),
        None => {
            let repo = repo.context("a chunker that's a program is used by `hk add` in a repo of your own, and nowhere else yet")?;
            let program = holokeep::fs::chunker_named(repo, chunker)?
                .with_context(|| format!("no chunker {chunker:?}: it's size-[bytes], or a program in the soup's chunkers/, or one by its CID"))?;
            (holokeep::import::CHUNK_SIZE, holokeep::import::Programs::cutting(program))
        },
    };
    if chunk_size == 0 || max_file_links < 2 {
        anyhow::bail!("chunk size must be positive and max-file-links at least 2");
    }
    Ok(Importer {
        chunk_size,
        layout: BalancedLayout { width: max_file_links },
        hidden,
        programs: cut,
        ..Importer::default()
    })
}

/// Make a directory a thin client, of the member a client's ticket is from.
#[cfg(feature = "net")]
fn thin_join(place: &holokeep::net::mesh::Place, ticket: &str) -> anyhow::Result<()> {
    anyhow::ensure!(place.is_main(), "clients are of the main mesh");
    let ticket = holokeep::net::thin::join(&place.repo, ticket)?;
    let (user, visiting) = ticket.user.as_ref().map_or_else(|| (String::new(), true), |(user, blocks)| (holokeep::keys::peer_id(user), blocks.is_empty()));
    if visiting {
        eprintln!("visiting {} now, to read what user {user} shares with this key: `hk anchor shared` with --repo {} lists it", ticket.inviter, place.repo.display());
    } else {
        eprintln!("a thin client of {} now, as a device of user {user}: hk commands with --repo {} ask it", ticket.inviter, place.repo.display());
    }
    Ok(())
}

/// A thin client's commands, each asking its member: those which need no
/// repo of their own.
#[cfg(feature = "net")]
fn thin(dir: &Path, command: Command) -> anyhow::Result<()> {
    use holokeep::net::thin::{Blocking, Sink};
    let connect = || Blocking::connect(dir).context("reaching the member");
    let ask = |client: &Blocking, words: &[&str]| -> anyhow::Result<()> {
        for line in client.ask(words.iter().map(|word| (*word).to_owned()).collect())? {
            out!("{line}");
        }
        Ok(())
    };
    match command {
        Command::Node(NodeArgs { mesh, command: NodeCommand::Id { account: None } }) if mesh == holokeep::net::mesh::MAIN => {
            out!("{}", holokeep::net::mesh::node_key(dir)?.public().to_peer_id());
        },
        Command::Node(NodeArgs { mesh, command: NodeCommand::Join { ticket, thin: true, .. } }) => thin_join(&holokeep::net::mesh::Place::new(dir, &mesh), &ticket)?,
        Command::Whoami => {
            let client = connect()?;
            out!("member\t{}", client.member());
            ask(&client, &["whoami"])?;
        },
        Command::Add { copies: Some(_), only_hash: false, .. } | Command::Keep(KeepCommand::Add { copies: Some(_), .. }) => anyhow::bail!("how many copies to keep is the member's to say"),
        Command::Add { path, only_hash, hidden, quiet, chunker, max_file_links, nocopy: false, no_keep, .. } => {
            let importer = importer(&chunker, max_file_links, hidden, None)?;
            if only_hash {
                return add(&importer, &path, quiet, &mut NullSink).map(drop);
            }
            let client = connect()?;
            let mut sink = Sink::new(&client);
            let added = add(&importer, &path, quiet, &mut sink)?;
            sink.finish()?;
            // A visitor keeps nothing: what it sets is the owner's to keep
            if !no_keep && !client.is_visitor() {
                client.ask(vec!["keep".to_owned(), "add".to_owned(), added.root.to_string()])?;
            }
            if !client.is_visitor() {
                ask_said(&added, &mut |words| client.ask(words).map(drop).map_err(anyhow::Error::from))?;
            }
        },
        Command::Cat { cid } => {
            let cid = cid.cid()?;
            let mut out = io::BufWriter::new(io::stdout().lock());
            export::cat(&connect()?, &cid, &mut out)?;
            out.flush()?;
        },
        Command::Get { cid, output } => {
            let cid = cid.cid()?;
            let dest = output.unwrap_or_else(|| PathBuf::from(cid.to_string()));
            export::get(&connect()?, &cid, &dest).with_context(|| format!("writing {}", dest.display()))?;
        },
        Command::Block(BlockCommand::Get { cid }) => {
            let cid = cid.cid()?;
            let block = connect()?.get(std::slice::from_ref(&cid))?.into_iter().next().with_context(|| format!("block {cid} not found"))?;
            io::stdout().lock().write_all(block.data())?;
        },
        Command::Keep(command) => ask(&connect()?, &keep_words(command, &by_cid)?.iter().map(String::as_str).collect::<Vec<_>>())?,
        Command::Tag(command) => ask(&connect()?, &tag_words(command, &by_cid)?.iter().map(String::as_str).collect::<Vec<_>>())?,
        Command::Anchor(AnchorCommand::Shared { anchor: None }) => ask(&connect()?, &["shared"])?,
        Command::Anchor(AnchorCommand::New) => ask(&connect()?, &["anchor", "new"])?,
        Command::Anchor(AnchorCommand::Root) => ask(&connect()?, &["anchor", "root"])?,
        Command::Anchor(AnchorCommand::Show { anchor }) => ask(&connect()?, &["anchor", "show", &anchor.cid()?.to_string()])?,
        // A visitor passes on what it may as itself
        Command::Anchor(AnchorCommand::Share { anchor, who, commands, lasting }) if holokeep::net::thin::visitor_ticket(dir)?.is_some() => {
            out!("{}", connect()?.share_own(&anchor.cid()?, &user_named(&who)?, &anchor_commands(&commands)?, &[], ending(lasting))?);
        },
        Command::Anchor(AnchorCommand::Unshare { anchor, who, commands }) if holokeep::net::thin::visitor_ticket(dir)?.is_some() => {
            out!("{}", connect()?.share_own(&anchor.cid()?, &user_named(&who)?, &[], &anchor_commands(&commands)?, None)?);
        },
        Command::Node(NodeArgs { command: NodeCommand::Invite { visitor: true, .. }, .. }) if holokeep::net::thin::visitor_ticket(dir)?.is_some() => {
            out!("{}", holokeep::net::thin::visitor_ticket(dir)?.unwrap_or_default());
            eprintln!("note: it's this visitor's own ticket, naming no one: it lets in whoever the owner's shares, and those passed on, say may read");
        },
        Command::Anchor(AnchorCommand::Set { anchor, cid, lazy }) => {
            let (anchor, cid) = (anchor.cid()?, cid.cid()?);
            let client = connect()?;
            if client.is_visitor() {
                out!("{}", client.set_own(&anchor, &cid)?);
                return Ok(());
            }
            let (anchor, cid) = (anchor.to_string(), cid.to_string());
            ask(&client, &if lazy { vec!["anchor", "set", "--lazy", &anchor, &cid] } else { vec!["anchor", "set", &anchor, &cid] })?;
        },
        _ => anyhow::bail!("this is a thin client, with no repo: it reads, adds, keeps, tags and sets anchors through its member, and no more"),
    }
    Ok(())
}

/// Reading and adding in a repo another of the host's users owns, through
/// its daemon, as this one's account: this process reads and writes the
/// files, as this user, and the daemon only blocks (see
/// `holokeep::net::local`).
#[cfg(feature = "net")]
fn through_owner(dir: &Path, command: Command) -> anyhow::Result<()> {
    use holokeep::net::local::Local;
    use holokeep::net::thin::Sink;
    let local = Local::new(holokeep::net::mesh::Place::main(dir));
    let fetched = |cid: &Link| -> anyhow::Result<()> {
        local.fetch_dag(cid)?;
        anyhow::ensure!(!local.get(std::slice::from_ref(cid))?.is_empty(), "block {cid} not found");
        Ok(())
    };
    match command {
        Command::Add { nocopy: true, .. } => anyhow::bail!("this repo is another user's: --nocopy would have its node read your files later, as its owner"),
        Command::Add { copies: Some(_), only_hash: false, .. } => anyhow::bail!("this repo is another user's: how many copies to keep is its owner's to say"),
        Command::Add { path, only_hash, hidden, quiet, chunker, max_file_links, no_keep, .. } => {
            let importer = importer(&chunker, max_file_links, hidden, None)?;
            if only_hash {
                return add(&importer, &path, quiet, &mut NullSink).map(drop);
            }
            let mut sink = Sink::new(&local);
            let added = add(&importer, &path, quiet, &mut sink)?;
            sink.finish()?;
            if !no_keep {
                local.ask(&["keep".to_owned(), "add".to_owned(), added.root.to_string()])?;
            }
            ask_said(&added, &mut |words| local.ask(&words).map(drop).map_err(anyhow::Error::from))?;
        },
        Command::Cat { cid } => {
            let cid = cid.block(Some(&dir.to_path_buf()))?;
            fetched(&cid)?;
            let mut out = io::BufWriter::new(io::stdout().lock());
            export::cat(&local, &cid, &mut out)?;
            out.flush()?;
        },
        Command::Get { cid, output } => {
            let cid = cid.block(Some(&dir.to_path_buf()))?;
            fetched(&cid)?;
            let dest = output.unwrap_or_else(|| PathBuf::from(cid.to_string()));
            export::get(&local, &cid, &dest).with_context(|| format!("writing {}", dest.display()))?;
        },
        Command::Block(BlockCommand::Get { cid }) => {
            let cid = cid.block(Some(&dir.to_path_buf()))?;
            fetched(&cid)?;
            let block = local.get(std::slice::from_ref(&cid))?.into_iter().next().with_context(|| format!("block {cid} not found"))?;
            io::stdout().lock().write_all(block.data())?;
        },
        _ => anyhow::bail!("not something to ask through another user's node"),
    }
    Ok(())
}

/// Whether a command reads or adds, which `through_owner` does for a repo
/// another user owns.
#[cfg(feature = "net")]
const fn reads_or_adds(command: &Command) -> bool {
    matches!(command, Command::Add { .. } | Command::Cat { .. } | Command::Get { .. } | Command::Block(BlockCommand::Get { .. }))
}

/// `hk add` in a repo of this user's own, at `dir` if it's said.
fn add_here(dir: Option<PathBuf>, command: Command) -> anyhow::Result<()> {
    let Command::Add { path, only_hash, hidden, quiet, chunker, max_file_links, nocopy, no_keep, copies } = command else {
        anyhow::bail!("not an add");
    };
    // A chunker that's a program is had from the soup
    let had = ChunkerType::parse(&chunker).is_none().then(|| open_repo(dir.clone())).transpose()?;
    let importer = importer(&chunker, max_file_links, hidden, had.as_ref())?;
    if only_hash {
        return add(&importer, &path, quiet, &mut NullSink).map(drop);
    }
    let mut repo = had.map_or_else(|| open_repo(dir.clone()), Ok)?;
    repo.batch_breathing(|repo| {
        let added = if nocopy {
            add(&importer, &path, quiet, &mut InPlace::new(repo))?
        } else {
            add(&importer, &path, quiet, &mut Copying::new(repo))?
        };
        repo.say(&importer.programs)?;
        if !no_keep {
            repo.keep_as(&added.root, copies)?;
        }
        added.mtimes.iter().try_for_each(|(cid, mtime)| repo.say_mtime(cid, *mtime))?;
        anyhow::Ok(holokeep::tags::reading::note_new(repo, &added.files)?)
    })?;
    read_if_no_node(&mut repo, &repo_dir(dir)?)
}

fn run(args: Args) -> anyhow::Result<()> {
    let _ = BRIEF.set(!args.full && io::IsTerminal::is_terminal(&io::stdout()));
    #[cfg(feature = "net")]
    if let Ok(dir) = repo_dir(args.repo.clone()) {
        if holokeep::net::thin::is_thin(&dir) {
            return thin(&dir, args.command);
        }
        if reads_or_adds(&args.command) && foreign(&dir) {
            return through_owner(&dir, args.command);
        }
    }
    match args.command {
        command @ Command::Add { .. } => add_here(args.repo, command),
        Command::Cat { cid } => {
            let mut out = io::BufWriter::new(io::stdout().lock());
            match read_at(args.repo, cid)? {
                (repo, ReadAt::Block(cid)) => export::cat(&repo, &cid, &mut out)?,
                (repo, ReadAt::View(view, _)) => view.cat(&repo, &mut out)?,
            }
            Ok(out.flush()?)
        },
        Command::Get { cid, output } => {
            let (repo, at) = read_at(args.repo, cid)?;
            let dest = output.unwrap_or_else(|| match &at {
                ReadAt::Block(cid) => PathBuf::from(cid.to_string()),
                ReadAt::View(_, name) => name.clone(),
            });
            match at {
                ReadAt::Block(cid) => export::get(&repo, &cid, &dest),
                ReadAt::View(view, _) => view.get(&repo, &dest),
            }.with_context(|| format!("writing {}", dest.display()))
        },
        Command::Refs { cid, back } => {
            let repo = open_repo(args.repo)?;
            refs(&repo, &cid.block_in(&repo)?, back)
        },
        Command::Dag(command) => dag(args.repo, command),
        Command::Git(GitCommand::Import { git, no_keep }) => git_import(args.repo, &git, no_keep),
        command @ (Command::Tag(_) | Command::Note { .. } | Command::Attr(_) | Command::Extract { .. } | Command::Find { .. }) => said_and_found(args.repo, command),
        Command::Keep(command) => keep_here_or_there(args.repo, command),
        Command::Lost(command) => lost(args.repo, command),
        Command::Same(command) => same(args.repo, command),
        Command::Derive(command) => derive(args.repo, command),
        Command::Job(command) => job(args.repo, command),
        Command::Public(command) => public(args.repo, command),
        Command::Watch(command) => watch(args.repo, command),
        Command::Overlay(command) => overlay(args.repo, command),
        Command::Whoami => whoami(args.repo),
        Command::Account(AccountCommand::Ls) => accounts(&repo_dir(args.repo)?),
        Command::Account(AccountCommand::As { user }) => runs_as(&repo_dir(args.repo)?, user.as_deref()),
        Command::Protect(command) => protect(&repo_dir(args.repo)?, command),
        Command::Cap(command) => cap(args.repo, command),
        Command::Fs(command) => soup_fs(args.repo, command),
        Command::View { view, file, name } => link_view(args.repo, &view, &file, &name),
        Command::Device(command) => device(&repo_dir(args.repo.clone())?, command),
        Command::Anchor(command) => anchor(args.repo.as_ref(), open_repo(args.repo.clone())?, command),
        Command::Block(command) => block(args.repo, command),
        Command::Repo(RepoCommand::Stat) => repo_stat(&open_repo(args.repo)?),
        Command::Repo(RepoCommand::Trash) => trash(&open_repo(args.repo)?),
        Command::Repo(RepoCommand::Compact { dry_run, long }) => compact(&open_repo(args.repo)?, Compact { dry_run, long }),
        Command::Repo(RepoCommand::Reindex) => {
            let blocks = open_repo(args.repo)?.reindex()?;
            out!("indexed {blocks} blocks");
            Ok(())
        },
        Command::Volume(VolumeCommand::Restore { path, node, same_node }) => restore_volume(&repo_dir(args.repo)?, &path, node.as_deref(), same_node),
        Command::Volume(command) => volume(&repo_dir(args.repo.clone())?, open_repo(args.repo)?, command),
        #[cfg(feature = "fuse")]
        Command::Mount { dir: Some(dir), read_only } => mount(repo_dir(args.repo)?, &dir, read_only),
        #[cfg(feature = "fuse")]
        Command::Mount { dir: None, read_only } => mount_configured(repo_dir(args.repo)?, read_only),
        Command::Config(command) => config(&repo_dir(args.repo)?, command),
        #[cfg(feature = "net")]
        Command::Node(NodeArgs { mesh, command }) => node(&holokeep::net::mesh::Place::new(&repo_dir(args.repo)?, &mesh), command),
        #[cfg(feature = "net")]
        Command::Serve(command) => serve(&repo_dir(args.repo)?, command),
        #[cfg(feature = "net")]
        Command::Shell { target, command } => shell(&repo_dir(args.repo)?, target.as_deref(), &command),
        #[cfg(feature = "net")]
        Command::Tunnel { target, port, here } => tunnel(&repo_dir(args.repo)?, &target, port, here),
    }
}

/// How what `hk shell` or `hk derive run` ran ended, for hk to end as.
static ENDED: std::sync::OnceLock<i32> = std::sync::OnceLock::new();

/// Run a shell, or a command, on the machine serving an anchor as its
/// shell: through this node's, unless it's this one.
#[cfg(feature = "net")]
fn shell(dir: &Path, target: Option<&str>, command: &[String]) -> anyhow::Result<()> {
    let Some(target) = target else {
        #[cfg(feature = "fuse")]
        return shell_here(dir);
        #[cfg(not(feature = "fuse"))]
        anyhow::bail!("name a machine: this build can't mount the soup, so can't watch a shell here");
    };
    let (client, root) = attach_own(dir, target, holokeep::machine::SHELL)?;
    let command = (!command.is_empty()).then(|| command.join(" "));
    let ended = holokeep::shell::client::run(&client, root, command.as_deref(), &mut io::stdout())?;
    let _ = ENDED.set(ended);
    Ok(())
}

/// Carry connections to a port here to a port of a machine's own, through
/// its tunnels, till interrupted.
#[cfg(feature = "net")]
fn tunnel(dir: &Path, target: &str, port: u16, here: Option<u16>) -> anyhow::Result<()> {
    anyhow::ensure!(port != 0, "a port, not 0");
    let listener = std::net::TcpListener::bind(("127.0.0.1", here.unwrap_or(port))).with_context(|| format!("listening on 127.0.0.1:{}", here.unwrap_or(port)))?;
    let (client, root) = attach_own(dir, target, holokeep::machine::TUNNEL)?;
    eprintln!("127.0.0.1:{} here is {target}'s port {port}; interrupt to stop", listener.local_addr()?.port());
    holokeep::shell::client::tunnel(&client, root, &listener, port).context("the tunnels can't be reached")?;
    Ok(())
}

/// Attach to what a machine serves itself, `what` (its shell or tunnels),
/// found by `target`: through this node's, unless it's this one.
#[cfg(feature = "net")]
fn attach_own(dir: &Path, target: &str, what: &str) -> anyhow::Result<(std::sync::Arc<holokeep::ninep::client::Client>, u32)> {
    let repo = open_repo(Some(dir.to_path_buf()))?;
    let anchor = &own_anchor(&repo, target, what)?;
    let serving = repo.serving(anchor)?.with_context(|| format!("{anchor} isn't served: `hk serve add {anchor} <service>` on the machine to serve its {what}"))?;
    let user = repo.user()?.or_else(|| repo.signer().map(holokeep::keys::Key::id));
    let me = holokeep::net::mesh::node_key(dir)?.public().to_peer_id();
    let node = multibase::Base::Base58Btc.encode(serving.node());
    let here = serving.node() == me.to_bytes().as_slice();
    let machine = if here { "this machine".to_owned() } else { machine_called(&repo, &node)? };
    let this = machine_called(&repo, &me.to_string())?;
    drop(repo);
    let service = serving.service();
    let client = if here {
        holokeep::served::service(dir, service).and_then(|service| holokeep::served::connect(&service)).with_context(|| format!("this machine serves {anchor}, but not as {service:?}"))?
    } else {
        holokeep::served::connect_relay(dir, anchor, service, &node).context("reaching this machine's node, which reaches the others")?
    };
    let client = std::sync::Arc::new(client);
    let uname = user.map(|user| user.to_string()).unwrap_or_default();
    let (root, _) = client.attach(uname.as_bytes(), anchor.to_string().as_bytes(), rustix::process::getuid().as_raw()).map_err(|e| unshelled(e, (&machine, &this), anchor, (service, what)))?;
    Ok((client, root))
}

/// What a machine of the mesh is called, by its node's peer ID: as the
/// mount's machines/ calls it, else its peer ID.
#[cfg(feature = "net")]
fn machine_called(repo: &Catalog, node: &str) -> anyhow::Result<String> {
    let key = holokeep::keys::from_peer_id(node);
    Ok(holokeep::machine::known(repo)?.into_iter().find(|(_, named)| Some(named) == key.as_ref()).map_or_else(|| node.to_owned(), |(name, _)| name))
}

/// The anchor of what a machine serves itself, `what` (its shell or
/// tunnels), as `hk shell` or `hk tunnel` is given it.
///
/// It's an anchor, a path of the soup that mounts one (or is one, as
/// `anchors/<anchor>`), or a machine, by name or peer ID, whose `what` is
/// `machines/<name>/<what>`.
#[cfg(feature = "net")]
fn own_anchor(repo: &Catalog, target: &str, what: &str) -> anyhow::Result<Link> {
    if let Some(anchor) = target.parse::<Link>().ok().filter(holokeep::claim::is_anchor) {
        return Ok(anchor);
    }
    let path = if target.contains('/') {
        holokeep::fs::soup_path(Path::new(target))
    } else {
        anyhow::ensure!(holokeep::machine::named(repo, target)?.is_some(), "{target}: no machine of that name or peer ID, nor an anchor (the mount's machines/ lists those serving anything of their own)");
        Path::new("machines").join(target).join(what)
    };
    let found = holokeep::fs::find(repo, &path).with_context(|| format!("no {what} at {}", path.display()))?;
    match found.at.as_ref().map(|at| holokeep::fs::mount_point(repo, at)).transpose()?.flatten() {
        Some(anchor) => Ok(anchor),
        None if found.rel.as_os_str().is_empty() => found.anchor.with_context(|| format!("{}: not an anchor", path.display())),
        None => anyhow::bail!("{}: not a mount point of an anchor", path.display()),
    }
}

/// Why a machine gave no shell, as its answer to the attach says.
#[cfg(feature = "net")]
fn unshelled(e: io::Error, (machine, this): (&str, &str), anchor: &Link, (service, what): (&str, &str)) -> anyhow::Error {
    use holokeep::ninep::client::libc_errno::{EACCES, ECONNREFUSED, EHOSTUNREACH, ENOTCONN, EPERM, EPROTONOSUPPORT, ETIMEDOUT};
    let why = match e.raw_os_error() {
        Some(EPERM) => format!("{machine} lets you in, but your root key hasn't given this device its {what}: `hk device grant /serve/{service} {this}`, with your passphrase"),
        Some(EACCES) => format!("{machine} gives you no {what}: you act as nobody there, or as no one it can become, or grants on {anchor} don't let you write it"),
        Some(ECONNREFUSED) => format!("{machine} serves no {service:?}: its config.toml has no `[[serve]]` of that name, or isn't fit to say what's served (its node's log says why)"),
        Some(ENOTCONN) => format!("{machine}'s {service:?} isn't running"),
        Some(EHOSTUNREACH) => format!("{machine} isn't connected to this machine (see `hk node peers`)"),
        Some(EPROTONOSUPPORT) => format!("{machine}'s node is too old to serve anchors"),
        Some(ETIMEDOUT) => format!("{machine} didn't answer in time"),
        _ => format!("no {what} from {machine}"),
    };
    anyhow::Error::new(e).context(why)
}

/// Have a running node take up changes to its mesh, saying if it has to
/// be restarted to, having been running alone, and returning whether.
#[cfg(feature = "net")]
fn reload(place: &holokeep::net::mesh::Place) -> anyhow::Result<()> {
    let joined = holokeep::net::daemon::ask(place, "reload")?.is_some_and(|lines| lines.iter().any(|line| line == "joined"));
    if joined {
        eprintln!("the running node, which was in no mesh, is in this one now");
    }
    Ok(())
}

/// Mount the soup where the config's one mount says.
#[cfg(feature = "fuse")]
fn mount_configured(repo: PathBuf, read_only: bool) -> anyhow::Result<()> {
    let config = holokeep::config::Config::load(&repo)?;
    let [only] = config.mount.as_slice() else {
        anyhow::bail!("name a directory to mount on: config.toml has {} mounts, not one", config.mount.len());
    };
    mount(repo, &only.dir(), read_only || only.read_only)
}

fn config(repo: &Path, command: ConfigCommand) -> anyhow::Result<()> {
    match command {
        ConfigCommand::Path => out!("{}", repo.join(holokeep::config::FILE).display()),
        ConfigCommand::Show => {
            let config = holokeep::config::Config::load(repo)?;
            if config == holokeep::config::Config::default() {
                eprintln!("nothing's configured: the defaults throughout");
            }
            out!("{}", config.show(&unsaid()).map_err(anyhow::Error::msg)?.trim_end());
        },
    }
    Ok(())
}

/// The keys of `[node]` as `hk config show` shows them unsaid: what each
/// is unless said, and what it's for.
#[cfg(feature = "net")]
fn unsaid() -> Vec<holokeep::config::Unsaid> {
    use holokeep::config::{Unsaid, duration_text};
    use holokeep::net::{amino, daemon};
    let tunables = holokeep::net::node::Tunables::default();
    let strings = |list: &[&str]| list.iter().map(|item| toml::Value::from(*item)).collect::<Vec<_>>();
    vec![
        Unsaid::new("listen", daemon::LISTEN, "where to listen for members (--listen)"),
        Unsaid::new("copies", i64::try_from(holokeep::config::COPIES).unwrap_or(i64::MAX), "the failures to lose a block it settles at, members half full (--copies)"),
        Unsaid::new("cooperative", "10%", "the share of every volume's capacity given to what Amino's peers ask for, and what a stranger asking is worth"),
        Unsaid::new("copy-loss", holokeep::balance::PRIOR, "the chance of a copy being lost (--copy-loss)"),
        Unsaid::new("ttl", duration_text(holokeep::net::durability::TTL), "how long a member may be away before its copies are made again"),
        Unsaid::new("collect", true, "collect garbage (--no-collect if false)"),
        Unsaid::new("lost-scan", true, "look daily for what's lost (--no-lost-scan if false)"),
        Unsaid::new("shared", false, "let the host's other users connect (--shared)"),
        Unsaid::new("clients", false, "listen for clients: true for port 4012, or a multiaddr (--clients)"),
        Unsaid::new("door", false, "open a door: true for port 4013, or a multiaddr (--door)"),
        Unsaid::new("ping", duration_text(tunables.ping), "how often a connection's pinged, and an answer waited for"),
        Unsaid::new("idle", duration_text(tunables.idle), "how long a connection with nothing going on stays open"),
        Unsaid::new("relay", tunables.relay, "relay between members which can't reach each other"),
        Unsaid::new("gateway", false, "serve what's public over HTTP: true for 127.0.0.1:4014, or where (--gateway)"),
        Unsaid::new("amino", false, "take part in Amino, public IPFS: true for port 4015, or a multiaddr (--amino)"),
        Unsaid::new("amino-bootstrap", strings(&amino::BOOTSTRAP), "the peers Amino's joined by; [] for none"),
        Unsaid::new("amino-routers", strings(amino::routers::ROUTERS), "asked who has what a fetch is stalled on; [] for none"),
        Unsaid::new("amino-gateway-requests", i64::try_from(amino::GATEWAY_REQUESTS).unwrap_or(i64::MAX), "the most blocks wanted at once of an HTTP gateway; 0 for none"),
        Unsaid::new("amino-server", false, "be a server of Amino's DHT whatever this is seen as"),
    ]
}

/// With no mesh, no node to say anything of.
#[cfg(not(feature = "net"))]
const fn unsaid() -> Vec<holokeep::config::Unsaid> {
    Vec::new()
}

/// Mount the soup at `dir`, as this repo's owner sees it, until
/// interrupted.
#[cfg(feature = "fuse")]
fn mount(repo: PathBuf, dir: &Path, read_only: bool) -> anyhow::Result<()> {
    anyhow::ensure!(!foreign(&repo), "this repo is another user's: only its owner can mount it");
    // Opened here first so a repo that won't open says so before mounting
    drop(Catalog::open_repo(&repo).with_context(|| format!("opening repo {}", repo.display()))?);
    holokeep::doing::report(&repo);
    #[cfg(feature = "net")]
    let fetcher: Option<holokeep::mount::Fetcher> = {
        let place = holokeep::net::mesh::Place::main(&repo);
        Some(Box::new(move |cids: &[Link]| {
            let _doing = holokeep::doing::now(match cids {
                [cid] => format!("fetching {cid} through the node"),
                cids => format!("fetching {} blocks through the node", cids.len()),
            });
            match holokeep::net::daemon::fetch_blocks(&place, cids) {
                Ok(Some((_, missing))) => {
                    // What's read of them then fails, so say why
                    if let Some(first) = missing.first() {
                        eprintln!("no member had {} of the blocks asked for, such as {first}", missing.len());
                    }
                    true
                },
                Ok(None) => false,
                Err(e) => {
                    eprintln!("fetching through the node: {e}");
                    false
                },
            }
        }))
    };
    #[cfg(not(feature = "net"))]
    let fetcher = None;
    let work = repo.join("work");
    // Anchors this node serves are reached through its services
    #[cfg(feature = "net")]
    let node = holokeep::net::mesh::node_key(&repo).ok().map(|key| (repo.clone(), key.public().to_peer_id().to_bytes()));
    let watched = repo.clone();
    let soup = holokeep::mount::Soup::new(Box::new(move || Catalog::open_repo(&repo)), fetcher).watching(&watched);
    #[cfg(feature = "net")]
    let soup = match node {
        Some((repo, node)) => soup.serving(repo, node),
        None => soup,
    };
    let soup = if read_only { soup } else { soup.writable(work) };
    eprintln!("mounted on {}; interrupt to unmount", dir.display());
    holokeep::mount::mount(soup, dir).with_context(|| format!("mounting on {}", dir.display()))
}

/// The volumes of a repo's own, which a superblock elsewhere is for.
fn own_volume(name: &str) -> bool {
    matches!(name, "db" | "shards")
}

/// Write this node's superblock on the attached volumes named, or all of
/// them but the repo's own, with the user's passphrase. Returns where.
fn write_superblocks(dir: &Path, repo: &Catalog, names: &[String]) -> anyhow::Result<Vec<PathBuf>> {
    anyhow::ensure!(!repo.seals()?.is_empty(), "this repo has no user to restore as yet: it makes one when it invites a node to its mesh");
    write_superblocks_with(dir, repo, names, &passphrase(false)?)
}

/// Write superblocks as `write_superblocks` does, with this passphrase.
fn write_superblocks_with(dir: &Path, repo: &Catalog, names: &[String], passphrase: &str) -> anyhow::Result<Vec<PathBuf>> {
    use holokeep::keys::{Cost, Key, NODE_KEY};
    use holokeep::superblock::{Superblock, VolumeEntry};
    // Only the user's passphrase, which a restore asks for
    repo.root(passphrase.as_bytes())?;
    let node = Key::load(&dir.join(NODE_KEY))?.context("this repo has no node key")?;
    let swarm = std::fs::read_to_string(dir.join("swarm.key")).ok();
    let mut roots = Vec::new();
    for (cid, _) in repo.seals()? {
        roots.extend(repo.get_block(&cid)?.map(|block| block.data().to_vec()));
    }
    let config = std::fs::read_to_string(dir.join(holokeep::config::FILE)).unwrap_or_default();
    let listed = repo.volume_list()?;
    let volumes = listed.iter().map(|volume| VolumeEntry { name: volume.name.clone(), kind: volume.kind.clone(), label: volume.label.clone() }).collect();
    let block = Superblock::seal(&node, swarm.as_deref(), passphrase.as_bytes(), Cost::RECOMMENDED, roots, config, volumes, members_of(dir)?)?;
    let mut written = Vec::new();
    for volume in &listed {
        let chosen = if names.is_empty() { !own_volume(&volume.name) } else { names.contains(&volume.name) };
        if let (true, true, Some(path)) = (chosen, volume.attached, &volume.path) {
            written.push(block.write_to(&volume.name, path)?);
        }
    }
    for name in names {
        anyhow::ensure!(listed.iter().any(|volume| &volume.name == name && volume.attached), "no volume called {name:?} is attached");
    }
    Ok(written)
}

/// The main mesh's members and where they listened, by peer ID: none
/// without the mesh.
fn members_of(dir: &Path) -> anyhow::Result<std::collections::BTreeMap<String, Vec<String>>> {
    let db = holokeep::store::Db::open(&dir.join("blocks.db"))?;
    #[cfg(feature = "net")]
    {
        let members = holokeep::net::mesh::Members::open(db, holokeep::net::mesh::MAIN)?;
        Ok(members.list()?.into_iter().map(|(peer, addrs)| (peer.to_string(), addrs.iter().map(ToString::to_string).collect())).collect())
    }
    #[cfg(not(feature = "net"))]
    {
        drop(db);
        Ok(std::collections::BTreeMap::new())
    }
}

/// Make a repo from a volume's superblock: see `VolumeCommand::Restore`.
fn restore_volume(dir: &Path, path: &Path, node: Option<&str>, same_node: bool) -> anyhow::Result<()> {
    use holokeep::keys::{self, Key, NODE_KEY};
    let path = std::path::absolute(path)?;
    anyhow::ensure!(!dir.join("blocks.db").exists(), "there's a repo in {} already", dir.display());
    let block = holokeep::superblock::Superblock::read_from(&path, node)?;
    let passphrase = passphrase(false)?;
    let opened = block.open(passphrase.as_bytes())?;
    holokeep::private::make_dir(dir)?;
    std::fs::write(dir.join(holokeep::config::FILE), &block.config)?;
    if same_node {
        opened.node.save(&dir.join(NODE_KEY))?;
        if let Some(swarm) = &opened.swarm {
            use std::io::Write as _;
            use std::os::unix::fs::OpenOptionsExt as _;
            std::fs::OpenOptions::new().write(true).create_new(true).mode(0o600).open(dir.join("swarm.key"))?.write_all(swarm.as_bytes())?;
        }
    } else {
        Key::load_or_make(&dir.join(NODE_KEY))?;
    }
    let mut repo = Catalog::open_repo(dir)?;
    let this = block.volumes.iter().find(|volume| volume.name == block.this).context("a superblock that doesn't name the volume it's on")?;
    if path.is_dir() { repo.add_volume(&this.name, &path)? } else { repo.add_sqlite_volume(&this.name, &path)? };
    for root in &block.roots {
        let sealed = keys::Sealed::parse(root).context("a superblock with a sealed root that isn't one")?;
        repo.put_block(&sealed.block(), holokeep::cid::CidVersion::V1)?;
    }
    if !block.roots.is_empty() {
        let user = repo.batch(|repo| repo.restore_user(passphrase.as_bytes()).map_err(anyhow::Error::from))?;
        out!("user\t{}", keys::peer_id(&user));
    }
    if same_node {
        add_members(dir, &block.members)?;
    }
    let node = repo.signer().map(Key::id).context("the restored repo has no node key")?;
    out!("node\t{}", keys::peer_id(&node));
    for volume in block.volumes.iter().filter(|volume| volume.name != this.name && !own_volume(&volume.name)) {
        eprintln!("it also had {} ({}): `hk volume add {} <path>` where it's found", volume.name, volume.kind, volume.name);
    }
    if !same_node {
        eprintln!("this node is new: have a member `hk node invite {}` it to the mesh", keys::peer_id(&node));
    }
    Ok(())
}

/// Let these members into the main mesh again, as they were.
fn add_members(dir: &Path, members: &std::collections::BTreeMap<String, Vec<String>>) -> anyhow::Result<()> {
    let db = holokeep::store::Db::open(&dir.join("blocks.db"))?;
    #[cfg(not(feature = "net"))]
    {
        drop((db, members));
        Ok(())
    }
    #[cfg(feature = "net")]
    {
        use std::str::FromStr as _;
        let list = holokeep::net::mesh::Members::open(db, holokeep::net::mesh::MAIN)?;
        for (peer, addrs) in members {
            let Ok(peer) = libp2p::PeerId::from_str(peer) else {
                continue;
            };
            list.add(&peer)?;
            for addr in addrs.iter().filter_map(|addr| libp2p::Multiaddr::from_str(addr).ok()) {
                list.add_addr(&peer, &addr)?;
            }
        }
        Ok(())
    }
}

/// The passphrase of the user's root key: `HK_PASSPHRASE` if it's set,
/// otherwise asked for, twice if it's a new one.
fn passphrase(new: bool) -> anyhow::Result<zeroize::Zeroizing<String>> {
    if let Ok(passphrase) = std::env::var("HK_PASSPHRASE") {
        return Ok(passphrase.into());
    }
    let ask = |prompt| rpassword::prompt_password(prompt).map(zeroize::Zeroizing::new);
    let passphrase = ask(if new { "a new passphrase for this mesh's user: " } else { "passphrase of this mesh's user: " })?;
    anyhow::ensure!(!passphrase.is_empty(), "the passphrase can't be empty");
    if new {
        anyhow::ensure!(*ask("again: ")? == *passphrase, "those didn't match");
    }
    Ok(passphrase)
}

/// The user's root key, unsealed: or, where it was kept unsealed, as it
/// was before there were seals, sealed now and the file removed.
fn root_key(repo: &Catalog, dir: &Path) -> anyhow::Result<holokeep::keys::Key> {
    use holokeep::keys::{Cost, Key, USER_KEY};
    let file = dir.join(USER_KEY);
    if let Some(root) = Key::load(&file)?
        && repo.user()?.as_ref() == Some(&root.id())
        && repo.seals()?.is_empty()
    {
        eprintln!("sealing the user's root key, which was kept unsealed in {}", file.display());
        repo.seal(&root, passphrase(true)?.as_bytes(), Cost::RECOMMENDED)?;
        std::fs::remove_file(&file)?;
        return Ok(root);
    }
    Ok(repo.root(passphrase(false)?.as_bytes())?)
}

/// The blocks a ticket brings a joiner: every certificate and revocation,
/// signed, the user's root key sealed, with what keeps it, and the key
/// committed to as the next, sealed, with the commitment.
#[cfg(feature = "net")]
fn user_blocks(repo: &Catalog) -> anyhow::Result<Vec<Vec<u8>>> {
    let seals: Vec<Link> = repo.seals()?.into_iter().chain(repo.next_seals()?).map(|(cid, _)| cid).collect();
    let keys: Vec<Vec<u8>> = repo.devices()?.iter().map(|(device, _)| device.multihash().to_bytes())
        .chain(repo.root_keys()?.iter().map(|root| root.multihash().to_bytes()))
        .chain(seals.iter().map(|cid| cid.multihash().to_bytes()))
        .collect();
    let about = holokeep::net::structure::backrefs(repo, keys.iter().map(Vec::as_slice))?;
    seals.iter().chain(&about)
        .map(|cid| Ok(repo.get_block(cid)?.with_context(|| format!("{cid} went missing"))?.into_data().into_vec()))
        .collect()
}

/// Become a device of the user a ticket's for: put what the ticket brings,
/// and make its root key this repo's user, in place of any other. What
/// this node signed before counts as the user's, since the ticket
/// certifies it.
#[cfg(feature = "net")]
fn join_user(dir: &Path, uid: u32, user: &Link, blocks: &[Vec<u8>]) -> anyhow::Result<()> {
    use holokeep::cid::{CidVersion, Cidv1Spec, DAG_CBOR_CODEC};
    let mut repo = Catalog::open_repo(dir)?;
    repo.act_for(uid, holokeep::keys::account_key(dir, uid)?)?;
    let me = repo.signer().context("no key to sign with")?.id();
    repo.batch(|repo| {
        for data in blocks {
            let block = claim::Claim::parse(data).map_or_else(
                || holokeep::block::Block::hash(Cidv1Spec::new(DAG_CBOR_CODEC, holokeep::multihash::MultihashFunc::Sha2_256), data.clone().into()),
                |claim| claim.block(),
            );
            repo.put_block(&block, CidVersion::V1)?;
        }
        // What this repo named joins what the user names
        repo.join_user(user)?;
        anyhow::ensure!(repo.claims().is_some_and(|claims| claims.authorized(&me).unwrap_or(false)), "the ticket doesn't certify this node");
        Ok(())
    })?;
    // A root key kept unsealed, from before there were seals, is no one's
    let own = dir.join(holokeep::keys::USER_KEY);
    if own.exists() {
        std::fs::rename(&own, own.with_extension("key.before-join"))?;
    }
    Ok(())
}

/// Let a machine into a mesh, printing its ticket: certifying it as a
/// device of the mesh's user, made now if the mesh is new.
#[cfg(feature = "net")]
fn invite(place: &holokeep::net::mesh::Place, peer: &str, device: Option<&str>, account: Option<u32>, given: &[String]) -> anyhow::Result<()> {
    use holokeep::net::{daemon, mesh};
    let dir = place.repo.as_path();
    if let Some(command) = given.iter().find(|command| !claim::is_command(command)) {
        anyhow::bail!("not a command: {command} (lower case names, each after a /)");
    }
    let peer: libp2p::PeerId = peer.parse().context("not a peer id")?;
    let me = mesh::node_key(dir)?.public().to_peer_id();
    anyhow::ensure!(peer != me, "that's this node");
    let members = daemon::members(place)?;
    let uid = mesh_account(&members, account)?;
    let swarm_key = mesh::ensure_swarm_key(&place.dir())?;
    members.add(&peer)?;
    let mut list = members.list()?;
    // The joiner's certificate, which the user's root key signs: the
    // first invite makes the user, and so the mesh
    let device = holokeep::keys::from_peer_id(device.unwrap_or(&peer.to_string())).context("not an ed25519 peer")?;
    let mut repo = Catalog::open_repo(dir)?;
    repo.act_for(uid, holokeep::keys::account_key(dir, uid)?)?;
    let root = if repo.user()?.is_some() {
        root_key(&repo, dir)?
    } else {
        let passphrase = passphrase(true)?;
        let (root, code) = repo.batch(|repo| repo.found_user(passphrase.as_bytes(), holokeep::keys::Cost::RECOMMENDED))?;
        let user = repo.user()?.context("no user made")?;
        eprintln!("made a user for this mesh, {}: its root key is sealed with the passphrase, in the mesh", holokeep::keys::peer_id(&user));
        eprintln!("its recovery code, which rotating the root key will take, shown this once: write it down and keep it off these machines:");
        eprintln!("{}", *code);
        // The user's device here is apart from the machine from the start
        if place.is_main() && uid == rustix::process::getuid().as_raw() {
            match split(dir, &mut repo, &root, Vec::new()) {
                Ok(_) => eprintln!("this account signs for the user with a device key of its own, apart from the machine's"),
                Err(e) => eprintln!("warning: this machine's key signs for the user still, as no device key of its own was made: {e}"),
            }
        }
        root
    };
    repo.batch(|repo| repo.certify(&root, &device))?;
    let grants = invite_grants(place, uid, &root, &peer, (&device, given))?;
    let user = repo.user()?.context("no user")?;
    let blocks = user_blocks(&repo)?;
    // A running node hears of the new member, or, if it was alone, joins
    // the mesh it's in now; then where it listens is what the ticket says
    reload(place)?;
    let listening = daemon::ask(place, "listeners")?.unwrap_or_default();
    list.insert(me, listening.iter().filter_map(|addr| addr.parse().ok()).collect());
    out!("{}", mesh::Ticket { swarm_key: Some(swarm_key), client: false, inviter: me, members: list, user: Some((user, blocks)), protected: false, sealed: Vec::new(), held: Vec::new(), grants }.encode());
    if listening.is_empty() {
        eprintln!("note: this node isn't running, so the ticket says nowhere to find it; it'll be found on the LAN, or start `hk node run` and invite again");
    }
    Ok(())
}

/// The blocks a client's ticket brings it: its user's first event, and
/// every certificate and revocation of theirs, signed. Not the user's root
/// key, even sealed: a client only signs.
#[cfg(feature = "net")]
fn client_blocks(repo: &Catalog) -> anyhow::Result<Vec<Vec<u8>>> {
    let keys: Vec<Vec<u8>> = repo.devices()?.iter().map(|(device, _)| device.multihash().to_bytes())
        .chain(repo.root_keys()?.iter().map(|root| root.multihash().to_bytes()))
        .collect();
    let about = holokeep::net::structure::backrefs(repo, keys.iter().map(Vec::as_slice))?;
    about.iter()
        .map(|cid| Ok(repo.get_block(cid)?.with_context(|| format!("{cid} went missing"))?.into_data().into_vec()))
        .collect()
}

/// Let a client in: certify its key as a device of an account's user, and
/// print its ticket, which says where this node listens for clients.
#[cfg(feature = "net")]
fn invite_client(place: &holokeep::net::mesh::Place, peer: &str, account: Option<u32>) -> anyhow::Result<()> {
    use holokeep::net::{daemon, mesh};
    anyhow::ensure!(place.is_main(), "clients are of the main mesh");
    let dir = place.repo.as_path();
    let peer: libp2p::PeerId = peer.parse().context("not a peer id")?;
    let me = mesh::node_key(dir)?.public().to_peer_id();
    anyhow::ensure!(peer != me, "that's this node");
    let members = daemon::members(place)?;
    anyhow::ensure!(members.client_of()?.is_none(), "this node is a client, which has no clients");
    anyhow::ensure!(!members.contains(&peer)?, "{peer} is a member of the mesh, not a client");
    let home = rustix::process::getuid().as_raw();
    let uid = account.unwrap_or(home);
    anyhow::ensure!(uid == home || members.others()?.contains(&uid), "uid {uid} isn't an account this node serves");
    let device = holokeep::keys::from_peer_id(&peer.to_string()).context("not an ed25519 peer")?;
    let mut repo = Catalog::open_repo(dir)?;
    repo.act_for(uid, holokeep::keys::account_key(dir, uid)?)?;
    let user = repo.user()?.context("the account has no user yet, so is in no mesh: invite a machine first")?;
    let root = root_key(&repo, dir)?;
    repo.batch(|repo| repo.certify(&root, &device))?;
    members.add_client(&peer, uid)?;
    // With grants, every member serving the user lets it in, as they say
    let grants = match members.genesis()? {
        Some(genesis) => {
            let mut owner = Catalog::open_repo(dir)?;
            let state = owner.grant_state(&genesis)?.context("the mesh's grants aren't here")?;
            if !state.holders().iter().any(|(who, held)| *who == device && held.iter().any(|command| command == holokeep::grants::CLIENT)) {
                owner.batch(|owner| owner.grant(&genesis, std::slice::from_ref(&device), &[holokeep::grants::CLIENT.to_owned()], &[]))?;
            }
            Some(grant_blocks(&owner, &genesis)?)
        },
        None => None,
    };
    let blocks = client_blocks(&repo)?;
    reload(place)?;
    // Where it may connect: this node, and others serving the user that
    // listen for clients too
    let mut listening: std::collections::BTreeMap<libp2p::PeerId, Vec<libp2p::Multiaddr>> = std::collections::BTreeMap::new();
    for line in daemon::ask(place, &format!("clients-at {uid}"))?.unwrap_or_default() {
        if let Some((member, addr)) = line.split_once('\t')
            && let (Ok(member), Ok(addr)) = (member.parse(), addr.parse())
        {
            listening.entry(member).or_default().push(addr);
        }
    }
    if !listening.contains_key(&me) {
        eprintln!("note: this node isn't listening for clients, so the ticket says nowhere to find it: start `hk node run --clients` and invite again");
    }
    listening.entry(me).or_default();
    let members = listening;
    out!("{}", mesh::Ticket { swarm_key: None, client: true, inviter: me, members, user: Some((user, blocks)), protected: false, sealed: Vec::new(), held: Vec::new(), grants }.encode());
    Ok(())
}

/// Print a ticket for a visitor: where members serving an account's user
/// listen for clients. What it may read, the user's shares say.
#[cfg(feature = "net")]
fn invite_visitor(place: &holokeep::net::mesh::Place, peer: &str, account: Option<u32>) -> anyhow::Result<()> {
    use holokeep::net::{daemon, mesh};
    anyhow::ensure!(place.is_main(), "visitors are of the main mesh");
    let dir = place.repo.as_path();
    let peer: libp2p::PeerId = peer.parse().context("not a peer id")?;
    let key = holokeep::keys::from_peer_id(&peer.to_string()).context("not an ed25519 peer")?;
    let me = mesh::node_key(dir)?.public().to_peer_id();
    let members = daemon::members(place)?;
    anyhow::ensure!(members.client_of()?.is_none(), "this node is a client, which has no visitors");
    let genesis = members.genesis()?.context("the mesh has no grants, so nothing's shared: `hk node grant init` first")?;
    let home = rustix::process::getuid().as_raw();
    let uid = account.unwrap_or(home);
    anyhow::ensure!(uid == home || members.others()?.contains(&uid), "uid {uid} isn't an account this node serves");
    let mut repo = Catalog::open_repo(dir)?;
    repo.act_for(uid, holokeep::keys::account_key(dir, uid)?)?;
    let user = repo.user()?.context("the account has no user yet, so shares nothing")?;
    let state = repo.grant_state(&genesis)?.context("the mesh's grants aren't here")?;
    anyhow::ensure!(!state.holds(&key, holokeep::grants::USER), "{peer} is a user of the mesh: share with it as one");
    if !state.shares().iter().any(|share| share.user == key && share.owner == user && !share.held.is_empty()) {
        eprintln!("note: nothing's shared with {peer} yet: `hk anchor share <anchor> {peer} read`, and it's let in");
    }
    let mut listening: std::collections::BTreeMap<libp2p::PeerId, Vec<libp2p::Multiaddr>> = std::collections::BTreeMap::new();
    for line in daemon::ask(place, &format!("clients-at {uid}"))?.unwrap_or_default() {
        if let Some((member, addr)) = line.split_once('\t')
            && let (Ok(member), Ok(addr)) = (member.parse(), addr.parse())
        {
            listening.entry(member).or_default().push(addr);
        }
    }
    if !listening.contains_key(&me) {
        eprintln!("note: this node isn't listening for clients, so the ticket says nowhere to find it: start `hk node run --clients` and invite again");
    }
    listening.entry(me).or_default();
    out!("{}", mesh::Ticket { swarm_key: None, client: true, inviter: me, members: listening, user: Some((user, Vec::new())), protected: false, sealed: Vec::new(), held: Vec::new(), grants: None }.encode());
    Ok(())
}

/// Become a client of the member a ticket's from: a device of its user,
/// connecting to it alone.
#[cfg(feature = "net")]
fn join_client(place: &holokeep::net::mesh::Place, ticket: &holokeep::net::mesh::Ticket) -> anyhow::Result<()> {
    use holokeep::net::{daemon, mesh};
    anyhow::ensure!(place.is_main(), "clients are of the main mesh");
    let dir = place.repo.as_path();
    anyhow::ensure!(mesh::swarm_key(dir)?.is_none(), "this node is a machine of a mesh: a client is a repo of its own, with --repo");
    let (user, blocks) = ticket.user.as_ref().context("not a ticket: a client's says whose device it is")?;
    let uid = rustix::process::getuid().as_raw();
    may_join(dir, uid, user)?;
    let members = daemon::members(place)?;
    if let Some(had) = members.client_of()? {
        anyhow::ensure!(had == ticket.inviter, "this node is a client of {had}");
    }
    if let Some((genesis, blocks)) = &ticket.grants {
        join_grants(place, genesis, blocks)?;
    }
    join_user(dir, uid, user, blocks)?;
    members.merge(&ticket.members)?;
    members.set_client_of(&ticket.inviter)?;
    reload(place)?;
    eprintln!("a client of {} now, as a device of user {}; `hk node run` to connect", ticket.inviter, holokeep::keys::peer_id(user));
    Ok(())
}

/// Recover this account's vault from what a friend holding it kept sealed,
/// with the passphrase, and its user's root key with it: this repo's user
/// again, certifying this node, and kept sealed here again too.
#[cfg(feature = "net")]
fn recover(dir: &Path, me: u32, sealed: &[Vec<u8>]) -> anyhow::Result<()> {
    eprintln!("the friend holds your vault, sealed: recovering it");
    let passphrase = passphrase(false)?;
    let recovered = holokeep::vault::recover(dir, me, sealed, passphrase.as_bytes())?;
    eprintln!("recovered vault {}", holokeep::keys::peer_id(&recovered.vault.key().id()));
    let Some(root) = recovered.root else {
        return Ok(());
    };
    let mut repo = Catalog::open_repo(dir)?;
    if repo.user()?.is_some() {
        return Ok(());
    }
    let device = repo.signer().context("no key to sign with")?.id();
    // Named by the root key till the user's first event arrives from the
    // mesh, when it's taken up (see `Catalog::take_up_names`)
    repo.batch(|repo| {
        repo.set_user(&root.id())?;
        repo.certify(&root, &device)?;
        for data in sealed {
            if holokeep::keys::Sealed::parse(data).is_some_and(|sealed| sealed.what().is_none() && *sealed.key() == root.id()) {
                let block = holokeep::block::Block::hash(
                    holokeep::cid::Cidv1Spec::new(holokeep::cid::DAG_CBOR_CODEC, holokeep::multihash::MultihashFunc::Sha2_256),
                    data.clone().into(),
                );
                repo.put_block(&block, holokeep::cid::CidVersion::V1)?;
                repo.keep(&holokeep::cid::AnyCid::V1(block.cid().clone()))?;
            }
        }
        repo.take_up_names()?;
        anyhow::Ok(())
    })?;
    let user = repo.user()?.unwrap_or_else(|| root.id());
    eprintln!("recovered user {}, which certifies this node", holokeep::keys::peer_id(&user));
    Ok(())
}

/// Let a friend's machine into a protected mesh, which holds their vault
/// here for an internal account of its own, whose user is the vault's key:
/// what the vault keeps, this node keeps for it, up to its quota.
#[cfg(feature = "net")]
fn invite_friend(place: &holokeep::net::mesh::Place, peer: &str, vault: &str, quota: Option<u64>) -> anyhow::Result<()> {
    use holokeep::net::{daemon, mesh};
    anyhow::ensure!(!place.is_main(), "the main mesh is the owner's: give a protected one a --mesh of its own");
    let dir = place.repo.as_path();
    let peer: libp2p::PeerId = peer.parse().context("not a peer id")?;
    let me = mesh::node_key(dir)?.public().to_peer_id();
    anyhow::ensure!(peer != me, "that's this node");
    let vault = holokeep::keys::from_peer_id(vault).context("--device isn't an ed25519 peer ID")?;
    let members = daemon::members(place)?;
    if members.account()?.is_none() {
        // The next internal account for a friend
        let next = members.meshes()?.iter().map(|&(_, uid)| uid).filter(|&uid| uid >= holokeep::vault::FRIENDS).max().map_or(holokeep::vault::FRIENDS, |uid| uid.saturating_add(1));
        members.set_account(next)?;
        members.set_protected(quota)?;
        let repo = Catalog::open_repo(dir)?;
        repo.claims().context("this repo keeps no claims")?.set_user(next, &vault)?;
    }
    anyhow::ensure!(members.protected()?.is_some(), "mesh {} isn't protected", place.mesh);
    // What the vault keeps here already, for a machine of theirs that's
    // lost everything else to recover from
    let (mut sealed, mut held) = (Vec::new(), Vec::new());
    let uid = members.account()?.context("a protected mesh with no account")?;
    let mut repo = Catalog::open_repo(dir)?;
    repo.act_for(uid, holokeep::keys::account_key(dir, uid)?)?;
    for cid in repo.held()? {
        if cid.codec() == holokeep::cid::DAG_CBOR_CODEC
            && let Some(block) = repo.get_block(&cid)?
            && holokeep::keys::Sealed::parse(block.data()).is_some()
        {
            sealed.push(block.data().to_vec());
        }
    }
    for cid in repo.claims().context("this repo keeps no claims")?.keeps()? {
        if repo.get_block(&cid)?.is_none_or(|block| holokeep::keys::Sealed::parse(block.data()).is_none()) {
            held.push(cid);
        }
    }
    drop(repo);
    let swarm_key = mesh::ensure_swarm_key(&place.dir())?;
    members.add(&peer)?;
    let mut list = members.list()?;
    reload(place)?;
    let listening = daemon::ask(place, "listeners")?.unwrap_or_default();
    list.insert(me, listening.iter().filter_map(|addr| addr.parse().ok()).collect());
    out!("{}", mesh::Ticket { swarm_key: Some(swarm_key), client: false, inviter: me, members: list, user: None, protected: true, sealed, held, grants: None }.encode());
    Ok(())
}

/// The account a mesh is for, by uid: the main one's owner's, unless
/// it's said, and a new one's whoever's said, or the owner's, recorded.
/// Another account said of the main mesh is served by it too, a user
/// sharing this machine.
#[cfg(feature = "net")]
fn mesh_account(members: &holokeep::net::mesh::Members, said: Option<u32>) -> anyhow::Result<u32> {
    let (uid, new) = mesh_uid(members, said)?;
    if new {
        if members.mesh() == holokeep::net::mesh::MAIN {
            members.serve(uid)?;
        } else {
            members.set_account(uid)?;
        }
    }
    Ok(uid)
}

/// The account a mesh is for, by uid, and whether it's new to the mesh.
#[cfg(feature = "net")]
fn mesh_uid(members: &holokeep::net::mesh::Members, said: Option<u32>) -> anyhow::Result<(u32, bool)> {
    let me = rustix::process::getuid().as_raw();
    if members.mesh() == holokeep::net::mesh::MAIN {
        return Ok(match said {
            Some(uid) if uid != me => (uid, !members.others()?.contains(&uid)),
            _ => (me, false),
        });
    }
    if let Some(uid) = members.account()? {
        anyhow::ensure!(said.is_none_or(|said| said == uid), "mesh {} is uid {uid}'s", members.mesh());
        return Ok((uid, false));
    }
    Ok((said.unwrap_or(me), true))
}

/// Refuse to make an account another user's device when it's a device of
/// a user with others: an account has one user, and another mesh's is
/// another account's.
#[cfg(feature = "net")]
fn may_join(dir: &Path, uid: u32, user: &Link) -> anyhow::Result<()> {
    let mut repo = Catalog::open_repo(dir)?;
    repo.act_for(uid, holokeep::keys::account_key(dir, uid)?)?;
    if let Some(had) = repo.user()?
        && had != *user
        && repo.devices()?.len() > 1
    {
        anyhow::bail!("uid {uid}'s user is {}, which has other devices; join another user's mesh with --mesh and --account", holokeep::keys::peer_id(&had));
    }
    Ok(())
}

#[cfg(feature = "net")]
/// List the members, and which the running node's connected to.
fn peers(place: &holokeep::net::mesh::Place) -> anyhow::Result<()> {
    use holokeep::net::daemon;
    if let Some(lines) = daemon::ask(place, "peers")? {
        for line in &lines {
            out!("{line}");
        }
    } else {
        eprintln!("this node isn't running; members it knows of:");
        let names = open_repo(Some(place.repo.clone()))?.device_names()?;
        for (peer, addrs) in daemon::members(place)?.list()? {
            let addrs: Vec<String> = addrs.iter().map(ToString::to_string).collect();
            let key = holokeep::keys::from_peer_id(&peer.to_string());
            let name = names.iter().find(|(named, _)| Some(named) == key.as_ref()).map_or("-", |(_, name)| name.as_str());
            out!("{peer}\t-\t{}\t-\t{name}", addrs.join(" "));
        }
    }
    Ok(())
}

/// Join a mesh with a ticket, as a machine of it, or as a client of the
/// member that made it.
#[cfg(feature = "net")]
fn join(place: &holokeep::net::mesh::Place, ticket: &str, account: Option<u32>) -> anyhow::Result<()> {
    use holokeep::net::{daemon, mesh};
    let dir = place.repo.as_path();
    let mut ticket = mesh::Ticket::decode(ticket)?;
    if ticket.client {
        anyhow::ensure!(account.is_none(), "a client acts for its repo's owner: make it a repo of its own, with --repo");
        return join_client(place, &ticket);
    }
    let swarm_key = ticket.swarm_key.context("not a ticket: a member's has the mesh's key")?;
    let me = mesh::node_key(dir)?.public().to_peer_id();
    anyhow::ensure!(ticket.members.remove(&me).is_some(), "the ticket isn't for this node, {me}");
    let members = daemon::members(place)?;
    anyhow::ensure!(members.client_of()?.is_none(), "this node is a client: a machine of a mesh is a repo of its own, with --repo");
    // A protected mesh holds this account's vault, and nothing else
    let account = if ticket.protected {
        anyhow::ensure!(!place.is_main() && account.is_none(), "a protected mesh holds your vault: join it with a --mesh of its own");
        let me = rustix::process::getuid().as_raw();
        let uid = holokeep::vault::vault_of(me);
        if !ticket.sealed.is_empty() && !dir.join("accounts").join(format!("{uid}.key")).exists() {
            recover(dir, me, &ticket.sealed)?;
        }
        Some(holokeep::vault::Vault::open(dir, me)?.uid())
    } else {
        account
    };
    let (uid, _) = mesh_uid(&members, account)?;
    if let Some((user, _)) = &ticket.user {
        may_join(dir, uid, user)?;
    }
    mesh::set_swarm_key(&place.dir(), swarm_key)?;
    let uid = mesh_account(&members, account)?;
    members.merge(&ticket.members)?;
    if let Some((genesis, blocks)) = &ticket.grants {
        join_grants(place, genesis, blocks)?;
    }
    if let Some((user, blocks)) = &ticket.user {
        join_user(dir, uid, user, blocks)?;
    }
    reload(place)?;
    let mesh = if place.is_main() { String::new() } else { format!(" --mesh {}", place.mesh) };
    eprintln!("joined the mesh of {}; `hk node run{mesh}` to connect", ticket.inviter);
    if !ticket.held.is_empty() {
        eprintln!("it holds {} of your vault's manifests; once it's running, restore each with `hk protect restore`:", ticket.held.len());
        for cid in &ticket.held {
            out!("{cid}");
        }
    }
    Ok(())
}

#[cfg(feature = "net")]
fn node(place: &holokeep::net::mesh::Place, command: NodeCommand) -> anyhow::Result<()> {
    use holokeep::net::{daemon, mesh};
    anyhow::ensure!(mesh::Place::valid(&place.mesh), "a mesh's name is letters, digits, - and _");
    let dir = place.repo.as_path();
    match command {
        NodeCommand::Id { account: None } => out!("{}", mesh::node_key(dir)?.public().to_peer_id()),
        NodeCommand::Id { account: Some(uid) } => out!("{}", holokeep::keys::peer_id(&holokeep::keys::account_key(dir, uid)?.id())),
        NodeCommand::Service => node_service(place)?,
        NodeCommand::Meshes => {
            let members = daemon::members(place)?;
            if mesh::swarm_key(dir)?.is_some() {
                out!("{}\t{}", mesh::MAIN, rustix::process::getuid().as_raw());
            }
            for (name, uid) in members.meshes()? {
                out!("{name}\t{uid}");
            }
        },
        NodeCommand::Invite { peer, account, client: true, .. } => invite_client(place, &peer, account)?,
        NodeCommand::Invite { peer, account, visitor: true, .. } => invite_visitor(place, &peer, account)?,
        NodeCommand::Invite { peer, device, account, protected: false, quota: None, grant, .. } => invite(place, &peer, device.as_deref(), account, &grant)?,
        NodeCommand::Invite { peer, device, account: None, protected: true, quota, .. } => {
            invite_friend(place, &peer, device.as_deref().context("a protected mesh holds a friend's vault: name it with --device")?, quota)?;
        },
        NodeCommand::Invite { .. } => anyhow::bail!("--quota is for a protected mesh, which is a friend's, not an account's"),
        NodeCommand::Join { ticket, thin: true, .. } => thin_join(place, &ticket)?,
        NodeCommand::Join { ticket, account, thin: false } => join(place, &ticket, account)?,
        NodeCommand::Run(args) => node_run(place, args)?,
        NodeCommand::Collect => {
            let report = daemon::collect(place)?.context("this node isn't running: start `hk node run`")?;
            out!(
                "condemned {}, pardoned {}, let go of {}, freeing {}",
                report.condemned, report.pardoned, report.collected, health::bytes(report.freed),
            );
        },
        NodeCommand::Forget { peer } => daemon::forget(place, &peer)?,
        NodeCommand::Reach { peer, addrs } => daemon::reach(place, &peer, &addrs)?,
        NodeCommand::Name { name, peer, rm } => {
            let peer = peer.unwrap_or(mesh::node_key(dir)?.public().to_peer_id());
            let key = holokeep::keys::from_peer_id(&peer.to_string()).context("not a device's key")?;
            let repo = open_repo(Some(dir.to_path_buf()))?;
            match (name, rm) {
                (Some(name), _) => out!("{}", repo.name_device(&key, &name)?),
                (None, true) => {
                    let tombs = repo.unname_device(&key)?;
                    anyhow::ensure!(!tombs.is_empty(), "{peer} isn't called anything");
                    for tomb in tombs {
                        out!("{tomb}");
                    }
                },
                (None, false) => {
                    if let Some((_, name)) = repo.device_names()?.into_iter().find(|(named, _)| *named == key) {
                        out!("{name}");
                    }
                },
            }
        },
        NodeCommand::ScanLost => {
            // Choosing what to ask about takes a while with many reported
            let said = daemon::ask_patiently(place, "scan-lost")?.context("this node isn't running: start `hk node run`")?;
            // What was found gone, if anything, and what the scan started,
            // before "scanning"
            for line in said.iter().filter(|line| line.as_str() != "scanning") {
                out!("{line}");
            }
        },
        NodeCommand::Trim => {
            let report = daemon::trim(place)?.context("this node isn't running: start `hk node run`")?;
            out!("let go of {} of {} spare blocks, freeing {}; {} held for the public; {} moved to another volume here; {} second copies here let go of", report.dropped, report.considered, health::bytes(report.freed), report.public, report.moved, report.seconds);
        },
        NodeCommand::Amino { peers } => {
            for line in &daemon::ask(place, if peers { "amino peers" } else { "amino" })?.context("this node isn't running: start `hk node run`")? {
                if let Some(e) = line.strip_prefix("error: ") {
                    anyhow::bail!("{e}");
                }
                out!("{line}");
            }
        },
        NodeCommand::Clocks => {
            for line in &daemon::ask(place, "clocks")?.context("this node isn't running: start `hk node run`")? {
                out!("{line}");
            }
        },
        NodeCommand::Status => {
            let lines = daemon::ask(place, "status")?.context("this node isn't running: start `hk node run`")?;
            for line in &lines {
                out!("{line}");
            }
        },
        NodeCommand::Audit { copies } => {
            let report = daemon::audit(place, copies)?.context("this node isn't running: start `hk node run`")?;
            out!("advertised {}, copied {}, copied again here {}", report.advertised, report.copied, report.here);
            if report.short > 0 {
                eprintln!("{} blocks are still short, with no connected member to raise them", report.short);
            }
        },
        NodeCommand::Peers => peers(place)?,
        NodeCommand::Version => running(dir),
        NodeCommand::Activity => activity(dir),
        NodeCommand::Grant { command } => grant(place, command)?,
    }
    Ok(())
}

/// Run a node, tuned as the flags say, over the config, and keep the
/// config's mounts while it runs, if it's the main mesh's.
#[cfg(feature = "net")]
fn node_run(place: &holokeep::net::mesh::Place, args: RunArgs) -> anyhow::Result<()> {
    use holokeep::net::daemon;
    let RunArgs { listen, copies, low_water, high_water, capacity, copy_loss, no_collect, no_lost_scan, shared, clients, door, gateway, amino } = args;
    let config = holokeep::config::Config::load(&place.repo)?;
    holokeep::doing::report(&place.repo);
    let tuned = config.node(&place.mesh);
    if tuned.capacity.or(tuned.target).is_some() {
        eprintln!("warning: the repo's own volume's capacity is `capacity` under [volume.default] in config.toml now; [node]'s `capacity` or `target` is read as that, if it's unsaid, till it's moved");
    }
    let capacities = holokeep::store::Capacities::of(&config, &tuned, capacity);
    let listen = listen.or(tuned.listen).unwrap_or_else(|| if place.is_main() { daemon::LISTEN } else { "/ip4/0.0.0.0/tcp/0" }.to_owned());
    let clients = clients.or_else(|| tuned.clients.and_then(|clients| clients.at(daemon::LISTEN_CLIENTS)));
    let door = door.or_else(|| tuned.door.and_then(|door| door.at(daemon::LISTEN_DOOR)));
    let gateway = gateway.or_else(|| tuned.gateway.and_then(|gateway| gateway.at(holokeep::gateway::LISTEN)));
    anyhow::ensure!(gateway.is_none() || place.is_main(), "the gateway is the main mesh's");
    let amino = amino.or_else(|| tuned.amino.and_then(|amino| amino.at(holokeep::net::amino::LISTEN)));
    anyhow::ensure!(amino.is_none() || place.is_main(), "Amino is the main mesh's");
    anyhow::ensure!(clients.is_none() || place.is_main(), "clients are of the main mesh");
    let listen = daemon::Listen {
        members: listen.parse().context("not a multiaddr")?,
        clients: clients.map(|addr| addr.parse()).transpose().context("not a multiaddr")?,
    };
    if let Some(door) = door {
        holokeep::net::door::open(&place.repo, &holokeep::net::mesh::node_key(&place.repo)?, door.parse().context("not a multiaddr")?)?;
    }
    if let Some(gateway) = gateway {
        let asking = holokeep::net::mesh::Place::main(&place.repo);
        let fetch: holokeep::gateway::Fetcher = std::sync::Arc::new(move |cids: &[Link], dag: bool| match (dag, cids.first()) {
            (true, Some(root)) => matches!(daemon::fetch(&asking, root), Ok(Some(_))),
            _ => matches!(daemon::fetch_blocks(&asking, cids), Ok(Some(_))),
        });
        let at = holokeep::gateway::open(&place.repo, &gateway, Some(fetch)).with_context(|| format!("serving the gateway on {gateway}"))?;
        eprintln!("the gateway serves what's public on http://{at}");
    }
    if let Some(amino) = amino {
        let bootstrap = tuned.amino_bootstrap.map(|peers| peers.iter().map(|addr| addr.parse()).collect::<Result<Vec<_>, _>>()).transpose().context("amino-bootstrap: not a multiaddr")?;
        holokeep::net::amino::open(&place.repo, amino.parse().context("not a multiaddr")?, bootstrap, tuned.amino_routers, tuned.amino_gateway_requests.unwrap_or(holokeep::net::amino::GATEWAY_REQUESTS), tuned.amino_server.unwrap_or(false))?;
    }
    let copies = copies.or(tuned.copies).unwrap_or(holokeep::config::COPIES);
    if low_water.or(tuned.low_water).or(high_water).or(tuned.high_water).is_some() {
        eprintln!("warning: low-water and high-water no longer do anything: copies are weighed against what space costs, under target if there is one");
    }
    let copy_loss = copy_loss.or(tuned.copy_loss).unwrap_or(holokeep::balance::PRIOR);
    anyhow::ensure!(copy_loss > 0.0 && copy_loss < 1.0, "copy-loss is a chance, between 0 and 1");
    let share = tuned.cooperative.unwrap_or(holokeep::config::COOPERATIVE);
    let balance = daemon::Balance { capacities, cooperative: share, copy_loss, copier: None };
    let collect = !no_collect && tuned.collect.unwrap_or(true);
    let lost_scan = !no_lost_scan && tuned.lost_scan.unwrap_or(true);
    let shared = shared || tuned.shared.unwrap_or(false);
    #[cfg(feature = "fuse")]
    let mounts = if place.is_main() { Some(holokeep::mounts::Mounts::start(&place.repo, &config.mount)?) } else { None };
    #[cfg(not(feature = "fuse"))]
    if !config.mount.is_empty() {
        eprintln!("this build has no mount, so the config's mounts aren't kept");
    }
    let runtime = tokio::runtime::Builder::new_current_thread().enable_all().build()?;
    let ran = runtime.block_on(daemon::run(place, listen, copies, balance, collect, lost_scan, shared));
    #[cfg(feature = "fuse")]
    if let Some(mounts) = mounts {
        mounts.stop();
    }
    ran?;
    Ok(())
}

/// Print a systemd user unit running a node.
#[cfg(feature = "net")]
fn node_service(place: &holokeep::net::mesh::Place) -> anyhow::Result<()> {
    let program = std::env::current_exe()?;
    let mesh = if place.is_main() { String::new() } else { format!(" --mesh {}", place.mesh) };
    let repo = std::path::absolute(&place.repo)?;
    out!("[Unit]");
    out!("Description=holokeep node{}, of {}", if place.is_main() { String::new() } else { format!(" in mesh {}", place.mesh) }, repo.display());
    out!("");
    out!("[Service]");
    out!("ExecStart={} node run --repo {}{mesh}", program.display(), repo.display());
    out!("Restart=on-failure");
    out!("RestartSec=5");
    // The node's to stop its mounts, which it interrupts to unmount
    out!("KillMode=mixed");
    out!("TimeoutStopSec=30");
    out!("");
    out!("[Install]");
    out!("WantedBy=default.target");
    Ok(())
}

/// A user, by peer ID or CID: a key, or a name a first event gives.
fn user_named(text: &str) -> anyhow::Result<Link> {
    holokeep::keys::user_from_peer_id(text)
        .or_else(|| text.parse::<Link>().ok().filter(holokeep::keys::is_user))
        .with_context(|| format!("not a user, by peer ID or CID: {text}"))
}

/// A user's or machine's key, by peer ID or CID.
fn key_named(text: &str) -> anyhow::Result<Link> {
    holokeep::keys::from_peer_id(text)
        .or_else(|| text.parse::<Link>().ok().filter(holokeep::keys::is_key))
        .with_context(|| format!("not a key, by peer ID or CID: {text}"))
}

#[cfg(feature = "net")]
#[derive(Subcommand, Debug)]
enum ServeCommand {
    /// Say an anchor is served by a node's service, this node's unless
    /// another's named; prints the claim
    Add {
        anchor: Named,
        /// The service's name in the serving node's `[[serve]]` config
        service: String,
        /// The serving node, by peer ID [default: this one]
        #[arg(long)]
        node: Option<libp2p::PeerId>,
        /// Keep the server's states as sets, but for what it marks QTTMP
        #[arg(long)]
        persist: bool,
    },
    /// Say an anchor's no longer served; prints the tombs
    Rm { anchor: Named },
    /// Print who serves an anchor, if anyone
    Show { anchor: Named },
}

#[cfg(feature = "net")]
fn serve(dir: &Path, command: ServeCommand) -> anyhow::Result<()> {
    let repo = open_repo(Some(dir.to_path_buf()))?;
    match command {
        ServeCommand::Add { anchor, service, node, persist } => {
            let node = match node {
                Some(node) => node,
                None => holokeep::net::mesh::node_key(dir)?.public().to_peer_id(),
            };
            out!("{}", repo.serve_anchor(&anchor.anchor_in(&repo)?, &node.to_bytes(), &service, persist)?);
        },
        ServeCommand::Rm { anchor } => {
            for tomb in repo.unserve_anchor(&anchor.anchor_in(&repo)?)? {
                out!("{tomb}");
            }
        },
        ServeCommand::Show { anchor } => match repo.serving(&anchor.anchor_in(&repo)?)? {
            Some(serving) => {
                let node = libp2p::PeerId::from_bytes(serving.node()).map_or_else(|_| "an unreadable peer ID".to_owned(), |peer| peer.to_string());
                out!("node\t{node}");
                out!("service\t{}", serving.service());
                out!("persist\t{}", if serving.persist() { "yes" } else { "no" });
                out!("since\t{}", serving.at() / 1000);
            },
            None => out!("not served"),
        },
    }
    Ok(())
}

/// A peer's key.
#[cfg(feature = "net")]
fn peer_key(peer: &libp2p::PeerId) -> anyhow::Result<Link> {
    holokeep::keys::from_peer_id(&peer.to_string()).with_context(|| format!("{peer} isn't an ed25519 key"))
}

/// Give a mesh grants, founded by its owner's user with their root key:
/// every member is given /mesh/machine, and every other account's user
/// served /mesh/user. Returns the first grant.
#[cfg(feature = "net")]
fn found_grants(place: &holokeep::net::mesh::Place, repo: &mut Catalog, root: &holokeep::keys::Key) -> anyhow::Result<Link> {
    use holokeep::grants::{MACHINE, USER};
    let members = holokeep::net::daemon::members(place)?;
    anyhow::ensure!(members.genesis()?.is_none(), "this mesh has grants already");
    let founder = repo.speaks_for(root)?;
    anyhow::ensure!(repo.user()?.as_ref() == Some(&founder), "the mesh's grants are founded by its owner's user");
    let me = holokeep::net::mesh::node_key(&place.repo)?.public().to_peer_id();
    let mut machines = vec![peer_key(&me)?];
    for peer in members.list()?.into_keys() {
        machines.push(peer_key(&peer)?);
    }
    let mut users = Vec::new();
    if let Some(claims) = repo.claims() {
        for uid in members.others()? {
            users.extend(claims.account(uid)?.and_then(|account| account.user));
        }
    }
    let genesis = repo.batch(|repo| {
        let genesis = repo.found_grants(root)?;
        repo.grant(&genesis, &machines, &[MACHINE.to_owned()], &[])?;
        if !users.is_empty() {
            repo.grant(&genesis, &users, &[USER.to_owned()], &[])?;
        }
        anyhow::Ok(genesis)
    })?;
    members.set_genesis(&genesis)?;
    eprintln!("who's in this mesh is kept as grants from now on, founded by {}", holokeep::keys::peer_id(&founder));
    Ok(genesis)
}

/// The mesh's first grant, and every grant with what makes it count, as
/// a ticket brings them.
#[cfg(feature = "net")]
fn grant_blocks(repo: &Catalog, genesis: &Link) -> anyhow::Result<(Link, Vec<Vec<u8>>)> {
    let state = repo.grant_state(genesis)?.context("the mesh's grants aren't here")?;
    let grants: Vec<Link> = state.grants().cloned().collect();
    Ok((genesis.clone(), repo.grant_blocks(&grants, &[])?.into_iter().map(|(_, data)| data).collect()))
}

/// What an invite gives, on a mesh with grants, or the first invite of
/// the owner's account makes it: the machine, /mesh/machine; the user of
/// an account another than the owner's, /mesh/user. Returns the grants,
/// for the ticket, if there are any.
#[cfg(feature = "net")]
fn invite_grants(place: &holokeep::net::mesh::Place, uid: u32, root: &holokeep::keys::Key, peer: &libp2p::PeerId, (device, given): (&Link, &[String])) -> anyhow::Result<Option<(Link, Vec<Vec<u8>>)>> {
    use holokeep::grants::{MACHINE, USER};
    if !place.is_main() {
        anyhow::ensure!(given.is_empty(), "only the main mesh has grants to give a device anything in");
        return Ok(None);
    }
    let mut owner = Catalog::open_repo(&place.repo)?;
    let members = holokeep::net::daemon::members(place)?;
    let genesis = match members.genesis()? {
        Some(genesis) => genesis,
        None if uid == owner.uid() => found_grants(place, &mut owner, root)?,
        None => return Ok(None),
    };
    let state = owner.grant_state(&genesis)?.context("the mesh's grants aren't here")?;
    let machine = peer_key(peer)?;
    owner.batch(|owner| {
        if !state.holds(&machine, MACHINE) {
            owner.grant(&genesis, std::slice::from_ref(&machine), &[MACHINE.to_owned()], &[])?;
        }
        let user = owner.speaks_for(root)?;
        if uid != owner.uid() && !state.holds(&user, USER) {
            owner.grant(&genesis, &[user], &[USER.to_owned()], &[])?;
        }
        if !given.is_empty() {
            owner.grant_devices(root, &genesis, std::slice::from_ref(device), given, &[])?;
        }
        anyhow::Ok(())
    })?;
    grant_blocks(&owner, &genesis).map(Some)
}

/// Put what a ticket brings of a mesh's grants, which say who's in it.
#[cfg(feature = "net")]
fn join_grants(place: &holokeep::net::mesh::Place, genesis: &Link, blocks: &[Vec<u8>]) -> anyhow::Result<()> {
    let members = holokeep::net::daemon::members(place)?;
    if let Some(had) = members.genesis()? {
        anyhow::ensure!(had == *genesis, "this node's mesh has other grants: join another with --mesh");
    }
    let mut repo = Catalog::open_repo(&place.repo)?;
    repo.batch(|repo| {
        for data in blocks {
            let claim = claim::Claim::parse(data).context("a ticket's grants are claims")?;
            repo.put_block(&claim.block(), holokeep::cid::CidVersion::V1)?;
        }
        anyhow::Ok(())
    })?;
    anyhow::ensure!(repo.grant_state(genesis)?.is_some(), "the ticket's grants aren't a mesh's");
    members.set_genesis(genesis)?;
    Ok(())
}

/// Give and take away what users and machines may do in the main mesh,
/// as its owner's user, or list who holds what.
#[cfg(feature = "net")]
fn grant(place: &holokeep::net::mesh::Place, command: GrantCommand) -> anyhow::Result<()> {
    anyhow::ensure!(place.is_main(), "only the main mesh has grants");
    let members = holokeep::net::daemon::members(place)?;
    let mut repo = Catalog::open_repo(&place.repo)?;
    if matches!(command, GrantCommand::Init) {
        anyhow::ensure!(members.genesis()?.is_none(), "this mesh has grants already");
        anyhow::ensure!(repo.user()?.is_some(), "this repo has no user yet: the first invite makes one, and the mesh's grants");
        let root = root_key(&repo, &place.repo)?;
        found_grants(place, &mut repo, &root)?;
        return reload(place);
    }
    let genesis = members.genesis()?.context("this mesh has no grants: `hk node grant init` to keep who's in it as grants")?;
    let commands = |commands: Vec<String>| -> anyhow::Result<Vec<String>> {
        for command in &commands {
            anyhow::ensure!(claim::is_command(command), "not a command: {command} (lower case names, each after a /)");
        }
        Ok(commands)
    };
    match command {
        GrantCommand::Init => {},
        GrantCommand::Add { who, commands: given } => {
            out!("{}", repo.grant(&genesis, &[user_named(&who)?], &commands(given)?, &[])?);
            reload(place)?;
        },
        GrantCommand::Rm { who, commands: taken } => {
            out!("{}", repo.grant(&genesis, &[user_named(&who)?], &[], &commands(taken)?)?);
            reload(place)?;
        },
        GrantCommand::Ls => {
            let state = repo.grant_state(&genesis)?.context("the mesh's first grant isn't here")?;
            let called = holokeep::machine::Called::of(&repo, &state.holders().into_iter().map(|(who, _)| who).collect::<Vec<_>>())?;
            let name = |who: &Link| if BRIEF.get() == Some(&true) { format!("\t{}", called.one(who)) } else { String::new() };
            out!("{}{}\t/", holokeep::keys::peer_id(state.founder()), name(state.founder()));
            for (who, held) in state.holders() {
                if who != *state.founder() {
                    out!("{}{}\t{}", holokeep::keys::peer_id(&who), name(&who), if held.is_empty() { "-".to_owned() } else { held.join(" ") });
                }
            }
            if !state.waiting().is_empty() {
                eprintln!("{} grants wait for grants before them that aren't here yet", state.waiting().len());
            }
        },
    }
    Ok(())
}

fn volume(dir: &Path, mut repo: Catalog, command: VolumeCommand) -> anyhow::Result<()> {
    use std::io::IsTerminal as _;
    match command {
        VolumeCommand::Add { name, path, sqlite } => {
            let path = std::path::absolute(&path)?;
            let others = if sqlite { repo.add_sqlite_volume(&name, &path)? } else { repo.add_volume(&name, &path)? };
            for (other, risks) in others {
                eprintln!("warning: {name} shares risks with {other} ({}): one failure there loses copies on both", risks.join(", "));
            }
            let at_hand = std::env::var_os("HK_PASSPHRASE").is_some() || io::stdin().is_terminal();
            if repo.seals()?.is_empty() {
                // No user yet, so nothing to restore as
            } else if at_hand {
                eprintln!("writing {name}'s superblock, to restore this node from it alone");
                write_superblocks(dir, &repo, std::slice::from_ref(&name))?;
            } else {
                eprintln!("note: `hk volume seal {name}` writes its superblock, to restore this node from it alone");
            }
        },
        VolumeCommand::Seal { names } => {
            for path in write_superblocks(dir, &repo, &names)? {
                out!("{}", path.display());
            }
        },
        VolumeCommand::Restore { .. } => anyhow::bail!("a volume's restored into a repo that isn't there yet"),
        VolumeCommand::Ls => {
            for volume in repo.volume_list()? {
                let label: String = volume.label.iter().fold(String::new(), |mut hex, byte| {
                    let _ = write!(hex, "{byte:02x}");
                    hex
                });
                let path = volume.path.map(|path| path.display().to_string()).unwrap_or_default();
                let state = if volume.attached { "attached" } else { "detached" };
                out!("{}\t{}\t{label}\t{state}\t{}\t{path}", volume.name, volume.kind, volume.blocks);
            }
        },
        VolumeCommand::Risk(RiskCommand::Add { name, risks }) => {
            for risk in risks {
                repo.add_risk(&name, &risk)?;
            }
        },
        VolumeCommand::Risk(RiskCommand::Rm { name, risks }) => {
            for risk in risks {
                repo.remove_risk(&name, &risk)?;
            }
        },
        VolumeCommand::Risk(RiskCommand::Ls) => {
            for (name, risk, found) in repo.risk_list()? {
                out!("{name}\t{risk}\t{}", if found { "found" } else { "said" });
            }
        },
        VolumeCommand::Copy { name, cids } => {
            let cids = names_in(cids, &repo, false)?;
            let report = repo.batch(|repo| repo.copy_to(&name, &cids))?;
            out!("copied {} blocks and {} dissolved claims", report.copied, report.claims);
            if !report.unreadable.is_empty() {
                eprintln!("{} blocks couldn't be read to be copied", report.unreadable.len());
            }
        },
    }
    Ok(())
}

fn device(dir: &Path, command: DeviceCommand) -> anyhow::Result<()> {
    use holokeep::keys::{self, Key};
    let mut repo = Catalog::open_repo(dir)?;
    match command {
        DeviceCommand::List => {
            let user = repo.user()?.context("this repo has no user: it makes one when it invites a node to its mesh")?;
            let sealed = if repo.seals()?.is_empty() { "\tno sealed root here" } else { "" };
            let named = repo.latest_root()?.map_or_else(
                || "\tnamed by its root key".to_owned(),
                |(root, next)| format!("\troot {}\tnext {next}", keys::peer_id(&root)),
            );
            out!("user\t{}{sealed}{named}", keys::peer_id(&user));
            let me = repo.signer().map(Key::id);
            #[cfg(feature = "net")]
            let served = devices_served(dir, &repo, &user)?;
            #[cfg(not(feature = "net"))]
            let served: Vec<(Link, Vec<String>)> = Vec::new();
            #[cfg(feature = "net")]
            let (machines, machine) = (mesh_machines(dir, &repo)?.unwrap_or_default(), Some(peer_key(&holokeep::net::mesh::node_key(dir)?.public().to_peer_id())?));
            #[cfg(not(feature = "net"))]
            let (machines, machine): (Vec<Link>, Option<Link>) = (Vec::new(), None);
            let called = holokeep::machine::Called::of(&repo, &machines)?;
            for (device, ok) in repo.devices()? {
                let this = if me.as_ref() == Some(&device) { "\tthis node" } else if machine.as_ref() == Some(&device) { "\tthis machine" } else { "" };
                let forked = if repo.forks(&device)?.is_empty() { "" } else { "\tforked" };
                let held = served.iter().find(|(key, _)| *key == device).map(|(_, held)| held.join(" ")).filter(|held| !held.is_empty()).map(|held| format!("\t{held}")).unwrap_or_default();
                // A machine a device was split from is the mesh's still
                let state = if ok { "certified" } else if machines.contains(&device) { "machine" } else { "revoked" };
                let name = if BRIEF.get() == Some(&true) { format!("\t{}", called.one(&device)) } else { String::new() };
                out!("{}{name}\t{state}{forked}{this}{held}", keys::peer_id(&device));
            }
        },
        DeviceCommand::Restore => {
            let user = repo.batch(|repo| repo.restore_user(passphrase(false)?.as_bytes()).map_err(anyhow::Error::from))?;
            out!("user\t{}", keys::peer_id(&user));
        },
        DeviceCommand::Log { peer, claims } => {
            let device = keys::from_peer_id(&peer).context("not an ed25519 peer ID")?;
            for signed in repo.claims().context("this repo keeps no claims")?.signs_by(&device)? {
                let prev = signed.prev.map_or_else(|| "-".to_owned(), |prev| brief(&prev));
                out!("{}\t{prev}\t{}\t{}", brief(&signed.sign), signed.at, signed.claims);
                if claims {
                    for claim in repo.signed_in(&device, &signed.sign)? {
                        let what = claim.claim.as_ref().map_or_else(|| "not here\t-".to_owned(), describe_claim);
                        let state = if claim.retracted { "retracted" } else if claim.alone { "alone" } else { "shared" };
                        out!("\t{}\t{what}\t{state}", brief(&claim.cid));
                    }
                }
            }
            for fork in repo.forks(&device)? {
                eprintln!("forks at {}", fork.map_or_else(|| "its start".to_owned(), |fork| fork.to_string()));
            }
            for gap in repo.claims().context("this repo keeps no claims")?.sign_gaps(&device)? {
                eprintln!("not here: {gap}");
            }
        },
        #[cfg(feature = "net")]
        DeviceCommand::Grant { command, devices, rm } => {
            let place = holokeep::net::mesh::Place::main(dir);
            let genesis = holokeep::net::daemon::members(&place)?.genesis()?.context("this mesh has no grants: `hk node grant init` to keep who's in it as grants")?;
            anyhow::ensure!(claim::is_command(&command), "not a command: {command} (lower case names, each after a /)");
            let devices = devices.iter().map(|name| device_named(dir, &repo, name)).collect::<anyhow::Result<Vec<_>>>()?;
            let root = root_key(&repo, dir)?;
            let (add, del) = if rm { (Vec::new(), vec![command]) } else { (vec![command], Vec::new()) };
            out!("{}", repo.batch(|repo| repo.grant_devices(&root, &genesis, &devices, &add, &del))?);
            reload(&place)?;
        },
        DeviceCommand::Revoke { peer, until, dry_run, yes } => revoke_device(dir, &repo, &peer, &until, dry_run, yes)?,
        DeviceCommand::Passphrase => change_passphrase(dir, &mut repo)?,
        DeviceCommand::Recovery { check } => recovery(dir, &mut repo, check)?,
        DeviceCommand::Rotate { until, new_passphrase } => {
            let until = names_in(until, &repo, false)?;
            rotate(dir, &mut repo, until, new_passphrase)?;
        },
        DeviceCommand::Split { until } => {
            let user = repo.user()?.context("this repo has no user: it makes one when it invites a node to its mesh")?;
            #[cfg(feature = "net")]
            {
                let me = holokeep::net::mesh::node_key(dir)?.public().to_peer_id();
                let machines = mesh_machines(dir, &repo)?.context("the mesh has no grants, so the machine would be the mesh's by nothing once it's no device: `hk node grant init` first")?;
                anyhow::ensure!(machines.contains(&peer_key(&me)?), "this machine isn't given /mesh/machine in the mesh's grants, so it would be the mesh's by nothing once it's no device");
            }
            let root = root_key(&repo, dir)?;
            let until = names_in(until, &repo, false)?;
            let count = split(dir, &mut repo, &root, until)?;
            out!("{}", keys::peer_id(&repo.signer().context("no key")?.id()));
            eprintln!("this account signs for {} with a key of its own now, above; the machine key's {count} claims signed by it alone are signed again with it", keys::peer_id(&user));
            #[cfg(feature = "net")]
            reload(&holokeep::net::mesh::Place::main(dir))?;
            eprintln!("restart the mount, if it's running: what it signs with the machine key is refused now");
        },
    }
    Ok(())
}

/// Commit to the next root key, or check the recovery code: see
/// `DeviceCommand::Recovery`.
fn recovery(dir: &Path, repo: &mut Catalog, check: bool) -> anyhow::Result<()> {
    use holokeep::keys::{self, Cost};
    if check {
        // Not saying which key, which stays hidden till it's used
        repo.next_key(keys::recovery_secret(&recovery_code()?).as_bytes())?;
        out!("opens");
        return Ok(());
    }
    anyhow::ensure!(repo.first()?.is_none(), "the user's named by a first event already, committed to the key to succeed the root: `hk device recovery --check` checks its code");
    let root = root_key(repo, dir)?;
    let code = keys::recovery_code()?;
    let user = repo.batch(|repo| repo.name_user(&root, keys::recovery_secret(&code).as_bytes(), Cost::RECOMMENDED))?;
    eprintln!("named the user {} by a first event, in place of their root key, which speaks for them as before; the other machines take the name up once they hear", keys::peer_id(&user));
    eprintln!("committed the root key to the key to succeed it, sealed under this recovery code:");
    out!("{}", *code);
    eprintln!("write it down and keep it off these machines: it's shown this once, can't be made again, and rotating the root takes it");
    Ok(())
}

/// The recovery code: `HK_RECOVERY_CODE` if it's set, otherwise asked for.
fn recovery_code() -> anyhow::Result<zeroize::Zeroizing<String>> {
    Ok(match std::env::var("HK_RECOVERY_CODE") {
        Ok(code) => zeroize::Zeroizing::new(code),
        Err(_) => zeroize::Zeroizing::new(rpassword::prompt_password("recovery code: ")?),
    })
}

/// A new passphrase for the user's root key, other than `old`:
/// `HK_NEW_PASSPHRASE` if it's set, otherwise asked for twice.
fn new_passphrase(old: &str) -> anyhow::Result<zeroize::Zeroizing<String>> {
    let new: zeroize::Zeroizing<String> = if let Ok(new) = std::env::var("HK_NEW_PASSPHRASE") {
        new.into()
    } else {
        let ask = |prompt| rpassword::prompt_password(prompt).map(zeroize::Zeroizing::new);
        let new = ask("the new passphrase: ")?;
        anyhow::ensure!(*ask("again: ")? == *new, "those didn't match");
        new
    };
    anyhow::ensure!(!new.is_empty(), "the passphrase can't be empty");
    anyhow::ensure!(*new != *old, "that's the passphrase already");
    Ok(new)
}

/// Seal again, with the passphrase, what holds the user's root key sealed
/// besides the repo: the vault, for friends holding it, and this
/// machine's superblocks.
fn reseal_beyond(dir: &Path, repo: &mut Catalog, passphrase: &str) -> anyhow::Result<()> {
    use holokeep::keys::Cost;
    if holokeep::vault::reseal(repo, dir, passphrase.as_bytes(), Cost::RECOMMENDED)? {
        eprintln!("sealed the vault again, for friends holding it");
    }
    for path in write_superblocks_with(dir, repo, &[], passphrase)? {
        eprintln!("wrote {} again", path.display());
    }
    Ok(())
}

/// Change the user's passphrase: see `DeviceCommand::Passphrase`.
fn change_passphrase(dir: &Path, repo: &mut Catalog) -> anyhow::Result<()> {
    use holokeep::keys::Cost;
    anyhow::ensure!(!repo.seals()?.is_empty(), "this repo has no sealed root key for its user");
    let old = passphrase(false)?;
    let root = repo.root(old.as_bytes())?;
    let new = new_passphrase(&old)?;
    repo.batch(|repo| repo.change_passphrase(&root, new.as_bytes(), Cost::RECOMMENDED))?;
    eprintln!("sealed the root key with the new passphrase; the old one opens nothing here, nor on the other machines once they hear");
    reseal_beyond(dir, repo, &new)?;
    eprintln!("copies taken already still open with the old passphrase: on each other machine with volumes, `hk volume seal` writes its superblocks again");
    Ok(())
}

/// Have the running daemon fetch the signs missing from a key's chain, till
/// no more come: each may follow another that's missing too.
#[cfg(feature = "net")]
fn fetch_gaps(dir: &Path, claims: &holokeep::store::ClaimStore, key: &Link) -> anyhow::Result<()> {
    let place = holokeep::net::mesh::Place::main(dir);
    let mut asked = std::collections::HashSet::new();
    loop {
        let ask: Vec<Link> = claims.sign_gaps(key)?.into_iter().filter(|cid| asked.insert(cid.to_bytes())).collect();
        if ask.is_empty() || holokeep::net::daemon::fetch_blocks(&place, &ask)?.is_none() {
            return Ok(());
        }
    }
}

/// Fetch the signs missing from a key's chain from members, as a node's
/// sent only those of what it holds: what's trusted up to a sign is found
/// by following the chain back from it, which ends where one's missing.
/// Says so if some are nowhere to be had.
#[cfg_attr(not(feature = "net"), allow(unused_variables))]
fn mend_chain(dir: &Path, repo: &Catalog, key: &Link) -> anyhow::Result<()> {
    let claims = repo.claims().context("this repo keeps no claims")?;
    #[cfg(feature = "net")]
    fetch_gaps(dir, claims, key)?;
    let missing = claims.sign_gaps(key)?;
    if !missing.is_empty() {
        eprintln!(
            "warning: {} of {}'s signs aren't here or on any connected member, so what it signed before them can't be told from what a thief might have: it isn't trusted{}",
            missing.len(),
            holokeep::keys::peer_id(key),
            if cfg!(feature = "net") { " (is `hk node run` running, and is every machine connected?)" } else { "" },
        );
    }
    Ok(())
}

/// Rotate the user's root key: see `DeviceCommand::Rotate`.
fn rotate(dir: &Path, repo: &mut Catalog, until: Vec<Link>, change: bool) -> anyhow::Result<()> {
    use holokeep::keys::{self, Cost};
    let (signing, _) = repo.latest_root()?.context("the user isn't named by a first event, so there's no key to rotate to: `hk device recovery` names them so")?;
    mend_chain(dir, repo, &signing)?;
    let claims = repo.claims().context("this repo keeps no claims")?;
    let cutoffs = if until.is_empty() {
        let heads = claims.sign_heads(&signing)?;
        anyhow::ensure!(heads.len() <= 1, "the old root's chain of signs forks, a copy of it having signed: --until each sign to trust, of these, one for each fork ({})", heads.iter().map(ToString::to_string).collect::<Vec<_>>().join(" "));
        heads
    } else {
        until
    };
    let old_passphrase = passphrase(false)?;
    let old = repo.root(old_passphrase.as_bytes())?;
    let next = repo.next_key(keys::recovery_secret(&recovery_code()?).as_bytes())?;
    let passphrase = if change { new_passphrase(&old_passphrase)? } else { old_passphrase };
    let code = keys::recovery_code()?;
    let secret = keys::recovery_secret(&code);
    let rotation = holokeep::store::Rotation { passphrase: passphrase.as_bytes(), code: secret.as_bytes(), cost: Cost::RECOMMENDED, cutoffs: &cutoffs };
    let root = repo.batch(|repo| repo.rotate_root(&old, &next, rotation))?;
    eprintln!("rotated the user's root to {}, which signs again what the old root signed; what the old root signs from now on counts nowhere, once the other machines hear", keys::peer_id(&root));
    reseal_beyond(dir, repo, &passphrase)?;
    eprintln!("committed the new root to a key to succeed it, sealed under this recovery code:");
    out!("{}", *code);
    eprintln!("write it down and keep it off these machines, in place of the old one, which opens nothing now: it's shown this once");
    Ok(())
}

/// Give the account running this a device key of its own, apart from the
/// machine's, with the root: see `DeviceCommand::Split`. The key's kept
/// in `accounts/` only once the claims saying so are in. Returns how many
/// claims were signed again.
fn split(dir: &Path, repo: &mut Catalog, root: &holokeep::keys::Key, until: Vec<Link>) -> anyhow::Result<usize> {
    use holokeep::keys::{self, Key};
    let uid = repo.uid();
    anyhow::ensure!(uid == rustix::process::getuid().as_raw(), "a device key of their own is for the account running this");
    let own = keys::own_key(dir, uid);
    anyhow::ensure!(!own.exists(), "this account has a device key of its own already, {}", own.display());
    let machine = repo.signer().context("this repo has no key to sign with")?.id();
    mend_chain(dir, repo, &machine)?;
    let claims = repo.claims().context("this repo keeps no claims")?;
    let cutoffs = if until.is_empty() {
        let heads = claims.sign_heads(&machine)?;
        anyhow::ensure!(heads.len() <= 1, "the machine key's chain of signs forks, a copy of it having signed: --until each sign to trust, of these, one for each fork ({})", heads.iter().map(ToString::to_string).collect::<Vec<_>>().join(" "));
        heads
    } else {
        until
    };
    let device = Key::generate()?;
    let pending = own.with_extension("split");
    device.save(&pending)?;
    let count = repo.batch(|repo| repo.split(root, device, &cutoffs))?;
    std::fs::rename(&pending, &own)?;
    Ok(count)
}

/// The machines the main mesh's grants give /mesh/machine, if it has
/// grants.
#[cfg(feature = "net")]
fn mesh_machines(dir: &Path, repo: &Catalog) -> anyhow::Result<Option<Vec<Link>>> {
    let Some(genesis) = holokeep::net::daemon::members(&holokeep::net::mesh::Place::main(dir))?.genesis()? else {
        return Ok(None);
    };
    let state = repo.grant_state(&genesis)?.context("the mesh's grants aren't here")?;
    Ok(Some(state.holders().into_iter().map(|(who, _)| who).filter(|who| state.holds(who, holokeep::grants::MACHINE)).collect()))
}

/// A device of the user's, by the name it goes by here or its peer ID:
/// a machine, or one of the mesh's machines a device was split from,
/// which serving nothing isn't known as one otherwise.
#[cfg(feature = "net")]
fn device_named(dir: &Path, repo: &Catalog, name: &str) -> anyhow::Result<Link> {
    if let Some(key) = holokeep::machine::named(repo, name)? {
        return Ok(key);
    }
    let machines = mesh_machines(dir, repo)?.unwrap_or_default();
    if let Some((key, _)) = repo.device_names()?.into_iter().find(|(key, called)| called == name && machines.contains(key)) {
        return Ok(key);
    }
    key_named(name).with_context(|| format!("no device goes by {name} here"))
}

/// What keys are called in listings here: the user's machines a device
/// was split from count as theirs still (see `holokeep::machine::Called`).
fn called(dir: &Path, repo: &Catalog) -> anyhow::Result<holokeep::machine::Called> {
    #[cfg(feature = "net")]
    let machines = mesh_machines(dir, repo).ok().flatten().unwrap_or_default();
    #[cfg(not(feature = "net"))]
    let machines: Vec<Link> = { let _ = dir; Vec::new() };
    Ok(holokeep::machine::Called::of(repo, &machines)?)
}

/// What each of the user's devices holds in their name, as the main
/// mesh's grants say (see `hk device grant`): nothing, without them.
#[cfg(feature = "net")]
fn devices_served(dir: &Path, repo: &Catalog, user: &Link) -> anyhow::Result<Vec<(Link, Vec<String>)>> {
    let genesis = holokeep::net::daemon::members(&holokeep::net::mesh::Place::main(dir))?.genesis()?;
    Ok(genesis.map(|genesis| repo.grant_state(&genesis)).transpose()?.flatten().map(|state| state.served(user)).unwrap_or_default())
}

/// A claim's kind and targets, tab-separated.
fn describe_claim(claim: &claim::Claim) -> String {
    let targets: Vec<String> = claim.target().iter().map(brief).collect();
    format!("{}\t{}", claim.kind(), targets.join(" "))
}

/// Revoke a device, saying first what'd stop counting.
fn revoke_device(dir: &Path, repo: &Catalog, peer: &str, until: &[String], dry_run: bool, yes: bool) -> anyhow::Result<()> {
    use holokeep::keys;
    let device = keys::from_peer_id(peer).context("not an ed25519 peer ID")?;
    anyhow::ensure!(repo.signer().is_some_and(|key| key.id() != device), "a node can't revoke itself");
    #[cfg(feature = "net")]
    anyhow::ensure!(holokeep::keys::from_peer_id(&holokeep::net::mesh::node_key(dir)?.public().to_peer_id().to_string()).is_none_or(|machine| machine != device), "a node can't revoke the machine it's on");
    let now = || std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |since| since.as_secs());
    mend_chain(dir, repo, &device)?;
    let mut trusted = Vec::new();
    if until.is_empty() {
        trusted.extend(repo.cutoff_at(&device, now())?);
    }
    for until in until {
        match until.parse::<u64>() {
            Ok(at) => trusted.extend(repo.cutoff_at(&device, at)?),
            Err(_) => trusted.push(match until.parse::<Link>() {
                Ok(sign) => sign,
                Err(_) => short_named(repo, Path::new(until), anyhow::anyhow!("--until is neither a sign nor a time"))?,
            }),
        }
    }
    let costs = repo.revocation_costs(&device, &trusted)?;
    if dry_run {
        for claim in &costs {
            out!("{}\t{}", claim.cid(), describe_claim(claim));
        }
        eprintln!("{} claims would stop counting", costs.len());
        return Ok(());
    }
    if !costs.is_empty() {
        eprintln!("{} claims would stop counting, signed by {peer} alone:", costs.len());
        for claim in &costs {
            eprintln!("  {}\t{}", claim.cid(), describe_claim(claim));
        }
        if !yes {
            use std::io::IsTerminal as _;
            anyhow::ensure!(io::stdin().is_terminal(), "not revoking: --yes to go ahead, or --until to trust what signed them");
            eprint!("revoke it all the same? [y/N] ");
            let mut answer = String::new();
            io::stdin().read_line(&mut answer)?;
            anyhow::ensure!(matches!(answer.trim(), "y" | "Y" | "yes"), "not revoking");
        }
    }
    let root = root_key(repo, dir)?;
    let mut repo = Catalog::open_repo(dir)?;
    let resigned = repo.batch(|repo| repo.revoke_trusting(&root, &device, &trusted))?;
    out!("revoked {peer}; signed {resigned} of its claims again");
    #[cfg(feature = "net")]
    shut_out(dir, &repo, &device)?;
    Ok(())
}

/// Take away what makes a revoked device one of a mesh's, a machine or a
/// client, in each mesh this account's in, if its grants say it is.
///
/// It was given that by a grant that still counts, whoever signed it, so
/// revoking alone leaves it let in. A mesh with no grants lets in its
/// roster, which revoking can't change: that's said, with what will.
#[cfg(feature = "net")]
fn shut_out(dir: &Path, repo: &Catalog, device: &Link) -> anyhow::Result<()> {
    use holokeep::net::mesh::Place;
    let main = Place::main(dir);
    let uid = rustix::process::getuid().as_raw();
    let mut places = vec![main.clone()];
    for (name, of) in holokeep::net::daemon::members(&main)?.meshes()? {
        if of == uid {
            places.push(Place::new(dir, &name));
        }
    }
    for place in &places {
        shut_out_of(place, repo, device)?;
    }
    Ok(())
}

/// Take away a revoked device's `/mesh/machine` and `/mesh/client` in one
/// mesh, as `shut_out` does.
#[cfg(feature = "net")]
fn shut_out_of(place: &holokeep::net::mesh::Place, repo: &Catalog, device: &Link) -> anyhow::Result<()> {
    use holokeep::grants::{CLIENT, MACHINE};
    let peer = holokeep::keys::peer_id(device);
    let named = if place.is_main() { String::new() } else { format!(" --mesh {}", place.mesh) };
    let members = holokeep::net::daemon::members(place)?;
    let Some(genesis) = members.genesis()? else {
        if members.list()?.keys().any(|member| member.to_string() == peer) {
            eprintln!("warning: {peer} is still in the roster of {}, which has no grants: `hk node forget {peer}{named}`", place.mesh);
        }
        return Ok(());
    };
    let Some(state) = repo.grant_state(&genesis)? else {
        return Ok(());
    };
    let held: Vec<String> = [MACHINE, CLIENT].into_iter().filter(|command| state.holds(device, command)).map(str::to_owned).collect();
    if held.is_empty() {
        return Ok(());
    }
    match repo.grant(&genesis, std::slice::from_ref(device), &[], &held) {
        Ok(_) => {
            eprintln!("took {} away from it in {}, so that mesh lets it in no more", held.join(" and "), place.mesh);
            reload(place)
        },
        Err(e) => {
            eprintln!("warning: it's still let in to {}, holding {}: {e}", place.mesh, held.join(" and "));
            Ok(())
        },
    }
}

/// A duration, in seconds: a number and a unit, `s`, `m`, `h`, `d` or `w`.
#[cfg(feature = "net")]
fn parse_lasting(text: &str) -> Result<u64, String> {
    let split = text.find(|c: char| !c.is_ascii_digit()).unwrap_or(text.len());
    let (number, unit) = text.split_at(split);
    let number: u64 = number.parse().map_err(|_| format!("not a duration: {text} (as 90s, 30m, 12h, 7d or 2w)"))?;
    let scale = match unit {
        "s" => 1,
        "m" => 60,
        "h" => 3600,
        "d" => 86_400,
        "w" => 604_800,
        _ => return Err(format!("not a unit of time: {unit:?} (s, m, h, d or w)")),
    };
    number.checked_mul(scale).filter(|&secs| secs > 0).ok_or_else(|| format!("not a duration: {text}"))
}

/// When something lasting so long from now ends, in seconds since the
/// epoch.
#[cfg(feature = "net")]
fn ending(lasting: Option<u64>) -> Option<u64> {
    let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |since| since.as_secs());
    lasting.map(|secs| now.saturating_add(secs))
}

/// How long till a time, in seconds since the epoch, roughly: in its
/// largest two units.
#[cfg(feature = "net")]
fn left(until: u64) -> String {
    let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |since| since.as_secs());
    let secs = until.saturating_sub(now);
    let parts = [(secs / 86_400, "d"), (secs / 3600 % 24, "h"), (secs / 60 % 60, "m"), (secs % 60, "s")];
    let shown: Vec<String> = parts.iter().skip_while(|(n, _)| *n == 0).take(2).filter(|(n, _)| *n > 0).map(|(n, unit)| format!("{n}{unit}")).collect();
    if shown.is_empty() { "0s".to_owned() } else { shown.join(" ") }
}

/// Commands on an anchor, by name or in full.
#[cfg(feature = "net")]
fn anchor_commands(commands: &[String]) -> anyhow::Result<Vec<String>> {
    use holokeep::grants::{ANCHOR, ANCHOR_GRANT, READ, WRITE};
    commands
        .iter()
        .map(|command| match command.as_str() {
            "read" => Ok(READ.to_owned()),
            "write" => Ok(WRITE.to_owned()),
            "grant" => Ok(ANCHOR_GRANT.to_owned()),
            "all" => Ok(ANCHOR.to_owned()),
            other if claim::is_command(other) && claim::covers(ANCHOR, other) => Ok(other.to_owned()),
            other => Err(anyhow::anyhow!("not a command on an anchor: {other} (read, write, grant, all, or one under /anchor)")),
        })
        .collect()
}

/// Give or take away what a user may do with a view of an anchor: the
/// acting user's own, or one they may pass on. Giving, `until` says till
/// when, if it's not for good. Taking write away, the user's latest sets
/// in the view stand.
#[cfg(feature = "net")]
fn share(dir: Option<&PathBuf>, repo: &Catalog, anchor: &Link, who: &str, commands: &[String], give: bool, until: Option<u64>) -> anyhow::Result<()> {
    use holokeep::grants::WRITE;
    anyhow::ensure!(holokeep::claim::is_anchor(anchor), "{anchor} isn't an anchor");
    let place = holokeep::net::mesh::Place::main(&repo_dir(dir.cloned())?);
    let genesis = holokeep::net::daemon::members(&place)?.genesis()?.context("the mesh has no grants: `hk node grant init` first")?;
    let commands = anchor_commands(commands)?;
    let who = user_named(who)?;
    let cid = if give {
        repo.grant_on_until(&genesis, anchor, std::slice::from_ref(&who), &commands, &[], &[], until)?
    } else {
        let stands = if commands.iter().any(|command| claim::covers(command, WRITE)) {
            let view = holokeep::claim::viewed(anchor).map_or_else(|| repo.user().ok().flatten().and_then(|me| holokeep::claim::view(anchor, &me)), |_| Some(anchor.clone()));
            view.map(|view| repo.latest_sets_by(&view, &who)).transpose()?.unwrap_or_default()
        } else {
            Vec::new()
        };
        repo.grant_on(&genesis, anchor, std::slice::from_ref(&who), &[], &commands, &stands)?
    };
    out!("{cid}");
    reload(&place)
}

/// What `hk add` has added: its root, each file that isn't empty, and when
/// each file and directory was last modified.
struct Added {
    root: Link,
    files: Vec<(PathBuf, Link)>,
    mtimes: Vec<(Link, i64)>,
}

/// Add a file or directory, returning its root.
/// Import a path, or stdin for `-`, printing what's added. Returns the
/// root, and the tags each file named with an extension is to have (see
/// `holokeep::tags::extensions`), as a name gives a hint of what the bytes
/// are that the CID alone doesn't.
fn add(importer: &Importer, path: &Path, quiet: bool, sink: &mut impl BlockSink) -> anyhow::Result<Added> {
    if path == Path::new("-") {
        let root = importer.add_file(std::io::stdin().lock(), sink)?;
        out!("{}", root.cid);
        return Ok(Added { root: root.cid.into(), files: Vec::new(), mtimes: Vec::new() });
    }

    // Report paths relative to the parent, like Kubo
    let base = path.parent().unwrap_or_else(|| Path::new(""));
    let (mut files, mut mtimes) = (Vec::new(), Vec::new());
    let mut report = |p: &Path, link: &dag::DagLink| {
        if !quiet {
            let rel = p.strip_prefix(base).unwrap_or(p);
            out!("added {} {}", link.cid, rel.display());
        }
        mtimes.extend(holokeep::import::mtime(p).map(|mtime| (link.cid.clone().into(), mtime)));
        if std::fs::symlink_metadata(p).is_ok_and(|meta| meta.is_file() && meta.len() > 0) {
            files.push((p.to_path_buf(), link.cid.clone().into()));
        }
    };
    let Some(root) = importer.add_path(path, sink, &mut report)? else {
        anyhow::bail!("unsupported file type: {}", path.display());
    };
    if quiet {
        out!("{}", root.cid);
    }
    Ok(Added { root: root.cid.into(), files, mtimes })
}


/// Ask a node to tag what's been added, and say when it was last modified,
/// a few hundred blocks at a time.
#[cfg(feature = "net")]
fn ask_said(added: &Added, ask: &mut impl FnMut(Vec<String>) -> anyhow::Result<()>) -> anyhow::Result<()> {
    use std::io::Read as _;
    use holokeep::tags::{extensions, sniff};
    let mut by_tag: std::collections::BTreeMap<String, Vec<String>> = std::collections::BTreeMap::new();
    for files in added.files.chunks(sniff::BATCH) {
        // One that's gone since reads as empty, which is of no type
        let heads: Vec<Vec<u8>> = files.iter().map(|(path, _)| {
            let mut head = Vec::new();
            let read = std::fs::File::open(path).and_then(|file| file.take(sniff::SNIFFED.try_into().unwrap_or(u64::MAX)).read_to_end(&mut head));
            read.map_or_else(|_| Vec::new(), |_| head)
        }).collect();
        for ((path, cid), types) in files.iter().zip(sniff::sniff(&heads)?) {
            for tag in path.file_name().map(extensions).unwrap_or_default().into_iter().chain(types) {
                by_tag.entry(tag).or_default().push(cid.to_string());
            }
        }
    }
    for (tag, cids) in by_tag {
        for some in cids.chunks(500) {
            ask(["tag".to_owned(), "add".to_owned(), tag.clone()].into_iter().chain(some.iter().cloned()).collect())?;
        }
    }
    for some in added.mtimes.chunks(250) {
        let times = some.iter().flat_map(|(cid, mtime)| [cid.to_string(), mtime.to_string()]);
        // It's been added all the same, by a node too old to be told
        if let Err(e) = ask(["attr".to_owned(), "mtime".to_owned()].into_iter().chain(times).collect()) {
            eprintln!("added, but not when it was last modified: {e}");
            break;
        }
    }
    Ok(())
}

/// A block's links, or the blocks linking to it.
fn refs(repo: &Catalog, cid: &Link, back: bool) -> anyhow::Result<()> {
    if back {
        let mut out = io::BufWriter::new(io::stdout().lock());
        for source in repo.backrefs(cid.multihash())? {
            for cid in repo.cids(source.as_ref())? {
                writeln!(out, "{}", brief(&cid))?;
            }
        }
        Ok(out.flush()?)
    }
    else {
        let block = repo.get_block(cid)?.with_context(|| format!("block {cid} not found"))?;
        let mut out = io::BufWriter::new(io::stdout().lock());
        for link in links::links(cid.codec(), block.data())? {
            writeln!(out, "{}", brief(&link))?;
        }
        Ok(out.flush()?)
    }
}

/// Import, export or fetch whole DAGs.
fn compact(repo: &Catalog, compact: Compact) -> anyhow::Result<()> {
    // What the database holds that a kept file would, as big, moved out
    // first, so what it took is free to give back
    if !compact.dry_run {
        let done = repo.rehome(u64::MAX)?;
        if done.files > 0 {
            eprintln!("kept {} files whole, {} out of the database", done.files, health::bytes(done.bytes));
        }
    }
    let mut refused = Vec::new();
    repo.compact(compact, &mut |done| {
        let outcome = match done.outcome {
            Outcome::AlreadyCompact => "already compact".to_owned(),
            Outcome::WouldCompact => "would compact".to_owned(),
            Outcome::Compacted { took, wal_left: false } => format!("compacted in {:.2}s", took.as_secs_f64()),
            Outcome::Compacted { took, wal_left: true } => format!("compacted in {:.2}s, its WAL not emptied since a reader's still on it; compact again, or it goes once nothing has it open", took.as_secs_f64()),
            Outcome::TooLong => "refused: big enough that writers might give up waiting for it".to_owned(),
            Outcome::NoRoom { needed, available } => format!("refused: needs {} for its WAL, {} left", health::bytes(needed), health::bytes(available)),
        };
        out!("{}\t{}\t{}\t{outcome}", done.volume, done.before, done.after);
        if done.outcome.refused() {
            refused.push((done.volume.clone(), done.outcome));
        }
    })?;
    match refused.iter().find(|(_, outcome)| *outcome == Outcome::TooLong) {
        Some(_) => anyhow::bail!("not all compacted: stop any mount or node using this repo, then use --long"),
        None if !refused.is_empty() => anyhow::bail!("not all compacted: too little disk left"),
        None => Ok(()),
    }
}

fn git_import(repo: Option<PathBuf>, git: &Path, no_keep: bool) -> anyhow::Result<()> {
    use std::collections::{BTreeMap, HashSet};
    let refs = holokeep::git::refs(git)?;
    open_repo(repo)?.batch_breathing(|repo| {
        let mut imported: HashSet<Vec<u8>> = HashSet::new();
        let mut linked: BTreeMap<Vec<u8>, Link> = BTreeMap::new();
        let have = |link: &Link| repo.get_block(link).ok().flatten();
        let count = holokeep::git::objects(git, &have, &mut |object| {
            let block = &object.block;
            linked.extend(holokeep::git::links(block.data())?.into_iter().map(|link| (link.to_bytes(), link)));
            // A pack's delta kept as a delta, where its base is
            let provenance = object.delta.as_ref().map_or(holokeep::dag::Provenance::Unknown, |(base, delta)| {
                holokeep::dag::Provenance::Delta { base: base.multihash(), delta }
            });
            repo.put_block_from(block, holokeep::cid::CidVersion::V1, provenance).map_err(|e| io::Error::other(e.to_string()))?;
            imported.insert(Link::from(block.cid().clone()).to_bytes());
            repo.breathe().map_err(|e| io::Error::other(e.to_string()))?;
            Ok(())
        })?;
        // What's linked to but isn't anywhere here, as a submodule's
        // commits
        let mut elsewhere = 0usize;
        for (bytes, link) in &linked {
            if !imported.contains(bytes) && repo.get_block(link)?.is_none() {
                elsewhere = elsewhere.saturating_add(1);
            }
        }
        let mut kept: HashSet<Vec<u8>> = HashSet::new();
        for (name, link) in &refs {
            if !no_keep && kept.insert(link.to_bytes()) {
                repo.keep(link)?;
            }
            out!("{} {name}", brief(link));
        }
        eprintln!("imported {count} objects{}", if elsewhere == 0 { String::new() } else { format!(", {elsewhere} linked to from elsewhere") });
        // What came whole, as loose objects do, kept as deltas on the
        // version after it
        let deltas = repo.git_deltas()?;
        if deltas.deltas > 0 {
            eprintln!("{} kept as deltas on the versions after them", deltas.deltas);
        }
        anyhow::Ok(())
    })
}

/// What a running mount has written and not yet committed, committed now,
/// so `hk fs` sees the soup as the mount shows it, though an anchor written
/// to often is committed only every two minutes: asked of the mount, which
/// takes it up at its next tick. Given up on after a while, as the mount may
/// be of another repo, or what's written may still be open and unsynced.
/// Whether it did.
fn commit_whats_written(dir: &Path, repo: &Catalog) -> bool {
    if holokeep::fs::mount_points().is_empty() || !repo.mounts().is_ok_and(|mounts| mounts.iter().any(|mount| mount.overlay)) {
        return false;
    }
    let asked = dir.join("work").join(holokeep::store::overlay::COMMIT_NOW);
    if std::fs::write(&asked, b"").is_err() {
        return false;
    }
    let started = std::time::Instant::now();
    while asked.exists() && started.elapsed() < std::time::Duration::from_secs(10) {
        std::thread::sleep(std::time::Duration::from_millis(50));
    }
    if asked.exists() {
        eprintln!("the mount hasn't committed what's written yet, so this may not see it");
        return false;
    }
    true
}

/// What's at a path of the soup, as `fs::find` finds it, looked for again
/// once a running mount's committed what's written, if nothing was there:
/// a file written just now may not be yet.
fn find_as_written(repo: &Catalog, path: &Path) -> holokeep::store::Result<holokeep::fs::Found> {
    let found = holokeep::fs::find(repo, path);
    if found.as_ref().is_ok_and(|found| found.at.is_some()) {
        return found;
    }
    match repo.repo_dir() {
        Some(dir) if commit_whats_written(dir, repo) => holokeep::fs::find(repo, path),
        _ => found,
    }
}

/// `hk fs log`: each version of what's at a path.
fn fs_log(dir: &Path, repo: &Catalog, path: &Path) -> anyhow::Result<()> {
    use holokeep::fs;
    let (anchor, rel) = fs::logged(repo, &fs::soup_path(path))?;
    out!("anchor\t{anchor}");
    if !rel.as_os_str().is_empty() {
        out!("in\t{}", rel.display());
    }
    let versions = fs::log(repo, &anchor, &rel)?;
    let now = health::now();
    let called = called(dir, repo)?;
    for version in &versions {
        let (cid, size) = match &version.was {
            fs::Was::There(cid, size) => (brief(cid), size.map_or_else(|| "-".to_owned(), health::bytes)),
            fs::Was::Absent | fs::Was::NotHere => ("-".to_owned(), "-".to_owned()),
        };
        let by = match (version.by.is_empty(), BRIEF.get() == Some(&true)) {
            (true, _) => "unsigned".to_owned(),
            (false, true) => called.all(&version.by),
            (false, false) => version.by.iter().map(holokeep::keys::peer_id).collect::<Vec<_>>().join(","),
        };
        let at = i64::try_from(version.at).unwrap_or(i64::MAX);
        let (ago, change, head) = (health::ago(at, now), version.change.word(), if version.head { "\thead" } else { "" });
        if BRIEF.get() == Some(&true) {
            // The set's most often a claim held whole in its CID,
            // which would be most of the line
            out!("{ago}\t{change}\t{cid}\t{size}\tby {by}{head}");
        } else {
            out!("{}\t{ago}\t{change}\t{cid}\t{size}\tby {by}\tset {}{head}", version.at, version.set);
        }
    }
    if versions.is_empty() {
        eprintln!("no version of it: nothing's been there");
    }
    Ok(())
}

/// The commands that say things of blocks, and find them by what's said.
fn said_and_found(repo: Option<PathBuf>, command: Command) -> anyhow::Result<()> {
    match command {
        Command::Tag(command) => tag_here_or_there(repo, command),
        Command::Note { what, text, from, rm } => note(repo, what, text, from, rm),
        Command::Attr(command) => attr(repo, command),
        Command::Extract { name, what } => extract(repo, &name, what),
        Command::Find { words } => find(repo, &words),
        _ => Ok(()),
    }
}

/// What's said of what's at a path, for `hk fs stat`: what machines say
/// differently, each.
fn stat_said(repo: &Catalog, located: &holokeep::fs::Found, cid: &Link) -> anyhow::Result<()> {
    let own = match holokeep::export::stat(repo, cid) {
        Ok(holokeep::export::Kind::File(_, meta) | holokeep::export::Kind::Directory(meta)) => meta.mtime.map(|(seconds, _)| seconds),
        _ => None,
    };
    if let Some(mtime) = own.map_or_else(|| repo.mtime_of(cid.multihash()), |own| Ok(Some(own)))? {
        out!("modified\t{}", when(mtime));
    }
    for (name, heads) in repo.attrs_of(is_at(repo, located, cid).multihash())?.into_iter().filter(|(name, _)| name != Attr::MTIME) {
        let label = match name.as_str() {
            Attr::NOTE => "note",
            Attr::SOURCE => "from",
            other => other,
        };
        for (_, attr) in heads {
            if let Some(value) = attr.value() {
                out!("{label}\t{}", one_line(&value.to_string()));
            }
        }
    }
    made_said(repo, cid, ["made from", "made into"])
}

/// What's said of as being at a path: the anchor, at the top of one or a
/// mount point, which stays it whatever it becomes, else the block.
fn is_at(repo: &Catalog, located: &holokeep::fs::Found, cid: &Link) -> Link {
    if let Some(anchor) = located.anchor.as_ref().filter(|_| located.rel.as_os_str().is_empty()) {
        return anchor.clone();
    }
    holokeep::fs::mount_point(repo, cid).unwrap_or_default().unwrap_or_else(|| cid.clone())
}

/// Text as one line of a listing, each tab and newline in it a space.
fn one_line(text: &str) -> String {
    text.trim_end().replace(['\t', '\n', '\r'], " ")
}

/// What something named is, to say things of.
fn said_of(repo: &Catalog, named: Named) -> anyhow::Result<Link> {
    let path = match named {
        Named::Cid(cid) => return Ok(cid),
        Named::Path(path) => path,
    };
    match holokeep::fs::find(repo, &holokeep::fs::soup_path(&path)) {
        Ok(located) => match located.at.clone().or_else(|| located.anchor.clone()) {
            Some(cid) => Ok(is_at(repo, &located, &cid)),
            None => anyhow::bail!("{}: nothing yet", path.display()),
        },
        Err(e) => short_named(repo, &path, e.into()),
    }
}

/// What something named is now, its contents: for an anchor, what it is.
fn contents_of(repo: &Catalog, named: Named) -> anyhow::Result<Link> {
    let what = match &named {
        Named::Path(path) => holokeep::fs::find(repo, &holokeep::fs::soup_path(path)).ok().and_then(|located| located.at),
        Named::Cid(_) => None,
    };
    let what = what.map_or_else(|| said_of(repo, named), Ok)?;
    if holokeep::claim::is_anchor(&what) {
        return repo.anchor_value(&what)?.with_context(|| format!("{what}: nothing yet"));
    }
    Ok(what)
}

/// A block's names, as they're listed, or itself by its CID if it has none.
fn names_shown(cid: &Link, names: &Names) -> Vec<String> {
    if names.is_empty() { vec![brief(cid)] } else { shown(names, "changed since").collect() }
}

/// How something was made, as it's listed after what it was made from.
fn by_shown(derive: &holokeep::claim::Derive) -> String {
    derive.by().map(|by| format!("\tby {}", one_line(by))).unwrap_or_default()
}

/// What a block was made from, and into, a line each: its name, and how.
fn made_said(repo: &Catalog, cid: &Link, labels: [&str; 2]) -> anyhow::Result<()> {
    let [from, into] = labels;
    for (label, is_source, said) in [(from, true, repo.made_from(cid.multihash())?), (into, false, repo.made_into(cid.multihash())?)] {
        for derive in said {
            let others = if is_source { derive.from() } else { derive.target() };
            for (other, names) in others.iter().zip(repo.names_of(others.iter().map(|other| other.multihash()))?) {
                for name in names_shown(other, &names) {
                    out!("{label}\t{name}{}", by_shown(&derive));
                }
            }
        }
    }
    Ok(())
}

/// Everything that's been made and is there still, a line for each thing
/// it's from; or only where that's changed since.
fn list_made(repo: &Catalog, stale: bool) -> anyhow::Result<()> {
    for derive in repo.all_made()? {
        let made = repo.names_of(derive.target().iter().map(|cid| cid.multihash()))?;
        let from = repo.names_of(derive.from().iter().map(|cid| cid.multihash()))?;
        for (made, names) in derive.target().iter().zip(&made).filter(|(_, names)| may_be_now(names)) {
            for (source, sources) in derive.from().iter().zip(&from) {
                if stale && !sources.values().any(|standing| *standing == Standing::Older) {
                    continue;
                }
                for (made, source) in names_shown(made, names).iter().flat_map(|made| names_shown(source, sources).into_iter().map(move |source| (made, source))) {
                    out!("{made}\tfrom {source}{}", by_shown(&derive));
                }
            }
        }
    }
    Ok(())
}

/// `hk repo stat`: how many blocks each volume has in each form, and its
/// size.
fn repo_stat(repo: &Catalog) -> anyhow::Result<()> {
    for (volume, form, blocks) in repo.stats()? {
        out!("{volume}\t{form}\t{blocks}");
    }
    for space in repo.space()? {
        out!("{}\tbytes\t{}", space.volume, space.bytes);
        out!("{}\tfree-bytes\t{}", space.volume, space.free);
    }
    Ok(())
}

/// `hk derive`: what's made from what.
fn derive(repo: Option<PathBuf>, command: DeriveCommand) -> anyhow::Result<()> {
    #[cfg(feature = "fuse")]
    match &command {
        DeriveCommand::Run { by, command } => return derive_run(repo, by.as_deref(), command),
        DeriveCommand::Seen { what, sign, forget } => return derive_seen(repo, what, *sign, *forget),
        _ => {},
    }
    let mut repo = repo_as_written(repo)?;
    let several = |repo: &Catalog, named: Vec<Named>| named.into_iter().map(|named| contents_of(repo, named)).collect::<anyhow::Result<Vec<_>>>();
    match command {
        DeriveCommand::Add { made, from, by } => {
            let (made, from) = (contents_of(&repo, made)?, several(&repo, from)?);
            if let Some(claim) = repo.batch(|repo| repo.say_made(&made, &from, by.as_deref()))? {
                out!("{claim}");
            }
        },
        #[cfg(feature = "fuse")]
        DeriveCommand::Run { .. } | DeriveCommand::Seen { .. } => {},
        DeriveCommand::Rm { made, from } => {
            let (made, from) = (contents_of(&repo, made)?, several(&repo, from)?);
            for tomb in repo.batch(|repo| repo.unsay_made(&made, &from))? {
                out!("{tomb}");
            }
        },
        DeriveCommand::Ls { what: Some(what), .. } => made_said(&repo, &contents_of(&repo, what)?, ["from", "into"])?,
        DeriveCommand::Ls { what: None, stale } => list_made(&repo, stale)?,
    }
    Ok(())
}

/// How long `hk derive run` waits for what a command wrote to be closed and
/// committed.
#[cfg(feature = "fuse")]
const SETTLING: std::time::Duration = std::time::Duration::from_secs(10);

/// `hk derive run`: run a command, then say what it made from what, as the
/// mount saw it. What it says goes to stderr, as stdout's the command's.
#[cfg(feature = "fuse")]
fn derive_run(repo: Option<PathBuf>, by: Option<&str>, command: &[std::ffi::OsString]) -> anyhow::Result<()> {
    use holokeep::making::{self, Job, Watch};
    use std::os::unix::process::ExitStatusExt as _;
    let dir = repo_dir(repo.clone())?;
    anyhow::ensure!(!foreign(&dir), "this repo is another user's: only its owner can say what's made in it");
    let (program, args) = command.split_first().context("nothing to run")?;
    // What's written already is committed first, so what's read is a block
    drop(repo_as_written(repo.clone())?);
    let mut watch = Watch::start(&dir).context("watching what it does")?;
    let child = std::process::Command::new(program).args(args).spawn().with_context(|| format!("running {}", program.display()))?;
    making::leave_signals();
    let status = making::wait_reaping(&child)?;
    let _ = ENDED.set(status.code().unwrap_or_else(|| status.signal().unwrap_or_default().saturating_add(128)));
    // The last close of each is told to the mount a moment after it's done
    let started = std::time::Instant::now();
    let mut job = Job::default();
    loop {
        watch.more()?.into_iter().for_each(|noted| job.add(noted.event));
        if started.elapsed() > SETTLING || !job.is_open() {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(20));
    }
    drop(watch);
    let found = job.made();
    if found.is_empty() {
        eprintln!("it wrote nothing in the soup, so nothing's said of what it made");
        return Ok(());
    }
    if !status.success() {
        eprintln!("it failed, so nothing's said of the {} it wrote", files(found.len()));
        return Ok(());
    }
    let mut repo = repo_as_written(repo)?;
    let judged = judge(&repo, found, by)?;
    repo.batch(|repo| judged.said.iter().try_for_each(|(made, from, by)| repo.say_made(made, std::slice::from_ref(from), by.as_deref()).map(drop)))?;
    for (how, paths) in judged.told {
        eprintln!("{}", match paths.as_slice() {
            [path] => format!("{path}: {how}"),
            [path, ..] => format!("{path} and {} more: {how}", paths.len().saturating_sub(1)),
            [] => how,
        });
    }
    Ok(())
}

/// Say something to whoever's at the terminal, which may be closed by now.
#[cfg(feature = "fuse")]
fn tell(what: &str) {
    let _ = writeln!(io::stderr(), "{what}");
}

/// `hk shell`, naming no machine: the user's shell, here, with what its
/// commands make in the soup kept for `hk derive seen`.
#[cfg(all(feature = "net", feature = "fuse"))]
fn shell_here(dir: &Path) -> anyhow::Result<()> {
    use holokeep::making::{self, Watch, Watching, jobs, seen::Seen};
    use std::os::unix::process::ExitStatusExt as _;
    use std::sync::atomic::{AtomicBool, Ordering};
    anyhow::ensure!(!foreign(dir), "this repo is another user's: only its owner can keep what's made in it");
    anyhow::ensure!(Watching::new(dir).asker(std::process::id()).is_none(), "already in an `hk shell`");
    if holokeep::fs::mount_points().is_empty() {
        tell("the soup isn't mounted, so nothing made in it will be seen till it is");
    }
    let mut seen = Seen::open(dir)?;
    let mut watch = Watch::start(dir).context("watching what's made")?;
    let program = std::env::var_os("SHELL").filter(|shell| !shell.is_empty()).unwrap_or_else(|| "/bin/sh".into());
    let child = std::process::Command::new(&program).env("HK_SHELL", "1").spawn().with_context(|| format!("running {}", program.display()))?;
    let shell = child.id();
    making::leave_signals();
    tell("what commands make here in the soup is kept for `hk derive seen`, till you `exit`");
    let ended = AtomicBool::new(false);
    let kept = std::thread::scope(|scope| {
        let keeping = scope.spawn(|| {
            let commit = || {
                if let Ok(repo) = open_repo(Some(dir.to_path_buf())) {
                    commit_whats_written(dir, &repo);
                }
            };
            jobs::watch(&mut watch, shell, &mut seen, &ended, commit)
        });
        let status = making::wait_reaping(&child);
        ended.store(true, Ordering::Relaxed);
        (status, keeping.join())
    });
    let (status, kept) = kept;
    let status = status?;
    let _ = ENDED.set(status.code().unwrap_or_else(|| status.signal().unwrap_or_default().saturating_add(128)));
    match kept {
        Ok(Ok(())) => {},
        Ok(Err(e)) => tell(&format!("not all that was made is kept: {e:#}")),
        Err(_) => tell("not all that was made is kept"),
    }
    Ok(())
}

/// `hk derive seen`: what's been seen made in `hk shell`, to say or forget.
#[cfg(feature = "fuse")]
fn derive_seen(repo: Option<PathBuf>, what: &[PathBuf], sign: bool, forget: bool) -> anyhow::Result<()> {
    let dir = repo_dir(repo.clone())?;
    let mut repo = open_repo(repo)?;
    let mut seen = holokeep::making::seen::Seen::open(&dir)?;
    let wanted: Vec<PathBuf> = what.iter().map(|path| holokeep::fs::soup_path(path)).collect();
    let mut placed = Placed::default();
    let (mut gone, mut said, mut left) = (Vec::new(), Vec::new(), 0usize);
    for making in seen.all()? {
        // What's been removed since isn't there to say anything of
        let Some(now) = holokeep::fs::find(&repo, &making.path).ok().and_then(|found| found.at) else {
            gone.push(making.path);
            continue;
        };
        let name = placed.shown(&repo, &making.path)?;
        // What's hidden may be an anchor of its own, only seen to be by now
        if holokeep::making::jobs::is_hidden(Path::new(&name)) {
            gone.push(making.path);
            continue;
        }
        if !wanted.is_empty() && !wanted.iter().any(|path| Path::new(&name).starts_with(path)) {
            continue;
        }
        if forget {
            gone.push(making.path);
            continue;
        }
        let from = making.from.iter().map(|(path, _)| placed.shown(&repo, path)).collect::<anyhow::Result<Vec<_>>>()?;
        let by = making.by.as_deref().map(|by| format!("\tby {}", one_line(by))).unwrap_or_default();
        let [(_, source)] = making.from.as_slice() else {
            if sign {
                left = left.saturating_add(1);
            } else {
                out!("{name}\tfrom any of {}{by}", from.join(", "));
            }
            continue;
        };
        if sign {
            said.push((making.block.parse::<Link>()?, source.parse::<Link>()?, making.by.clone()));
            gone.push(making.path);
        }
        let since = if now.to_string() == making.block { "" } else { "\tchanged since" };
        out!("{name}\tfrom {}{by}{since}", from.join(", "));
    }
    repo.batch(|repo| said.iter().try_for_each(|(made, from, by)| repo.say_made(made, std::slice::from_ref(from), by.as_deref()).map(drop)))?;
    seen.forget(gone.iter().map(PathBuf::as_path))?;
    if left > 0 {
        eprintln!("{} not signed, as each may be from any of several: `hk derive add` says which", files(left));
    }
    Ok(())
}

/// What's to be said of what a command wrote.
#[cfg(feature = "fuse")]
#[derive(Default)]
struct Judged {
    /// What was made from what, and by what.
    said: Vec<(Link, Link, Option<String>)>,
    /// What to tell of each file, those told the same together.
    told: std::collections::BTreeMap<String, Vec<String>>,
}

/// Find the blocks of what a command wrote, and what each was made from.
#[cfg(feature = "fuse")]
fn judge(repo: &Catalog, found: Vec<holokeep::making::Made>, by: Option<&str>) -> anyhow::Result<Judged> {
    use holokeep::making::{From, Settled, settle};
    let mut judged = Judged::default();
    let mut placed = Placed::default();
    let started = std::time::Instant::now();
    for made in found {
        let mut settled = settle(&made);
        while settled == Settled::Waiting && started.elapsed() < SETTLING {
            std::thread::sleep(std::time::Duration::from_millis(50));
            settled = settle(&made);
        }
        let by = by.map(str::to_owned).or(made.by);
        let how = match (&made.from, settled) {
            // What's only for a while is gone again by now
            (_, Settled::Gone) => continue,
            (From::Nothing, _) => "not said, as nothing it's from is in the soup".to_owned(),
            (From::Itself, _) => "changed in place, so not said to be from anything".to_owned(),
            (From::Open, _) => "not said, as it's still open".to_owned(),
            (From::Several(read), _) => {
                let first = read.keys().take(5).map(|path| placed.shown(repo, path)).collect::<anyhow::Result<Vec<_>>>()?;
                let more = if read.len() > first.len() { ", …" } else { "" };
                format!("not said, as {} read {}: {}{more}. `hk derive add` says which", by.as_deref().unwrap_or("what wrote it"), files(read.len()), first.join(", "))
            },
            (From::One(_), Settled::Empty) => "not said, as it's empty".to_owned(),
            (From::One(_), Settled::Waiting) => "not said, as it isn't committed yet".to_owned(),
            (From::One(_), Settled::Copy) => "the same as what it's from".to_owned(),
            (From::One((path, _)), Settled::Unknown) => format!("not said, as {} was changed before it was committed", placed.shown(repo, path)?),
            (From::One((path, _)), Settled::Made { block, from }) => {
                for (_, source) in from {
                    judged.said.push((block.parse()?, source.parse()?, by.clone()));
                }
                format!("made from {}{}", placed.shown(repo, path)?, by.map(|by| format!(", by {by}")).unwrap_or_default())
            },
        };
        judged.told.entry(how).or_default().push(placed.shown(repo, &made.path)?);
    }
    Ok(judged)
}

/// "1 file", or "2 files".
#[cfg(feature = "fuse")]
fn files(n: usize) -> String {
    if n == 1 { "1 file".to_owned() } else { format!("{n} files") }
}

/// Where anchors are in the soup, as they're looked up.
#[cfg(feature = "fuse")]
#[derive(Default)]
struct Placed(std::collections::HashMap<String, Option<PathBuf>>);

#[cfg(feature = "fuse")]
impl Placed {
    /// A path under `anchors/` as it is from the top of the soup, if its
    /// anchor is somewhere there.
    fn shown(&mut self, repo: &Catalog, path: &Path) -> anyhow::Result<String> {
        let mut names = path.components();
        let (Some(top), Some(name)) = (names.next(), names.next()) else { return Ok(path.display().to_string()) };
        let name = name.as_os_str().to_string_lossy().into_owned();
        if top.as_os_str() != "anchors" {
            return Ok(path.display().to_string());
        }
        let place = if let Some(place) = self.0.get(&name) { place.clone() } else {
            let place = repo.anchor_place(&name.parse()?)?;
            self.0.insert(name, place.clone());
            place
        };
        let rest = names.as_path();
        Ok(match place {
            None => path.display().to_string(),
            Some(place) if rest.as_os_str().is_empty() => place.display().to_string(),
            Some(place) => place.join(rest).display().to_string(),
        })
    }
}

/// The repo, with what's been written through the mount committed, so
/// that each path is a block to say things of.
fn repo_as_written(repo: Option<PathBuf>) -> anyhow::Result<Catalog> {
    let dir = repo_dir(repo)?;
    let repo = open_repo(Some(dir.clone()))?;
    commit_whats_written(&dir, &repo);
    Ok(repo)
}

/// `hk note`: say something of what's named, or print what's said.
fn note(repo: Option<PathBuf>, what: Named, text: Option<String>, from: Option<String>, rm: bool) -> anyhow::Result<()> {
    let mut repo = repo_as_written(repo)?;
    let what = said_of(&repo, what)?;
    repo.batch(|repo| {
        if rm {
            repo.set_attr(&what, Attr::NOTE, None)?;
        } else if let Some(text) = text {
            repo.set_attr(&what, Attr::NOTE, Some(Value::Text(text)))?;
        }
        if let Some(from) = from {
            repo.set_attr(&what, Attr::SOURCE, (!from.is_empty()).then_some(Value::Text(from)))?;
        }
        anyhow::Ok(())
    })
}

/// `hk attr`: what's said of things, by name.
fn attr(repo: Option<PathBuf>, command: AttrCommand) -> anyhow::Result<()> {
    let mut repo = repo_as_written(repo)?;
    let (name, what, value) = match command {
        AttrCommand::Ls { what } => {
            for (name, heads) in repo.attrs_of(said_of(&repo, what)?.multihash())? {
                for (_, attr) in heads {
                    if let Some(value) = attr.value() {
                        out!("{name}\t{}", one_line(&value.to_string()));
                    }
                }
            }
            return Ok(());
        },
        AttrCommand::Get { name, what } => {
            let heads = repo.attrs_of(said_of(&repo, what)?.multihash())?.remove(&name).unwrap_or_default();
            anyhow::ensure!(!heads.is_empty(), "nothing's said of it as {name}");
            for value in heads.iter().filter_map(|(_, attr)| attr.value()) {
                out!("{value}");
            }
            return Ok(());
        },
        AttrCommand::Set { name, what, value } => (name, what, Some(Value::Text(value))),
        AttrCommand::Rm { name, what } => (name, what, None),
    };
    anyhow::ensure!(!name.starts_with(Attr::WORKED_OUT), "{name}: names that begin with {} are only worked out", Attr::WORKED_OUT);
    let what = said_of(&repo, what)?;
    if let Some(claim) = repo.batch(|repo| repo.set_attr(&what, &name, value))? {
        out!("{claim}");
    }
    Ok(())
}

/// `hk extract`: what an extractor reads in files, said of each. One it
/// can't read is said, and the rest are gone on with.
fn extract(repo: Option<PathBuf>, name: &str, whats: Vec<Named>) -> anyhow::Result<()> {
    let mut repo = repo_as_written(repo)?;
    let program = holokeep::fs::extractor_named(&repo, name)?
        .with_context(|| format!("no extractor {name:?}: it's a program in the soup's extractors/, or one by its CID"))?;
    let mut failed = 0_usize;
    for what in whats {
        let shown = match &what { Named::Cid(cid) => cid.to_string(), Named::Path(path) => path.display().to_string() };
        let said = contents_of(&repo, what).and_then(|cid| {
            let holokeep::view::Node::Bytes(file) = holokeep::view::Lens::Unixfs.read(&repo, &cid)? else {
                anyhow::bail!("not a file");
            };
            Ok((program.extract(&*file)?, cid))
        });
        match said {
            Ok((said, _)) if said.is_empty() => eprintln!("{shown}: none {name} reads"),
            Ok((said, cid)) => {
                repo.batch(|repo| said.iter().try_for_each(|(attr, value)| repo.set_attr(&cid, attr, Some(value.clone())).map(drop)))?;
                for (attr, value) in said {
                    out!("{shown}\t{attr}\t{}", one_line(&value.to_string()));
                }
            },
            Err(e) => {
                eprintln!("{shown}: {e:#}");
                failed = failed.saturating_add(1);
            },
        }
    }
    anyhow::ensure!(failed == 0, "{failed} not read");
    Ok(())
}

/// What `--in` says: each name in /in and what's given as it.
fn job_inputs(inputs: Vec<String>) -> anyhow::Result<Vec<(String, String)>> {
    let mut named = Vec::new();
    for input in inputs {
        let (name, what) = match input.split_once('=') {
            Some((name, what)) => (name.to_owned(), what.to_owned()),
            None => (Path::new(&input).file_name().map(|name| name.to_string_lossy().into_owned()).unwrap_or_default(), input),
        };
        anyhow::ensure!(!matches!(name.as_str(), "" | "." | "..") && !name.contains('/'), "{name:?}: no name for what's in /in, which is one without a /");
        anyhow::ensure!(!named.iter().any(|(had, _): &(String, String)| *had == name), "two are given as {name}");
        named.push((name, what));
    }
    Ok(named)
}

/// What a standing job's given as, from a path or CID: a path in an anchor
/// stays one, to be read as it is whenever it's looked at.
fn standing_given(catalog: &Catalog, what: &str) -> anyhow::Result<holokeep::job::standing::Given> {
    use holokeep::job::standing::Given;
    if let Named::Cid(cid) = what.parse()? {
        return Ok(Given::Cid(cid));
    }
    let found = holokeep::fs::find(catalog, &holokeep::fs::soup_path(Path::new(what))).with_context(|| what.to_owned())?;
    // A mount point is its anchor, which `find` doesn't follow last
    if let Some(mounted) = found.at.as_ref().map(|at| holokeep::fs::mount_point(catalog, at)).transpose()?.flatten() {
        return Ok(Given::Cid(mounted));
    }
    let anchor = found.anchor.with_context(|| format!("{what}: in no anchor, so give its CID"))?;
    Ok(if found.rel.as_os_str().is_empty() {
        Given::Cid(anchor)
    } else {
        Given::At { anchor, path: found.rel.to_str().with_context(|| format!("{what}: not UTF-8"))?.to_owned() }
    })
}

/// How a standing job's given something, as it's listed.
fn given_shown(given: &holokeep::job::standing::Given) -> String {
    match given {
        holokeep::job::standing::Given::Cid(cid) => cid.to_string(),
        holokeep::job::standing::Given::At { anchor, path } => format!("{anchor}/{path}"),
        holokeep::job::standing::Given::Every(seconds) => format!("every {}", holokeep::config::duration_text(std::time::Duration::from_secs(*seconds))),
    }
}

/// `hk job`: run one, or keep one standing.
fn job(repo: Option<PathBuf>, command: JobCommand) -> anyhow::Result<()> {
    let dir = repo_dir(repo.clone())?;
    let (file, program, inputs, every, each, out, args) = match command {
        JobCommand::Run { program, inputs, args } => return job_run(repo, &program, inputs, args),
        JobCommand::Add { file, program, inputs, every, each, out, args } => (file, program, inputs, every, each, out, args),
        JobCommand::Ls => return jobs_standing(&dir),
    };
    let jobs = standing_in(&file)?;
    let catalog = repo_as_written(repo)?;
    // By its name, it's what's in jobs/ by that name whenever it's looked at
    let program = match (program.contains('/'), holokeep::fs::job_named(&catalog, &program)?, catalog.root_anchor()?) {
        (false, Some(_), Some(anchor)) => holokeep::job::standing::Given::At { anchor, path: format!("{}/{program}.wasm", holokeep::fs::JOBS) },
        _ => standing_given(&catalog, &program)?,
    };
    let mut inputs: std::collections::BTreeMap<_, _> = job_inputs(inputs)?.into_iter().map(|(name, what)| Ok((name, standing_given(&catalog, &what)?))).collect::<anyhow::Result<_>>()?;
    if let Some(every) = every {
        let every = holokeep::config::parse_duration(&every).map_err(anyhow::Error::msg)?.as_secs();
        anyhow::ensure!(every > 0, "--every: a second at least");
        let time = holokeep::job::standing::TIME.to_owned();
        anyhow::ensure!(!inputs.contains_key(&time), "--every gives it /in/{time}, so nothing else can be");
        inputs.insert(time, holokeep::job::standing::Given::Every(every));
    }
    let each = each.map(|each| {
        let (name, what) = job_inputs(vec![each])?.pop().context("--each: what folder?")?;
        Ok::<_, anyhow::Error>((name, standing_given(&catalog, &what)?))
    }).transpose()?;
    let out = out.map(|out| match standing_given(&catalog, &out)? {
        holokeep::job::standing::Given::Cid(anchor) if holokeep::claim::is_anchor(&anchor) => Ok(anchor),
        _ => anyhow::bail!("--out {out}: no anchor; a directory at the soup's top is one"),
    }).transpose()?;
    drop(catalog);
    let standing = holokeep::job::standing::Standing { program, args, inputs, each, out };
    standing.check()?;
    std::fs::create_dir_all(&jobs).with_context(|| jobs.display().to_string())?;
    std::fs::write(&file, standing.text()?).with_context(|| file.display().to_string())?;
    Ok(())
}

/// The soup's jobs/ a standing job's file is in, as it must be to stand:
/// `<soup>/jobs/<name>.job`.
fn standing_in(file: &Path) -> anyhow::Result<PathBuf> {
    use holokeep::job::standing::SUFFIX;
    let file = std::path::absolute(file)?;
    let named = file.file_name().and_then(|name| name.to_str()).and_then(|name| name.strip_suffix(SUFFIX)).is_some_and(|name| !name.is_empty());
    let jobs = file.parent().filter(|jobs| jobs.file_name() == Some(std::ffi::OsStr::new(holokeep::fs::JOBS)));
    let soup = jobs.and_then(Path::parent).and_then(|soup| soup.canonicalize().ok());
    match jobs {
        Some(jobs) if named && soup.is_some_and(|soup| holokeep::fs::mount_points().contains(&soup)) => Ok(jobs.to_path_buf()),
        _ => anyhow::bail!("{}: a standing job stands in the soup's {}/, as <soup>/{1}/<name>{SUFFIX}", file.display(), holokeep::fs::JOBS),
    }
}

/// `hk job ls`: each standing job, which machine runs it, what it's
/// given, and what it is now.
fn jobs_standing(dir: &Path) -> anyhow::Result<()> {
    let mut catalog = open_repo(Some(dir.to_path_buf()))?;
    fetch_through_node(&mut catalog, dir);
    on_machine(&mut catalog, dir);
    let online = online_peers(dir)?;
    let names = machines_called(&catalog)?;
    let mine = catalog.mine();
    for (name, file) in holokeep::job::standing::listed(&catalog)? {
        let standing = match holokeep::job::standing::Standing::read(&catalog, &file) {
            Ok(standing) => standing,
            Err(e) => {
                out!("{name}\t{e}");
                continue;
            },
        };
        let pinned: Vec<String> = catalog.pinned_devices(file.multihash())?.iter().map(|key| names.get(&key.to_bytes()).cloned().unwrap_or_else(|| holokeep::keys::peer_id(key))).collect();
        let by = match holokeep::job::standing::runner(&catalog, &name, &file, &online)? {
            Some(key) if mine.contains(&key) => "run here".to_owned(),
            Some(key) => format!("run by {}", names.get(&key.to_bytes()).cloned().unwrap_or_else(|| holokeep::keys::peer_id(&key))),
            None => "run by none online".to_owned(),
        };
        let by = if pinned.is_empty() { by } else { format!("{by}, pinned on {}", pinned.join(", ")) };
        out!("{name}\t{by}\t{}\t{}", given_shown(&standing.program), standing_now(&catalog, &standing)?);
        for (name, given) in &standing.inputs {
            out!("\tin/{name}\t{}", given_shown(given));
        }
        if let Some((name, folder)) = &standing.each {
            out!("\teach in/{name}\t{}", given_shown(folder));
        }
        if let Some(out) = &standing.out {
            out!("\tout\t{out}");
        }
    }
    Ok(())
}

/// What a standing job is now, as `hk job ls` says it.
fn standing_now(catalog: &Catalog, standing: &holokeep::job::standing::Standing) -> anyhow::Result<String> {
    Ok(match standing.now(catalog)? {
        None => "waiting for what it reads to be something".to_owned(),
        Some(_) if standing.each.is_some() => standing.out.as_ref().map(|out| catalog.anchor_value(out)).transpose()?.flatten()
            .map_or_else(|| "run on each file".to_owned(), |made| format!("made {made} so far")),
        Some(job) => match holokeep::job::had(catalog, &job.cid())? {
            Some(ran) => match ran.ended {
                holokeep::job::Ended::Exit(0) => format!("made {}", ran.out),
                holokeep::job::Ended::Exit(code) => format!("ended with {code}"),
                holokeep::job::Ended::Trap(why) => format!("went wrong: {}", one_line(&why)),
            },
            None => "to run".to_owned(),
        },
    })
}

/// The peers the running node's connected to, by peer ID: none if no node runs.
#[cfg(feature = "net")]
fn online_peers(dir: &Path) -> anyhow::Result<std::collections::HashSet<String>> {
    let lines = holokeep::net::daemon::ask(&holokeep::net::mesh::Place::main(dir), "peers")?.unwrap_or_default();
    Ok(lines.iter().filter_map(|line| {
        let mut fields = line.split('\t');
        let peer = fields.next()?;
        fields.next()?.starts_with("connected").then(|| peer.to_owned())
    }).collect())
}

#[cfg(not(feature = "net"))]
#[allow(clippy::unnecessary_wraps)]
fn online_peers(_: &Path) -> anyhow::Result<std::collections::HashSet<String>> {
    Ok(std::collections::HashSet::new())
}

/// `hk job run`: run a job, or have what it made, showing what it said.
fn job_run(repo: Option<PathBuf>, program: &str, inputs: Vec<String>, args: Vec<String>) -> anyhow::Result<()> {
    let dir = repo_dir(repo.clone())?;
    let catalog = repo_as_written(repo)?;
    let program = match holokeep::fs::job_named(&catalog, program)? {
        Some(cid) if !program.contains('/') => cid,
        _ => contents_of(&catalog, program.parse()?).with_context(|| format!("no job {program:?}: it's a program in the soup's jobs/, a path of the soup, or a CID"))?,
    };
    let mut given = std::collections::BTreeMap::new();
    for (name, what) in job_inputs(inputs)? {
        given.insert(name, contents_of(&catalog, what.parse()?).with_context(|| what.clone())?);
    }
    drop(catalog);
    let job = holokeep::job::Job { program, args, inputs: given };
    let (ran, had) = holokeep::job::run(&dir, &job, true, node_through(&dir).as_ref())?;
    let catalog = open_repo(Some(dir))?;
    if had {
        io::stdout().write_all(&holokeep::export::read_at(&catalog, &ran.stdout, 0, usize::MAX)?)?;
        io::stderr().write_all(&holokeep::export::read_at(&catalog, &ran.stderr, 0, usize::MAX)?)?;
    }
    io::stdout().flush()?;
    let when = if had { ", when it was run before" } else { "" };
    match ran.ended {
        holokeep::job::Ended::Exit(0) => eprintln!("job {} made {}{when}", ran.job, ran.out),
        holokeep::job::Ended::Exit(code) => anyhow::bail!("job {} ended with {code}{when}, leaving {}", ran.job, ran.out),
        holokeep::job::Ended::Trap(why) => anyhow::bail!("job {} went wrong{when}: {why}", ran.job),
    }
    Ok(())
}

/// `hk find`: what every word is of, and its note.
fn find(repo: Option<PathBuf>, words: &[String]) -> anyhow::Result<()> {
    let repo = repo_as_written(repo)?;
    let mut out = io::BufWriter::new(io::stdout().lock());
    for found in repo.find_words(words)? {
        let note = repo.attrs_of(found.is.multihash())?.remove(Attr::NOTE).unwrap_or_default();
        // Taken out of the soup but kept: by its CID, and what it was called
        let path = found.was.as_ref().map_or_else(|| found.path.display().to_string(), |was| format!("{} (was {})", found.path.display(), was.display()));
        match note.first().and_then(|(_, attr)| attr.value()) {
            Some(note) => writeln!(out, "{path}\t{}", one_line(&note.to_string()))?,
            None if found.in_text.is_some() => writeln!(out, "{path}\t(in its text)")?,
            None => writeln!(out, "{path}")?,
        }
    }
    Ok(out.flush()?)
}

/// `hk view`: link what's inside a file.
fn link_view(repo: Option<PathBuf>, view: &str, file: &Path, name: &Path) -> anyhow::Result<()> {
    use holokeep::fs;
    let dir = repo_dir(repo)?;
    let mut repo = open_repo(Some(dir.clone()))?;
    fetch_through_node(&mut repo, &dir);
    commit_whats_written(&dir, &repo);
    let inside = fs::view_named(&repo, view.as_bytes())?.with_context(|| {
        let known: Vec<String> = fs::views(&repo).into_iter().map(|(name, _)| name).collect();
        format!("no view {view} is known: there's {}, and any in the soup's {}/, as {view}.wasm", known.join(", "), fs::VIEWS)
    })?;
    let of = fs::link_view(&mut repo, &inside, &fs::soup_path(file), &fs::soup_path(name))?;
    out!("{of}");
    Ok(())
}

/// Say what something is, in `hk fs stat`.
fn kind_said(kind: io::Result<holokeep::export::Kind>) {
    use holokeep::export::Kind;
    match kind {
        Ok(Kind::Directory(_)) => out!("kind\tdirectory"),
        Ok(Kind::File(size, _)) => out!("kind\tfile, {} ({size} bytes)", health::bytes(size)),
        Ok(Kind::Symlink(target)) => out!("kind\tsymlink to {}", printable(&target)),
        Err(e) => out!("kind\tunknown: {e}"),
    }
}

/// `hk fs stat` of what's in a file, through a view: there's no CID of it
/// to say anything of.
fn view_stat(repo: &Catalog, view: &holokeep::fs::InView) -> anyhow::Result<()> {
    use holokeep::export::Kind;
    out!("cid\tnone: it's read out of {}", view.block());
    out!("at\t{}", printable(view.path().as_bytes()));
    let kind = view.kind(repo)?;
    let modified = match &kind {
        Kind::File(_, meta) | Kind::Directory(meta) => meta.mtime,
        Kind::Symlink(_) => None,
    };
    kind_said(Ok(kind));
    if let Some((seconds, _)) = modified {
        out!("modified\t{}", when(seconds));
    }
    Ok(())
}

/// A name for a terminal: what it might take for an instruction, which a
/// name in an archive from anywhere may hold, as `?`, as `ls` does.
fn printable(name: &[u8]) -> String {
    String::from_utf8_lossy(name).replace(char::is_control, "?")
}

/// `hk fs ls`: the names in a directory, or in a view of a file.
fn fs_ls(repo: &Catalog, path: &Path) -> anyhow::Result<()> {
    let soup = holokeep::fs::soup_path(path);
    let names = match holokeep::fs::in_view(repo, &soup)? {
        Some(view) => view.names(repo),
        None => export::list(repo, &block_at(repo, path)?).map(|entries| entries.into_iter().map(|entry| entry.name).collect()),
    }.with_context(|| path.display().to_string())?;
    let mut out = io::BufWriter::new(io::stdout().lock());
    for name in names {
        if io::IsTerminal::is_terminal(&io::stdout()) {
            writeln!(out, "{}", printable(&name))?;
        } else {
            out.write_all(&name)?;
            out.write_all(b"\n")?;
        }
    }
    Ok(out.flush()?)
}

fn soup_fs(repo: Option<PathBuf>, command: FsCommand) -> anyhow::Result<()> {
    use holokeep::fs;
    let dir = repo_dir(repo)?;
    let mut repo = open_repo(Some(dir.clone()))?;
    fetch_through_node(&mut repo, &dir);
    commit_whats_written(&dir, &repo);
    let locate = |repo: &Catalog, path: &Path| -> anyhow::Result<fs::Located> { Ok(fs::locate(repo, &fs::soup_path(path))?) };
    match command {
        FsCommand::Ls { path } => fs_ls(&repo, &path)?,
        FsCommand::Stat { paths, copies, ask } => {
            for (i, path) in paths.iter().enumerate() {
                if i > 0 {
                    out!("");
                }
                if paths.len() > 1 {
                    out!("path\t{}", path.display());
                }
                let located = match fs::find(&repo, &fs::soup_path(path)) {
                    Ok(located) => located,
                    Err(e) => {
                        view_stat(&repo, &fs::in_view(&repo, &fs::soup_path(path))?.ok_or(e)?)?;
                        continue;
                    },
                };
                // The anchor it is the top of, or the one it's within, and where
                match &located.anchor {
                    Some(anchor) if located.rel.as_os_str().is_empty() => out!("anchor\t{anchor}"),
                    Some(anchor) => {
                        out!("within\t{anchor}");
                        out!("at\t{}", located.rel.display());
                    },
                    None => {},
                }
                let Some(cid) = located.at.clone() else {
                    out!("cid\tnone: the anchor's nothing yet");
                    continue;
                };
                out!("cid\t{cid}");
                kind_said(holokeep::export::stat(&repo, &cid));
                if let Some(mounted) = fs::mount_point(&repo, &cid).unwrap_or_default() {
                    out!("anchor\t{mounted}");
                    out!("which is\t{}", repo.anchor_value(&mounted)?.map_or_else(|| "nothing yet".to_owned(), |value| value.to_string()));
                }
                if let Some((of, view)) = fs::view_at(&repo, &cid).unwrap_or_default() {
                    out!("view\t{view}, of {of}");
                }
                stat_said(&repo, &located, &cid)?;
                if let Some(claims) = repo.claims() {
                    let tags: Vec<String> = claims.tags(cid.multihash())?.iter().map(|tag| claim::tag_name(tag).map_or_else(|| tag.to_string(), ToOwned::to_owned)).collect();
                    if !tags.is_empty() {
                        out!("tags\t{}", tags.join(" "));
                    }
                }
                let collections = holokeep::tags::collections_of(&repo, &cid)?;
                if !collections.is_empty() {
                    out!("in\t{}", collections.iter().map(|name| format!("@{name}")).collect::<Vec<_>>().join(" "));
                }
                for (lens, same) in repo.same_as(&cid)? {
                    for other in same {
                        out!("same as\t{other}, as {}", holokeep::same::named(lens.as_deref()));
                    }
                }
                if repo.is_public(&cid)? {
                    out!("public\tanyone's to have");
                }
                if copies || ask.any() {
                    dag_health(&repo, &dir, &cid, ask)?;
                }
            }
        },
        FsCommand::Rm { paths } => {
            let located = paths.iter().map(|path| locate(&repo, path)).collect::<anyhow::Result<Vec<_>>>()?;
            for (anchor, value) in fs::remove(&mut repo, &located)? {
                eprintln!("{anchor} is {value} now");
            }
        },
        FsCommand::Anchor { path } => {
            let located = locate(&repo, &path)?;
            out!("{}", fs::promote(&mut repo, &located)?);
        },
        FsCommand::Ln { from, to, anchor, snapshot } => {
            let linking = if anchor { fs::Linking::ByAnchor } else if snapshot { fs::Linking::Snapshot } else { fs::Linking::AsIs };
            let linked = fs::link(&mut repo, &fs::soup_path(&from), &fs::soup_path(&to), linking)?;
            if linked.anchored {
                eprintln!("{} is an anchor of its own now, mounted at {} and at {}", from.display(), from.display(), linked.at.display());
            }
            out!("{}", linked.what);
        },
        FsCommand::Log { path } => fs_log(&dir, &repo, &path)?,
    }
    Ok(())
}

/// What's known of the copies other members hold of these blocks, from
/// the running node, asking as said; with the copies wanted where no keep
/// says, and whether copies here count.
fn copies_known(dir: &Path, cids: &[Link], ask: AskArgs) -> anyhow::Result<(health::Known, usize, bool)> {
    let copies = holokeep::config::Config::load(dir)?.node("main").copies.unwrap_or(holokeep::config::COPIES);
    #[cfg(feature = "net")]
    {
        use holokeep::net::check::Asking;
        let place = holokeep::net::mesh::Place::main(dir);
        let asking = if ask.ask_all { Asking::All } else if ask.ask { Asking::Unsighted } else { Asking::No };
        if let Some(said) = holokeep::net::daemon::copies(&place, cids, asking)? {
            return Ok((said.known, said.copies, said.own));
        }
        anyhow::ensure!(!ask.any(), "asking members needs the running node: start `hk node run`");
        let own = holokeep::net::daemon::members(&place)?.client_of()?.is_none();
        Ok((health::Known::default(), copies, own))
    }
    #[cfg(not(feature = "net"))]
    {
        let _ = cids;
        anyhow::ensure!(!ask.any(), "asking members needs hk built with the net feature");
        Ok((health::Known::default(), copies, true))
    }
}

/// Say who was asked, and who didn't answer, or that nothing's known of
/// other members.
fn say_asked(known: &health::Known, ask: AskArgs) {
    if !known.node {
        out!("elsewhere\tunknown: the node isn't running, so only what's here is counted");
    }
    else if ask.any() && known.connected == 0 {
        out!("asked\tno one: no member keeping this account's blocks is connected");
    }
    if !known.asked.is_empty() {
        out!("asked\t{}", known.asked.iter().cloned().collect::<Vec<_>>().join(" "));
    }
    if !known.unanswered.is_empty() {
        out!("unanswered\t{}", known.unanswered.iter().cloned().collect::<Vec<_>>().join(" "));
    }
}

fn block(repo: Option<PathBuf>, command: BlockCommand) -> anyhow::Result<()> {
    match command {
        BlockCommand::Where { cids, ask } => {
            let dir = repo_dir(repo)?;
            let repo = open_repo(Some(dir.clone()))?;
            block_where(&repo, &dir, &names_in(cids, &repo, false)?, ask)
        },
        BlockCommand::Get { cid } => {
            let repo = open_repo(repo)?;
            let cid = cid.block_in(&repo)?;
            in_repo(&repo, &cid)?;
            let block = repo.get_block(&cid)?.with_context(|| format!("block {cid} not found"))?;
            Ok(io::stdout().lock().write_all(block.data())?)
        },
    }
}

/// `hk block where`: each block's copies, and how safe it is.
fn block_where(repo: &Catalog, dir: &Path, cids: &[Link], ask: AskArgs) -> anyhow::Result<()> {
    let (known, copies, own) = copies_known(dir, cids, ask)?;
    let now = health::now();
    for (i, cid) in cids.iter().enumerate() {
        if i > 0 {
            out!("");
        }
        let health = health::Health::of(repo, cid, None, &known, own, copies)?;
        out!("cid\t{cid}");
        if !own {
            out!("here\tnot counted: this node is a client, whose copies are a cache");
        }
        else if health.here.is_empty() {
            out!("here\tnone");
        }
        for replica in &health.here {
            out!("here\t{}", replica.risks.join(" "));
        }
        for copy in &health.elsewhere {
            out!("{}\t{}\t{}", copy.peer, health::ago(copy.seen, now), copy.replica.risks.join(" "));
        }
        out!("target\t{}, {}", health.target, if health.kept { "as its keeps say" } else { "the mesh's" });
        match health.tolerance {
            0 => out!("tolerance\t0: no copy is known"),
            1 if !health.shared.is_empty() => out!("tolerance\t1: every copy is lost if any of {} fails", health.shared.join(" ")),
            n => out!("tolerance\t{n}"),
        }
    }
    if !cids.is_empty() {
        say_asked(&known, ask);
    }
    Ok(())
}

/// `hk dag health`: how safe the DAG under a CID is.
fn dag_health(repo: &Catalog, dir: &Path, root: &Link, ask: AskArgs) -> anyhow::Result<()> {
    let mut blocks = Vec::new();
    repo.walk_under(root, &mut |cid, size, _| {
        blocks.push((cid.clone(), size));
        Ok(())
    })?;
    let cids: Vec<Link> = blocks.iter().map(|(cid, _)| cid.clone()).collect();
    let (known, copies, own) = copies_known(dir, &cids, ask)?;
    let mut summary = health::Summary::default();
    for (cid, size) in &blocks {
        summary.add(&health::Health::of(repo, cid, *size, &known, own, copies)?, own);
    }
    let some = |(count, bytes): (usize, u64)| format!("{count} block{}, {}", if count == 1 { "" } else { "s" }, health::bytes(bytes));
    let such_as = |example: &Option<Link>| example.as_ref().map_or_else(String::new, |cid| format!(", such as {cid}"));
    out!("blocks\t{}", some((summary.blocks, summary.bytes)));
    if let Some((least, most)) = summary.targets {
        out!("target\t{}", if least == most { least.to_string() } else { format!("{least} to {most}") });
    }
    if let (Some(least), Some(most)) = (summary.least, summary.most) {
        out!("tolerance\t{}", if least == most { least.to_string() } else { format!("least {least}, most {most}") });
    }
    let (short, short_bytes, example) = &summary.short;
    if *short == 0 {
        out!("short\tnone");
    }
    else {
        out!("short\t{} below target{}", some((*short, *short_bytes)), such_as(example));
    }
    if own && summary.not_here.0 > 0 {
        out!("not here\t{}, and nothing under them is walked", some(summary.not_here));
    }
    if summary.none.0 > 0 {
        let (count, bytes, example) = &summary.none;
        out!("no copy\t{}{}", some((*count, *bytes)), such_as(example));
    }
    let mut one_risk: Vec<(&Vec<String>, &(usize, u64))> = summary.one_risk.iter().collect();
    one_risk.sort_by(|a, b| b.1.cmp(a.1));
    for (risks, &counted) in one_risk {
        out!("one failure\t{}, lost if any of {} fails", some(counted), risks.join(" "));
    }
    say_asked(&known, ask);
    Ok(())
}

/// A block or an anchor named on the command line: by its CID, or by a
/// path of the soup as `hk fs` takes them. Anything with a `/` in it is a
/// path, as a CID never has one, so `./<cid>` names a file called that.
#[derive(Debug, Clone)]
enum Named {
    Cid(Link),
    Path(PathBuf),
}

impl std::str::FromStr for Named {
    type Err = std::convert::Infallible;

    fn from_str(text: &str) -> Result<Self, Self::Err> {
        Ok(match text.parse::<Link>() {
            Ok(cid) if !text.contains('/') => Self::Cid(cid),
            _ => Self::Path(PathBuf::from(text)),
        })
    }
}

impl Named {
    /// Its CID, as a thin client has no soup of its own to find a path in.
    #[cfg(any(feature = "net", test))]
    fn cid(self) -> anyhow::Result<Link> {
        match self {
            Self::Cid(cid) => Ok(cid),
            Self::Path(path) => anyhow::bail!("{}: name it by its CID, as there's no soup here to find a path in", path.display()),
        }
    }

    /// The block it names, in a repo open already (see `block_at`).
    fn block_in(self, repo: &Catalog) -> anyhow::Result<Link> {
        match self {
            Self::Cid(cid) => Ok(cid),
            Self::Path(path) => block_at(repo, &path).or_else(|e| short_named(repo, &path, e)),
        }
    }

    /// The anchor it names, in a repo open already (see `anchor_named`).
    fn anchor_in(self, repo: &Catalog) -> anyhow::Result<Link> {
        match self {
            Self::Cid(cid) => Ok(cid),
            Self::Path(path) => anchor_named(repo, &path),
        }
    }

    /// The block it names (see `named_blocks`).
    fn block(self, repo: Option<&PathBuf>) -> anyhow::Result<Link> {
        named_blocks(vec![self], repo, false)?.into_iter().next().context("nothing named")
    }
}

/// The blocks these name, or the anchors if `anchors`: a CID's own, or
/// what's at a path, which for a mount point is what its anchor is (or
/// the anchor, if `anchors`). The repo's opened only for a path, and once.
fn named_blocks(named: Vec<Named>, repo: Option<&PathBuf>, anchors: bool) -> anyhow::Result<Vec<Link>> {
    let mut opened: Option<Catalog> = None;
    let mut blocks = Vec::with_capacity(named.len());
    for named in named {
        let path = match named {
            Named::Cid(cid) => {
                blocks.push(cid);
                continue;
            },
            Named::Path(path) => path,
        };
        if opened.is_none() {
            let dir = repo_dir(repo.cloned())?;
            let catalog = open_repo(Some(dir.clone()))?;
            // So a path's what the mount shows, as for `hk fs`
            if !anchors {
                commit_whats_written(&dir, &catalog);
            }
            opened = Some(catalog);
        }
        let catalog = opened.as_ref().context("the repo, opened just now")?;
        let named = Named::Path(path);
        blocks.push(if anchors { named.anchor_in(catalog)? } else { named.block_in(catalog)? });
    }
    Ok(blocks)
}

/// The blocks these name, by CID alone (see `Named::cid`).
#[cfg(any(feature = "net", test))]
fn by_cid(named: Vec<Named>, _anchors: bool) -> anyhow::Result<Vec<Link>> {
    named.into_iter().map(Named::cid).collect()
}

/// The blocks these name in a repo open already, or the anchors if
/// `anchors` (see `Named::block_in` and `Named::anchor_in`).
fn names_in(named: Vec<Named>, repo: &Catalog, anchors: bool) -> anyhow::Result<Vec<Link>> {
    named.into_iter().map(|named| if anchors { named.anchor_in(repo) } else { named.block_in(repo) }).collect()
}

/// The CID this is the end of, as listings show them (see
/// `holokeep::store::short`), for what's at no path: `error` says why, and
/// stands if it's no CID's end either.
fn short_named(repo: &Catalog, named: &Path, error: anyhow::Error) -> anyhow::Result<Link> {
    let Some(text) = named.to_str() else {
        return Err(error);
    };
    let mut found = repo.by_short(text)?;
    match (found.pop(), found.is_empty()) {
        (None, _) => Err(error),
        (Some(cid), true) => Ok(cid),
        (Some(cid), false) => {
            found.push(cid);
            anyhow::bail!("{text} is the end of several CIDs known here, so give more of one: {}", found.iter().map(ToString::to_string).collect::<Vec<_>>().join(" "))
        },
    }
}

/// What's at a path of the soup: through a mount point there, what its
/// anchor is.
fn block_at(repo: &Catalog, path: &Path) -> anyhow::Result<Link> {
    let path = &holokeep::fs::soup_path(path);
    let found = match find_as_written(repo, path) {
        Ok(found) => found,
        Err(e) => {
            // Only looked for once there's nothing, so it's no slower
            if let Ok(Some(view)) = holokeep::fs::in_view(repo, path) {
                anyhow::bail!("{}: it's read out of {}, so it has no CID of its own: `hk get` it and `hk add` that for one", path.display(), view.block());
            }
            return Err(e.into());
        },
    };
    let at = found.at.with_context(|| format!("{}: nothing's there yet", path.display()))?;
    match holokeep::fs::mount_point(repo, &at)? {
        Some(anchor) => repo.anchor_value(&anchor)?.with_context(|| format!("{}: its anchor, {anchor}, is nothing yet", path.display())),
        None => Ok(at),
    }
}

/// The anchor a CID or a path of the soup names: one, or a mount point of
/// one (see `hk fs`). What has a `/` in it is a path, as for `Named`.
fn anchor_named(repo: &Catalog, named: &Path) -> anyhow::Result<Link> {
    if let Some(anchor) = named.to_str().filter(|text| !text.contains('/')).and_then(|text| text.parse::<Link>().ok()) {
        return Ok(anchor);
    }
    anchor_at(repo, named).or_else(|e| short_named(repo, named, e))
}

/// The anchor at a path of the soup, or mounted there.
fn anchor_at(repo: &Catalog, named: &Path) -> anyhow::Result<Link> {
    let path = holokeep::fs::soup_path(named);
    let found = find_as_written(repo, &path)?;
    let located = holokeep::fs::Located { anchor: found.anchor.with_context(|| format!("{}: not of an anchor", named.display()))?, rel: found.rel, at: found.at, size: found.size };
    match located.at.as_ref().map(|at| holokeep::fs::mount_point(repo, at)).transpose()?.flatten() {
        Some(mounted) => Ok(mounted),
        None if located.rel.as_os_str().is_empty() => Ok(located.anchor),
        None => anyhow::bail!("{} isn't an anchor, nor a mount point of one: make it one with `hk fs anchor`", named.display()),
    }
}

/// The anchor a CID or a path of the soup names, as `anchor_named` finds
/// it, or else, for a folder that's no anchor, a new one it's made, set
/// to it and mounted where it was (see `hk fs anchor`).
fn anchor_or_folder(repo: &mut Catalog, named: &Path) -> anyhow::Result<Link> {
    if let Ok(anchor) = anchor_named(repo, named) {
        return Ok(anchor);
    }
    let located = holokeep::fs::locate(repo, &holokeep::fs::soup_path(named))?;
    let at = located.at.clone().with_context(|| format!("{}: nothing's there", named.display()))?;
    anyhow::ensure!(holokeep::export::stat(repo, &at)?.is_dir(), "{} isn't a folder, an anchor, nor a mount point of one", named.display());
    let anchor = holokeep::fs::promote(repo, &located)?;
    eprintln!("{} is an anchor of its own now, {anchor}, mounted where it was", named.display());
    Ok(anchor)
}

/// Read what a capability names from the first holder's door that has
/// it, and isn't behind the head read before: those given, or else those
/// it says.
#[cfg(feature = "net")]
fn read_at_doors(repo: &Catalog, capability: &holokeep::cap::Capability, from: Vec<String>, remembered: &dyn Fn(&Link) -> Vec<Vec<u8>>) -> anyhow::Result<holokeep::cap::Reading> {
    use holokeep::cap::{self, Capability};
    let doors = if from.is_empty() {
        capability.live().map(|live| live.at.clone()).unwrap_or_default()
    } else {
        from
    };
    anyhow::ensure!(!doors.is_empty(), "say where to read it from: a CAR, or a holder's door with --from");
    let mut errors = Vec::new();
    for door in doors {
        let read = || -> anyhow::Result<cap::Reading> {
            let reader = holokeep::net::door::Reader::connect(&door.parse().context("not a multiaddr")?)?;
            Ok(match (capability, capability.live()) {
                (_, Some(live)) => cap::read_into(repo, &reader, live, remembered)?,
                (Capability::Snapshot(snapshot), None) => cap::Reading { plain: snapshot.plain.clone(), blocks: cap::unseal(&reader, snapshot)?, heads: Vec::new(), mounts: Vec::new(), base: None, forked: 0 },
                _ => anyhow::bail!("a capability of nothing to read"),
            })
        };
        match read() {
            Ok(read) => return Ok(read),
            Err(e) => errors.push(format!("{door}: {e}")),
        }
    }
    anyhow::bail!("no door had it: {}", errors.join("; "))
}

#[cfg(not(feature = "net"))]
fn read_at_doors(_: &Catalog, _: &holokeep::cap::Capability, _: Vec<String>, _: &dyn Fn(&Link) -> Vec<Vec<u8>>) -> anyhow::Result<holokeep::cap::Reading> {
    anyhow::bail!("this hk reads from a CAR alone: it's built without networking")
}

fn cap(repo: Option<PathBuf>, command: CapCommand) -> anyhow::Result<()> {
    use holokeep::cap::{self, Capability, Snapshot};
    match command {
        CapCommand::Export { cid, output } => {
            let cid = cid.block(repo.as_ref())?;
            fetch_first(repo.as_ref(), &cid)?;
            let repo = open_repo(repo)?;
            let read = cap::fresh_key()?;
            let sealed = cap::seal(&repo, &cid, &read)?;
            // Written aside and renamed, so a failed export leaves nothing
            let dir = output.parent().filter(|dir| !dir.as_os_str().is_empty()).unwrap_or_else(|| Path::new("."));
            let mut file = io::BufWriter::new(tempfile::NamedTempFile::new_in(dir)?);
            car::write_blocks(&mut file, std::slice::from_ref(&sealed.root), &sealed.blocks)?;
            file.into_inner().map_err(io::IntoInnerError::into_error)?.persist(&output)?;
            eprintln!("sealed {} blocks: whoever has this capability can read all of it", sealed.blocks.len());
            out!("{}", Capability::Snapshot(Snapshot::new(sealed.root, cid, read)).encode());
            Ok(())
        },
        CapCommand::Publish { anchor, output, at } => {
            let dir = repo_dir(repo)?;
            let mut repo = open_repo(Some(dir.clone()))?;
            let anchor = anchor_or_folder(&mut repo, &anchor)?;
            let value = repo.anchor_value(&anchor)?.with_context(|| format!("{anchor} is nothing yet"))?;
            fetch_first(Some(&dir), &value)?;
            let vault = holokeep::vault::Vault::open(&dir, repo.uid())?;
            let published = cap::Published::current(&mut repo, &vault, &anchor)?;
            let publications = cap::publish_mounted(&mut repo, &vault, &anchor, &value)?;
            if let Some(output) = output {
                let mut blocks = Vec::new();
                let mut seen = std::collections::HashSet::new();
                for (_, publication) in &publications {
                    blocks.extend(cap::published_blocks(&repo, &publication.manifest)?.into_iter().filter(|block| seen.insert(block.cid().to_string())));
                }
                let roots: Vec<Link> = publications.first().map(|(_, publication)| publication.set.clone()).into_iter().collect();
                let parent = output.parent().filter(|dir| !dir.as_os_str().is_empty()).unwrap_or_else(|| Path::new("."));
                let mut file = io::BufWriter::new(tempfile::NamedTempFile::new_in(parent)?);
                car::write_blocks(&mut file, &roots, &blocks)?;
                file.into_inner().map_err(io::IntoInnerError::into_error)?.persist(&output)?;
            }
            for (i, (anchor, publication)) in publications.iter().enumerate() {
                let what = if i == 0 { String::new() } else { ", mounted in it".to_owned() };
                if publication.fresh {
                    eprintln!("published {anchor}{what} as it is now: whoever has its capability can read it as it is whenever they read it");
                } else {
                    eprintln!("{anchor}{what} is published as it is already");
                }
            }
            let capability = match published.capability() {
                Capability::Live(live) => Capability::Live(live.at(at)),
                other => other,
            };
            out!("{}", capability.encode());
            Ok(())
        },
        CapCommand::Unpublish { anchor } => {
            let dir = repo_dir(repo)?;
            let mut repo = open_repo(Some(dir.clone()))?;
            let anchor = anchor_named(&repo, &anchor)?;
            let vault = holokeep::vault::Vault::open(&dir, repo.uid())?;
            let published = cap::Published::current(&mut repo, &vault, &anchor)?;
            anyhow::ensure!(cap::unpublish(&mut repo, &vault, &published)?, "{anchor} isn't published");
            eprintln!("{anchor} is published no more: what's published of it is collected in time");
            Ok(())
        },
        CapCommand::Ls => {
            let dir = repo_dir(repo)?;
            let mut repo = open_repo(Some(dir.clone()))?;
            let vault = holokeep::vault::Vault::open(&dir, repo.uid())?;
            for (anchor, _) in cap::published(&mut repo, &vault)? {
                out!("{anchor}\t{}", cap::Published::current(&mut repo, &vault, &anchor)?.capability().encode());
            }
            Ok(())
        },
        CapCommand::Import { capability, car, from } => cap_import(repo, &capability, &car, from),
        CapCommand::Grant { anchor, at } => cap_grant(repo, &anchor, at),
        CapCommand::Take { car } => cap_take(repo, &car),
        CapCommand::Writers { anchor } => cap_writers(repo, &anchor),
        command @ (CapCommand::Rekey { .. } | CapCommand::Reseal { .. }) => cap_keys(repo, command),
        command @ (CapCommand::Reader { .. } | CapCommand::Readers { .. } | CapCommand::Unread { .. }) => cap_readers(repo, command),
        CapCommand::Revoke { anchor, writer } => cap_revoke(repo, &anchor, &writer),
        CapCommand::Write { capability, root, output, car, from } => {
            let root = root.block(repo.as_ref())?;
            cap_write(repo, &capability, &root, output.as_deref(), &car, from)
        },
    }
}

/// Give a capability's writer key write on the plaintext anchor too, as a
/// visitor, so what it writes counts in the owner's view once it's taken
/// in: if the mesh has grants; with none, any set counts.
#[cfg(feature = "net")]
fn grant_plaintext_write(dir: &Path, repo: &Catalog, anchor: &Link, writer: &Link) -> anyhow::Result<()> {
    let place = holokeep::net::mesh::Place::main(dir);
    let Some(genesis) = holokeep::net::daemon::members(&place)?.genesis()? else {
        return Ok(());
    };
    repo.grant_on(&genesis, anchor, std::slice::from_ref(writer), &[holokeep::grants::WRITE.to_owned()], &[], &[])?;
    reload(&place)
}

#[cfg(not(feature = "net"))]
#[allow(clippy::unnecessary_wraps, clippy::missing_const_for_fn, reason = "the same as with networking, which can fail")]
fn grant_plaintext_write(_: &Path, _: &Catalog, _: &Link, _: &Link) -> anyhow::Result<()> {
    Ok(())
}

/// Write a head a writer wrote at the first holder's door that takes it.
#[cfg(feature = "net")]
fn write_at_doors(live: &holokeep::cap::Live, written: &holokeep::cap::Written, doors: Vec<String>) -> anyhow::Result<()> {
    anyhow::ensure!(!doors.is_empty(), "say where to write it: a holder's door with --from, or a CAR with -o");
    let mut errors = Vec::new();
    for door in doors {
        let write = || -> anyhow::Result<()> {
            let reader = holokeep::net::door::Reader::connect(&door.parse().context("not a multiaddr")?)?;
            Ok(reader.write(&live.view, &written.set, &written.sign, &written.blocks)?)
        };
        match write() {
            Ok(()) => return Ok(()),
            Err(e) => errors.push(format!("{door}: {e}")),
        }
    }
    anyhow::bail!("no door took it: {}", errors.join("; "))
}

#[cfg(not(feature = "net"))]
fn write_at_doors(_: &holokeep::cap::Live, _: &holokeep::cap::Written, _: Vec<String>) -> anyhow::Result<()> {
    anyhow::bail!("this hk writes to a CAR alone: it's built without networking")
}

/// What reads a sealed anchor, for a reader's capability: the read key
/// out of its box in the latest keyring, from CARs, or at a holder's door
/// (those given, or else those it says).
fn reader_live(reader: &holokeep::cap::ReaderCap, car: &[PathBuf], from: &[String]) -> anyhow::Result<holokeep::cap::Live> {
    if !car.is_empty() {
        let held = held_of(car)?;
        return Ok(holokeep::cap::open_keyring(&reader.view, reader.seed(), held.all())?.at(reader.at.clone()));
    }
    let doors = if from.is_empty() { reader.at.clone() } else { from.to_vec() };
    anyhow::ensure!(!doors.is_empty(), "say where to read it from: a CAR, or a holder's door with --from");
    let mut errors = Vec::new();
    for door in &doors {
        match keyring_at(door, reader) {
            Ok(live) => return Ok(live.at(reader.at.clone())),
            Err(e) => errors.push(format!("{door}: {e}")),
        }
    }
    anyhow::bail!("no door had its keyring: {}", errors.join("; "))
}

/// A reader's read key, out of its box in the keyring at a door.
#[cfg(feature = "net")]
fn keyring_at(door: &str, reader: &holokeep::cap::ReaderCap) -> anyhow::Result<holokeep::cap::Live> {
    let at = holokeep::net::door::Reader::connect(&door.parse().context("not a multiaddr")?)?;
    let blocks = at.keyring(&reader.view)?;
    Ok(holokeep::cap::open_keyring(&reader.view, reader.seed(), blocks.iter().map(|(_, data)| data.as_slice()))?)
}

#[cfg(not(feature = "net"))]
fn keyring_at(_: &str, _: &holokeep::cap::ReaderCap) -> anyhow::Result<holokeep::cap::Live> {
    anyhow::bail!("this hk reads from a CAR alone: it's built without networking")
}

/// Every block of some CARs, held as one.
fn held_of(cars: &[PathBuf]) -> anyhow::Result<holokeep::cap::Held> {
    let mut held = holokeep::cap::Held::default();
    for car in cars {
        held.add_car(io::BufReader::new(std::fs::File::open(car).with_context(|| format!("opening {}", car.display()))?))?;
    }
    Ok(held)
}

/// `hk cap take`: take in what writers wrote, from CARs, and publish
/// what's taken in again.
fn cap_take(repo: Option<PathBuf>, car: &[PathBuf]) -> anyhow::Result<()> {
    use holokeep::cap;
    let dir = repo_dir(repo)?;
    let mut repo = open_repo(Some(dir.clone()))?;
    let held = held_of(car)?;
    repo.batch_breathing(|repo| {
        for block in held.blocks() {
            repo.put_block(&block, holokeep::cid::CidVersion::V1)?;
        }
        Ok::<_, anyhow::Error>(())
    })?;
    let vault = holokeep::vault::Vault::open(&dir, repo.uid())?;
    let taken = cap::take_in(&mut repo, &vault)?;
    for taken in &taken {
        out!("{}\t{}", taken.anchor, taken.set);
        let value = repo.anchor_value(&taken.anchor)?.with_context(|| format!("{} is nothing", taken.anchor))?;
        cap::publish_mounted(&mut repo, &vault, &taken.anchor, &value)?;
    }
    anyhow::ensure!(!taken.is_empty(), "nothing in them a writer wrote of an anchor this account publishes, that isn't here already");
    Ok(())
}

/// Take write on the plaintext anchor away from a capability's writer
/// key too, if the mesh has grants: its latest sets there stand.
#[cfg(feature = "net")]
fn take_plaintext_write(dir: &Path, repo: &Catalog, anchor: &Link, writer: &Link) -> anyhow::Result<()> {
    let place = holokeep::net::mesh::Place::main(dir);
    let Some(genesis) = holokeep::net::daemon::members(&place)?.genesis()? else {
        return Ok(());
    };
    let Some(state) = repo.grant_state(&genesis)? else {
        return Ok(());
    };
    let Some(me) = repo.user()? else {
        return Ok(());
    };
    if !state.holds_on(&me, anchor, writer, holokeep::grants::WRITE) {
        return Ok(());
    }
    let view = holokeep::claim::view(anchor, &me).context("no view of the anchor")?;
    let stands = repo.latest_sets_by(&view, writer)?;
    repo.grant_on(&genesis, anchor, std::slice::from_ref(writer), &[], &[holokeep::grants::WRITE.to_owned()], &stands)?;
    reload(&place)
}

#[cfg(not(feature = "net"))]
#[allow(clippy::unnecessary_wraps, clippy::missing_const_for_fn, reason = "the same as with networking, which can fail")]
fn take_plaintext_write(_: &Path, _: &Catalog, _: &Link, _: &Link) -> anyhow::Result<()> {
    Ok(())
}

/// `hk cap grant`: mint a writer for a published anchor, and print its
/// capability.
fn cap_grant(repo: Option<PathBuf>, anchor: &Path, at: Vec<String>) -> anyhow::Result<()> {
    use holokeep::cap::{self, Capability};
    let dir = repo_dir(repo)?;
    let mut repo = open_repo(Some(dir.clone()))?;
    let anchor = anchor_named(&repo, anchor)?;
    let vault = holokeep::vault::Vault::open(&dir, repo.uid())?;
    let published = cap::Published::current(&mut repo, &vault, &anchor)?;
    let seed = cap::add_writer(&mut repo, &vault, &published)?;
    let Capability::Write(write) = published.write_capability(seed, repo.user()?) else {
        anyhow::bail!("not a write capability");
    };
    grant_plaintext_write(&dir, &repo, &anchor, &write.writer().id())?;
    let write = cap::Write::new(write.live.clone().at(at), write.seed(), write.of.clone(), write.owner);
    eprintln!("whoever has this capability can write {anchor} and read it, till their write's taken away");
    out!("{}", Capability::Write(write).encode());
    Ok(())
}

/// `hk cap reader`, `readers` and `unread`: a published anchor's readers.
fn cap_readers(repo: Option<PathBuf>, command: CapCommand) -> anyhow::Result<()> {
    use holokeep::cap;
    let dir = repo_dir(repo)?;
    let mut repo = open_repo(Some(dir.clone()))?;
    let vault = holokeep::vault::Vault::open(&dir, repo.uid())?;
    let reader_id = |public: &[u8; 32]| multibase::encode(multibase::Base::Base32Lower, public);
    match command {
        CapCommand::Reader { anchor, at } => {
            let anchor = anchor_named(&repo, &anchor)?;
            let (published, seed) = cap::add_reader(&mut repo, &vault, &anchor)?;
            let capability = match published.reader_capability(seed) {
                cap::Capability::Reader(reader) => cap::Capability::Reader(reader.at(at)),
                other => other,
            };
            eprintln!("whoever has this capability reads {anchor}, as its read key changes, till their read's taken away");
            out!("{}", capability.encode());
        },
        CapCommand::Readers { anchor } => {
            let anchor = anchor_named(&repo, &anchor)?;
            for reader in cap::Published::current(&mut repo, &vault, &anchor)?.readers {
                out!("{}", reader_id(&reader));
            }
        },
        CapCommand::Unread { anchor, reader } => {
            let anchor = anchor_named(&repo, &anchor)?;
            let (_, bytes) = multibase::decode(&reader).context("not a reader's public key")?;
            let reader = <[u8; 32]>::try_from(bytes.as_slice()).ok().context("not a reader's public key")?;
            let published = cap::remove_reader(&mut repo, &vault, &anchor, &reader)?;
            eprintln!("{} reads {anchor} no more: its read key's new, epoch {}, boxed to its {} other readers", reader_id(&reader), published.epoch, published.readers.len());
        },
        _ => anyhow::bail!("not a command on readers"),
    }
    Ok(())
}

/// `hk cap rekey` and `reseal`: a published anchor's read key, and what's
/// sealed under it.
fn cap_keys(repo: Option<PathBuf>, command: CapCommand) -> anyhow::Result<()> {
    use holokeep::cap::{self, Capability};
    match command {
        CapCommand::Rekey { anchor, at } => {
            let dir = repo_dir(repo)?;
            let mut repo = open_repo(Some(dir.clone()))?;
            let anchor = anchor_named(&repo, &anchor)?;
            let vault = holokeep::vault::Vault::open(&dir, repo.uid())?;
            let published = cap::rekey(&mut repo, &vault, &anchor)?;
            eprintln!("{anchor} has a new read key, its epoch {}: older capabilities read nothing new", published.epoch);
            let capability = match published.capability() {
                Capability::Live(live) => Capability::Live(live.at(at)),
                other => other,
            };
            out!("{}", capability.encode());
            Ok(())
        },
        CapCommand::Reseal { anchor, forget } => {
            let dir = repo_dir(repo)?;
            let mut repo = open_repo(Some(dir.clone()))?;
            let anchor = anchor_named(&repo, &anchor)?;
            let vault = holokeep::vault::Vault::open(&dir, repo.uid())?;
            let publication = cap::reseal(&mut repo, &vault, &anchor, forget)?;
            if forget {
                eprintln!("sealed {anchor} again whole, and let go of what was published of it before: {}", publication.manifest);
            } else {
                eprintln!("sealed {anchor} again whole: {}", publication.manifest);
            }
            Ok(())
        },
        _ => anyhow::bail!("not a command on read keys"),
    }
}

/// `hk cap writers`: list who may write a published anchor.
fn cap_writers(repo: Option<PathBuf>, anchor: &Path) -> anyhow::Result<()> {
    use holokeep::cap;
    let dir = repo_dir(repo)?;
    let mut repo = open_repo(Some(dir.clone()))?;
    let anchor = anchor_named(&repo, anchor)?;
    let vault = holokeep::vault::Vault::open(&dir, repo.uid())?;
    let published = cap::Published::current(&mut repo, &vault, &anchor)?;
    for writer in cap::writers(&repo, &vault, &published)? {
        let may = if writer.writes { "writes".to_owned() } else { format!("taken away, {} sets stand", writer.stands.len()) };
        let whose = if writer.this_machine { "\tthis machine" } else { "" };
        out!("{}\t{may}{whose}", holokeep::keys::peer_id(&writer.key));
    }
    Ok(())
}

/// `hk cap revoke`: take a writer's write on a published anchor away.
fn cap_revoke(repo: Option<PathBuf>, anchor: &Path, writer: &str) -> anyhow::Result<()> {
    use holokeep::cap;
    let dir = repo_dir(repo)?;
    let mut repo = open_repo(Some(dir.clone()))?;
    let anchor = anchor_named(&repo, anchor)?;
    let writer = key_named(writer)?;
    let vault = holokeep::vault::Vault::open(&dir, repo.uid())?;
    let published = cap::Published::current(&mut repo, &vault, &anchor)?;
    let stands = cap::take_write(&mut repo, &vault, &published, &writer)?;
    take_plaintext_write(&dir, &repo, &anchor, &writer)?;
    eprintln!("{} may write {anchor} no more: {} of its sets stand, and nothing after", holokeep::keys::peer_id(&writer), stands.len());
    Ok(())
}

/// `hk cap write`: write a sealed anchor with a write capability, after
/// its latest head, read from a CAR or at holders' doors, into a CAR.
fn cap_write(repo: Option<PathBuf>, capability: &str, root: &Link, output: Option<&Path>, car: &[PathBuf], from: Vec<String>) -> anyhow::Result<()> {
    use holokeep::cap::{self, Capability};
    let capability = Capability::decode(capability)?;
    let Capability::Write(write) = &capability else {
        anyhow::bail!("that capability reads, but doesn't write");
    };
    let dir = repo_dir(repo)?;
    let mut repo = open_repo(Some(dir.clone()))?;
    let uid = repo.uid();
    let remembered = |view: &Link| cap::Remembered::of(&dir, uid, view).claims().unwrap_or_default();
    let doors = if from.is_empty() { write.live.at.clone() } else { from };
    let reading = if car.is_empty() {
        read_at_doors(&repo, &capability, doors.clone(), &remembered)?
    } else {
        cap::read_into(&repo, &held_of(car)?, &write.live, &remembered)?
    };
    let base = reading.base.context("nothing to write after")?;
    let written = cap::write(&mut repo, write, &base, root)?;
    match output {
        Some(output) => {
            let parent = output.parent().filter(|dir| !dir.as_os_str().is_empty()).unwrap_or_else(|| Path::new("."));
            let mut file = io::BufWriter::new(tempfile::NamedTempFile::new_in(parent)?);
            car::write_blocks(&mut file, &[written.set_cid()], &written.all())?;
            file.into_inner().map_err(io::IntoInnerError::into_error)?.persist(output)?;
        },
        None => write_at_doors(&write.live, &written, doors)?,
    }
    eprintln!("wrote {} as {root}, after the head {}: {} blocks", write.of, base.set, written.blocks.len().saturating_add(2));
    out!("{}", written.set_cid());
    Ok(())
}

/// `hk cap import`: read what a capability names, from a CAR or at
/// holders' doors, into the repo, remembering each head read.
fn cap_import(repo: Option<PathBuf>, capability: &str, car: &[PathBuf], from: Vec<String>) -> anyhow::Result<()> {
    use holokeep::cap::{self, Capability};
    let capability = match Capability::decode(capability)? {
        Capability::Reader(reader) => Capability::Live(reader_live(&reader, car, &from)?),
        other => other,
    };
    let dir = repo_dir(repo)?;
    let mut repo = open_repo(Some(dir.clone()))?;
    let uid = repo.uid();
    let remembered = |view: &Link| cap::Remembered::of(&dir, uid, view).claims().unwrap_or_else(|e| {
        eprintln!("forgetting what was read of {view} before: {e}");
        Vec::new()
    });
    let reading = if car.is_empty() {
        read_at_doors(&repo, &capability, from, &remembered)?
    } else {
        let held = held_of(car)?;
        match &capability {
            Capability::Snapshot(snapshot) => cap::Reading { plain: snapshot.plain.clone(), blocks: cap::unseal(&held, snapshot)?, heads: Vec::new(), mounts: Vec::new(), base: None, forked: 0 },
            Capability::Live(live) | Capability::Write(cap::Write { live, .. }) => cap::read_into(&repo, &held, live, &remembered)?,
            Capability::Reader(_) => anyhow::bail!("a reader's capability, its keyring unopened"),
        }
    };
    let cap::Reading { plain, blocks, heads, mounts, forked, .. } = reading;
    if forked > 0 {
        eprintln!("merged {} heads, forked: as the owner's machines will, once they take them in", forked.saturating_add(1));
    }
    repo.batch_breathing(|repo| {
        for block in &blocks {
            repo.put_block(block, holokeep::cid::CidVersion::V1)?;
        }
        Ok::<_, anyhow::Error>(())
    })?;
    // Only once it's all here: each head's remembered as read
    for (view, head) in &heads {
        cap::Remembered::of(&dir, uid, view).remember(head)?;
    }
    eprintln!("unsealed {} blocks", blocks.len());
    out!("root {plain}");
    for mounted in &mounts {
        match &mounted.read {
            Ok(plain) => out!("mount {}\t{plain}", mounted.path),
            Err(e) => eprintln!("{} is a mount point of {}, not read: {e}", mounted.path, mounted.view),
        }
    }
    Ok(())
}

fn dag(repo: Option<PathBuf>, command: DagCommand) -> anyhow::Result<()> {
    match command {
        #[cfg(feature = "net")]
        DagCommand::Fetch { cid, amino, private } => {
            let cid = cid.block(repo.as_ref())?;
            let dir = repo_dir(repo)?;
            let place = holokeep::net::mesh::Place::main(&dir);
            let (mut fetched, mut missing) = holokeep::net::daemon::fetch(&place, &cid)?.context("this node isn't running: start `hk node run`")?;
            // What the mesh hasn't got, from Amino: unasked, only what nothing
            // here links to, so asking tells nothing of what's private here
            let mut asked = false;
            if !missing.is_empty() && (amino || may_ask_amino(&open_repo(Some(dir))?, &cid)) {
                match holokeep::net::daemon::amino_fetch(&place, std::slice::from_ref(&cid), true, !private) {
                    Ok(Some((more, still))) => (fetched, missing, asked) = (fetched.saturating_add(more), still, true),
                    Ok(None) => anyhow::bail!("this node isn't running: start `hk node run`"),
                    // Not in Amino, it's what the mesh had
                    Err(e) => eprintln!("not asked of Amino: {e}"),
                }
            }
            out!("fetched {fetched}");
            for cid in &missing {
                out!("missing {cid}");
            }
            anyhow::ensure!(missing.is_empty(), "{} blocks aren't here, or on any connected member{}", missing.len(), if asked { ", or on Amino" } else { "" });
            Ok(())
        },
        DagCommand::Get { cid, path, lens } => {
            let dir = repo_dir(repo)?;
            let mut repo = open_repo(Some(dir.clone()))?;
            fetch_through_node(&mut repo, &dir);
            dag_get(&repo, &cid.block_in(&repo)?, &path, &lens)
        },
        DagCommand::Health { cid, ask } => {
            let dir = repo_dir(repo)?;
            let repo = open_repo(Some(dir.clone()))?;
            dag_health(&repo, &dir, &cid.block_in(&repo)?, ask)
        },
        DagCommand::Import { paths } => {
            open_repo(repo)?.batch_breathing(|repo| {
                for path in paths {
                    let reader: Box<dyn io::Read> = if path == Path::new("-") {
                        Box::new(io::stdin())
                    }
                    else {
                        Box::new(std::fs::File::open(&path).with_context(|| format!("opening {}", path.display()))?)
                    };
                    let (roots, blocks) = car::import(io::BufReader::new(reader), repo)
                        .with_context(|| format!("importing {}", path.display()))?;
                    for root in roots {
                        let present = if repo.get_block(&root)?.is_some() { "" } else { " (not in the CAR)" };
                        out!("root {root}{present}");
                    }
                    eprintln!("imported {blocks} blocks from {}", path.display());
                }
                Ok(())
            })
        },
        DagCommand::Export { cid, claims, history, sealed_root, output } => {
            let cid = cid.block(repo.as_ref())?;
            fetch_first(repo.as_ref(), &cid)?;
            let dir = repo_dir(repo)?;
            let mut repo = open_repo(Some(dir.clone()))?;
            // What it reaches through anchors isn't what fetching the root
            // fetches, so it's fetched as it's reached
            if claims {
                fetch_through_node(&mut repo, &dir);
            }
            let export = |out: &mut dyn io::Write| -> io::Result<()> {
                let exported = if claims { car::export_with_claims(&repo, &cid, car::WithClaims { history, sealed_root }, &mut { out }) } else { car::export_noting(&repo, &cid, &mut { out }) }?;
                if exported.left_out > 0 {
                    eprintln!("left out {} claims about this: --claims to take them", exported.left_out);
                }
                if claims {
                    eprintln!("wrote {} blocks and {} claims", exported.blocks, exported.claims);
                }
                if exported.unreadable > 0 {
                    eprintln!("{} blocks of older versions, or reported lost, aren't here, so aren't there", exported.unreadable);
                }
                if exported.sealed > 0 {
                    eprintln!("the root key's in there, sealed: keep this file as safe as its passphrase is strong");
                }
                Ok(())
            };
            if let Some(path) = output {
                // Written aside and renamed, so a failed export leaves nothing
                let dir = path.parent().filter(|dir| !dir.as_os_str().is_empty()).unwrap_or_else(|| Path::new("."));
                let mut file = io::BufWriter::new(tempfile::NamedTempFile::new_in(dir)?);
                export(&mut file)?;
                file.into_inner().map_err(io::IntoInnerError::into_error)?.persist(&path)?;
            }
            else {
                let mut out = io::BufWriter::new(io::stdout().lock());
                export(&mut out)?;
                out.flush()?;
            }
            Ok(())
        },
    }
}

/// `hk dag get`: what's at a path from a block, read through a lens.
fn dag_get(repo: &Catalog, cid: &Link, path: &str, lens: &str) -> anyhow::Result<()> {
    let lens = Lens::named(Some(lens)).with_context(|| format!("no lens {lens} is known: there's data, and unixfs"))?;
    if !repo.visible(cid.multihash())? {
        repo.fetch_missing(std::slice::from_ref(cid));
        in_repo(repo, cid)?;
    }
    let value = match lens.walk(repo, cid, path.as_bytes())? {
        Node::Value(value) => value,
        Node::Map(map) => Ipld::Map(map.entries()?.into_iter()
            .map(|(key, value)| Ok((String::from_utf8(key).context("a name in it isn't text, which dag-json can't say")?, value)))
            .collect::<anyhow::Result<_>>()?),
        Node::Bytes(bytes) => {
            let size = bytes.size()?;
            anyhow::ensure!(size <= SHOWN_MOST, "{} of bytes: `hk cat` writes a file out as it is", health::bytes(size));
            Ipld::Bytes(bytes.read_at(0, usize::try_from(size)?)?)
        },
    };
    let mut out = io::stdout().lock();
    out.write_all(&holokeep::dagjson::to_vec(&value)?)?;
    Ok(out.write_all(b"\n")?)
}

/// The most bytes shown as dag-json, as base64 and all on one line.
const SHOWN_MOST: u64 = 1 << 20;

/// The tag a name says: the block its bytes are, or, `by_cid`, the block
/// it's the CID of.
fn tag_cid(name: &str, by_cid: bool) -> anyhow::Result<Link> {
    if by_cid {
        return name.parse().with_context(|| format!("{name:?} isn't a CID"));
    }
    claim::tag(name).with_context(|| format!("a tag name must be 1 to {} bytes", claim::MAX_NAME))
}

/// Make sure all of each DAG is here, fetching what isn't if the node's
/// running: a keep is only added by a node holding everything it links
/// to, so its copy outlives anything collecting it elsewhere meanwhile.
fn hold_all(dir: Option<&PathBuf>, repo: &Catalog, cids: &[Link]) -> anyhow::Result<()> {
    for cid in cids {
        if repo.missing_under(cid)?.is_empty() {
            continue;
        }
        fetch_first(dir, cid)?;
        let missing = repo.missing_under(cid)?;
        anyhow::ensure!(!missing.contains(cid), "{cid} isn't here or on any connected member");
        // What's lost isn't to be waited for: it's kept as it is
        if missing.iter().all(|block| repo.lost_at(block).is_ok_and(|at| at.is_some())) {
            eprintln!("keeping {cid}, but {} blocks of it are reported lost", missing.len());
            continue;
        }
        if let Some(first) = missing.first() {
            anyhow::bail!(
                "{} blocks under {cid} aren't here or on any connected member, {first} among them; a keep needs all of what it keeps{}",
                missing.len(),
                if cfg!(feature = "net") { " (is `hk node run` running?)" } else { "" },
            );
        }
    }
    Ok(())
}

/// Names in the soup as they're listed: each a path, and how it stands if
/// it isn't what's there now, `older` if something else is.
fn shown<'a>(names: &'a Names, older: &'a str) -> impl Iterator<Item = String> + 'a {
    names.iter().map(move |(path, standing)| {
        let path = path.display().to_string().replace(['\t', '\n', '\r'], "?");
        let note = match standing {
            Standing::Now => String::new(),
            Standing::Older => format!("\t{older}"),
            Standing::Gone => "\tgone since".to_owned(),
            Standing::Loose => "\tin no anchor".to_owned(),
        };
        format!("{path}{note}")
    })
}

fn list_anchors(repo: &Catalog, unrooted: bool) -> anyhow::Result<()> {
    let mut out = io::BufWriter::new(io::stdout().lock());
    let watches = repo.watches()?;
    for (anchor, value, names) in repo.anchors_named()? {
        let rooted = names.iter().any(|(path, standing)| *standing == Standing::Now && !path.starts_with("anchors"));
        if unrooted && rooted {
            continue;
        }
        if names.is_empty() {
            let at = watches.iter().find(|watch| watch.anchor == anchor).map(|watch| format!("\t{}\twatched", watch.path.display()));
            writeln!(out, "{}\t{}{}", brief(&anchor), brief(&value), at.unwrap_or_default())?;
        }
        for name in shown(&names, "replaced since") {
            writeln!(out, "{}\t{}\t{name}", brief(&anchor), brief(&value))?;
        }
    }
    Ok(out.flush()?)
}

/// When a block was condemned, if the node has yet.
#[cfg(feature = "net")]
fn condemned_at(repo: &Catalog, cid: &Link) -> anyhow::Result<Option<i64>> {
    Ok(holokeep::net::collect::Condemned::open(repo.db().clone())?.since(cid.multihash())?)
}

#[cfg(not(feature = "net"))]
#[allow(clippy::unnecessary_wraps, clippy::missing_const_for_fn)]
fn condemned_at(_repo: &Catalog, _cid: &Link) -> anyhow::Result<Option<i64>> {
    Ok(None)
}

fn trash(repo: &Catalog) -> anyhow::Result<()> {
    let trash = repo.trash()?;
    let mut out = io::BufWriter::new(io::stdout().lock());
    for (cid, names) in &trash.tops {
        let at = condemned_at(repo, cid)?.map_or_else(|| "-".to_owned(), when);
        if names.is_empty() {
            writeln!(out, "{}\t{at}", brief(cid))?;
        }
        for name in shown(names, "older version") {
            writeln!(out, "{}\t{at}\t{name}", brief(cid))?;
        }
    }
    eprintln!("{} blocks nothing keeps, of {} bytes", trash.blocks, trash.bytes);
    Ok(out.flush()?)
}

fn anchor(dir: Option<&PathBuf>, mut repo: Catalog, command: AnchorCommand) -> anyhow::Result<()> {
    match command {
        AnchorCommand::New => out!("{}", repo.new_anchor()?),
        AnchorCommand::View { anchor, owner } => {
            let anchor = anchor.anchor_in(&repo)?;
            let view = holokeep::claim::view(&anchor, &user_named(&owner)?).with_context(|| format!("{anchor} isn't an anchor, or is a view already"))?;
            out!("{view}");
        },
        #[cfg(feature = "net")]
        AnchorCommand::Share { anchor, who, commands, lasting } => share(dir, &repo, &anchor.anchor_in(&repo)?, &who, &commands, true, ending(lasting))?,
        #[cfg(feature = "net")]
        AnchorCommand::Unshare { anchor, who, commands } => share(dir, &repo, &anchor.anchor_in(&repo)?, &who, &commands, false, None)?,
        #[cfg(feature = "net")]
        AnchorCommand::Shared { anchor } => {
            let place = holokeep::net::mesh::Place::main(&repo_dir(dir.cloned())?);
            let genesis = holokeep::net::daemon::members(&place)?.genesis()?.context("the mesh has no grants, so nothing's shared")?;
            let state = repo.grant_state(&genesis)?.context("the mesh's first grant isn't here")?;
            let me = repo.user()?;
            let only = anchor.map(|anchor| anchor.anchor_in(&repo)).transpose()?.map(|anchor| holokeep::claim::viewed(&anchor).map_or(anchor, |(of, _)| of));
            for share in state.shares() {
                let mine = me.as_ref().is_some_and(|me| *me == share.owner || *me == share.user);
                if !mine || only.as_ref().is_some_and(|only| *only != share.anchor) {
                    continue;
                }
                let stands = if share.stands.is_empty() { String::new() } else { format!("\t{} sets of theirs stand", share.stands.len()) };
                let until = share.until.map(|until| format!("\tuntil {until} ({} from now)", left(until))).unwrap_or_default();
                out!("{}\t{}\t{}\t{}{stands}{until}", holokeep::keys::peer_id(&share.owner), brief(&share.anchor), holokeep::keys::peer_id(&share.user), share.held.join(" "));
            }
        },
        AnchorCommand::Set { anchor, cid, lazy } => {
            let (anchor, cid) = (anchor.anchor_in(&repo)?, cid.block_in(&repo)?);
            anyhow::ensure!(holokeep::claim::is_anchor(&anchor), "{anchor} isn't an anchor");
            if !lazy {
                hold_all(dir, &repo, std::slice::from_ref(&cid))?;
            }
            let set = repo.batch(|repo| repo.set_anchor(&anchor, &cid))?;
            out!("{set}");
        },
        AnchorCommand::Ls { unrooted } => list_anchors(&repo, unrooted)?,
        AnchorCommand::Root => {
            let root = repo.root_anchor()?.ok_or_else(|| anyhow::anyhow!("this account has no key yet, so no root anchor"))?;
            out!("{root}");
            match repo.anchor_value(&root)? {
                Some(value) => out!("{value}"),
                None => out!("unset"),
            }
        },
        AnchorCommand::Rm { anchor } => {
            let anchor = anchor.anchor_in(&repo)?;
            anyhow::ensure!(holokeep::claim::is_anchor(&anchor), "{anchor} isn't an anchor");
            match repo.drop_anchor(&anchor)? {
                Some(tomb) => {
                    out!("{tomb}");
                    eprintln!("let go of: what only it holds goes once it's been condemned a week, with every member's say");
                },
                None => eprintln!("no set of {anchor} is here"),
            }
        },
        AnchorCommand::Forget { anchor, before, dry_run } => {
            let anchor = anchor.anchor_in(&repo)?;
            anyhow::ensure!(holokeep::claim::is_anchor(&anchor), "{anchor} isn't an anchor");
            let versions = repo.versions_before(&anchor, before)?;
            if !dry_run && let Some(tomb) = repo.forget_versions(&anchor, &versions)? {
                eprintln!("forgotten by {tomb}: what only they refer to goes once it's been condemned a week, with every member's say");
            }
            for (_, value, at, _) in versions {
                out!("{at}\t{}", brief(&value));
            }
        },
        AnchorCommand::Show { anchor } => {
            let anchor = anchor.anchor_in(&repo)?;
            anyhow::ensure!(holokeep::claim::is_anchor(&anchor), "{anchor} isn't an anchor");
            match repo.anchor_value(&anchor)? {
                Some(value) => out!("{value}"),
                None => out!("unset"),
            }
            let heads = repo.anchor_heads(&anchor)?;
            if heads.len() > 1 {
                eprintln!("forked: that's {} heads merged, till it's set again:", heads.len());
                for (set, value, at) in heads {
                    eprintln!("  {at}\t{}\tby {}", brief(&value), brief(&set));
                }
            }
            if let Some(view) = repo.anchor_view(&anchor)?
                && view.state.in_conflict().next().is_some()
            {
                eprintln!("in conflict, till one's changed (the mount shows each version beside it):");
                for (path, versions) in view.state.in_conflict() {
                    let path: Vec<String> = path.iter().map(|name| String::from_utf8_lossy(name).into_owned()).collect();
                    let versions: Vec<String> = versions.iter().rev().map(|version| format!("{} ({})", brief(&version.cid), version.tag())).collect();
                    eprintln!("  {}\t{}", path.join("/"), versions.join(", "));
                }
            }
            for (at, value) in repo.anchor_history(&anchor)? {
                out!("{at}\t{}", brief(&value));
            }
        },
    }
    Ok(())
}

/// What the running node's connected members say of who holds these
/// blocks, each asked, and how many members are away. With no node
/// running, there must be no members, and nothing's held.
#[cfg(feature = "net")]
fn held_by_members(dir: &Path, blocks: &[Link]) -> anyhow::Result<(holokeep::health::Known, usize)> {
    use holokeep::net::{check::Asking, daemon, mesh::Place};
    let place = Place::main(dir);
    if daemon::ask(&place, "peers")?.is_none() {
        anyhow::ensure!(daemon::members(&place)?.list()?.is_empty(), "this repo has members to ask: start `hk node run`");
        return Ok((holokeep::health::Known::default(), 0));
    }
    if blocks.is_empty() {
        return Ok((holokeep::health::Known::default(), 0));
    }
    let mut known = daemon::copies(&place, blocks, Asking::All)?.context("the node stopped")?.known;
    let away = std::mem::take(&mut known.unasked).len();
    Ok((known, away))
}

#[cfg(not(feature = "net"))]
#[allow(clippy::unnecessary_wraps)]
fn held_by_members(_: &Path, _: &[Link]) -> anyhow::Result<(holokeep::health::Known, usize)> {
    Ok((holokeep::health::Known::default(), 0))
}

fn same(repo: Option<PathBuf>, command: SameCommand) -> anyhow::Result<()> {
    let repo = open_repo(repo)?;
    let mut out = io::BufWriter::new(io::stdout().lock());
    match command {
        SameCommand::Add { lens, cids } => writeln!(out, "{}", repo.say_same(&names_in(cids, &repo, false)?, lens_named(&lens))?)?,
        SameCommand::Rm { lens, a, b } => {
            let (a, b) = (a.block_in(&repo)?, b.block_in(&repo)?);
            let tombs = repo.unsay_same(&a, &b, lens_named(&lens))?;
            if tombs.is_empty() {
                anyhow::bail!("nothing here says {a} and {b} are the same as {lens}");
            }
            for tomb in tombs {
                writeln!(out, "{tomb}")?;
            }
        },
        SameCommand::Ls { cid } => {
            for (lens, same) in repo.same_as(&cid.block_in(&repo)?)? {
                for other in same {
                    writeln!(out, "{}\t{}", holokeep::same::named(lens.as_deref()), brief(&other))?;
                }
            }
        },
    }
    Ok(out.flush()?)
}

fn overlay(repo: Option<PathBuf>, command: OverlayCommand) -> anyhow::Result<()> {
    let dir = repo_dir(repo.clone())?;
    let work = dir.join("work");
    let mut repo = open_repo(repo)?;
    match command {
        OverlayCommand::Ls => {
            for overlay in repo.overlays(&work)? {
                let Some(anchor) = &overlay.anchor else {
                    out!("{}\t{} files\t{}\tno overlay", overlay.path.display(), overlay.files, health::bytes(overlay.bytes));
                    continue;
                };
                let mut said = vec![if overlay.named { "named" } else { "unnamed" }, if overlay.kept { "kept" } else { "unkept" }];
                if !overlay.exists {
                    said.push("no work directory");
                }
                if overlay.behind {
                    said.push("behind");
                }
                if overlay.letting_go {
                    said.push("letting go");
                }
                out!("{}\t{} files\t{}\t{}", brief(anchor), overlay.files, health::bytes(overlay.bytes), said.join(", "));
            }
            Ok(())
        },
        OverlayCommand::Rm { anchor } => {
            let anchor = anchor.anchor_in(&repo)?;
            let mount = repo.mounts()?.into_iter().find(|mount| mount.overlay && mount.anchor == anchor).with_context(|| format!("{anchor} has no work directory here"))?;
            anyhow::ensure!(mount.path.exists(), "{anchor} has no work directory now");
            if holokeep::fs::mount_points().is_empty() {
                repo.let_go_overlay(&mount)?;
                out!("let go of {anchor}'s work directory: it's {}", repo.anchor_value(&anchor)?.map_or_else(|| "nothing".to_owned(), |value| value.to_string()));
            } else {
                std::fs::write(work.join(format!("{}{anchor}", holokeep::store::overlay::LET_GO)), b"")?;
                out!("the mount will let go of {anchor}'s work directory once nothing of it's open or yet to be committed");
            }
            Ok(())
        },
    }
}

/// Read what's just been added, where no node runs to do it in the
/// background.
fn read_if_no_node(repo: &mut Catalog, dir: &Path) -> anyhow::Result<()> {
    use holokeep::running::{Role, for_repo};
    let home = std::env::var_os("HOME").map(PathBuf::from);
    if !for_repo(dir, home.as_deref()).iter().any(|running| running.role == Role::Node) {
        holokeep::tags::reading::read_all(repo)?;
    }
    Ok(())
}

fn watch(repo: Option<PathBuf>, command: WatchCommand) -> anyhow::Result<()> {
    let dir = repo_dir(repo)?;
    let mut repo = open_repo(Some(dir.clone()))?;
    match command {
        WatchCommand::Add { path, quiet, hidden, chunker, max_file_links, no_keep } => {
            let importer = importer(&chunker, max_file_links, hidden, None)?;
            let canonical = std::fs::canonicalize(&path).with_context(|| format!("watching {}", path.display()))?;
            let base = canonical.parent().unwrap_or_else(|| Path::new("")).to_owned();
            let mut files = Vec::new();
            repo.batch_breathing(|repo| {
                let mut report = |p: &Path, link: &dag::DagLink| {
                    if std::fs::symlink_metadata(p).is_ok_and(|meta| meta.is_file() && meta.len() > 0) {
                        files.push((p.to_path_buf(), link.cid.clone().into()));
                    }
                    if !quiet {
                        out!("added {} {}", link.cid, p.strip_prefix(&base).unwrap_or(p).display());
                    }
                };
                // The anchor's what's kept, so it's kept through its changes
                let (mount, root) = repo.import_mounted(&importer, &canonical, &mut report)?;
                if !no_keep {
                    repo.keep(&mount.anchor)?;
                }
                if quiet {
                    out!("{root}");
                } else {
                    out!("watching {} on {}", mount.path.display(), mount.anchor);
                }
                anyhow::Ok(holokeep::tags::reading::note_new(repo, &files)?)
            })?;
            read_if_no_node(&mut repo, &dir)
        },
        WatchCommand::Ls { files, path } => {
            let path = path.map(|path| std::fs::canonicalize(&path).unwrap_or(path));
            let watches: Vec<_> = repo.watches()?.into_iter().filter(|watch| path.as_ref().is_none_or(|path| watch.path == *path)).collect();
            anyhow::ensure!(path.is_none() || !watches.is_empty(), "{} isn't watched", path.as_ref().map_or_else(String::new, |path| path.display().to_string()));
            let external = repo.external_files(None)?;
            for watch in watches {
                let mut read: Vec<_> = external.iter().filter(|file| file.path.starts_with(&watch.path)).collect();
                read.sort_by(|a, b| a.path.cmp(&b.path));
                if files {
                    for file in read {
                        let state = if !file.path.exists() { "gone" } else if file.changed() { "changed" } else { "ok" };
                        out!("{state}\t{}", file.path.display());
                    }
                    continue;
                }
                let size: u64 = read.iter().filter_map(|file| std::fs::metadata(&file.path).ok()).map(|meta| meta.len()).sum();
                let stale = read.iter().filter(|file| file.changed()).count();
                let now = repo.anchor_value(&watch.anchor)?.map_or_else(|| "-".to_owned(), |root| brief(&root));
                out!("{}\t{}\t{now}\t{} files\t{}\t{stale} stale", watch.path.display(), brief(&watch.anchor), read.len(), health::bytes(size));
            }
            Ok(())
        },
        WatchCommand::Rm { which } => {
            let anchor: Option<Link> = match which.parse() {
                Ok(anchor) => Some(anchor),
                Err(e) => short_named(&repo, Path::new(&which), e.into()).ok(),
            };
            let path = std::fs::canonicalize(&which).unwrap_or_else(|_| PathBuf::from(&which));
            let watch = repo.unwatch(Some(&path), anchor.as_ref())?.with_context(|| format!("{which} isn't watched"))?;
            let now = repo.anchor_value(&watch.anchor)?.map_or_else(|| "nothing".to_owned(), |root| root.to_string());
            out!("stopped watching {}: {} stays {now}", watch.path.display(), watch.anchor);
            Ok(())
        },
    }
}

fn public(repo: Option<PathBuf>, command: PublicCommand) -> anyhow::Result<()> {
    use holokeep::claim::Public;
    let mut repo = open_repo(repo)?;
    let mut out = io::BufWriter::new(io::stdout().lock());
    match command {
        PublicCommand::Add { serve, tag, cids } => {
            let mode = if serve { Public::SERVE } else { Public::ANNOUNCE };
            let mut cids = names_in(cids, &repo, false)?;
            for name in &tag {
                cids.push(tag_cid(name, false)?);
            }
            repo.batch(|repo| {
                for cid in &cids {
                    writeln!(out, "{}", repo.publish(cid, mode)?)?;
                }
                anyhow::Ok(())
            })?;
        },
        PublicCommand::Rm { cid } => {
            let cid = cid.block_in(&repo)?;
            let tombs = repo.unpublish(&cid)?;
            if tombs.is_empty() {
                anyhow::bail!("{cid} wasn't made public here");
            }
            for tomb in tombs {
                writeln!(out, "{tomb}")?;
            }
        },
        PublicCommand::Ls => {
            for (mode, root) in repo.public_roots()? {
                match claim::tag_name(&root) {
                    Some(tag) => writeln!(out, "{mode}\ttag {tag}")?,
                    None => writeln!(out, "{mode}\t{}", brief(&root))?,
                }
            }
        },
        PublicCommand::Check { cid } => writeln!(out, "{}", if repo.is_public(&cid.block_in(&repo)?)? { "public" } else { "private" })?,
    }
    Ok(out.flush()?)
}

fn lost(repo: Option<PathBuf>, command: LostCommand) -> anyhow::Result<()> {
    let dir = repo_dir(repo)?;
    let mut repo = open_repo(Some(dir.clone()))?;
    let mut out = io::BufWriter::new(io::stdout().lock());
    match command {
        LostCommand::Scan { dry_run } => {
            let blocks = repo.lost_to_ask()?;
            let (known, away) = held_by_members(&dir, &blocks)?;
            let (lost, found) = repo.lost_verdicts(&blocks, &known)?;
            if away > 0 {
                eprintln!("{} blocks may be with the {away} members that couldn't be asked, so none is reported", lost.len());
            }
            // What a member holds isn't lost, whoever's away; what none
            // here holds may be with one that is
            if !dry_run {
                repo.settle_lost(if away > 0 { &[] } else { &lost }, &found)?;
                if !found.is_empty() {
                    eprintln!("took back the reports of {} blocks lost, which a member holds", found.len());
                }
            }
            for cid in &lost {
                writeln!(out, "{}", brief(cid))?;
            }
        },
        LostCommand::Add { cids } => repo.batch(|repo| {
            for cid in &names_in(cids, repo, false)? {
                if let Some(claim) = repo.report_lost(cid)? {
                    writeln!(out, "{claim}")?;
                }
            }
            anyhow::Ok(())
        })?,
        LostCommand::Rm { cids } => repo.batch(|repo| {
            for cid in &names_in(cids, repo, false)? {
                for tomb in repo.unreport_lost(cid)? {
                    writeln!(out, "{tomb}")?;
                }
            }
            anyhow::Ok(())
        })?,
        LostCommand::Ls { all } => {
            let (lost, unkept) = repo.lost_and_kept()?;
            if unkept > 0 {
                eprintln!("{unkept} more were reported lost, but nothing keeps them any more");
            }
            let names = repo.names_of(lost.iter().map(|(cid, _)| cid.multihash()))?;
            let mut past = 0usize;
            for ((cid, at), names) in lost.into_iter().zip(names) {
                if !all && !may_be_now(&names) {
                    past = past.saturating_add(1);
                    continue;
                }
                let (cid, at) = (brief(&cid), when(i64::try_from(at).unwrap_or(i64::MAX)));
                if names.is_empty() {
                    writeln!(out, "{cid}\t{at}")?;
                }
                for name in shown(&names, "older version") {
                    writeln!(out, "{cid}\t{at}\t{name}")?;
                }
            }
            if past > 0 {
                eprintln!("{past} more are only of older versions, or of what's gone since: `hk lost ls --all` lists them");
            }
        },
    }
    Ok(out.flush()?)
}

/// A machine `--on` names, by its name in the soup's machines/ or its
/// peer ID: as `machines/` shows it, or one a device was split from.
fn machine_named(dir: Option<&PathBuf>, repo: &Catalog, name: &str) -> anyhow::Result<Link> {
    #[cfg(feature = "net")]
    if let Some(dir) = dir {
        return device_named(dir, repo, name).with_context(|| format!("no machine {name:?}: it's one in the soup's machines/"));
    }
    #[cfg(not(feature = "net"))]
    let _ = dir;
    holokeep::machine::named(repo, name)?.with_context(|| format!("no machine {name:?}: it's one in the soup's machines/"))
}

/// What machines are called, by their keys' bytes, to say where things
/// are pinned or run: as the soup's machines/ names them, else by the
/// name given them, as a machine a device was split from has.
fn machines_called(repo: &Catalog) -> anyhow::Result<std::collections::HashMap<Vec<u8>, String>> {
    let mut names: std::collections::HashMap<Vec<u8>, String> = repo.device_names()?.into_iter().map(|(key, name)| (key.to_bytes(), name)).collect();
    names.extend(holokeep::machine::known(repo)?.into_iter().map(|(name, key)| (key.to_bytes(), name)));
    Ok(names)
}

/// Say which machine a repo's on, by its node's key, if it has one: so
/// what's pinned on it by that is known as this machine's.
#[cfg(feature = "net")]
fn on_machine(repo: &mut Catalog, dir: &Path) {
    if let Ok(key) = holokeep::net::mesh::node_key(dir)
        && let Some(machine) = holokeep::keys::from_peer_id(&key.public().to_peer_id().to_string())
    {
        repo.set_machine(machine);
    }
}

#[cfg(not(feature = "net"))]
#[allow(clippy::missing_const_for_fn)]
fn on_machine(_: &mut Catalog, _: &Path) {}

fn keep(dir: Option<&PathBuf>, mut repo: Catalog, command: KeepCommand) -> anyhow::Result<()> {
    let mut out = io::BufWriter::new(io::stdout().lock());
    match command {
        KeepCommand::Add { cids, copies, on } => {
            let cids = names_in(cids, &repo, false)?;
            let on = on.iter().map(|name| machine_named(dir, &repo, name)).collect::<anyhow::Result<Vec<_>>>()?;
            hold_all(dir, &repo, &cids)?;
            if let Some(dir) = dir {
                on_machine(&mut repo, dir);
            }
            let mine = repo.mine();
            let looked = if on.iter().any(|device| mine.contains(device)) { Some(holokeep::pin::look(&repo)?) } else { None };
            repo.batch(|repo| {
                for cid in &cids {
                    let keep = repo.keep_on(cid, copies, &on)?;
                    // What won't fit here is refused before it's signed
                    if let Some(looked) = &looked
                        && let Some(capacity) = looked.capacity
                    {
                        let size = holokeep::pin::size(repo, std::slice::from_ref(cid))?;
                        anyhow::ensure!(looked.taken.saturating_add(size) <= capacity, "{cid} isn't pinned: it takes about {size} bytes, and what's pinned on this machine already {} of its {capacity}", looked.taken);
                    }
                    writeln!(out, "{keep}")?;
                }
                anyhow::Ok(())
            })?;
        },
        KeepCommand::Rm { cids } => {
            let cids = names_in(cids, &repo, false)?;
            repo.batch(|repo| {
                for cid in cids {
                    for tomb in repo.unkeep(&cid)? {
                        writeln!(out, "{tomb}")?;
                    }
                }
                anyhow::Ok(())
            })?;
        },
        KeepCommand::Ls => {
            let claims = repo.claims().context("this repo keeps no claims")?;
            for cid in claims.keeps()? {
                writeln!(out, "{}", brief(&cid))?;
            }
            let called = machines_called(&repo)?;
            let named = |device: &Link| called.get(&device.to_bytes()).cloned().unwrap_or_else(|| holokeep::keys::peer_id(device));
            for pin in claims.pins()? {
                let on: Vec<String> = pin.on.iter().map(named).collect();
                let refused = if pin.refused { ", refused here: no room" } else { "" };
                for target in pin.targets {
                    writeln!(out, "{}\tpinned on {}{refused}", brief(&target), on.join(", "))?;
                }
            }
        },
    }
    Ok(out.flush()?)
}

fn tag(mut repo: Catalog, command: TagCommand) -> anyhow::Result<()> {
    let mut out = io::BufWriter::new(io::stdout().lock());
    match command {
        TagCommand::Add { name, cids, by_cid, anchor } => {
            let (tags, cids) = (claim::tags(&name, by_cid).map_err(anyhow::Error::msg)?, names_in(cids, &repo, anchor)?);
            repo.batch(|repo| {
                for (cid, tag) in cids.iter().flat_map(|cid| tags.iter().map(move |tag| (cid, tag))) {
                    writeln!(out, "{}", repo.tag(cid, tag)?)?;
                }
                anyhow::Ok(())
            })?;
        },
        TagCommand::Rm { name, cids, by_cid, anchor } => {
            let (tags, cids) = (claim::tags(&name, by_cid).map_err(anyhow::Error::msg)?, names_in(cids, &repo, anchor)?);
            repo.batch(|repo| {
                for (cid, tag) in cids.iter().flat_map(|cid| tags.iter().map(move |tag| (cid, tag))) {
                    for tomb in repo.untag(cid, tag)? {
                        writeln!(out, "{tomb}")?;
                    }
                }
                anyhow::Ok(())
            })?;
        },
        TagCommand::Ls { cid, anchor } => {
            let cid = if anchor { cid.anchor_in(&repo)? } else { cid.block_in(&repo)? };
            let claims = repo.claims().context("this repo keeps no claims")?;
            for tag in claims.tags(cid.multihash())? {
                match claim::tag_name(&tag) {
                    Some(name) => writeln!(out, "{name}")?,
                    None => writeln!(out, "{}", brief(&tag))?,
                }
            }
        },
        TagCommand::Find { name, by_cid } => {
            let claims = repo.claims().context("this repo keeps no claims")?;
            for cid in claims.tagged(tag_cid(&name, by_cid)?.multihash())? {
                writeln!(out, "{}", brief(&cid))?;
            }
        },
    }
    Ok(out.flush()?)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// `--cid` says the tag is the block a CID names, and is kept when a
    /// command is passed on to the running node as words.
    #[test]
    fn a_tag_by_cid_is_that_block_and_passes_on_to_the_node() {
        let block: Link = holokeep::cid::AnyCid::V1(holokeep::block::Block::hash(holokeep::cid::Cidv1Spec::default(), b"a tag".as_slice().into()).cid().clone());
        let text = block.to_string();
        assert_eq!(tag_cid(&text, true).expect("a CID"), block);
        assert_eq!(tag_cid(&text, false).expect("a name"), claim::tag(&text).expect("tag"), "without --cid, a name like any");
        assert_ne!(tag_cid(&text, false).expect("a name"), block);
        assert!(tag_cid("not a cid", true).is_err());

        let target = claim::tag("target").expect("tag").to_string();
        for line in [vec!["tag", "add", "--cid", &text, &target], vec!["tag", "rm", "--cid", &text, &target], vec!["tag", "find", "--cid", &text], vec!["tag", "add", &text, &target], vec!["tag", "find", "plain"]] {
            let Ok(Args { command: Command::Tag(command), .. }) = Args::try_parse_from(std::iter::once("hk").chain(line.iter().copied())) else {
                panic!("{line:?} parses");
            };
            assert_eq!(tag_words(command, &by_cid).expect("by CID"), line, "passed on as typed");
        }
    }

    /// A block or an anchor is named by its CID, or by a path of the soup
    /// as `hk fs` takes them, which anything with a `/` in it is: what's
    /// there, and through a mount point, what its anchor is, or the anchor.
    #[test]
    fn a_block_or_anchor_is_named_by_its_cid_or_a_path_of_the_soup() {
        let scratch = std::env::temp_dir().join(format!("hk-named-{}", std::process::id()));
        let tree = scratch.join("t");
        std::fs::create_dir_all(tree.join("sub")).expect("mkdir");
        std::fs::write(tree.join("a"), "first").expect("write");
        std::fs::write(tree.join("sub/b"), "bee").expect("write");
        let mut repo = Catalog::open_repo(&scratch.join("repo")).expect("catalog");
        let importer = Importer { hidden: true, ..Importer::default() };
        let value = holokeep::cid::AnyCid::V1(importer.add_path(&tree, &mut repo, &mut |_, _| {}).expect("import").expect("root").cid);
        let root = repo.root_anchor().expect("root").expect("a root");
        repo.set_anchor(&root, &value).expect("set");

        let a = holokeep::fs::find(&repo, Path::new("a")).expect("a").at.expect("there");
        assert!(matches!("./a".parse::<Named>(), Ok(Named::Path(_))));
        assert!(matches!(a.to_string().parse::<Named>(), Ok(Named::Cid(cid)) if cid == a), "a CID");
        assert!(matches!(format!("./{a}").parse::<Named>(), Ok(Named::Path(_))), "`./` makes it a path");
        assert!(matches!("a".parse::<Named>(), Ok(Named::Path(_))), "no CID, so a path");
        let named = |text: &str| text.parse::<Named>().unwrap_or_else(|never| match never {});
        assert_eq!(named("/a").block_in(&repo).expect("a"), a);
        assert_eq!(named("/sub/../a").block_in(&repo).expect("lexical"), a);
        assert!(named("/nothing").block_in(&repo).is_err());

        let sub = holokeep::fs::locate(&repo, Path::new("sub")).expect("sub");
        let anchor = holokeep::fs::promote(&mut repo, &sub).expect("promote");
        let sub_value = repo.anchor_value(&anchor).expect("value").expect("set");
        assert_eq!(named("/sub").block_in(&repo).expect("sub"), sub_value, "what its anchor is");
        assert_eq!(named("/sub").anchor_in(&repo).expect("sub"), anchor, "or the anchor");
        assert_eq!(names_in(vec![named("/sub"), named(&a.to_string())], &repo, false).expect("both"), [sub_value, a.clone()]);
        assert!(named("/a").anchor_in(&repo).is_err(), "no mount point");
        assert_eq!(named(&a.to_string()).cid().expect("by CID"), a);
        assert!(named("/a").cid().is_err(), "no soup to find it in");

        let ending = |cid: &Link| Short(cid).to_string();
        assert_eq!(named(&ending(&a)).block_in(&repo).expect("by its end"), a);
        assert_eq!(named(&ending(&anchor)).anchor_in(&repo).expect("by its end"), anchor);
        assert!(named(&format!("./{}", ending(&a))).block_in(&repo).is_err(), "a path still");
        drop(repo);
        let _ = std::fs::remove_dir_all(&scratch);
    }
}
