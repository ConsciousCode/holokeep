#!/usr/bin/env bash
# Two repos sharing one flatfs volume through two rclone mounts of one
# remote, as two machines would: each its own mount and cache. Checks that
# blocks copied by one are read by the other, that what's written later or
# by both at once is caught up with (by each shard's stamp, where the
# remote keeps a folder's mtime as it was), that dissolved claims are filed
# where their names fit, and that rclone logged no error.
#
# Usage: scripts/rclone-volume.sh [remote:path]
#
# With no remote, an rclone crypt remote over a folder of its own, so it
# needs nothing but rclone (not the snap, which can't mount) and FUSE.
# Given one, such as `gdrive-crypt:hk-trial`, it uses the user's own rclone
# config, and leaves a folder `trial-<time>` there to delete after.
# BULK_MB=<n> adds a file of n MB, then times its upload, till the other
# mount has every block, and a read of it back through the other mount.
# Uses ./target/release/hk, or $HK. The trial's folder is left in $TMPDIR,
# else /tmp, which a bulk run needs three times its size of: a tmpfs may not
# have it.
set -euo pipefail
cd "$(dirname "$0")/.."

hk=${HK:-$PWD/target/release/hk}
[ -x "$hk" ] || { echo "build first: cargo build --release" >&2; exit 1; }
command -v rclone >/dev/null || { echo "needs rclone on the PATH" >&2; exit 1; }
timeout=${TIMEOUT:-60}
work=$(mktemp -d "${TMPDIR:-/tmp}/hk-rclone.XXXXXX")
export HK_PASSPHRASE=throwaway

if [ $# -ge 1 ]; then
    remote="${1%/}/trial-$(date +%s)"
else
    mkdir "$work/plain"
    export RCLONE_CONFIG=/dev/null RCLONE_CONFIG_TRIAL_TYPE=crypt RCLONE_CONFIG_TRIAL_REMOTE="$work/plain"
    RCLONE_CONFIG_TRIAL_PASSWORD=$(rclone obscure throwaway)
    export RCLONE_CONFIG_TRIAL_PASSWORD
    remote=trial:
fi

cleanup() {
    for side in a b; do
        fusermount -u "$work/mnt-$side" 2>/dev/null || true
    done
    echo "the trial's folder: $work" >&2
}
trap cleanup EXIT

say() { printf '\033[1m%s\033[0m (%ds)\n' "$*" "$SECONDS" >&2; }
fail() { echo "FAIL: $*" >&2; exit 1; }
as() { local side=$1; shift; HOLOKEEP_REPO="$work/$side" "$hk" "$@"; }
# How many blocks a repo knows of on the volume
held() { as "$1" repo stat | awk '$1 == "drive" && $2 == "flatfs" { print $3 }'; }
quiet() { "$@" >/dev/null 2>&1; }
wait_for() {
    local what=$1; shift
    local until=$((SECONDS + timeout))
    while ! "$@"; do
        [ "$SECONDS" -lt "$until" ] || fail "$what, after ${timeout}s"
        sleep 1
    done
}

for side in a b; do
    mkdir -p "$work/mnt-$side" "$work/cache-$side"
    rclone mount "$remote" "$work/mnt-$side" --vfs-cache-mode writes --cache-dir "$work/cache-$side" \
        --dir-cache-time 5s --daemon --log-file "$work/rclone-$side.log" -v || fail "rclone couldn't mount $remote"
done
say "mounted $remote twice"

head -c 3000000 /dev/urandom > "$work/one"
first=$(as a add -q "$work/one")
as a volume add drive "$work/mnt-a/vol" >/dev/null
as a volume copy drive || fail "a couldn't copy to the volume"
say "a copied a file to the volume"

# Each throwaway repo is a user of its own, so b keeps it to see it: another
# user's blocks read as missing
# Only once a's label is there to b: adding it sooner makes a volume of b's
# own, whose label replaces a's, and a won't attach it
labelled() { [ -e "$work/mnt-b/vol/VOLUME" ]; }
wait_for "a's volume never showed in b's mount" labelled
as b volume add drive "$work/mnt-b/vol" >/dev/null
# Once a's rclone has written back, some seconds after the copy
same() { [ "$(held a)" = "$(held b)" ]; }
wait_for "b didn't see what a copied" same
as b keep add "$first" >/dev/null
as b cat "$first" | cmp -s - "$work/one" || fail "b couldn't read what a copied"
say "b read it through its own mount"

before=$(held b)
head -c 2500000 /dev/urandom > "$work/two"
as a add -q "$work/two" >/dev/null
as a volume copy drive >/dev/null
more() { [ "$(held b)" -gt "$before" ]; }
wait_for "b didn't see what a copied once it was attached" more
say "b caught up with a's next copy"

head -c 2000000 /dev/urandom > "$work/three"
head -c 2000000 /dev/urandom > "$work/four"
as a add -q "$work/three" >/dev/null
as b add -q "$work/four" >/dev/null
as a volume copy drive >/dev/null &
as b volume copy drive >/dev/null
wait $! || fail "a couldn't copy alongside b"
wait_for "a and b don't see the same blocks after copying at once" same
say "both copied at once, and each sees $(held a) blocks"

if [ -n "${BULK_MB:-}" ]; then
    now() { date +%s.%N; }
    since() { awk -v from="$1" -v to="$(now)" 'BEGIN { printf "%.1f", to - from }'; }
    rate() { awk -v n="$1" -v s="$2" 'BEGIN { printf "%.2f", n / s }'; }
    head -c "${BULK_MB}M" /dev/urandom > "$work/bulk"
    bulk=$(as a add -q "$work/bulk")
    before=$(held a)
    start=$(now)
    as a volume copy drive >/dev/null
    blocks=$(( $(held a) - before ))
    say "a copied $BULK_MB MB, $blocks blocks, into its mount's cache in $(since "$start")s"
    timeout=$((60 + BULK_MB * 6)) wait_for "b didn't see all of the bulk" same
    up=$(since "$start")
    say "b saw all of it after ${up}s: $(rate "$BULK_MB" "$up") MB/s, $(rate "$blocks" "$up") blocks/s"
    as b keep add "$bulk" >/dev/null
    start=$(now)
    as b cat "$bulk" | cmp -s - "$work/bulk" || fail "b couldn't read the bulk back"
    down=$(since "$start")
    say "b read it back in ${down}s: $(rate "$BULK_MB" "$down") MB/s"
fi

find "$work/mnt-a/vol/.identity" -name '*.data' | grep -q . || fail "no dissolved claim filed in .identity"
if grep -h 'ERROR' "$work"/rclone-*.log; then
    fail "rclone logged errors"
fi

# A mount whose rclone dies, as miny's did when its service was restarted
# with the node's folders open in it, is dead ("Transport endpoint is not
# connected") till it's let go. The node goes on without the volume, and
# starts without it, as it does one whose folder is gone
node_b() {
    HOLOKEEP_REPO="$work/b" nohup setsid "$hk" node run --listen /ip4/127.0.0.1/tcp/4121 --no-collect --no-lost-scan \
        >>"$work/node-b.log" 2>&1 < /dev/null &
    node=$!
    wait_for "b's node didn't start" quiet as b node status
}
# Taking copies, as miny's does, so the node writes to it
printf '\n[volume.drive]\ncapacity = "1G"\n' >> "$work/b/config.toml"
node_b
pkill -9 -f "rclone mount .* $work/mnt-b " || fail "no rclone of b's to kill"
sleep 1
ls "$work/mnt-b" 2>/dev/null && fail "b's mount isn't dead"
head -c 1000000 /dev/urandom > "$work/five"
as b add -q "$work/five" >/dev/null || fail "b couldn't add with its mount dead"
as b volume copy drive >/dev/null 2>&1 || true
as b cat "$first" >/dev/null 2>&1 || true
sleep 5
as b node status >/dev/null || fail "b's node stopped with its mount dead: $(tail -3 "$work/node-b.log")"
as b repo stat >/dev/null || fail "b's repo won't open with its mount dead"
kill "$node"
wait "$node" 2>/dev/null || true
node_b
say "b's node went on, and started again, with its mount dead"
kill "$node"
wait "$node" 2>/dev/null || true
say "all passed"
