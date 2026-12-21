**Rules** control how [[Mount|hk mount]] (the filesystem view of the soup) treats
the things that applications create through it. They also control what's left out of
a directory watched with [[Importing#Watched: `hk watch`|hk watch]].

The main motivation is application state. Directories such as `.obsidian/` or `.git/`
change far more often than the content they relate to. If they were part of the same
*anchor* (a name whose value changes), they'd change that anchor every time. A rule
can make such a directory an anchor of its own instead. Rules apply at the moment
something is created, so nothing has to scan for matches.

## Rules files

A **rules file** is a file named `.souprules`, which can be in any directory. Its
rules apply to things created in that directory or anywhere below it, including
beyond [[Anchors and Names#Mount points|mount points]] (symlinks to anchors). The
rules file at the top level of the account's root anchor, `~/soup/.souprules`,
applies everywhere, including to anchors reached through `anchors/`.

Rules are applied in this order:

1. the rules file at the top of the root; and
2. each directory's rules file, from the top down.

No rule is built in (since 0.18.7): what holds is what these files say, so all of it can
be seen and changed.

Later rules override earlier ones. So a nearer rules file overrides a farther one,
and within one file, a later line overrides an earlier line. A rule only overrides
the settings that it names.

A rules file is read again as soon as it becomes a different file (a different CID,
or, in a work directory where uncommitted changes live, a different size,
modification time or inode). Any line that isn't a valid rule is reported in the
mount's output, with its line number, and skipped.

## Syntax

Each line holds one rule: a pattern followed by settings, separated by whitespace.
`#` starts a comment.

```
# pattern      settings
.obsidian/     detach
cache/         detach app=obsidian
notes/.git/    inline
*.db           pace=5m
__pycache__/   copies=1
```

- A pattern with no slash, other than possibly one at the end, matches a **name**
  anywhere below the rules file's directory.
- A pattern with a slash anywhere else (including at the start) matches a **path**
  relative to that directory. The path may go through mount points, using their
  names.
- A trailing `/` makes the pattern match only directories.
- `*` matches any run of bytes within a name, and `?` matches any single byte.
  Neither matches `/`.
- Names containing whitespace can't be matched yet.

| Setting | Meaning |
|---|---|
| `detach` | A directory created with this name becomes a new anchor, initially an empty directory, mounted at the place where it was created. |
| `inline` | A directory created with this name is an ordinary directory within the enclosing anchor. |
| `copies=<n>` | A directory created with this name becomes an anchor of its own (unless a rule says `inline`). It's kept by a keep that requires `n` failures to lose its contents; `n` is at least 1 (see [[Replication and Retention#Durability]]). |
| `pace=<time>` | An anchor mounted under this name is committed (its changes saved into the soup) at most this often, in addition to respecting its own pace (see [[Mount#Committing]]). Times are written like `30s`, `5m`, `1h` or `0`. |
| `skip` | Something with this name in a watched directory isn't imported. In the mount, something new with this name stays in the anchor's work directory and isn't committed. |
| `include` | Something with this name is imported after all, even though an earlier rule said `skip`. |
| `chunker=<name>` | A file with this name is cut into leaves by this chunker as it's committed or imported: a program in the soup's `chunkers/`, or one by its CID, as `hk add -s` names one (see [[Importing#Chunkers: cutting where a program says]]); `chunker=size` cuts it every 1 MiB, as it is otherwise, where an earlier rule named one. One that isn't there is said once, and what it would cut is cut by size (since 0.18.4). |
| `extract=<name>[,<name>...]` | A file with this name is read by these extractors as it's committed or imported, each saying something of it as its attributes: programs in the soup's `extractors/`, or by their CIDs (see [[Importing#Extractors: what a file says of itself]]). `extract=none` runs none, where an earlier rule named some. One that isn't there is said once, and the file's imported without it (since 0.18.6). |
| `app=<name>` | The rule applies only to things created by the application with this name, identified from the process making the request, via `/proc/<pid>/comm`. |

## A new soup's rules

A new soup's first commit at its top writes `~/soup/.souprules` with these, if nothing's
there yet; from then on it's a file like any other. Till then, while the top has never
been committed on any machine, the mount and watched directories heed these as if the
file were already there (since 0.18.8). Once the top has a value, only the file counts,
so a soup whose `.souprules` was removed has no rules. (Before 0.18.7 they were built
in, under every soup's own rules.)

```
.obsidian/   detach
.git/        detach
.vscode/     detach
.idea/       detach
*.part       skip
*.crdownload skip
*.download   skip
*.partial    skip
*.tmp        skip
```

The `skip` patterns match downloads that are still in progress. A watched directory
imports them once they've finished and been renamed to their final names.

## When rules apply

### `skip` in the mount

- In the mount, `skip` takes effect when an anchor is committed. Something new in the
  anchor's work directory with a skipped name stays there, visible as usual, and
  isn't committed until it's renamed to a name that isn't skipped.
- Content that the anchor already had remains, even if a rule added later says
  otherwise, and so does anything renamed within the anchor.
- The rules consulted are those at the top of the root, and the
  anchor's own rules files, whether just written or already committed. Rules files of
  anchors that this anchor is mounted inside aren't consulted yet.
- Skipped items stay in the work directory. So when the anchor is released, they're
  preserved whole, like anything else left there.

### In a watched directory

The rules file at the top of the root applies, then each
`.souprules` file in the watched directory and below, from the top down, with each
file's paths relative to its own directory. So far only `skip`, `include`, `chunker=` and `extract=`
have any effect there. `app=` can't work, because a change on disk isn't known to come from any
particular application.

### `chunker=`

A chunker named by a rule cuts what's saved through the mount, as each anchor's committed,
and what a watched directory imports, as `hk add -s` would. Only what's read again is cut
again: a file already in the soup keeps the leaves it has till it changes, so a rule added
later takes effect file by file. What's cut so says which program cut it, as `hk.chunker`.
A file saved again through the mount where no rule names a chunker is cut as it was, by
the program its `hk.chunker` names, so a file added with `hk add -s` stays cut so as it's
edited; only `chunker=size` puts it back to cutting by size (since 0.18.5). Rules for the
whole soup and every watched directory go in `.souprules` at the top of the soup.

```
*.tar       chunker=tar
*.zip       chunker=zip
*.img       chunker=fastcdc
VMs/*.qcow2 chunker=fastcdc
```

### `extract=`

Extractors named by a rule read each file saved through the mount, as its anchor's
committed, and each a watched directory imports, and say what they find of it. A nearer
rule says over a farther one, whole: `extract=exif` below `extract=exif,audio` runs only
`exif`. As with chunkers, only what's read again is read: `hk extract` reads what's in the
soup already.

```
*.jpg   extract=exif
*.heic  extract=exif
*.mp3   extract=audio
*.flac  extract=audio
Scans/* extract=none
```

### Other settings

- `detach` and `inline` take effect when a directory is created (`mkdir`). Existing
  directories stay as they are. To detach an existing directory, close the
  application and recreate the directory:
  `mv .obsidian .obsidian.old && mkdir .obsidian && cp -a .obsidian.old/. .obsidian/ && rm -r .obsidian.old`.
- `pace` takes effect each time the mount point is looked up, so changes to the rules
  are picked up. An anchor reached only through `anchors/` has no minimum interval.
- `copies` takes effect when the directory is created, as its anchor's keep. Changing
  the rule later doesn't change keeps that already exist.

Not yet implemented:

- detaching files (so far only directories can be detached); and
- `copies=0`, meaning a cache that the mesh may drop entirely when space is short,
  which requires dropping whole anchors at once so that nothing is left half present.

Source: `src/rules.rs`, `src/import.rs` (`add_path_by`), `src/store/overlay.rs` (`overlay_file`), `src/mount.rs` (`settings_for`, `rules_at`), `src/mount/write.rs` (`mkdir_by`, `anchor_at`).
