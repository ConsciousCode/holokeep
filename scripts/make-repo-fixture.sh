#!/usr/bin/env bash
# Make a repo with this build of hk, as a fixture every later build must
# still open: tests/fixtures/repos/<name>/, with what it should find in
# expect.txt. Make a new one whenever the schema changes, and keep the old.
# Usage: scripts/make-repo-fixture.sh <name>   (eg the date)
set -euo pipefail
name=${1:?usage: $0 <name>}
cd "$(dirname "$0")/.."
cargo build --release --quiet
hk="$PWD/target/release/hk"
out="tests/fixtures/repos/$name"
[ ! -e "$out" ] || { echo "$out exists" >&2; exit 1; }
tmp=$(mktemp -d)
trap 'rm -rf "$tmp"' EXIT
repo="$tmp/repo"
h() { "$hk" --repo "$repo" "$@"; }

mkdir -p "$tmp/tree/sub"
printf 'hello from %s\n' "$name" > "$tmp/tree/hello.txt"
# Over 64 KiB, so the shards hold it
head -c 100000 /dev/zero | tr '\0' 'x' > "$tmp/tree/sub/big.txt"
tree=$(h add -q "$tmp/tree")
hello=$(h add -q -n "$tmp/tree/hello.txt")
big=$(h add -q -n "$tmp/tree/sub/big.txt")
h tag add fixture "$hello" >/dev/null
# Tagged again once untagged, and said of twice, the second in place of the
# first
h tag add again "$hello" >/dev/null
h tag rm again "$hello" >/dev/null
h tag add again "$hello" >/dev/null
h attr set xdg.comment "$hello" "a first note" >/dev/null
h attr set xdg.comment "$hello" "noted in $name" >/dev/null
# Said to be made from something else
h derive add "$big" "$hello" --by fixture >/dev/null
# Wanted once, by a keep nearer it than the tree's
h keep add --copies 1 "$big" >/dev/null
anchor=$(h anchor new)
h anchor set "$anchor" "$tree" >/dev/null
# The root names the anchor, as hk mount would
mkdir "$tmp/top"
ln -s "/anchors/$anchor" "$tmp/top/named"
top=$(h add -q "$tmp/top")
root=$(h anchor root | head -1)
h anchor set "$root" "$top" >/dev/null

# A git repository, packed, so some of its objects are kept as deltas
git init -q "$tmp/git"
for i in 1 2 3; do
    seq 1 $((i * 200)) > "$tmp/git/numbers.txt"
    git -C "$tmp/git" add numbers.txt
    GIT_AUTHOR_NAME=f GIT_AUTHOR_EMAIL=f@f GIT_COMMITTER_NAME=f GIT_COMMITTER_EMAIL=f@f \
        git -C "$tmp/git" commit -qm "$i"
done
git -C "$tmp/git" repack -adfq
git=$(h git import "$tmp/git" 2>/dev/null | awk '$2 == "HEAD" { print $1 }')

# The same file chunked otherwise, said to be the same as its one leaf
rechunked=$(h add -q --no-keep -s size-65536 "$tmp/tree/sub/big.txt")
h same add --as unixfs "$big" "$rechunked" >/dev/null

# Given to whoever asks for it, unannounced, and all it links to
h public add --serve "$tree" >/dev/null
# An anchor made public, as it is now
printf 'shared from %s\n' "$name" > "$tmp/shared.txt"
shared=$(h add -q "$tmp/shared.txt")
published=$(h anchor new)
h anchor set "$published" "$shared" >/dev/null
h public add "$published" >/dev/null

# Reported lost: what's never been here, so it stays so
printf 'lost from %s\n' "$name" > "$tmp/lost.txt"
lost=$(h add -q -n "$tmp/lost.txt")
h lost add "$lost" >/dev/null

# A mesh, with another account it serves, a user sharing this machine,
# whose user certifies the machine invited; then the owner's first invite,
# which makes the owner a user, whose root anchor names what the device's
# did, and the mesh's grants
peer() { "$hk" --repo "$tmp/$1" node id; }
HK_PASSPHRASE=fixture h node invite "$(peer other)" --account 4000000000 >/dev/null 2>&1
code=$(HK_PASSPHRASE=fixture h node invite "$(peer third)" 2>&1 >/dev/null | awk '/its recovery code/ { getline; print }')
root=$(h anchor root | head -1)
# The owner lets the other account's user read and write their view of
# the anchor, which is an anchor of its own, the owner's view of it
founder=$(h node grant ls | head -1 | cut -f1)
other=$(h node grant ls | awk -F'\t' '$2 == "/mesh/user" { print $1 }')
h anchor share "$anchor" "$other" read write >/dev/null 2>&1
viewed=$(h anchor view "$anchor" "$founder")
# Served by this node's service, kept as sets
h serve add --persist "$anchor" fixture >/dev/null
# This device named, and another of the user's, by its peer ID
h node name fixture-device >/dev/null
named=$(h node name --peer "$(peer third)" fixture-third)
# Pinned on this device, by its name
pinned=$(h keep add --on fixture-device "$hello")
# The user's named by a first event, which the first invite made, the
# root committed to the key to succeed it under a recovery code; then the
# root rotated to that key, committing to another
HK_PASSPHRASE=fixture HK_RECOVERY_CODE=$code h device rotate >/dev/null

mkdir -p "$out"
cp -a "$repo/." "$out/"
rm -f "$out"/*.sock
cat > "$out/expect.txt" <<EXPECT
tree $tree
hello $hello
noted $hello
made $big
big $big
anchor $anchor
root $root
top $top
copied $big
git $git
lost $lost
viewed $viewed
served $anchor
same $big
rechunked $rechunked
public $tree
published $published
shared $shared
named $named
pinned $pinned
EXPECT
echo "made $out"
du -sh "$out"
