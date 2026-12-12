#!/usr/bin/env python3
"""Tag what's already in the soup as `hk add` tags what it adds.

A one-off for what was added before `hk add` tagged by extension: walks the
mounted soup, and gives each file the `ext:` tags its name says (as
`holokeep::tags::extensions` does), and the `mime:` tags `file` sniffs of
its first bytes:

- `mime:type/subtype` and `mime:type/*`, as `file --mime-type` says; none if
  `file` doesn't know (`application/octet-stream`), nor for what's empty;
- `mime:text/plain` and `mime:text/*` too for what `file` reads as text
  whatever its type, as JSON or SVG, since a MIME type is a best guess for
  finding things by, not the one thing a file is.

Under `~/soup/tags/` a `/` in a tag's name is written `%2F`, so these are
there as `mime:text%2Fplain` and `mime:text%2F*`.

What's tagged is the block a path names (its `user.hk.cid`), so a file
under two names gets the tags of both; what it has already is left. It only
says what it would do unless given `--apply`, which tags with `hk tag add`,
a tag at a time.

Sniffing reads the first 64 KiB of each file through the mount, fetching
what this machine doesn't hold; `--no-mime` tags by name alone.
"""

import argparse
import errno
import os
import subprocess
import sys
from collections import defaultdict
from pathlib import Path

CID = "user.hk.cid"
ANCHOR = "user.hk.anchor"
TAGS = "user.xdg.tags"
# What the soup's top has that's no folder of the root anchor's
VIEWS = {"cid", "anchors", "tags", "machines"}
# As `WRAPPERS` in src/tags.rs: what wraps a file of another
WRAPPERS = {"gz", "bz2", "xz", "zst", "lz4", "lz", "lzma", "z", "bak", "orig", "old"}
SNIFFED = 64 * 1024
BATCH = 256


def extension_of(name: str):
    """A name's stem and extension, as `extension_of` in src/tags.rs."""
    dot = name.rfind(".")
    if dot <= 0:
        return None
    stem, ext = name[:dot], name[dot + 1:]
    if not ext or not all(c.isascii() and c.isalnum() for c in ext):
        return None
    return stem, ext


def extensions(name: str) -> list[str]:
    """A name's `ext:` tags, as `holokeep::tags::extensions` gives them."""
    found = extension_of(name)
    if found is None:
        return []
    stem, last = found
    last = last.lower()
    tags = [f"ext:.{last}"]
    if last in WRAPPERS and (inner := extension_of(stem)) is not None:
        tags.append(f"ext:.{inner[1].lower()}.{last}")
    return tags


def mimes(said: str) -> list[str]:
    """The `mime:` tags of what `file --mime` says, `type/subtype; charset=x`."""
    kind, _, rest = said.partition(";")
    kind = kind.strip().lower()
    charset = rest.strip().removeprefix("charset=").lower()
    if "/" not in kind or kind == "application/octet-stream" or kind.startswith("inode/"):
        return []
    major = kind.split("/", 1)[0]
    tags = [f"mime:{kind}", f"mime:{major}/*"]
    if major != "text" and charset and charset != "binary":
        tags += ["mime:text/plain", "mime:text/*"]
    return tags


def xattr(path: str, name: str) -> str | None:
    try:
        return os.getxattr(path, name, follow_symlinks=False).decode()
    except OSError as e:
        if e.errno in (errno.ENODATA, errno.ENOTSUP):
            return None
        raise


def walk(top: str, counts: dict):
    """Each file under `top` with its CID and tags, each anchor once."""
    anchors = set()
    pending = [top]
    while pending:
        here = pending.pop()
        try:
            anchor = xattr(here, ANCHOR)
            if anchor is not None:
                if anchor in anchors:
                    counts["anchors seen again"] += 1
                    continue
                anchors.add(anchor)
            entries = list(os.scandir(here))
        except OSError as e:
            print(f"{here}: {e.strerror}", file=sys.stderr)
            counts["unreadable"] += 1
            continue
        at_top = os.path.ismount(here)
        for entry in entries:
            if entry.name.endswith("@@") or (at_top and entry.name in VIEWS):
                continue
            try:
                if entry.is_dir(follow_symlinks=False):
                    pending.append(entry.path)
                elif entry.is_file(follow_symlinks=False):
                    cid = xattr(entry.path, CID)
                    if cid is None:
                        counts["no CID (not yet committed)"] += 1
                        continue
                    has = set(filter(None, (xattr(entry.path, TAGS) or "").split(",")))
                    counts["files"] += 1
                    if counts["files"] % 10000 == 0:
                        print(f"{counts['files']} files…", file=sys.stderr)
                    yield entry.path, cid, has
            except OSError as e:
                print(f"{entry.path}: {e.strerror}", file=sys.stderr)
                counts["unreadable"] += 1


def sniff(paths: list[str]) -> list[str]:
    """What `file --mime` says of each path, in order."""
    said = subprocess.run(
        ["file", "--mime", "-b", "-P", f"bytes={SNIFFED}", "--", *paths],
        capture_output=True, text=True, errors="replace", check=True,
    ).stdout.splitlines()
    if len(said) != len(paths):
        raise RuntimeError(f"file said {len(said)} lines of {len(paths)} paths")
    return said


def main() -> int:
    parser = argparse.ArgumentParser(description="Tag what's already in the soup as `hk add` tags what it adds.")
    parser.add_argument("top", nargs="?", default=str(Path.home() / "soup"), help="where to start (the soup, mounted)")
    parser.add_argument("--apply", action="store_true", help="tag; otherwise say what would be")
    parser.add_argument("--no-mime", action="store_true", help="tag by name alone, reading nothing")
    parser.add_argument("--hk", default=str(Path.home() / ".cargo/bin/hk"))
    args = parser.parse_args()

    counts = defaultdict(int)
    wanted = defaultdict(set)  # tag -> CIDs
    sniffing = {}  # CID -> (a path of it, the tags it has)
    for path, cid, has in walk(os.path.realpath(args.top), counts):
        for tag in extensions(os.path.basename(path)):
            if tag not in has:
                wanted[tag].add(cid)
        if not args.no_mime and cid not in sniffing:
            sniffing[cid] = (path, has)

    sniffed = list(sniffing.items())
    for start in range(0, len(sniffed), BATCH):
        batch = sniffed[start:start + BATCH]
        try:
            said = sniff([path for _, (path, _) in batch])
        except (subprocess.CalledProcessError, RuntimeError) as e:
            print(f"sniffing {batch[0][1][0]} and on: {e}", file=sys.stderr)
            counts["unsniffed"] += len(batch)
            continue
        for (cid, (_, has)), what in zip(batch, said):
            for tag in mimes(what):
                if tag not in has:
                    wanted[tag].add(cid)
        if start and start % (BATCH * 40) == 0:
            print(f"{start} of {len(sniffed)} sniffed…", file=sys.stderr)

    for what, many in sorted(counts.items()):
        print(f"{many}\t{what}")
    for tag, cids in sorted(wanted.items(), key=lambda item: -len(item[1])):
        print(f"{len(cids)}\t{tag}")
    if not args.apply:
        print(f"{sum(map(len, wanted.values()))} tags for {len(wanted)} names to give; --apply to give them")
        return 0

    failed = 0
    for tag, cids in sorted(wanted.items()):
        cids = sorted(cids)
        for start in range(0, len(cids), 1000):
            done = subprocess.run([args.hk, "tag", "add", tag, *cids[start:start + 1000]], stdout=subprocess.DEVNULL)
            if done.returncode != 0:
                print(f"tagging {tag} failed ({done.returncode})", file=sys.stderr)
                failed += 1
    return 1 if failed else 0


if __name__ == "__main__":
    sys.exit(main())
