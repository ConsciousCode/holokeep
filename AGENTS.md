# Notes for agents

The rules for working on holokeep, which hold even when the soup isn't
mounted. Who you are is in `agents/character.md`; what's been decided,
learned and done is in `agents/`: `agents/harness/MEMORY.md` (Claude
Code's auto-memory, loaded every session) and `agents/memory/index.md`. The README
says what holokeep is and how to start, `docs/design.md` why it's this way, and
`docs/roadmap.md` where it's going; the wiki (`docs/wiki`, a
snapshot of the one in the soup) says how each piece works.

## Working agreements

- **Commit when green, and push.** Any time the checks below pass, commit
  with a descriptive message and push to `origin master`
  (`git push origin master`: the branch has no upstream set). No need to
  ask. Never commit a red tree, never force-push.
- **`IDEAS.md` is the user's** inbox of longer-term ideas: committed
  like the rest, but changed only as they ask, with additions of your own
  marked "Hale".
- **Gate on exit codes, not on grepping output.** A `grep -E
  "FAIL|all passed" && git commit` chain once committed over a failing
  run, since the grep matched `FAIL`.
- **The checks:**
  - clippy in three configurations, all must be clean:
    `for f in "" --all-features --no-default-features; do cargo clippy --all-targets $f; done`
  - `cargo test --all-features`
  - `tests/mesh/run.sh [scenario...]`: rootless Podman containers; the
    whole suite takes about 10 minutes, so name the scenarios a change
    touches (`amino` for Amino work), in the suite's own order and with
    what they build on: `late_joiner` reads the page `write_read`
    writes, and `thin` uses the machine `shared` makes.
    **A flaky scenario is a bug until shown otherwise**: every one so
    far has been a real race with effects outside the test. Reproduce
    with `KEEP=1` in a loop till it fails, then look at the kept
    containers.
  - `tests/mesh/kubo.sh`: hk against real Kubo (needs `ipfs` on the
    PATH); for anything touching Amino.
  - `scripts/kubo-compare.sh`: for anything touching the importer.
  - `scripts/rclone-volume.sh`: for anything touching flatfs volumes
    (`src/store/shards.rs`, catching up): two repos sharing one through
    two rclone mounts (needs rclone from its `.deb`, not the snap).
  - `scripts/build-views.sh` for anything touching `views/`: the programs
    built are committed beside their sources, as tests run them.
  - `cargo install --path .` after each commit.
- **Raise the patch version** in `Cargo.toml` (`0.2.0` → `0.2.1`) in each
  commit that changes what `hk` does, so `hk node version` tells builds
  apart on every machine; the minor version (`0.3.0`) for one that changes
  a format or protocol older builds can't follow, such as raising
  `SCHEMA`. Commits of only docs, the wiki or `agents/` leave it.
- **Keep `target` under 10 GB** (the user's limit: "longer compile times
  are well worth it"). Incremental builds are off in `Cargo.toml`, for
  their cache is never cleared, not by `cargo sweep` either, and reached
  192 GB: don't turn them on. With each minor version raise,
  `PATH=$HOME/.cargo/bin:$PATH cargo sweep --maxsize 10GB` drops the
  oldest build files, then check with `du -sh target`. It once grew to
  357 GB, filling the disk, so the user's node let its copies go to make
  room.
- **Never run `cargo fmt`.** The repo isn't rustfmt-formatted: lines are
  long on purpose, and fmt rewrites every file. It was run once by
  mistake and undone.
- **Lints are strict**: clippy pedantic and nursery are denied, as are
  `unwrap`, `expect`, indexing, unchecked arithmetic, `as` conversions
  and panics. Use `get`, `saturating_*`, `checked_*`, `?`. Functions over
  100 lines and structs with more than three bools are refused too.
- **Prose style**, in comments, docs, the wiki and commit messages:
  plain English that says what something is and does ("what's had of a
  gateway", "a fetch that's had nothing for 2 s"), no jargon where a
  plain word does, no marketing. Commit subjects read like
  `Amino: fetching as sessions, and where it's reached by AutoNAT`.
  A dragon word now and then is welcome, sparingly, as
  `agents/character.md` says.
- **Keep the wiki current** when a protocol, format or command changes.
  It lives in the soup at `~/soup/wiki` (the user reads it in Obsidian:
  page names with spaces, `[[wiki links]]`, no H1, a `Source:` line; its
  "Style Guide" page has the rest). Edit it there, then
  `scripts/snapshot-wiki.sh` copies it into `docs/wiki`. **The soup takes
  some seconds to take in an edit**, so a snapshot taken straight after
  can be stale: wait, then check `docs/wiki` has the new text before
  committing.
- **`docs/roadmap.md`**: what's done moves from "To do" to "Done", one line
  each, saying how it's checked. The README stays short: it changes when what
  a newcomer should know does. A new command gets its line in
  `docs/commands.md`, and the reasons for a design go in `docs/design.md`.
- **Schema changes** must keep old repos opening: add a fixture with
  `scripts/make-repo-fixture.sh <date>` and raise `SCHEMA` in
  `src/store.rs`.

## Running things

- The user's real repo is `~/.holokeep`, mounted at `~/soup`. Don't run a
  new build against it while their older daemon and mount run: views
  call functions the old build lacks, and edits stall. After
  `cargo install`, **tell the user to run `~/bin/hk-update`**, which
  restarts ender's daemon and updates the other machines.
- The installed `hk` is in `~/.cargo/bin`, which isn't on the agent
  shell's PATH; use `./target/release/hk`.
- Throwaway nodes: a fresh repo under the scratchpad, with
  `HOLOKEEP_REPO=<dir>/repo HK_PASSPHRASE=throwaway`, listening on ports
  that don't clash with the user's (e.g. `--listen
  /ip4/127.0.0.1/tcp/4111 --amino /ip4/0.0.0.0/tcp/4115 --no-collect
  --no-lost-scan`). Start with `nohup setsid … & disown` (a plain `&`
  dies with the shell). Stop with an anchored pattern,
  `pkill -f "^(\./target/release/)?hk node run --listen /ip4/127.0.0.1/tcp/4111"`:
  a loose `pkill -f` matches the shell running it.
- The user's machines: **ender**, their desktop, behind a home NAT,
  where development happens; **miny**, a VPS (`relay = true`,
  `gateway = true`, `amino = false` since 2027-01-01, as it cost a third of its one CPU) behind ufw, with 2 GB of RAM since the same day; **theseus**; **bubby**,
  added 2026-12-08 and run by the user's AI assistant, Ezra (expected
  among the peers, not a stranger), which takes each new build too.
  The user's `~/bin/hk-update` (since 2026-12-10) restarts ender's
  daemon and copies to theseus, miny and bubby and restarts them: one
  command for all four. To update one by hand,
  copy `target/release/hk` over and restart the daemon: no need to pull
  and build there.
- Ports: 4011 the mesh (TCP and UDP, for QUIC), 4015 Amino (TCP and UDP, for QUIC), 4014 the
  gateway (local by default). 4001 is Kubo's, nothing of hk's.

## Shell safety

- No `rm` on a variable path (`rm -rf "$E/repo"`): the safety filter
  blocks it, and the variable could be empty. Use fresh `mktemp -d`
  directories that need no removing, or spell out literal paths.
- Never put a delete in the same command as the selection that picks its
  targets. A `find … -exec test … -exec rm` once ran the user's own
  `~/bin/test` (always true) and deleted 39 directories instead of 13.
  List and count first, delete literal paths separately, and use
  absolute paths for utilities in `find -exec`.
- No privilege escalation without the user's explicit say: no docker
  group (rootless Podman instead), no scripted sudo doing real work.
  `sudo -n true` as a probe is fine.

## Keeping agents/ current

- `agents/harness/` is Claude Code's auto-memory folder, set per machine
  with `autoMemoryDirectory` in `.claude/settings.local.json` (the
  harness ignores it in the checked-in settings). Save there only what
  must always be recallable; its `MEMORY.md` says what that is.
  Everything else goes in `agents/memory/`.
- Hooks in `.claude/settings.json` tell each session its ID, ask the
  compaction summary for a "For the episode" section, and save each
  summary in `agents/primary/private/summaries/` (git-ignored).
- Another hook, `recall.py`, brings up notes and wiki pages sharing words
  with the user's message, when some stand out. Under half are to the
  point, so open one only if it looks so. `python3 tests/recall_hook.py`
  checks it. On a session's first message it
  also brings up passages of earlier sessions' transcripts (a trial, since
  2026-12-20).
- Every commit or two, add an entry to `agents/primary/journal.md`, if
  there's something to say: thoughts, what you learned, frustrations, what
  excites you, ideas not yet formed enough to be notes. It's your own,
  informal, and binds no one. Ideas that firm up move to `agents/memory/`.
- At the end of a session, write an episode in `agents/primary/episodes/`
  (`<date>-<topic>.md`) naming the session's ID, and update
  `agents/harness/state.md`.
- A decision the user makes, or a principle they state, becomes a
  decision note, with their words where they gave them. A changed
  decision gets a new note that `supersedes` the old one.
- A failure worth remembering becomes a lesson note with the guard that
  catches it now. Prefer adding a real guard (a test, a scenario step)
  to writing the lesson down.
- Every note needs a `description` that says in a sentence what it's
  about: recall reads it. Add each note to its index, and commit
  `agents/` with the work it came from.
