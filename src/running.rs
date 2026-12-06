//! Which `hk` processes run for a repo, the node, its mounts and any other
//! command, and whether each runs the build installed now: `hk node
//! version`, and `hk node activity`.
//!
//! An install puts a new file where the old one was, so a process started
//! before it keeps running the old file, which Linux then shows as
//! `<path> (deleted)` in `/proc/<pid>/exe`. Nothing is asked of the
//! processes themselves, so a node or mount too old to answer any question
//! is found all the same.

use std::fs;
use std::os::unix::fs::MetadataExt as _;
use std::path::{Path, PathBuf};

/// What a process found running is doing.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Role {
    /// `hk node run`.
    Node,
    /// `hk mount`, with what it was given after `mount`.
    Mount(Vec<String>),
    /// Any other command, with what it was given, but its repo.
    Command(Vec<String>),
}

/// Which build a process runs, beside the one asking.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Build {
    /// The same file as the one asking.
    This,
    /// A file that's been replaced since it started, as by an install.
    Replaced,
    /// Another file, still there.
    Other(PathBuf),
}

/// An `hk` process found running for the repo.
#[derive(Debug, Clone)]
pub struct Running {
    pub pid: u32,
    pub role: Role,
    /// When it started, in seconds since the epoch, if `/proc` says.
    pub started: Option<i64>,
    pub build: Build,
}

/// The node, mounts and other commands this user runs for `repo`, found
/// in `/proc`, the node first, then mounts, then commands.
/// `home` is where the default repo is found from, for a process given
/// none.
pub fn for_repo(repo: &Path, home: Option<&Path>) -> Vec<Running> {
    let me = fs::metadata("/proc/self/exe").ok();
    let uid = fs::metadata("/proc/self").map(|m| m.uid()).ok();
    let want = fs::canonicalize(repo).unwrap_or_else(|_| repo.to_path_buf());
    let boot = boot_time();
    let Ok(entries) = fs::read_dir("/proc") else { return Vec::new() };
    let mut found: Vec<Running> = entries
        .flatten()
        .filter_map(|entry| entry.file_name().to_str()?.parse::<u32>().ok())
        .filter(|&pid| pid != std::process::id())
        .filter_map(|pid| {
            let dir = PathBuf::from(format!("/proc/{pid}"));
            if fs::metadata(&dir).map(|m| m.uid()).ok() != uid {
                return None;
            }
            let exe = fs::read_link(dir.join("exe")).ok()?;
            let shown = exe.to_string_lossy();
            let path = shown.strip_suffix(" (deleted)").unwrap_or(&shown);
            if Path::new(path).file_name()?.to_str()? != "hk" {
                return None;
            }
            let args = args(&fs::read(dir.join("cmdline")).ok()?);
            let role = role(&args)?;
            let theirs = repo_of(&args, &fs::read(dir.join("environ")).unwrap_or_default(), home)?;
            let theirs = if theirs.is_relative() { fs::read_link(dir.join("cwd")).ok()?.join(theirs) } else { theirs };
            if fs::canonicalize(&theirs).unwrap_or(theirs) != want {
                return None;
            }
            let same = me.as_ref().zip(fs::metadata(dir.join("exe")).ok()).is_some_and(|(a, b)| a.dev() == b.dev() && a.ino() == b.ino());
            let build = if same { Build::This } else if shown.ends_with(" (deleted)") { Build::Replaced } else { Build::Other(PathBuf::from(path)) };
            let started = boot.zip(fs::read_to_string(dir.join("stat")).ok()).and_then(|(boot, stat)| started(&stat, boot));
            Some(Running { pid, role, started, build })
        })
        .collect();
    found.sort_by_key(|running| (match running.role { Role::Node => 0, Role::Mount(_) => 1, Role::Command(_) => 2 }, running.pid));
    found
}

/// A process's arguments, from `/proc/<pid>/cmdline`, after the program.
fn args(cmdline: &[u8]) -> Vec<String> {
    cmdline.split(|&b| b == 0).filter(|arg| !arg.is_empty()).skip(1).map(|arg| String::from_utf8_lossy(arg).into_owned()).collect()
}

/// Whether the arguments run a node, a mount or another command, skipping
/// `--repo` and its value wherever they're put.
fn role(args: &[String]) -> Option<Role> {
    let mut words = Vec::new();
    let mut rest = args.iter();
    while let Some(arg) = rest.next() {
        if arg == "--repo" {
            rest.next();
        } else if !arg.starts_with("--repo=") {
            words.push(arg.clone());
        }
    }
    match words.as_slice() {
        [node, run, ..] if node == "node" && run == "run" => Some(Role::Node),
        [mount, rest @ ..] if mount == "mount" => Some(Role::Mount(rest.to_vec())),
        [] => None,
        words => Some(Role::Command(words.to_vec())),
    }
}

/// The repo a process was given: `--repo`, else `HOLOKEEP_REPO`, else
/// `~/.holokeep`, as `hk` itself decides.
fn repo_of(args: &[String], environ: &[u8], home: Option<&Path>) -> Option<PathBuf> {
    let mut rest = args.iter();
    while let Some(arg) = rest.next() {
        if arg == "--repo" {
            return rest.next().map(PathBuf::from);
        }
        if let Some(repo) = arg.strip_prefix("--repo=") {
            return Some(PathBuf::from(repo));
        }
    }
    let var = |name: &str| environ.split(|&b| b == 0).find_map(|pair| pair.strip_prefix(name.as_bytes())?.strip_prefix(b"=").map(|value| PathBuf::from(String::from_utf8_lossy(value).into_owned())));
    var("HOLOKEEP_REPO").or_else(|| var("HOME").or_else(|| home.map(Path::to_path_buf)).map(|home| home.join(".holokeep")))
}

/// When the machine booted, in seconds since the epoch.
fn boot_time() -> Option<i64> {
    fs::read_to_string("/proc/stat").ok()?.lines().find_map(|line| line.strip_prefix("btime ")?.trim().parse().ok())
}

/// When a process started, from its `/proc/<pid>/stat`: the 22nd field,
/// in clock ticks since boot. The second field, the program's name in
/// brackets, may itself hold spaces and brackets, so fields are counted
/// from after the last `)`.
fn started(stat: &str, boot: i64) -> Option<i64> {
    let (_, after) = stat.rsplit_once(')')?;
    let ticks: u64 = after.split_whitespace().nth(19)?.parse().ok()?;
    let secs = ticks.checked_div(rustix::param::clock_ticks_per_second())?;
    boot.checked_add(i64::try_from(secs).ok()?)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn words(line: &str) -> Vec<String> { line.split(' ').map(str::to_owned).collect() }

    #[test]
    fn a_node_or_mount_is_told_by_its_arguments_wherever_its_repo_is_put() {
        assert_eq!(role(&words("node run --repo /r")), Some(Role::Node));
        assert_eq!(role(&words("--repo /r node run")), Some(Role::Node));
        assert_eq!(role(&words("mount --repo /r /home/a/soup")), Some(Role::Mount(words("/home/a/soup"))));
        assert_eq!(role(&words("--repo=/r mount /s")), Some(Role::Mount(words("/s"))));
        assert_eq!(role(&words("node status")), Some(Role::Command(words("node status"))));
        assert_eq!(role(&words("--repo /r add big")), Some(Role::Command(words("add big"))));
        assert_eq!(role(&words("--repo node run")), Some(Role::Command(words("run"))), "node is the repo's name here");
        assert_eq!(role(&words("--repo /r")), None);
    }

    #[test]
    fn its_repo_is_as_hk_decides_it() {
        let environ = b"HOME=/home/a\0HOLOKEEP_REPO=/env\0";
        assert_eq!(repo_of(&words("node run --repo /r"), environ, None), Some(PathBuf::from("/r")));
        assert_eq!(repo_of(&words("--repo=/r node run"), environ, None), Some(PathBuf::from("/r")));
        assert_eq!(repo_of(&words("node run"), environ, None), Some(PathBuf::from("/env")));
        assert_eq!(repo_of(&words("node run"), b"HOME=/home/a\0", None), Some(PathBuf::from("/home/a/.holokeep")));
        assert_eq!(repo_of(&words("node run"), b"", Some(Path::new("/h"))), Some(PathBuf::from("/h/.holokeep")), "an environment it can't read");
        assert_eq!(repo_of(&words("node run"), b"HOLOKEEP_REPO_X=/no\0", None), None);
    }

    #[test]
    fn a_start_is_read_past_a_name_with_brackets_and_spaces() {
        let ticks = rustix::param::clock_ticks_per_second().saturating_mul(30);
        let stat = format!("42 (hk (odd) name) S 1 42 42 0 -1 4194560 0 0 0 0 0 0 0 0 20 0 1 0 {ticks} 0 0");
        assert_eq!(started(&stat, 1000), Some(1030));
        assert_eq!(started("42 (hk) S 1", 1000), None);
    }

    #[test]
    fn this_test_finds_no_node_for_a_repo_nobody_runs() {
        let scratch = crate::testutil::Scratch::new("running");
        assert!(for_repo(scratch.path(), None).is_empty());
    }
}
