#!/usr/bin/env bash
# Compare `hk add` against `ipfs add --only-hash` for a batch of generated
# cases, then store each case in a holokeep repo and check `hk get` writes
# it back out identically, and that CARs match Kubo's both ways. Uses throwaway Kubo and holokeep repos, so your
# own ~/.ipfs and ~/.holokeep are never touched.
#
#   scripts/kubo-compare.sh          # quick cases
#   LARGE=1 scripts/kubo-compare.sh  # also >1 GiB files (1024/1025 chunks)
set -euo pipefail

root=$(cd "$(dirname "$0")/.." && pwd)
work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT

export IPFS_PATH="$work/ipfs"
ipfs init --profile unixfs-v1-2025 --empty-repo >/dev/null
export HOLOKEEP_REPO="$work/holokeep"

cargo build --release --quiet --manifest-path "$root/Cargo.toml"
hk="$root/target/release/hk"

cases="$work/cases"
mkdir -p "$cases"
cd "$cases"

rand() { head -c "$1" /dev/urandom > "$2"; }

## Files around chunk boundaries
: > empty
printf x > one-byte
rand $((1024*1024)) exact-chunk
rand $((1024*1024 + 1)) chunk-plus-one
rand $((3*1024*1024 + 17)) three-chunks

## Directories
mkdir -p empty-dir
mkdir -p tree/a/b/c tree/.hidden-dir tree/ünïcödé
rand 5000 tree/a/file
rand $((2*1024*1024)) tree/a/b/two-chunks
: > tree/a/b/c/empty
printf secret > tree/.hidden
printf inside > tree/.hidden-dir/file
printf hi > "tree/ünïcödé/名前 with spaces"
ln -s a/file tree/rel-link
ln -s /nonexistent/target tree/dangling-link
ln -s ../.. tree/a/b/up-link

## HAMT switch: entries named to make the basic directory block exactly
## 256 KiB, then one byte over. 4853 names of 10 bytes and one of 34/35
## bytes, each linking the same empty file.
for n in 34 35; do
    d="hamt-edge-$n"
    mkdir -p "$d"
    (cd "$d" && seq -f 'f%09g' 1 4853 | xargs touch && touch "$(printf 'z%.0s' $(seq 1 $n))")
done

## Big HAMT with nested shards
mkdir -p hamt-big
(cd hamt-big && seq -f 'entry-%g.txt' 1 20000 | xargs touch)

## Deep balanced trees at a small scale via --chunker/--max-file-links
rand 20000 deep

if [[ -n "${LARGE:-}" ]]; then
    truncate -s $((1024*1024*1024)) chunks-1024
    truncate -s $((1025*1024*1024)) chunks-1025
fi

fail=0
compare() {
    local label=$1; shift
    local want got
    want=$(ipfs add -n -r "$@" | sort)
    got=$("$hk" add -n "$@" | sort)
    if [[ "$want" == "$got" ]]; then
        echo "ok   $label ($(wc -l <<<"$want") entries)"
    else
        echo "FAIL $label"
        diff <(echo "$want") <(echo "$got") | head -20
        fail=1
    fi
}

for f in *; do
    [[ $f == deep ]] && continue
    compare "$f" "$f"
done
compare "tree --hidden" -H tree
for args in "size-64 2" "size-100 3" "size-1000 7" "size-256 174"; do
    set -- $args
    compare "deep -s $1 --max-file-links $2" --chunker="$1" --max-file-links="$2" deep
done

## Store everything and read it back out
out="$work/out"
mkdir -p "$out"
for f in *; do
    root=$("$hk" add -q -H "$f")
    if "$hk" get "$root" -o "$out/$f" && diff -r --no-dereference "$f" "$out/$f" >/dev/null; then
        echo "ok   get $f"
    else
        echo "FAIL get $f"
        diff -r --no-dereference "$f" "$out/$f" | head -10
        fail=1
    fi
done
root=$("$hk" add -q --chunker=size-64 --max-file-links=2 deep)
if "$hk" cat "$root" | cmp -s - deep; then
    echo "ok   cat deep -s size-64 --max-file-links 2"
else
    echo "FAIL cat deep -s size-64 --max-file-links 2"
    fail=1
fi
"$hk" repo stat

## CARs: hk's export is byte-for-byte Kubo's, and Kubo's imports into a
## fresh repo and reads back out
cars="$work/cars"
mkdir -p "$cars"
roots=()
for f in *; do
    root=$(ipfs add -Q -r -H "$f")
    roots+=("$root")
    ipfs dag export "$root" > "$cars/$f.kubo.car" 2>/dev/null
    "$hk" dag export "$root" -o "$cars/$f.hk.car"
    if cmp -s "$cars/$f.kubo.car" "$cars/$f.hk.car"; then
        echo "ok   dag export $f"
    else
        echo "FAIL dag export $f differs from Kubo's"
        cmp "$cars/$f.kubo.car" "$cars/$f.hk.car" | head -1 || true
        fail=1
    fi
done
fromcar="$work/fromcar-out"
## A CAR with claims is the same CAR, then claims, which Kubo can read
if [ ${#roots[@]} -gt 0 ]; then
    root=${roots[0]}
    "$hk" tag add kubo-compare "$root" >/dev/null
    "$hk" dag export "$root" -o "$cars/plain.car" 2>/dev/null
    "$hk" dag export "$root" --claims -o "$cars/claims.car" 2>/dev/null
    if cmp -s "$cars/plain.car" <(head -c "$(stat -c %s "$cars/plain.car")" "$cars/claims.car") \
        && ipfs dag import "$cars/claims.car" >/dev/null 2>&1; then
        echo "ok   dag export --claims, read by Kubo"
    else
        echo "FAIL dag export --claims"
        fail=1
    fi
fi

mkdir -p "$fromcar"
i=0
for f in *; do
    HOLOKEEP_REPO="$work/fromcar" "$hk" dag import "$cars/$f.kubo.car" >/dev/null 2>&1
    if HOLOKEEP_REPO="$work/fromcar" "$hk" get "${roots[$i]}" -o "$fromcar/$f" \
        && diff -r --no-dereference "$f" "$fromcar/$f" >/dev/null; then
        echo "ok   dag import $f"
    else
        echo "FAIL dag import $f"
        fail=1
    fi
    i=$((i + 1))
done

## `hk refs` lists each root's links as `ipfs refs` does
for root in "${roots[@]}"; do
    if [ "$(ipfs refs "$root")" != "$("$hk" refs "$root")" ]; then
        echo "FAIL refs $root"
        fail=1
    fi
done
echo "ok   refs of ${#roots[@]} roots"

## A legacy DAG (CIDv0, dag-pb leaves) round-trips through hk unchanged
legacy=$(ipfs add -Q -r --cid-version=0 --raw-leaves=false --chunker=size-1000 deep)
for root in $(ipfs add -Q -r --cid-version=0 --raw-leaves=false tree) "$legacy"; do
    ipfs dag export "$root" > "$cars/legacy.kubo.car" 2>/dev/null
    HOLOKEEP_REPO="$work/legacy" "$hk" dag import "$cars/legacy.kubo.car" >/dev/null 2>&1
    HOLOKEEP_REPO="$work/legacy" "$hk" dag export "$root" -o "$cars/legacy.hk.car"
    if cmp -s "$cars/legacy.kubo.car" "$cars/legacy.hk.car"; then
        echo "ok   dag import/export legacy $root"
    else
        echo "FAIL dag import/export legacy $root"
        fail=1
    fi
done
HOLOKEEP_REPO="$work/legacy" "$hk" repo stat

## Large blocks and files are kept whole, named as flatfs would (base32upper
## multihash, next-to-last/2, a level for each character since 0.24), so
## they check themselves
kept=0
for f in "$HOLOKEEP_REPO"/shards/?/?/*.data; do
    [ -e "$f" ] || continue
    kept=$((kept + 1))
    key=$(printf '1220%s' "$(sha256sum "$f" | cut -d' ' -f1)" | xxd -r -p | base32 -w0 | tr -d =)
    shard="$(basename "$(dirname "$(dirname "$f")")")$(basename "$(dirname "$f")")"
    if [ "$(basename "$f")" != "$key.data" ] || [ "$shard" != "${key: -3:2}" ]; then
        echo "FAIL kept file $f doesn't match its name"
        fail=1
    fi
done
if [ "$kept" -gt 0 ]; then
    echo "ok   $kept kept files match their names"
else
    echo "FAIL nothing was kept whole"
    fail=1
fi

## Keep files in place, in a separate repo, and read them back while unchanged
export HOLOKEEP_REPO="$work/nocopy"
nocopy="$work/nocopy-out"
mkdir -p "$nocopy"
for f in *; do
    root=$("$hk" add -q -H --nocopy "$f")
    if "$hk" get "$root" -o "$nocopy/$f" && diff -r --no-dereference "$f" "$nocopy/$f" >/dev/null; then
        echo "ok   get --nocopy $f"
    else
        echo "FAIL get --nocopy $f"
        fail=1
    fi
done
"$hk" repo stat
if "$hk" repo stat | grep -q $'^[^\t]*\traw\t'; then
    echo "FAIL --nocopy copied leaves into the repo"
    fail=1
fi

exit $fail
