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
# Uses ./target/release/hk. The trial's folder is left in /tmp, printed.
set -euo pipefail
cd "$(dirname "$0")/.."

hk=$PWD/target/release/hk
[ -x "$hk" ] || { echo "build first: cargo build --release" >&2; exit 1; }
command -v rclone >/dev/null || { echo "needs rclone on the PATH" >&2; exit 1; }
timeout=${TIMEOUT:-60}
work=$(mktemp -d /tmp/hk-rclone.XXXXXX)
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

find "$work/mnt-a/vol/.identity" -name '*.data' | grep -q . || fail "no dissolved claim filed in .identity"
if grep -h 'ERROR' "$work"/rclone-*.log; then
    fail "rclone logged errors"
fi
say "all passed"
