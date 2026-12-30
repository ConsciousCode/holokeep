//! Reaping what a subreaper's given: alone in a process of its own, as
//! waiting for any child would take the statuses of other tests'.
#![cfg(feature = "fuse")]

use std::process::Command;

/// The orphans of what runs under `hk shell` or `hk derive run` are
/// reaped as they end, not left as zombies, and the shell's own status is
/// still had.
#[test]
#[expect(clippy::zombie_processes, reason = "it's reaped by `wait_reaping`, which clippy can't tell")]
fn a_subreaper_reaps_the_orphans_it_is_given() {
    let scratch = tempfile::tempdir().expect("scratch");
    let _watch = holokeep::making::Watch::start(scratch.path()).expect("watch");
    // Each subshell leaves a sleep behind, orphaned at once, to end while
    // its shell waits on
    let child = Command::new("sh").args(["-c", "for i in 1 2 3; do (sleep 0.1 &); done; sleep 1; exit 3"]).spawn().expect("sh");
    let status = holokeep::making::wait_reaping(&child).expect("wait");
    assert_eq!(status.code(), Some(3), "the shell's own status");
    // Orphans may be taken in by any of its threads
    let mut left = String::new();
    for task in std::fs::read_dir("/proc/self/task").expect("tasks") {
        left.push_str(&std::fs::read_to_string(task.expect("task").path().join("children")).unwrap_or_default());
    }
    assert_eq!(left.trim(), "", "nothing left under it");
}
