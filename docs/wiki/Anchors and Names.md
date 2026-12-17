Blocks never change, so Holokeep needs something else to stand for "this
file" or "this folder" while its contents change. That's what anchors are
for. This page describes anchors, how users name them, and what happens
when two devices change one at the same time.

## Anchors

An **anchor** is a permanent identity whose value changes over time. It's
similar to a Perkeep permanode or a git ref. An anchor is written as a
dag-cbor identity CID (a CID that contains its own data) of

```
{"anchor": <16 random bytes>}
```

Because the CID contains the data, an anchor can be named without being
stored anywhere, and anyone can tell from the CID alone that it's an
anchor.

An anchor's value is given by [[Claims|claims]] of type `set`. The
anchor's **heads** are the current sets: those that count and haven't been
replaced (see [[#Forks and merges]]). Usually there is exactly one head,
the latest counting set. All earlier sets are the anchor's history. The
basic commands are `hk anchor new`, `hk anchor set <anchor> <cid>` and
`hk anchor show <anchor>`. Each of these takes either a CID or a path of the soup, as
[[Mount#From outside: `hk fs`]] describes, so `hk anchor show ~/soup/wiki` works.

An anchor **holds** every value it has ever had, whether or not anything
keeps it or links to it, until you forget old history with
`hk anchor forget` or let the anchor go with `hk anchor rm`, which tombs
every set of it (see [[Replication and Retention#Anchor history]]). An anchor
is in this way a keep that moves; a `keep` is the one that never does,
holding a block that's fixed by its CID. A keep of an anchor adds nothing to
what's held, but its `copies` says how many failures it should take to lose
what the anchor holds, and anchors under it take the same count unless a keep
of their own says otherwise (see
[[Replication and Retention#A block's target]]). Earlier values needn't all
be stored on a given node: keeping an anchor needs only its current value
here.

Everything that can change is built on anchors:

- **Watched files and directories** (`hk watch add`). The path on disk is
  *mounted* on an anchor, meaning the anchor tracks it. The details of this
  mount (the path and the import settings) are known only to the node that
  has the file, and are never stored in the soup. A running node watches the
  path (using inotify, the Linux file change notification system, on each of
  its directories; by sampling on each tick; and by importing once at
  startup). When the file changes, the node imports it again and moves the
  anchor to the new value. See [[Importing#Watched: `hk watch`]].
- **Overlay mounts**: anchors that you write to through `hk mount` (see
  [[Mount]]).
- **Names**: the root anchor, described below.

## Views

An anchor's value depends on whose sets count. For a given user, these are
the user's own sets, plus sets made for the user's view by anyone the user
has allowed to write it (see [[Grants#Grants on anchors]]).

A **view** is one user's view of an anchor. It has an anchor CID of its
own:

```
view = identity CID of dag-cbor {"anchor": <the anchor's nonce>, "of": <user's key>}
```

(The *nonce* is the 16 random bytes inside the anchor.)

- `hk anchor view <anchor> <owner>` prints a view's CID.
- Showing a view (with `hk anchor show`, `hk get`, or the mount's
  `anchors/<view>` directory) shows what counts in the owner's view of the
  anchor, provided the acting user is allowed to read it. Otherwise it shows
  nothing.
- Setting a view (with `hk anchor set <view> <cid>`, or by writing under it
  in the mount) creates a set on the anchor for the owner's view, recorded
  in the set's `for` field (see [[Claims]]). This is refused unless the
  acting user is allowed to write the view.
- A user's view of their own anchor is simply the anchor.

A mount point (a symlink to an anchor, described below) found inside a view
refers to the *owner's* view of the anchor it names, not the reader's. So
when you read someone else's root, you see it the way its owner does, as
far as you're allowed to read each anchor in it.

## The root anchor

Each account has a **root anchor**. It's the top level of everything the
account has named, and it's the top directory of `hk mount`. The root
anchor is computed from the key that the account acts for: the user's root
key once the account has joined a mesh, or the device key before then.

```
nonce  = sha256("holokeep root anchor\0" || key CID bytes)[0..16]
anchor = identity CID of dag-cbor {"anchor": nonce}
```

Because it's computed this way, every device of a user arrives at the same
root anchor without needing any claim to say which one it is.
`hk anchor root` prints the root anchor and its current value.

Unlinking an anchor's mount point doesn't let go of the anchor, so one can be
held without being anywhere you'd come across it. `hk anchor ls` lists every
anchor held but the root, with its current value and the path it's mounted at,
and `hk anchor ls --unrooted` lists only those that no path from the root reaches
now (since 0.12.4). What's after the path says how it stands:

- nothing: it's mounted there now;
- `replaced since`: it was mounted there, and something else has the name now;
- `gone since`: it was mounted there, and nothing has the name now;
- `watched`: it was never mounted, and this is the path on this machine that's
  [[Importing#Watched: `hk watch`|watched]] onto it.

An anchor with no path was never mounted. A path under `anchors/` is in an anchor
that was never mounted itself. To get one back, link to it in the mount
(`ln -s /anchors/<anchor> <name>`); to let go of it, `hk anchor rm <anchor>`.

The root anchor is **kept**. Starting `hk mount` in writable mode, or
creating a user, adds a keep for it if no counting keep exists. The root,
like any anchor, holds what it is and was by itself; the keep says how many
copies are wanted of it, and of the anchors it names through its mount
points that no keep of their own covers. The root anchor can't be let go
of.

The root's value is an ordinary UnixFS (IPFS file format) directory. Its
entries can be anything. However, a directory created at the top level of
the mount becomes a **new anchor**, and the root refers to it by name using
a *mount point*, which is a UnixFS symlink:

```
wiki -> /anchors/bafyqagnbmzqw4y3in5zf…
```

The name is attached to the anchor, not to the anchor's current value. So
the root only changes when a name is added, renamed or removed, and each
named anchor keeps its own history. To answer "what was everything like on
Tuesday?", you work out each anchor's value as of then from its sets; there
isn't a single root hash that captures it.

### Petnames

Names belong to an account. Anchors are globally unique and secure, while
names are readable and private (this arrangement is known as *petnames*).
Two users can each have a `wiki` without clashing. To share something you've
named, you give the other person its anchor, and they name it whatever they
like.

### Mount points

A UnixFS symlink whose target is `/anchors/<anchor>` or
`/anchors/<anchor>/<path>`, where `<anchor>` is a valid anchor CID, refers
to that anchor.

A symlink that points to an anchor itself, with no path after it, is called
a **mount point**:

- [[Mount|hk mount]] shows a mount point as the anchor: a directory (or
  file) in its own right, wherever it appears. Anything written under it
  goes to that anchor.
- Outside the mount, for example in the output of `hk get`, it's an
  ordinary symlink.
- In the catalog (the node's index), it's recorded as a **link** to the
  anchor. So whatever keeps or references the mount point also keeps or
  references the anchor's current value (see
  [[Replication and Retention#Garbage collection]]).
- A mount point can lead back to an anchor that's already above it in the
  tree, for example an anchor that names itself, or names the root. The mount
  then shows it as a plain symlink, so that the filesystem has no loops.

A symlink that points *into* an anchor (`/anchors/<anchor>/page.md`) stays
a symlink. The mount shows its target as an absolute path under wherever
the soup is mounted, so it resolves no matter how deeply the link is nested.

When you create a symlink in the mount that points to a path under the
mount's `anchors/` directory, or one that goes through a top-level mount
point (such as `~/soup/wiki/page.md`), Holokeep stores it in the
`/anchors/…` form above. That way the link still works if the soup is
mounted somewhere else. Other symlink targets are stored exactly as given.

### Meshes

- **Creating a mesh** (`found_user`) sets the new user's root anchor to
  whatever the repo's device root was, so nothing you had named is lost.
- **Joining a mesh** (`join_user`) adds what the repo's root held *beside*
  what the user's root anchor already holds. It does this with a set whose
  `prev` is empty, which creates a separate head. The heads from the user's
  other devices merge with it, name by name, and neither replaces the other.
  What the repo had named also remains accessible at its old root anchor,
  under `anchors/`.

## Forks and merges

A `set` claim lists the earlier sets it replaces in its `prev` field (see
[[Claims]]):

- An empty `prev` means the set replaces nothing.
- A set with no `prev` field at all, as made by older builds, replaces every
  set that comes before it, ordering by `at` (the timestamp) and then by the
  value's multihash.

An anchor's **heads** are its counting sets that no other counting set
replaces. Every set that Holokeep makes lists in `prev` all the heads it
knows of.

If two devices set an anchor without seeing each other's set, the anchor
**forks**: it has two heads. Every node then computes the same **merge** of
the heads from the same claims, so the nodes don't need to negotiate. The
merge is the anchor's value, in the mount and for `hk get`, until someone
sets the anchor again. That next set, whoever makes it, lists every head in
its `prev`, and so decides the value. `hk anchor show` lists the heads of a
forked anchor.

Wherever sets need an order, every node uses the same one: by `at`, then by
the value's multihash, then by the set's own multihash.

### How the merge works

If there are more than two heads, they're merged two at a time, in the
order above. Each pair is merged relative to what that pair has in common,
because two heads may share more history than all of the heads together do.

Directories get a three-way merge, name by name. The base for the
comparison is the value of the pair's latest common ancestor, found by
following `prev` (a set from an older build counts as coming after every set
before it). There can be more than one latest common ancestor, with none
coming after another. This happens, for example, when two devices each
continue from the same merge, because no set records the merge itself. In
that case, those ancestors are merged first, by these same rules, so that
the comparison base is what both devices actually saw.

A side has **changed** a name if either of these is true:

- the name ends up different from how it was in that ancestor; or
- any set along that side's path changed the name from what its author saw
  (the merge of the sets it came after), even if the name was later changed
  back. So a file that was removed and then restored, or edited and then
  undone, counts as changed, not as untouched.

Sets with nothing before them, belonging to a history the pair doesn't
share, don't tell us anything about what changed.

The merge then applies these rules:

- a name changed on only one side takes that change, whether it was
  modified, added or removed;
- if every side that changed a name made the same change, there's no
  conflict;
- a directory changed on more than one side is merged in turn, by the same
  rules, and its mtime is the latest that any side gave it;
- anything else changed in different ways is a **conflict**;
- when one side changes something and another removes it, the change wins.

### Conflicts

A conflict isn't stored in the directory tree itself. Instead, it's worked
out from the sets:

- A version of a name is **unresolved** if it was written, and no later
  write has seen it together with the other versions. (In distributed
  systems terms, each name is a multi-value register.)
- Every node computes the same result, because a set's conflicts are the
  merged conflicts of the sets it came after, minus whatever the set itself
  wrote.
- The tree that a merge builds, and the tree that a set records, hold only
  one version of each name: the **latest** one. "Latest" is judged by the
  latest set, along that version's own side, that made the name what it is,
  not by which heads happen to be merged. So a conflict comes out the same
  no matter in what order the merging happened.
- Kubo, `hk get` and older builds therefore see an ordinary directory.

The mount shows each other version next to the latest one, named
`name (conflict <tag>)`, with the suffix placed before the file extension
(`page (conflict ab3c2d).md`). The tag is the last six characters of the CID
of the set that the version comes from. If that name is already taken, a
number is added after the tag. These names aren't stored anywhere: a file
that's really named like that is just a file, and is never mistaken for a
conflict. `hk anchor show` lists what's in conflict.

**Resolving a conflict.** Changing anything about a conflict, either the
main name or any of the versions shown beside it, resolves it:

- What the name holds after the change becomes its version.
- Any versions still shown beside it become real files with those names, so
  nothing disappears unless you deleted it.
- Deleting the side versions keeps the latest one.

Writing the content that's already there changes nothing in the tree, so the
set records which names it wrote in its `wrote` field (see [[Claims]]).
Older builds can't read a set that has this field.

**When there's no common ancestor**, or its value has been collected, every
name that a head has counts as changed. If the heads aren't all directories,
the value is that of the latest head. Merged directories are built the same
way the importer builds directories. Each head's value stays referenced for
as long as it's a head.

A property test (`src/store/tests/converge.rs`) simulates several replicas
that edit what the mount would show them, resolve conflicts, and sync in
random order. It checks that the result they settle on keeps every write
that nothing came after; shows the last change to each file where one change
came after all the others; and is identical in another repo that receives the
sets in a different order.

Holokeep never makes a set just to merge a fork. A fork stays forked, and
its heads are merged each time it's read, until someone changes something.
The set that records that change then lists every head. This avoids two
devices that each notice a fork both trying to settle it.

Source: `src/claim.rs` (`anchor`, `root_anchor`, `Set`), `src/store.rs` (`root_anchor`, `found_user`, `join_user`, `anchor_value`), `src/store/merge.rs`, `src/store/claims.rs` (`anchor_values`), `src/mount.rs`.
