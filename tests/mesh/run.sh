#!/usr/bin/env bash
# End-to-end tests of a mesh of hk nodes: real binaries, daemons, TCP and
# FUSE mounts, each node in a rootless Podman container on a network of
# its own, which a node can be cut off from and put back on.
#
# Usage: tests/mesh/run.sh [scenario...]   (all of them by default, in
# order: each builds on the mesh the ones before it left)
#
# Needs rootless Podman, with subordinate IDs for your account (see
# README). Nothing runs as root on the host; everything is removed after,
# unless KEEP=1, which leaves the containers to look at, or KEEP=failed,
# which does if it fails.
set -euo pipefail
cd "$(dirname "$0")/../.."

image=localhost/holokeep-mesh-test
run=hkmesh-$$
net=$run
timeout=${TIMEOUT:-60}
nodes=()
nets=("$net")
volumes=()

cleanup() {
    local ended=$?
    if [ "${KEEP:-}" = 1 ] || { [ "${KEEP:-}" = failed ] && [ "$ended" != 0 ]; }; then
        echo "kept: ${nodes[*]:-} on $net" >&2
        return
    fi
    for node in "${nodes[@]}"; do
        podman rm -f -t 0 "$node" >/dev/null 2>&1 || true
    done
    for network in "${nets[@]}"; do
        podman network rm -f "$network" >/dev/null 2>&1 || true
    done
    for volume in "${volumes[@]}"; do
        podman volume rm -f "$volume" >/dev/null 2>&1 || true
    done
}
trap cleanup EXIT

say() { printf '\033[1m%s\033[0m (%ds)\n' "$*" "$SECONDS" >&2; }

# Run a command on a node, or a shell line
on() { local node=$1; shift; podman exec "$run-$node" "$@"; }
sh_on() { local node=$1; shift; podman exec "$run-$node" sh -c "$*"; }

# What every node logged, for when something fails
logs() {
    for node in "${nodes[@]}"; do
        for log in node mount; do
            echo "--- ${node#"$run-"} $log" >&2
            podman exec "$node" sh -c "tail -n 30 /tmp/$log.log 2>/dev/null" >&2 || true
        done
    done
}

fail() {
    echo "FAIL: $*" >&2
    # What a scenario asks to be shown of how things stood
    [ -z "${on_fail:-}" ] || eval "$on_fail" >&2 || true
    logs
    exit 1
}

# grep, reading all of what's piped to it. `grep -q` stops at what it
# finds, and if what's writing to it has more to say, that fails of the
# closed pipe, and the step with it under pipefail, though it matched
grep() {
    local found=0
    command grep "$@" || found=$?
    [ ! -p /dev/stdin ] || cat >/dev/null
    return "$found"
}

# Wait till a command succeeds, or fail saying what was waited for
wait_for() {
    local what=$1; shift
    local deadline=$((SECONDS + timeout))
    until "$@" >/dev/null 2>&1; do
        [ $SECONDS -lt $deadline ] || fail "waited ${timeout}s for $what"
        sleep 0.5
    done
}

# A machine, on the network or another, with hk and FUSE, and any more
# arguments to podman, such as a volume to mount
machine() {
    local name=$1 network=${2:-$net}
    shift $(($# < 2 ? $# : 2))
    podman run -d --name "$run-$name" --hostname "$name" --network "$network" \
        --device /dev/fuse --cap-add SYS_ADMIN "$@" \
        -v "$PWD/target/release/hk:/usr/local/bin/hk:ro" \
        -v "$PWD/views:/views:ro" -v "$PWD/tests/mesh/numbers.bz2:/fixtures/numbers.bz2:ro" \
        -v "$PWD/tests/mesh/tiny9p.py:/usr/local/share/tiny9p.py:ro" \
        -v "$PWD/tests/jobs/walk.wasm:/fixtures/walk.wasm:ro" \
        -v "$PWD/tests/jobs/ask.wasm:/fixtures/ask.wasm:ro" \
        -e HK_PASSPHRASE=mesh-test \
        "$image" sleep infinity >/dev/null
    nodes+=("$run-$name")
    on "$name" mkdir -p /soup
}

# Start a node's daemon, with any more arguments, and wait till it answers.
# A node takes copies only on volumes with a capacity, so it has one,
# all but empty, unless it's said
node_up() {
    local name=$1; shift
    case " $* " in *" --capacity "*) ;; *) set -- "$@" --capacity 100G ;; esac
    podman exec -d "$run-$name" sh -c "exec hk node run $* >>/tmp/node.log 2>&1"
    wait_for "$name's node to run" on "$name" hk node status
}

# Stop a node's daemon, and wait till it's stopped
node_down() {
    sh_on "$1" 'for p in /proc/[0-9]*; do tr "\0" " " < "$p/cmdline" 2>/dev/null | grep -q "^hk node run" && kill -INT "${p#/proc/}"; done; true'
    wait_for "$1's node to stop" sh_on "$1" '! hk node status'
}

# The flags a node's daemon was started with, to start it again with
node_args() {
    sh_on "$1" 'for p in /proc/[0-9]*; do c=$(tr "\0" " " < "$p/cmdline" 2>/dev/null); case $c in "hk node run "*) echo "${c#hk node run }";; esac; done'
}

# Mount a node's soup at /soup, and wait till it's there
mount_up() {
    podman exec -d "$run-$1" sh -c 'exec hk mount /soup >>/tmp/mount.log 2>&1'
    wait_for "$1's mount" sh_on "$1" 'grep -q " /soup fuse" /proc/mounts'
}

# Let a machine into the mesh `from` is in
invite() {
    local from=$1 to=$2 peer ticket
    peer=$(on "$to" hk node id)
    # What it says kept, as the first prints the user's recovery code
    ticket=$(sh_on "$from" "hk node invite '$peer' 2>>/tmp/invite.log")
    on "$to" hk node join "$ticket" >/dev/null
}

cut_off() { podman network disconnect "$net" "$run-$1"; }
put_back() { podman network connect "$net" "$run-$1"; }

# What a path through a node's mount holds, sorted
listing() { sh_on "$1" "ls -1 '$2' | sort"; }

same_listing() { [ "$(listing "$1" "$3")" = "$(listing "$2" "$3")" ]; }

# Whether two nodes read the same at a path, both read again each time
# it's asked, as `wait_for` asks
same_content() { [ "$(sh_on "$1" "cat '$3'")" = "$(sh_on "$2" "cat '$3'")" ]; }

holds() { [ "$(sh_on "$1" "cat '$2'")" = "$3" ]; }

# --- Scenarios -----------------------------------------------------------

# Two nodes: what's written on one is read on the other
scenario_write_read() {
    local two_peer
    sh_on one 'mkdir /soup/wiki && echo "hello from one" > /soup/wiki/page.md'
    wait_for "two to read one's page" holds two /soup/wiki/page.md "hello from one"
    sh_on two 'echo "two was here" > /soup/wiki/two.md'
    wait_for "one to read two's page" holds one /soup/wiki/two.md "two was here"
    # Connected, they measure each other's clocks
    two_peer=$(on two hk node id)
    wait_for "one to measure two's clock" sh_on one "hk node clocks | grep -q '^$two_peer'"
    sh_on one 'hk node status' | grep -q '^clock	' || fail "one's status doesn't say how far its clock is"
    sh_on one 'hk node status' | grep -q '^ttl	7d$' || fail "one's status doesn't say how long sightings last"
    # Each node and mount says whether it runs the build installed now:
    # a mount whose binary is replaced under it, as by an install, wants
    # restarting
    sh_on one 'hk node version' | grep -q '^node	pid [0-9]*	started .*	this build$' || fail "one's node doesn't say it runs this build"
    sh_on one 'mkdir -p /tmp/old /soup2 && cp /usr/local/bin/hk /tmp/old/hk'
    podman exec -d "$run-one" sh -c 'exec /tmp/old/hk mount /soup2 >>/tmp/mount2.log 2>&1'
    wait_for "one's second mount" sh_on one 'grep -q " /soup2 fuse" /proc/mounts'
    sh_on one 'hk node version' | grep -q '^mount /soup2	.*	another build, /tmp/old/hk$' || fail "one doesn't say its second mount runs another build"
    sh_on one 'cp /tmp/old/hk /tmp/old/hk.new && mv /tmp/old/hk.new /tmp/old/hk'
    sh_on one 'hk node version' | grep -q '^mount /soup2	.*	a build replaced since it started: restart it$' || fail "one doesn't say its second mount's build was replaced"
    sh_on one 'hk node version' | grep -q '^mount /soup	.*	this build$' || fail "one's first mount isn't this build"
    sh_on one 'fusermount3 -u /soup2'
    # What each is doing: who's writing the database, each process as /proc
    # shows it, and what the node and mount say, each in a file of its own
    # (said whole first: grep -q stops reading at the first match, and the
    # pipe failing would fail the step under pipefail)
    doing=$(sh_on one 'hk node activity')
    grep -q '^database	' <<<"$doing" || fail "one's doing doesn't say who's writing the database"
    grep -q '^mount /soup	pid [0-9]*	cpu [0-9]*%	' <<<"$doing" || fail "one's doing doesn't show its mount"
    wait_for "one's node and mount to say what they're doing" sh_on one 'pids=$(hk node version | sed -nE "s/^(node|mount \/soup)\tpid ([0-9]+)\t.*/\2/p"); [ "$(echo $pids | wc -w)" = 2 ] && for p in $pids; do [ -e ~/.holokeep/doing/$p ] || exit 1; done'
}

# An anchor two serves from a 9P server is read and written through one's
# mount, over the mesh, live: only its route is a claim
scenario_served() {
    local anchor two_peer
    podman exec -d "$run-two" sh -c 'exec python3 -I /usr/local/share/tiny9p.py /run/tiny.9p >>/tmp/tiny9p.log 2>&1'
    wait_for "two's 9P server" sh_on two 'test -S /run/tiny.9p'
    sh_on two 'printf "[[serve]]\nname = \"tiny\"\nsocket = \"/run/tiny.9p\"\n" >> /root/.holokeep/config.toml && chmod 644 /root/.holokeep/config.toml'
    anchor=$(on two hk anchor new)
    on two hk serve add "$anchor" tiny >/dev/null
    two_peer=$(on two hk node id)
    wait_for "one to hear two serves it" sh_on one "hk serve show $anchor | grep -q '^node	$two_peer'"
    wait_for "one to read what two serves" holds one "/soup/anchors/$anchor/hello.txt" "hello from a server"
    holds one "/soup/anchors/$anchor/dir/inner.txt" "inner" || fail "one didn't read a served directory"
    # Written through one's mount, it's the server's, and nothing's cached
    sh_on one "echo 'from one, over the mesh' > /soup/anchors/$anchor/made.txt"
    holds one "/soup/anchors/$anchor/made.txt" "from one, over the mesh" || fail "what one wrote to two's server isn't there"
    local first; first=$(sh_on one "cat /soup/anchors/$anchor/clock")
    sleep 1.2
    [ "$(sh_on one "cat /soup/anchors/$anchor/clock")" != "$first" ] || fail "the served clock read the same twice: cached"
    # With persistence on, two keeps what's served as a set of the anchor,
    # within a minute, but for the clock, which says it's QTTMP
    on two hk serve add --persist "$anchor" tiny >/dev/null
    timeout=90 wait_for "two to keep what's served" sh_on two "hk anchor show $anchor | head -1 | grep -v unset"
    local kept; kept=$(sh_on two "hk anchor show $anchor | head -1")
    sh_on two "rm -rf /tmp/kept && hk get $kept -o /tmp/kept >/dev/null"
    holds two /tmp/kept/hello.txt "hello from a server" || fail "what's served wasn't kept"
    holds two /tmp/kept/made.txt "from one, over the mesh" || fail "what one wrote wasn't kept"
    sh_on two '! test -e /tmp/kept/clock' || fail "the clock was kept, though it's QTTMP"
    wait_for "one to hear what two kept" sh_on one "hk anchor show $anchor | head -1 | grep -qx $kept"
    # Its server stopped, it's not connected, rather than as it was
    sh_on two 'for p in /proc/[0-9]*; do case "$(cat "$p/comm" 2>/dev/null)" in python3*) kill -INT "${p#/proc/}";; esac; done; rm -f /run/tiny.9p; true'
    wait_for "one to find two's server gone" sh_on one "! cat /soup/anchors/$anchor/hello.txt"
    on two hk serve rm "$anchor" >/dev/null
}

# Two serves its shell. One gets none till its user's root key gives its
# device /serve/shell; one's user is root there, which no account makes
# anyone, so nobody, and gets no shell, till two's config says it's dana:
# then a command runs as dana, in her groups and home, and ends as it did,
# and a terminal on one gets one there. On two itself, root is root
scenario_shell() {
    local anchor user two_peer args out code
    user=$(on one hk whoami | sed -n 's/^user	//p')
    [ "$(sh_on two 'stat -c %a ~/.holokeep')" = 700 ] || fail "two's repo wasn't made its owner's alone"
    sh_on two 'groupadd crew && useradd -m -s /bin/sh -G crew dana'
    anchor=$(on two hk anchor new)
    on two hk serve add "$anchor" shell >/dev/null
    two_peer=$(on two hk node id)
    wait_for "one to hear two serves its shell" sh_on one "hk serve show $anchor | grep -q '^node	$two_peer'"
    ! out=$(on one hk shell "$anchor" true 2>&1) || fail "one had a shell of two, whose config serves none"
    grep -q "serves no \"shell\"" <<<"$out" || fail "one wasn't told two serves no shell: $out"
    # Group-writable, but in a repo no one else may enter
    sh_on two 'cp ~/.holokeep/config.toml /tmp/config.shell && printf "[[serve]]\nname = \"shell\"\nshell = true\n" >> ~/.holokeep/config.toml && chmod 664 ~/.holokeep/config.toml'
    args=$(node_args two)
    node_down two
    # shellcheck disable=SC2086
    node_up two $args
    wait_for "one to be refused a shell on two, not given one" sh_on one "! hk shell $anchor true 2>&1 | grep -q 'isn.t connected'"
    ! out=$(on one hk shell "$anchor" true 2>&1) || fail "one had a shell on two, though its root key gave it none"
    grep -q "hasn't given this device its shell" <<<"$out" || fail "one wasn't told its root key gave it no shell: $out"
    on one hk device grant /serve/shell one >/dev/null
    on one hk device list | grep -q "	/serve/shell" || fail "one's device list doesn't show the shell it was given"
    wait_for "two to hear one was given a shell" sh_on one "! hk shell $anchor true 2>&1 | grep -q 'hasn.t given this device'"
    ! out=$(on one hk shell "$anchor" true 2>&1) || fail "one's user had a shell on two as nobody"
    grep -q "gives you no shell" <<<"$out" || fail "one's user wasn't refused a shell on two, as nobody: $out"
    sh_on two "printf '[[user]]\nkey = \"$user\"\nas = \"dana\"\n' >> ~/.holokeep/config.toml"
    out=$(on one hk shell "$anchor" 'id -un; id -Gn; pwd; hostname') || fail "one couldn't run a command on two's shell"
    [ "$out" = "$(printf 'dana\ndana crew\n/home/dana\ntwo')" ] || fail "the command didn't run as dana on two: $out"
    # Two keeps a shell of its own, named in its machine anchor; named two
    # again, as `names` leaves it nameless
    on two hk node name two >/dev/null
    wait_for "one to reach two's shell by two's name" sh_on one "hk shell two true"
    [ "$(on one hk shell two id -un)" = dana ] || fail "two's own shell isn't dana's to one's user"
    [ "$(on one hk shell /soup/machines/two/shell hostname)" = two ] || fail "one couldn't reach two's shell by its path"
    listing one /soup/machines | grep -qx two || fail "one's mount doesn't show two in machines/"
    code=0
    on one hk shell "$anchor" 'exit 5' || code=$?
    [ "$code" = 5 ] || fail "hk shell ended $code, not as the command did (5)"
    out=$(sh_on one "printf 'tty; exit\n' | timeout 20 script -qec 'hk shell $anchor' /dev/null") || fail "one couldn't use two's shell from a terminal"
    grep -q "/dev/pts/" <<<"$out" || fail "the shell on two had no terminal: $out"
    [ "$(listing one "/soup/anchors/$anchor")" = clone ] || fail "one's mount doesn't show two's shell, nor only its clone"
    [ "$(on two hk shell "$anchor" id -un)" = root ] || fail "root on two isn't root in its own shell"
    sh_on two 'cp /tmp/config.shell ~/.holokeep/config.toml'
    node_down two
    ! out=$(on one hk shell "$anchor" true 2>&1) || fail "one had a shell of two, which is down"
    grep -q "isn't connected" <<<"$out" || fail "one wasn't told two isn't connected: $out"
    # shellcheck disable=SC2086
    node_up two $args
    on two hk serve rm "$anchor" >/dev/null
}

# Two serves tunnels to its own ports. One reaches a port there, served
# on two's localhost alone, only once its root key gives it /serve/tunnel,
# whatever else it was given; then each connection to the port here is
# one there, as dana, whom two's config says one's user is
scenario_tunnel() {
    local user args out
    user=$(on one hk whoami | sed -n 's/^user	//p')
    sh_on two 'id dana >/dev/null 2>&1 || useradd -m -s /bin/sh dana'
    podman exec -d "$run-two" python3 -I -c 'import socket
s = socket.socket()
s.setsockopt(socket.SOL_SOCKET, socket.SO_REUSEADDR, 1)
s.bind(("127.0.0.1", 8000))
s.listen()
while True:
    c, _ = s.accept()
    c.sendall(b"hoard\n")
    c.close()'
    sh_on two "cp ~/.holokeep/config.toml /tmp/config.tunnel && printf '[[serve]]\nname = \"tunnel\"\ntunnel = true\n\n[[user]]\nkey = \"$user\"\nas = \"dana\"\n' >> ~/.holokeep/config.toml"
    args=$(node_args two)
    node_down two
    # shellcheck disable=SC2086
    node_up two $args
    wait_for "one to be refused two's tunnels, not given them" sh_on one "timeout 10 hk tunnel two 8000 2>&1 | grep -q 'given this device its tunnel'"
    on one hk device grant /serve/tunnel one >/dev/null
    sh_on one 'nohup setsid hk tunnel two 8000 --here 18000 >/tmp/tunnel.log 2>&1 &'
    local fetch='import socket; print(socket.create_connection(("127.0.0.1", 18000)).recv(64).decode(), end="")'
    wait_for "one to reach two's port 8000 through its tunnel" sh_on one "[ \"\$(python3 -I -c '$fetch' 2>/dev/null)\" = hoard ]"
    [ "$(sh_on one "python3 -I -c '$fetch'")" = hoard ] || fail "a second connection through the tunnel wasn't carried"
    sh_on one "pkill -f '^hk tunnel two'" || true
    sh_on two 'cp /tmp/config.tunnel ~/.holokeep/config.toml'
    node_down two
    # shellcheck disable=SC2086
    node_up two $args
}

# Taking turns at one file, each sees the other's edit, and writing something
# else after doesn't undo it, nor bring back what the other removed
scenario_edits() {
    sh_on one 'echo first > /soup/wiki/turns.md'
    wait_for "two to read one's edit" holds two /soup/wiki/turns.md first
    sh_on two 'echo second > /soup/wiki/turns.md'
    wait_for "one to read two's edit" holds one /soup/wiki/turns.md second
    sh_on one 'echo other > /soup/wiki/other.md'
    wait_for "two to read one's other file" holds two /soup/wiki/other.md other
    holds one /soup/wiki/turns.md second || fail "one undid two's edit"
    holds two /soup/wiki/turns.md second || fail "two lost its own edit"
    ! listing one /soup/wiki | grep conflict >/dev/null || fail "a conflict, taking turns"
    sh_on two 'rm /soup/wiki/turns.md'
    wait_for "one to see it gone" sh_on one '! test -e /soup/wiki/turns.md'
    sh_on one 'echo more > /soup/wiki/other.md'
    wait_for "two to read more" holds two /soup/wiki/other.md more
    sh_on two '! test -e /soup/wiki/turns.md' || fail "one brought it back"
    sh_on one '! test -e /soup/wiki/turns.md' || fail "one still shows it"
    # A zip one saves is opened on two, by the view's name, and suggested
    python3 -c 'import sys, zipfile
with zipfile.ZipFile(sys.stdout.buffer, "w") as z:
    z.writestr("dir/packed", "packed " * 9999 + "end\n", zipfile.ZIP_DEFLATED)
    z.writestr("as-is", "x" * 3000000)' | podman exec -i "$run-one" sh -c 'cat > /soup/wiki/some.docx'
    wait_for "two to open one's zip" sh_on two 'tail -c 11 /soup/wiki/some.docx@zip/dir/packed | grep -qx "packed end"'
    sh_on two '[ "$(readlink /soup/wiki/some.docx@/zip)" = ../some.docx@zip ] && [ "$(wc -c < /soup/wiki/some.docx@/zip/as-is)" = 3000000 ]' || fail "two wasn't led to the zip's view"
    sh_on two '! test -e /soup/wiki/other.md@zip' || fail "what's no zip was opened as one"
    # A view linked on one is read on two, with the zip itself gone from both
    sh_on one 'hk view zip /soup/wiki/some.docx /soup/wiki/opened && rm /soup/wiki/some.docx' >/dev/null || fail "one couldn't link a view"
    wait_for "two to see the zip go" sh_on two '! test -e /soup/wiki/some.docx'
    wait_for "two to read the view one linked" sh_on two '[ "$(ls /soup/wiki/opened)" = "$(printf "as-is\ndir")" ] && tail -c 11 /soup/wiki/opened/dir/packed | grep -qx "packed end"'
    sh_on two 'rmdir /soup/wiki/opened' || fail "two couldn't remove the view"
    wait_for "one to see the view go" sh_on one '! test -e /soup/wiki/opened'
    # A gzipped tar one saves is opened on two, through both
    sh_on one 'cd /tmp && mkdir -p packed && seq 100000 > packed/numbers && tar czf /soup/wiki/some.tgz packed' || fail "one couldn't save a tar"
    wait_for "two to open one's tar" sh_on two '[ "$(tail -n 1 /soup/wiki/some.tgz@tar/packed/numbers)" = 100000 ]'
    [ "$(on two hk cat wiki/some.tgz@tar/packed/numbers | tail -n 1)" = 100000 ] || fail "two couldn't read what's in it but through the mount"
    # A view that's a program, put in views/ on one, is one on two, and one
    # linked goes with its link
    sh_on one 'mkdir -p /soup/views && cp /views/bz2.wasm /soup/views/ && cp /fixtures/numbers.bz2 /soup/wiki/' || fail "one couldn't save a view"
    python3 -c 'import io, sys, tarfile
out, numbers = io.BytesIO(), "".join(f"{n}\n" for n in range(1, 100001)).encode()
with tarfile.open(fileobj=out, mode="w:bz2") as tar:
    file = tarfile.TarInfo("packed/numbers")
    file.size = len(numbers)
    tar.addfile(file, io.BytesIO(numbers))
sys.stdout.buffer.write(out.getvalue())' | podman exec -i "$run-one" sh -c 'cat > /soup/wiki/some.tar.bz2' || fail "one couldn't save a packed tar"
    wait_for "two to run one's view" sh_on two '[ "$(tail -n 1 /soup/wiki/numbers.bz2@bz2)" = 100000 ]'
    sh_on one 'hk view bz2 /soup/wiki/numbers.bz2 /soup/wiki/numbers && hk view tar /soup/wiki/some.tar.bz2 /soup/wiki/untarred && rm /soup/views/bz2.wasm /soup/wiki/numbers.bz2 /soup/wiki/some.tar.bz2' >/dev/null || fail "one couldn't link it"
    wait_for "the view linked to outlive its name on two" sh_on two '! test -e /soup/views/bz2.wasm && [ "$(tail -n 1 /soup/wiki/numbers)" = 100000 ]'
    wait_for "the tar linked through it to as well" sh_on two '! test -e /soup/wiki/some.tar.bz2 && [ "$(tail -n 1 /soup/wiki/untarred/packed/numbers)" = 100000 ]'
    # What one says of a file, two hears, and says of what two saves over it
    sh_on one 'hk note /soup/wiki/other.md "said on one" && hk tag add said,aloud /soup/wiki/other.md && hk tag rm aloud /soup/wiki/other.md' >/dev/null || fail "one couldn't note a file"
    # A file written just now is there for a command naming its path: the
    # mount's asked to commit it first, if nothing's found
    sh_on one 'echo just written > /soup/wiki/fresh.md && hk tag add fresh /soup/wiki/fresh.md' >/dev/null || fail "one couldn't tag a file written just now"
    local on_fail='for node in one two; do sh_on "$node" "hk tag ls /soup/wiki/other.md; ls -l /soup/tags/said; head /soup/tags/said/*; hk tag find said; hk claim ls"; done'
    wait_for "two to hear one's note" sh_on two 'hk attr get xdg.comment /soup/wiki/other.md | grep -qx "said on one"'
    sh_on two 'echo saved over > /soup/wiki/other.md'
    wait_for "one to read what's saved over it" holds one /soup/wiki/other.md "saved over"
    wait_for "what two makes to be tagged by its name, with no \`file\` there" sh_on one 'hk tag ls /soup/wiki/other.md | grep -qx "ext:.md"'
    wait_for "the note to be of it" sh_on one 'hk attr get xdg.comment /soup/wiki/other.md | grep -qx "said on one"'
    wait_for "the tag to be of it, once" sh_on one '[ "$(cat /soup/tags/said/*)" = "saved over" ]'
    # What's made from it is heard of too, and is out of date once it's changed
    sh_on one 'echo made > /soup/wiki/made.pdf; hk derive add /soup/wiki/made.pdf /soup/wiki/other.md --by hand' >/dev/null || fail "one couldn't say what's made from what"
    wait_for "two to hear what's made from it" sh_on two 'hk derive ls /soup/wiki/other.md | grep -qx "into	wiki/made.pdf	by hand"'
    ! sh_on two 'hk derive ls --stale' | grep made.pdf >/dev/null || fail "it's not out of date yet"
    sh_on two 'echo saved over again > /soup/wiki/other.md'
    wait_for "one to find it's out of date" sh_on one 'hk derive ls --stale | grep -q "^wiki/made.pdf	from wiki/other.md	changed since	by hand$"'
    # What a command makes is seen by the mount: from the one file it read,
    # whatever its program read to run, and from neither if it read two
    sh_on one 'cd /soup/wiki && hk derive run sh -c "tr a-z A-Z < other.md > loud.txt; tr a-z A-Z < other.md > loud.txt" 2>&1 | grep -qx "wiki/loud.txt: made from wiki/other.md, by tr"' || fail "one couldn't watch what's made"
    sh_on one 'hk derive ls /soup/wiki/loud.txt | grep -qx "from	wiki/other.md	by tr"' || fail "what a command made isn't said to be from what it read"
    sh_on one 'cd /soup/wiki && hk derive run sh -c "cat other.md made.pdf > both.txt"' || fail "one couldn't watch what's made of two"
    ! sh_on one 'hk derive ls /soup/wiki/both.txt' | grep from >/dev/null || fail "said to be from one of two files read"
    # What a shell's commands make is kept, and said only once signed
    sh_on one 'cd /soup/wiki && echo "cat other.md | tr a-z n-za-m > seen.txt" | hk shell' || fail "one couldn't watch a shell"
    ! sh_on one 'hk derive ls /soup/wiki/seen.txt' | grep from >/dev/null || fail "what a shell made was said unasked"
    sh_on one 'hk derive seen | grep -qx "wiki/seen.txt	from wiki/other.md	by tr"' || fail "what a shell made wasn't seen"
    sh_on one 'hk derive seen --sign /soup/wiki/seen.txt' >/dev/null || fail "one couldn't sign what it saw"
    sh_on one 'hk derive ls /soup/wiki/seen.txt | grep -qx "from	wiki/other.md	by tr" && [ -z "$(hk derive seen)" ]' || fail "what was signed isn't said, or is still listed"
    sh_on one 'rm /soup/wiki/loud.txt /soup/wiki/both.txt /soup/wiki/seen.txt'
    sh_on one 'rm /soup/wiki/made.pdf; echo saved over > /soup/wiki/other.md'
    wait_for "two to read it as it was" holds two /soup/wiki/other.md "saved over"
    sh_on one 'hk find "on one"' | grep -q '^wiki/other.md	said on one$' || fail "a note isn't found by its words"
    # Hard links moved in, as mv and cp -a keep them, are two names for
    # what the file was, each written on its own after. In an anchor of
    # their own: writing often to the wiki would slow its commits for what
    # follows
    local mounted
    sh_on one 'mkdir /soup/links && mkdir -p /tmp/linked/logs && echo log > /tmp/linked/logs/HEAD && ln /tmp/linked/logs/HEAD /tmp/linked/main && mv /tmp/linked /soup/links/' || fail "one couldn't move hard links in"
    sh_on one '! test -e /tmp/linked' || fail "mv left what it moved behind"
    wait_for "two to read both names" holds two /soup/links/linked/main log
    holds two /soup/links/linked/logs/HEAD log || fail "two lost the first name"
    sh_on one 'echo more >> /soup/links/linked/main && cp -a /soup/links/linked /soup/links/copied' || fail "one couldn't cp -a hard links"
    holds one /soup/links/linked/logs/HEAD log || fail "a write to one name showed through the other"
    # A mount point mv'd into another anchor is its link moving, not the
    # anchor copied and emptied
    sh_on one 'mkdir /soup/moving && echo moved > /soup/moving/f && mkdir /soup/links/into'
    wait_for "one's new mount point to be committed" sh_on one "hk fs stat /soup/moving | grep -q '^anchor	'"
    mounted=$(sh_on one 'hk fs stat /soup/moving' | sed -n 's/^anchor\t//p')
    sh_on one 'hk fs stat /soup/links/linked' | grep -qx 'at	linked' || fail "a path in an anchor isn't said to be where in it"
    sh_on one 'hk fs stat /soup/links/linked' | grep -q '^within	' || fail "a path in an anchor isn't said to be within it"
    sh_on one 'mv /soup/moving /soup/links/into/' || fail "one couldn't mv a mount point into another anchor"
    wait_for "the moved mount point to name the same anchor" sh_on one "hk fs stat /soup/links/into/moving | grep -qx 'anchor	$mounted'"
    holds one "/soup/anchors/$mounted/f" moved || fail "the anchor was emptied"
    wait_for "two to read through the moved mount point" holds two /soup/links/into/moving/f moved
    # So is one in a directory mv'd between anchors, and a hard link
    # between them names what the file is
    sh_on one 'mkdir /soup/shelf && mv /soup/links/into /soup/shelf/ && ln /soup/links/linked/main /soup/shelf/main' || fail "one couldn't mv a directory or hard link into another anchor"
    sh_on one '! test -e /soup/links/into' || fail "mv left the directory behind"
    wait_for "the mount point mv'd in a directory to name the same anchor" sh_on one "hk fs stat /soup/shelf/into/moving | grep -qx 'anchor	$mounted'"
    holds one "/soup/anchors/$mounted/f" moved || fail "the anchor was emptied, moved in a directory"
    wait_for "two to read what was moved and linked" holds two /soup/shelf/into/moving/f moved
    holds two /soup/shelf/main "$(printf 'log\nmore')" || fail "two didn't read the hard link between anchors"
    # A hard link to a file anchor is the anchor, whatever it's set to after.
    # links is written to so often by now that it's committed only every
    # 120 s: hk fs asks the mount to commit first, so sees the note at once,
    # and what the kernel looked up of it before is the anchor it is now
    sh_on one 'echo first > /soup/links/note.txt && hk fs anchor /soup/links/note.txt' || fail "hk fs didn't see what was just written"
    sh_on one 'ln /soup/links/note.txt /soup/shelf/note.txt && echo second >> /soup/links/note.txt' || fail "one couldn't hard link a file anchor, or write it once it was one"
    wait_for "two to read the anchor through the link" holds two /soup/shelf/note.txt "$(printf 'first\nsecond')"
}

# Where a block's copies are: here and on the other member, asked or as
# sighted. Containers share the host's disks, so audits make no copies to
# raise it; two fetches it, a copy one hears of only by asking
scenario_copies() {
    local cid two_peer health
    two_peer=$(on two hk node id)
    sh_on one 'echo "kept twice" > /tmp/twice'
    cid=$(sh_on one 'hk add -q /tmp/twice | tail -1')
    on two hk dag fetch "$cid" >/dev/null || fail "two couldn't fetch what one added"
    health=$(on one hk dag health --ask-all "$cid") || fail "dag health failed"
    grep -q "^blocks	1 block" <<<"$health" || fail "it's not one block: $health"
    grep -q "^asked	.*$two_peer" <<<"$health" || fail "two wasn't asked: $health"
    sh_on one "hk block where $cid" | grep -q "^$two_peer	" || fail "one doesn't say two holds it"
    # Sighted freshly, two needn't be asked again
    ! sh_on one "hk dag health --ask $cid" | grep -q "^asked" || fail "asked again what was sighted"

    # One name of a sharded directory, looked up on two, which has none of
    # it, takes the shards on its way and no others. Unkept, so it's copied
    # nowhere but by being asked for
    local dir shards had
    sh_on one 'mkdir /tmp/many && cd /tmp/many && for i in $(seq -w 6000); do echo "$i" > "a-rather-long-name-for-a-file-number-$i"; done'
    dir=$(sh_on one 'hk add -q --no-keep /tmp/many | tail -1')
    [ "$(on two hk dag get --as unixfs "$dir" a-rather-long-name-for-a-file-number-4321)" = '{"/":{"bytes":"NDMyMQo"}}' ] || fail "two couldn't look a name up"
    shards=$(sh_on one "hk dag get $dir Links" | grep -o '"Hash":{"/":"bafybei[a-z2-7]*' | grep -o 'bafybei.*')
    [ "$(wc -l <<<"$shards")" -gt 100 ] || fail "it isn't sharded"
    had=$(sh_on two "for s in $(tr '\n' ' ' <<<"$shards"); do hk block get \$s >/dev/null 2>&1 && echo \$s; done; true" | wc -l)
    [ "$had" = 1 ] || fail "two has $had of its shards, for one name"
}

# A file kept whole on one, of which two has nothing, is read on two by its
# whole CID, as DASL and ATproto name files: asked for it, one says what
# it's the same as, and two fetches that, block by block. Two's away while
# one adds them, or one copies them to it before it's asked
scenario_whole() {
    local root whole sum
    local -A roots wholes
    sh_on one 'head -c 3000000 /dev/urandom > /tmp/whole && head -c 2000000 /dev/urandom > /tmp/mounted'
    cut_off two
    wait_for "one to see two's gone" sh_on one 'hk node peers | grep -q -- "	-	"'
    for file in whole mounted; do
        root=$(sh_on one "hk add -q /tmp/$file | tail -1")
        whole=$(on one hk same ls "$root" | awk -F'\t' '$1 == "unixfs" { print $2 }')
        [ -n "$whole" ] || fail "one doesn't say what $root is the same as"
        [ -z "$(on two hk same ls "$root")" ] || fail "two knew what $root is the same as already"
        roots[$file]=$root
        wholes[$file]=$whole
    done
    put_back two
    wait_for "one and two to reconnect" sh_on one '! hk node peers | grep -q -- "	-	"'
    for file in whole mounted; do
        root=${roots[$file]}
        whole=${wholes[$file]}
        sum=$(sh_on one "sha256sum < /tmp/$file")
        if [ "$file" = whole ]; then
            [ "$(sh_on two "hk cat $whole | sha256sum")" = "$sum" ] || fail "two can't read $whole"
        else
            # Through the mount, which fetches as it reads
            [ "$(sh_on two "sha256sum < /soup/cid/$whole")" = "$sum" ] || fail "two's mount can't read $whole"
        fi
        on two hk same ls "$root" | grep -q "$whole" || fail "two doesn't keep what one said of $root"
    done
}

# A fetch from the one member with a file, which stops answering as it's
# asked, as a laptop on a dropping connection does: what it left
# unanswered isn't taken for what it hasn't, and is asked of it again once
# it's back, so the file's read whole. Paused, not cut off, as a network
# taken away can be refused at once, so the fetch would find no member
# connected, and give up as it should
scenario_rejoined() {
    local cid sum before one_peer
    sh_on one 'head -c 8000000 /dev/urandom > /tmp/away'
    cid=$(sh_on one 'hk add -q --no-keep /tmp/away | tail -1')
    sum=$(sh_on one 'sha256sum < /tmp/away')
    before=$(sh_on two 'grep -c "went unanswered by" /tmp/node.log || true')
    one_peer=$(on one hk node id)
    wait_for "two to be connected to one" sh_on two "hk node peers | grep '^$one_peer' | grep -qv -- '	-	'"
    podman pause "$run-one" >/dev/null
    podman exec -d "$run-two" sh -c "hk cat $cid 2>/tmp/away.err | sha256sum > /tmp/away.sum; echo \$? > /tmp/away.exit"
    timeout=90 wait_for "two to be left unanswered by one" sh_on two "[ \$(grep -c 'went unanswered by' /tmp/node.log) -gt $before ]"
    podman unpause "$run-one" >/dev/null
    timeout=90 wait_for "two's read to end" on two test -s /tmp/away.exit
    [ "$(on two cat /tmp/away.sum)" = "$sum" ] || fail "two didn't read it whole: $(on two cat /tmp/away.err)"
}

# A node joining later sees what the root names, and reads it
scenario_late_joiner() {
    machine three
    invite one three
    node_up three
    mount_up three
    wait_for "three to see the wiki" holds three /soup/wiki/page.md "hello from one"
}

# A file imported in place changes, with no copy anywhere: it's found, and only
# reported once every member's been asked. The same bytes made again end it.
scenario_lost() {
    # A copy elsewhere of what one keeps once is worth next to nothing, so
    # what one has alone stays that way: with space spare, two would take
    # a second copy. Every member must think so, as each weighs a copy by
    # its own copy-loss: one at the default would take a copy, and one
    # would then drop its own, so nothing would be lost. Nor may space be
    # all but free, as it is with 100G: a member's chance of being out of
    # reach is measured, whatever the copy-loss, so a few seconds of two
    # cut off, below, would make a second copy worth a machine's space
    local member
    local -A was=()
    for member in one two three; do
        podman container exists "$run-$member" || continue
        was[$member]=$(node_args "$member")
        node_down "$member"
        # shellcheck disable=SC2086
        node_up "$member" ${was[$member]/--capacity 100G/--capacity 10M} --copy-loss 0.000000001
    done
    wait_for "one and two to reconnect" sh_on one '! hk node peers | grep -q -- "	-	"'
    sh_on one 'echo "only here" > /tmp/only'
    local cid
    # Kept once as it's added: added unkept, an audit would weigh it by
    # the mesh's 2 copies, and copy it out before a keep said 1
    cid=$(sh_on one 'hk add -q --nocopy --copies 1 /tmp/only | tail -1')
    [ -z "$(on one hk lost scan --dry-run)" ] || fail "reported what's here"
    sleep 1
    sh_on one 'echo "changed since" > /tmp/only'
    wait_for "one to notice it changed" sh_on one "! hk block get $cid"

    cut_off two
    wait_for "one to see two's gone" sh_on one 'hk node peers | grep -q -- "	-	"'
    [ "$(on one hk lost scan 2>/dev/null)" = "$cid" ] || fail "the scan didn't find $cid"
    [ -z "$(on one hk lost ls)" ] || fail "reported it with a member away"
    put_back two
    wait_for "one and two to reconnect" sh_on one '! hk node peers | grep -q -- "	-	"'

    [ "$(on one hk lost scan)" = "$cid" ] || fail "the scan didn't report $cid"
    [ "$(on one hk lost ls | cut -f1)" = "$cid" ] || fail "it isn't listed"
    # The daemon's own scan reports what it finds, signed so it counts
    sh_on one 'echo "only here too" > /tmp/too'
    local too
    too=$(sh_on one 'hk add -q --nocopy --copies 1 /tmp/too | tail -1')
    sleep 1
    sh_on one 'echo "changed too" > /tmp/too'
    wait_for "one to notice it changed too" sh_on one "! hk block get $too"
    # Asked as the node may yet be noticing, as a day's wait would never be
    on_fail='for n in two three; do podman container exists "$run-$n" || continue; echo "--- $n holds $too?"; on $n hk block where "$too"; on $n hk lost ls; done; echo "--- one peers"; on one hk node peers | cut -c1-120; echo "--- one, lost"; on one hk lost ls; on one grep -E "lost|asking" /tmp/node.log | tail -20'
    wait_for "one's node to report it" sh_on one "hk node scan-lost; hk lost ls | grep -q $too"
    on_fail=

    # Two hasn't got it, so wasn't told. The same bytes made there end it:
    # asked again, two says it holds them, so the report's taken back. That
    # the scan only asks, fetching nothing, is the unit test
    # `a_scan_reports_only_what_no_member_has`'s to say: here two, told of
    # the report by one's next announce once it holds the bytes, makes it
    # good by sending them, as it's meant to, whenever that lands first
    [ -z "$(on two hk lost ls)" ] || fail "two heard of what it hasn't got"
    sh_on two 'echo "only here" > /tmp/again && hk add -q /tmp/again >/dev/null'
    [ -z "$(on one hk lost scan)" ] || fail "the scan reported what two holds"
    ! on one hk lost ls | grep "$cid" >/dev/null || fail "one still says it's lost, two holding it"
    on one hk dag fetch "$cid" >/dev/null
    ! on one hk lost ls | grep "$cid" >/dev/null || fail "one still says it's lost, having it"
    [ "$(on one hk cat "$cid")" = "only here" ] || fail "it isn't what it was"
    for member in "${!was[@]}"; do
        node_down "$member"
        # shellcheck disable=SC2086
        node_up "$member" ${was[$member]}
    done
}

# What's public on one is served over HTTP by two's gateway, which hears
# it's public and fetches it; what's private there is as missing
scenario_gateway() {
    local note private
    note=$(sh_on one 'echo "anyone may read this" | hk add -q -')
    private=$(sh_on one 'echo "only mine" | hk add -q -')
    on one hk public add --serve "$note" >/dev/null
    node_down two
    node_up two --gateway
    # A raw block over plain HTTP, as any trustless client asks
    http() { on two bash -c "exec 3<>/dev/tcp/127.0.0.1/4014; printf 'GET /ipfs/$1?format=raw HTTP/1.1\\r\\nHost: two\\r\\nConnection: close\\r\\n\\r\\n' >&3; cat <&3"; }
    local deadline=$((SECONDS + timeout))
    until http "$note" | grep -q 'anyone may read this'; do
        [ $SECONDS -lt $deadline ] || fail "waited ${timeout}s for two's gateway to serve what one made public: $(http "$note" | head -1)"
        sleep 0.5
    done
    http "$note" | head -1 | grep -q " 200 " || fail "not served as 200"
    http "$private" | head -1 | grep -q " 404 " || fail "what's private wasn't answered as missing"
    node_down two
    node_up two
}

# One takes part in an Amino of its own, none of the real one's; a machine
# in no mesh, in that Amino too, fetches what one made public over Bitswap,
# and is told what's private isn't had, and what two made public, which
# one fetches from two for it; and two, not in Amino, fetches through one
scenario_amino() {
    local note private one_ip one_amino
    note=$(sh_on one 'echo "for anyone on Amino" | hk add -q -')
    private=$(sh_on one 'echo "for no one on Amino" | hk add -q -')
    on one hk public add --serve "$note" >/dev/null
    node_down one
    sh_on one 'printf "[node]\namino-server = true\namino-bootstrap = []\n" >> ~/.holokeep/config.toml'
    node_up one --clients --door --amino
    wait_for "one to join its Amino" sh_on one "grep -q 'in Amino as' /tmp/node.log"
    one_amino=$(sh_on one "grep 'in Amino as' /tmp/node.log | tail -1 | awk '{ print \$NF }'")
    one_ip=$(sh_on one "hostname -I | awk '{ print \$1 }'")
    machine browser
    on browser hk node id >/dev/null
    sh_on browser "printf '[node]\namino-server = true\namino-bootstrap = [\"/ip4/$one_ip/tcp/4015/p2p/$one_amino\"]\n' > ~/.holokeep/config.toml"
    node_up browser --amino
    wait_for "the browser to fetch what one made public, from Amino" on browser hk dag fetch "$note"
    [ "$(on browser hk cat "$note")" = "for anyone on Amino" ] || fail "fetched something else"
    ! on browser hk dag fetch "$private" >/dev/null 2>&1 || fail "fetched what's private"
    # What the browser announces, a seeker that knows only one finds
    local announced
    announced=$(sh_on browser 'echo "announced by the browser" | hk add -q -')
    on browser hk public add "$announced" >/dev/null
    machine seeker
    on seeker hk node id >/dev/null
    sh_on seeker "printf '[node]\namino-server = true\namino-bootstrap = [\"/ip4/$one_ip/tcp/4015/p2p/$one_amino\"]\n' > ~/.holokeep/config.toml"
    node_up seeker --amino
    wait_for "the seeker to find and fetch what the browser announced" on seeker hk dag fetch "$announced"
    [ "$(on seeker hk cat "$announced")" = "announced by the browser" ] || fail "fetched something else"
    # Two, a member not in Amino, fetches through one what's on Amino
    # alone: the browser's, which no member has
    local outside
    outside=$(sh_on browser 'echo "on Amino, for two through one" | hk add -q -')
    on browser hk public add "$outside" >/dev/null
    ! on two hk block get "$outside" >/dev/null 2>&1 || fail "two has the browser's already"
    on two hk dag fetch --amino "$outside" >/dev/null || fail "two couldn't fetch through one what's on Amino"
    [ "$(on two hk cat "$outside")" = "on Amino, for two through one" ] || fail "two fetched something else through one"
    # What two makes public and one hasn't, one serves on Amino all the
    # same, fetching it from two as it's wanted: as a member that keeps
    # little, past its capacity, does. Two keeps a copy alone meanwhile, so
    # none comes to one otherwise
    local elsewhere
    node_down two
    node_up two --copies 1
    sh_on two 'head -c 700000 /dev/urandom > /tmp/elsewhere'
    elsewhere=$(sh_on two 'hk add -q /tmp/elsewhere | tail -1')
    on two hk public add --serve "$elsewhere" >/dev/null
    wait_for "one to know two made it public" sh_on one "hk public check $elsewhere | grep -q '^public'"
    ! on one hk block get "$elsewhere" >/dev/null 2>&1 || fail "one holds what two made public already"
    on browser hk dag fetch "$elsewhere" >/dev/null || fail "the browser couldn't fetch through one what two made public"
    [ "$(on browser hk cat "$elsewhere" | sha256sum)" = "$(sh_on two 'sha256sum < /tmp/elsewhere')" ] || fail "the browser fetched something else through one"
    node_down two
    node_up two
}

# A directory watched with only its rules: a download under way isn't
# imported till it's renamed, a new subdirectory's noticed, and once it's not
# watched, nothing more is. No rule's built in, so it says its own
scenario_watch() {
    local anchor before
    sh_on one 'mkdir -p /tmp/dl && echo "*.part skip" > /tmp/dl/.souprules'
    anchor=$(on one hk watch add /tmp/dl | tail -1 | awk '{ print $NF }')
    on one hk watch ls | grep -q "^/tmp/dl	$anchor	.*	0 files	" || fail "it isn't listed as watched"
    sh_on one 'echo "half a film" > /tmp/dl/film.mkv.part'
    sleep 4
    on one hk watch ls | grep -q "	0 files	" || fail "a download under way was imported"
    sh_on one 'mv /tmp/dl/film.mkv.part /tmp/dl/film.mkv'
    wait_for "the finished download to be imported" sh_on one "hk watch ls | grep -q '	1 files	'"
    sh_on one 'mkdir /tmp/dl/sub && sleep 3 && echo "deeper" > /tmp/dl/sub/note'
    wait_for "what's in a new subdirectory to be imported" sh_on one "hk watch ls | grep -q '	2 files	'"
    [ "$(on one hk watch ls --files /tmp/dl | cut -f1 | sort -u)" = ok ] || fail "a file's not as it was"
    before=$(on one hk anchor show "$anchor")
    on one hk watch rm /tmp/dl | grep -q "stopped watching /tmp/dl" || fail "rm didn't say it stopped"
    [ -z "$(on one hk watch ls)" ] || fail "still listed"
    sh_on one 'echo "after" > /tmp/dl/later'
    sleep 4
    [ "$(on one hk anchor show "$anchor")" = "$before" ] || fail "imported again after it stopped"
}

# A device's claims can be seen, and revoking it says what it'd cost first,
# trusting what's asked to and taking nothing else unasked
scenario_revoke() {
    local peer block keep sign out
    machine leaving
    invite one leaving
    node_up leaving
    peer=$(on leaving hk node id)
    block=$(sh_on one 'echo "only kept by leaving" | hk add -q --no-keep -')
    wait_for "leaving to be connected" sh_on one "hk node peers | grep '$peer' | grep -q connected"
    on leaving hk dag fetch "$block" >/dev/null
    # A sign of what only it holds, so one isn't sent it, before the others
    sh_on leaving 'hk tag add lone "$(echo "only on leaving" | hk add -q --no-keep -)"' >/dev/null
    keep=$(on leaving hk keep add "$block")
    on leaving hk dag export "$block" --claims -o /tmp/kept.car 2>/dev/null
    podman cp "$run-leaving:/tmp/kept.car" "$run-one:/tmp/kept.car"
    on one hk dag import /tmp/kept.car >/dev/null 2>&1

    on one hk device log "$peer" --claims | grep "$keep" | grep "keep" | grep "alone" >/dev/null || fail "the log doesn't say what it signed"
    sign=$(on one hk device log "$peer" | awk -v keep="$keep" 'END { print $1 }')
    on one hk device log "$peer" 2>&1 >/dev/null | grep -q "not here" || fail "one has all its signs, so there's no gap to mend"
    # Its keep, among what it alone signed, as is the name it gave itself
    on one hk device revoke "$peer" --until 1 --dry-run 2>/dev/null | cut -f1 | grep -qx "$keep" || fail "the dry run doesn't name it"
    on one hk node peers | grep "$peer" >/dev/null || fail "a dry run shouldn't have done anything"
    # What was missing of its chain was fetched first
    ! on one hk device log "$peer" 2>&1 >/dev/null | grep -q "not here" || fail "its chain of signs still has a gap"
    ! on one hk device revoke "$peer" --until 1 </dev/null >/dev/null 2>&1 || fail "revoked without being told to lose it"
    on one hk keep ls | grep "$block" >/dev/null || fail "refusing lost it"
    [ -z "$(on one hk device revoke "$peer" --until "$sign" --dry-run 2>/dev/null)" ] || fail "trusting its sign still costs"
    # In another of this account's meshes too, which revoking sees to
    on one hk node invite "$peer" --mesh work >/dev/null 2>&1 || fail "one couldn't invite leaving to another mesh"
    out=$(on one hk device revoke "$peer" --until "$sign" </dev/null 2>&1 >/dev/null)
    echo "$out" | grep -q " work" || fail "revoking left it in the other mesh: $out"
    on one hk device list | grep "$peer" | grep "revoked" >/dev/null || fail "it isn't revoked"
    on one hk keep ls | grep "$block" >/dev/null || fail "what was trusted isn't kept"
    # And it's no machine of the mesh's now: shut out
    ! on one hk node grant ls | grep "$peer" | grep -q /mesh/machine || fail "a revoked device is still a machine of the mesh"
    wait_for "leaving to be shut out" sh_on one "! hk node peers | grep -q '$peer'"
}

# A new passphrase opens the root key, on every device once it hears, and the
# old one opens nothing; then it's changed back, for the scenarios after
scenario_passphrase() {
    sh_on one 'HK_NEW_PASSPHRASE=changed hk device passphrase' >/dev/null 2>&1 || fail "one couldn't change the passphrase"
    ! sh_on one 'HK_PASSPHRASE=mesh-test hk volume seal' >/dev/null 2>&1 || fail "the old passphrase still opens the root on one"
    sh_on one 'HK_PASSPHRASE=changed hk volume seal' >/dev/null 2>&1 || fail "the new passphrase doesn't open the root on one"
    wait_for "two to hear of the new passphrase" sh_on two 'HK_PASSPHRASE=changed hk volume seal'
    wait_for "the old passphrase to open nothing on two" sh_on two '! HK_PASSPHRASE=mesh-test hk volume seal'
    ! sh_on one 'HK_NEW_PASSPHRASE=changed HK_PASSPHRASE=changed hk device passphrase' >/dev/null 2>&1 || fail "changed to what it was"
    sh_on one 'HK_PASSPHRASE=changed HK_NEW_PASSPHRASE=mesh-test hk device passphrase' >/dev/null 2>&1 || fail "one couldn't change it back"
    wait_for "two to hear it's changed back" sh_on two 'HK_PASSPHRASE=mesh-test hk volume seal'
}

# The user's named by a first event, which the first invite made, committing
# the root to the key to succeed it, sealed under a recovery code printed once;
# that reaches the other member, where the code opens it and nothing else does
recovery_code=
scenario_recovery() {
    local next user root
    recovery_code=$(sh_on one "sed -n '/recovery code/{n;p;q}' /tmp/invite.log")
    [ -n "$recovery_code" ] || fail "the first invite printed no recovery code"
    ! on one hk device recovery >/dev/null 2>&1 || fail "named by a first event a second time"
    next=$(on one hk device list | sed -n 1p | grep -o 'next [^	]*') || fail "the next key isn't listed"
    user=$(on one hk device list | sed -n 1p | cut -f2)
    root=$(on one hk device list | sed -n 1p | grep -o 'root [^	]*') || fail "the root key isn't listed"
    [ "root $user" != "$root" ] || fail "the user's named by their root key"
    sh_on one "HK_RECOVERY_CODE='$recovery_code' hk device recovery --check" | grep '^opens' >/dev/null || fail "the code doesn't open the next key on one"
    ! sh_on one 'HK_RECOVERY_CODE=wrong hk device recovery --check' >/dev/null 2>&1 || fail "a wrong code opened the next key"
    ! sh_on one 'HK_RECOVERY_CODE=mesh-test hk device recovery --check' >/dev/null 2>&1 || fail "the passphrase opened the next key"
    wait_for "two to hear of the next key" sh_on two "hk device list | sed -n 1p | grep -F '$next' >/dev/null"
    wait_for "the code to open the next key on two" sh_on two "HK_RECOVERY_CODE='$recovery_code' hk device recovery --check"
}

# The root rotated to the key it committed to, with the code: the user keeps
# their name, the devices the old root certified stay, the old code opens
# nothing and the new one the next key, on one and, once it hears, on two
scenario_rotate() {
    local user old new_code root
    [ -n "$recovery_code" ] || fail "no recovery code: run recovery first"
    user=$(on one hk device list | sed -n 1p | cut -f2)
    old=$(on one hk device list | sed -n 1p | grep -o 'root [^	]*')
    new_code=$(sh_on one "HK_RECOVERY_CODE='$recovery_code' hk device rotate 2>/dev/null") || fail "the root didn't rotate"
    [ -n "$new_code" ] || fail "the rotation printed no recovery code"
    root=$(on one hk device list | sed -n 1p | grep -o 'root [^	]*')
    [ "$root" != "$old" ] || fail "the root's the same"
    [ "$(on one hk device list | sed -n 1p | cut -f2)" = "$user" ] || fail "the user's named otherwise"
    ! on one hk device list | grep -v '^user' | grep -v -e certified -e machine >/dev/null || fail "a device the old root certified doesn't count on one"
    ! sh_on one "HK_RECOVERY_CODE='$recovery_code' hk device recovery --check" >/dev/null 2>&1 || fail "the old code opens a key still"
    ! sh_on one "HK_RECOVERY_CODE='$recovery_code' hk device rotate" >/dev/null 2>&1 || fail "rotated twice with one code"
    sh_on one "HK_RECOVERY_CODE='$new_code' hk device recovery --check" >/dev/null || fail "the new code doesn't open the next key"
    wait_for "two to hear of the new root" sh_on two "hk device list | sed -n 1p | grep -F '$root' >/dev/null"
    ! on two hk device list | grep -v '^user' | grep -v -e certified -e machine >/dev/null || fail "a device the old root certified doesn't count on two"
    recovery_code=$new_code
}

# The machine that made the mesh signs for the user with a device key of its
# own from the start; two, which joined, is split with the passphrase. Each
# machine is the mesh's still, by its grant, and what each says counts on both
scenario_split() {
    local one_machine two_machine device block
    one_machine=$(on one hk node id)
    on one hk device list | grep "^$one_machine	machine	this machine" >/dev/null || fail "one's machine key speaks for the user still: $(on one hk device list)"
    on one hk device list | grep "certified	this node" >/dev/null || fail "one has no device key of its own"
    # Named for its account and machine when its node started, beside the
    # machine's own name
    local own login
    own=$(on one hk device list | grep "certified	this node" | cut -f1)
    login=$(on one id -un)
    [ "$(on one hk node name --peer "$own")" = "$login@one" ] || fail "one's device key isn't named $login@one: $(on one hk node name --peer "$own")"
    [ "$(on one hk node name)" = one ] || fail "one's machine isn't named one"
    two_machine=$(on two hk node id)
    on two hk device list | grep "^$two_machine	certified	this node" >/dev/null || fail "two isn't its user's device before splitting"
    device=$(on two hk device split 2>/dev/null) || fail "two couldn't split"
    [ -n "$device" ] && [ "$device" != "$two_machine" ] || fail "two's device key is its machine's"
    ! on two hk device split >/dev/null 2>&1 || fail "two split twice"
    on two hk device list | grep "^$device	certified	this node" >/dev/null || fail "two's device key isn't certified"
    on two hk device list | grep "^$two_machine	machine	this machine" >/dev/null || fail "two's machine key speaks for the user still"
    wait_for "one to hear two split" sh_on one "hk device list | grep -q '^$device	certified' && hk device list | grep -q '^$two_machine	machine'"
    on one hk node grant ls | grep "$two_machine" | grep -q /mesh/machine || fail "two isn't the mesh's machine now"
    [ -z "$(on two hk node name --peer "$device")" ] || fail "two's device key was given the machine's name"
    # What two says now counts on one, signed by its device key
    block=$(sh_on two 'echo "said after splitting" | hk add -q -')
    wait_for "one to hold what two kept" sh_on one "hk keep ls | grep -q '$block'"
    [ "$(on one hk cat "$block")" = "said after splitting" ] || fail "one couldn't read what two added"
}

# Every device gone, a new machine with a backup and the passphrase is the user
# again, and has the soup; without the passphrase it's only got ciphertext
scenario_restore() {
    local root user
    root=$(on one hk anchor root | sed -n 1p)
    user=$(on one hk device list | sed -n 1p | cut -f2)
    on one hk dag export "$root" --claims --history --sealed-root -o /tmp/backup.car
    machine phoenix
    podman cp "$run-one:/tmp/backup.car" "$run-phoenix:/tmp/backup.car"
    on phoenix hk dag import /tmp/backup.car >/dev/null
    ! sh_on phoenix 'HK_PASSPHRASE=wrong hk device restore' >/dev/null 2>&1 || fail "restored with the wrong passphrase"
    [ "$(on phoenix hk device restore | cut -f2)" = "$user" ] || fail "not the same user"
    [ "$(on phoenix hk anchor root | sed -n 1p)" = "$root" ] || fail "not the same root"
    on phoenix hk device list | grep "certified	this node" >/dev/null || fail "this node isn't certified"
    # The backup brought the key committed to as the next, sealed
    if [ -n "$recovery_code" ]; then
        sh_on phoenix "HK_RECOVERY_CODE='$recovery_code' hk device recovery --check" >/dev/null || fail "the backup didn't bring the next key"
    fi
    mount_up phoenix
    local page
    page=$(sh_on one 'cat /soup/wiki/page.md')
    wait_for "phoenix to read the wiki" holds phoenix /soup/wiki/page.md "$page"
    same_listing one phoenix /soup/wiki || fail "phoenix doesn't have all the wiki"
}

# A CAR carries what's said of a DAG to another device of the user, where it
# counts, and to a stranger, where it's only data
scenario_car() {
    sh_on one 'mkdir -p /tmp/album && echo "a song" > /tmp/album/song'
    local root
    root=$(sh_on one 'hk add -q --no-keep /tmp/album | tail -1')
    on one hk tag add album "$root" >/dev/null
    on one hk keep add --copies 1 "$root" >/dev/null
    on one hk dag export "$root" --claims -o /tmp/album.car 2>/dev/null
    podman cp "$run-one:/tmp/album.car" "$run-two:/tmp/album.car"
    on two hk dag import /tmp/album.car >/dev/null 2>&1
    on two hk tag find album | grep "$root" >/dev/null || fail "two doesn't see the tag"
    on two hk keep ls | grep "$root" >/dev/null || fail "two doesn't see the keep"
    [ "$(sh_on two "hk get $root -o /tmp/got >/dev/null 2>&1; cat /tmp/got/song")" = "a song" ] || fail "two can't read it"

    # What a tag retracted stays so, wherever it's imported
    on one hk tag rm album "$root" >/dev/null
    on one hk dag export "$root" --claims -o /tmp/album.car 2>/dev/null
    podman cp "$run-one:/tmp/album.car" "$run-two:/tmp/album.car"
    on two hk dag import /tmp/album.car >/dev/null 2>&1
    ! on two hk tag find album | grep "$root" >/dev/null || fail "two still sees the tag"

    machine stranger
    podman cp "$run-one:/tmp/album.car" "$run-stranger:/tmp/album.car"
    on stranger hk dag import /tmp/album.car >/dev/null 2>&1
    on stranger hk keep add "$root" >/dev/null 2>&1 || fail "the stranger has the blocks"
}

# A member that's gone for good stays gone from here, though others say it's
# there, and history's kept till it's forgotten, leaving what the anchor is
scenario_forget() {
    machine ghost
    invite one ghost
    local ghost
    ghost=$(on one hk node peers | awk -F '\t' '$2 == "-" { print $1; exit }')
    [ -n "$ghost" ] || fail "no member away"
    # Members tell each other of members as they connect
    reconnect_two() {
        cut_off two
        wait_for "two to be gone" sh_on one "hk node peers | grep -v $ghost | cut -f2 | grep -qx -- -"
        put_back two
        wait_for "two to be back" sh_on one "! hk node peers | grep -v $ghost | cut -f2 | grep -qx -- -"
    }
    reconnect_two
    wait_for "two to hear of the ghost" sh_on two "hk node peers | grep -q $ghost"
    # The mesh has grants, from its first invite: so it's forgotten by
    # taking away what makes it a machine of the mesh
    ! on one hk node forget "$ghost" 2>/dev/null || fail "forgot a machine the grants say is in"
    on one hk node grant rm "$ghost" /mesh/machine >/dev/null
    ! on one hk node peers | grep "$ghost" >/dev/null || fail "still a member"
    wait_for "two to hear it's gone" sh_on two "! hk node peers | grep -q $ghost"
    reconnect_two
    sleep 2
    ! on one hk node peers | grep "$ghost" >/dev/null || fail "two brought it back"

    local anchor first second now
    anchor=$(on one hk anchor new)
    first=$(sh_on one 'echo first | hk add -q -')
    second=$(sh_on one 'echo second | hk add -q -')
    on one hk anchor set "$anchor" "$first" >/dev/null
    sleep 2
    now=$(sh_on one 'date +%s')
    sleep 2
    on one hk anchor set "$anchor" "$second" >/dev/null
    [ "$(on one hk anchor forget "$anchor" --before "$now" --dry-run | cut -f2)" = "$first" ] || fail "it'd forget something else"
    [ "$(on one hk anchor show "$anchor" | tail -n +2 | wc -l)" = 2 ] || fail "a dry run forgot"
    on one hk anchor forget "$anchor" --before "$now" >/dev/null
    [ "$(on one hk anchor show "$anchor" | head -1)" = "$second" ] || fail "forgetting changed what it is"
    [ "$(on one hk anchor show "$anchor" | tail -n +2 | wc -l)" = 1 ] || fail "it still has its history"
}

# Cut off, both sides change the same anchor; put back, both merge it the
# same, conflicts side by side
scenario_fork_merge() {
    cut_off two
    sh_on one 'echo "one, offline" > /soup/wiki/page.md; echo a > /soup/wiki/only-one.md'
    sh_on two 'echo "two, offline" > /soup/wiki/page.md; echo b > /soup/wiki/only-two.md'
    # Each commits on its own
    sleep 3
    put_back two
    wait_for "one to see two's change" sh_on one 'test -e /soup/wiki/only-two.md'
    wait_for "two to see one's change" sh_on two 'test -e /soup/wiki/only-one.md'
    wait_for "one and two to agree" same_listing one two /soup/wiki
    wait_for "one and two to agree what it says" same_content one two /soup/wiki/page.md
    listing one /soup/wiki | grep -q '^page (conflict ......)\.md$' \
        || fail "no conflict beside page.md: $(listing one /soup/wiki | tr '\n' ' ')"
}

# The repo's accounts listed: one's own, the account it serves for ezra,
# who isn't a user of its host, and on a machine of its own, a friend's
# vault held in a protected mesh, told by its mesh and not its uid
scenario_accounts() {
    local accounts vault two_peer
    accounts=$(on one hk account ls)
    # Main among its meshes, as `revoke` leaves it in work too
    grep -q "^0	root, the repo's owner	.*	main[^	]*	[0-9]*	" <<<"$accounts" || fail "one doesn't list its own account in the main mesh: $accounts"
    grep -q "^4000000001	served for someone not on this host	.*	main	[0-9]*	" <<<"$accounts" || fail "one doesn't list ezra's account, served in the main mesh: $accounts"
    machine vaulter
    two_peer=$(on two hk node id)
    vault=$(on two hk protect id)
    on vaulter hk node invite "$two_peer" --mesh friends --protected --device "$vault" >/dev/null 2>&1 || fail "the vaulter couldn't make a protected mesh"
    accounts=$(on vaulter hk account ls)
    grep -q "^3221225472	a friend's vault, held here	.*	friends	0	" <<<"$accounts" || fail "the vaulter doesn't list the friend's vault it holds: $accounts"
    # Who each user acts as on one: its owner is root, which no account
    # makes anyone, so nobody, till root's own config says; ezra, no user
    # of one's host, nobody
    local user ezra_user as
    user=$(on one hk whoami | sed -n 's/^user	//p')
    ezra_user=$(on ezra hk whoami | sed -n 's/^user	//p')
    as=$(on one hk account as)
    grep -q "^$user	nobody (65534)	nobody: root only by config.toml in a repo root owns$" <<<"$as" || fail "one's own user isn't nobody on it, its owner being root: $as"
    grep -q "^$ezra_user	nobody (65534)	nobody: no account here" <<<"$as" || fail "ezra's user isn't nobody on one: $as"
    sh_on one "cp ~/.holokeep/config.toml /tmp/config.toml && printf '[[user]]\nkey = \"$user\"\nas = \"root\"\n' >> ~/.holokeep/config.toml"
    as=$(on one hk account as "$user")
    sh_on one 'cp /tmp/config.toml ~/.holokeep/config.toml'
    [ "$as" = "$user	root (0)	config.toml says" ] || fail "root's own config doesn't make one's user root on it: $as"
}

# Another of two's host users, dana, adds and reads through two's node,
# shared, as her own account: her hk reads her files and writes what she
# gets, the node only blocks, so she can't add what only root may read;
# what she adds is hers, not the owner's, and the owner's isn't hers
scenario_local() {
    local args theirs ours
    sh_on two 'id dana >/dev/null 2>&1 || useradd -m -s /bin/sh dana'
    sh_on two 'chmod 711 ~ ~/.holokeep'
    args=$(node_args two)
    node_down two
    # shellcheck disable=SC2086
    node_up two $args --shared
    local as_dana="su dana -s /bin/sh -c"
    sh_on two "$as_dana 'echo \"a note of dana'\''s\" > ~/note && mkdir -p ~/album && echo song > ~/album/song'"
    theirs=$(sh_on two "$as_dana 'hk --repo /root/.holokeep add -q ~/note'") || fail "dana couldn't add through two's node"
    [ "$(sh_on two "$as_dana 'hk --repo /root/.holokeep cat $theirs'")" = "a note of dana's" ] || fail "dana couldn't read back what she added"
    sh_on two "$as_dana 'hk --repo /root/.holokeep keep ls'" | grep -q "^$theirs$" || fail "what dana added isn't kept as hers"
    local album
    album=$(sh_on two "$as_dana 'hk --repo /root/.holokeep add -q ~/album | tail -1'") || fail "dana couldn't add a directory"
    sh_on two "$as_dana 'hk --repo /root/.holokeep get $album -o /tmp/dana-album && cat /tmp/dana-album/song'" | grep -q '^song$' || fail "dana couldn't get a directory back"
    [ "$(sh_on two 'stat -c %U /tmp/dana-album/song')" = dana ] || fail "what dana got isn't hers"
    ! on two hk block get "$theirs" >/dev/null 2>&1 || fail "two's owner reads dana's note"
    ours=$(sh_on two 'echo "a note of root'"'"'s" | hk add -q -')
    ! sh_on two "$as_dana 'hk --repo /root/.holokeep cat $ours'" >/dev/null 2>&1 || fail "dana reads the owner's note"
    sh_on two 'echo secret > /root/secret && chmod 600 /root/secret'
    ! sh_on two "$as_dana 'hk --repo /root/.holokeep add -q /root/secret'" >/dev/null 2>&1 || fail "dana added a file only root may read"
    ! sh_on two "$as_dana 'hk --repo /root/.holokeep add -q --nocopy ~/note'" >/dev/null 2>&1 || fail "dana added in place, for the node to read later"
    sh_on two 'rm -f /root/secret; chmod 700 ~ ~/.holokeep'
    node_down two
    # shellcheck disable=SC2086
    node_up two $args
}

# Another user sharing the mesh's machines: one serves an account for them,
# made as it invites their machine, which hosts only them; their copies go
# to one, and neither user's blocks reach the other's machines
scenario_shared() {
    local peer ticket theirs ours
    machine ezra
    peer=$(on ezra hk node id)
    ticket=$(on one hk node invite "$peer" --account 4000000001 2>/dev/null)
    on ezra hk node join "$ticket" >/dev/null
    node_up ezra
    wait_for "ezra to connect" sh_on one "hk node peers | grep '$peer' | grep -q connected"
    on one hk node status | grep -q "^serving	4000000001$" || fail "one doesn't serve ezra's account"
    # The invite made ezra's user one of the mesh's, and its machine one
    [ "$(on one hk node grant ls | grep -c '	/mesh/user$')" = 1 ] || fail "ezra's user isn't given /mesh/user"
    on one hk node grant ls | grep -q "^$peer	/mesh/machine$" || fail "ezra's machine isn't given /mesh/machine"
    wait_for "two to have the grants" sh_on two "hk node grant ls | grep -q '^$peer	'"
    # Each says which accounts the other's users are, and two's only one's own
    local one_peer two_peer
    one_peer=$(on one hk node id)
    two_peer=$(on two hk node id)
    wait_for "one to see ezra hosts its account" sh_on one "hk node peers | grep '^$peer	connected	' | grep -q '	4000000001	'"
    wait_for "ezra to see one hosts its user" sh_on ezra "hk node peers | grep '^$one_peer	connected	' | grep -q '	0	'"
    on one hk node peers | grep "^$two_peer" | grep -q '	0	' || fail "one doesn't see two hosts only its own"
    theirs=$(sh_on ezra 'echo "a note of ezra'"'"'s" | hk add -q -')
    ours=$(sh_on one 'echo "a note of one'"'"'s" | hk add -q -')
    ! on two hk dag fetch "$theirs" >/dev/null 2>&1 || fail "two fetched ezra's note"
    ! on two hk block get "$theirs" >/dev/null 2>&1 || fail "two has ezra's note"
    ! on ezra hk dag fetch "$ours" >/dev/null 2>&1 || fail "ezra fetched one's note"
    ! on one hk block get "$theirs" >/dev/null 2>&1 || fail "one's owner reads ezra's note"
    on two hk dag fetch "$ours" >/dev/null || fail "two can't fetch one's note"
    # One's owner lets ezra's user read their view of an anchor: the grant
    # reaches ezra's machine, which lists it
    local anchor ezra_user
    anchor=$(on one hk anchor new)
    on one hk anchor set "$anchor" "$ours" >/dev/null
    ezra_user=$(on one hk node grant ls | awk -F'\t' '$2 == "/mesh/user" { print $1 }')
    on one hk anchor share "$anchor" "$ezra_user" read >/dev/null || fail "one can't share an anchor with ezra's user"
    on one hk anchor shared | grep -q "	$anchor	$ezra_user	/anchor/read$" || fail "one doesn't list the share"
    wait_for "ezra to have the share" sh_on ezra "hk anchor shared | grep -q '$anchor'"
    # Ezra's machine reads one's owner's view of it
    local owner view later
    owner=$(on one hk anchor shared | awk -F'\t' -v a="$anchor" '$2 == a { print $1; exit }')
    view=$(on ezra hk anchor view "$anchor" "$owner")
    wait_for "ezra to see one's view" sh_on ezra "hk anchor show '$view' | head -1 | grep -q '$ours'"
    on ezra hk dag fetch "$ours" >/dev/null || fail "ezra can't fetch what's shared"
    # With one cut off, two alone hosts the owner: what's set next reaches
    # ezra from two, which doesn't host ezra's user, as a guest's
    later=$(sh_on one 'echo "a later note of one'"'"'s" | hk add -q -')
    on one hk anchor set "$anchor" "$later" >/dev/null
    wait_for "two to fetch the later note" on two hk dag fetch "$later"
    wait_for "two to have the later set" sh_on two "hk anchor show '$anchor' | head -1 | grep -q '$later'"
    cut_off one
    wait_for "ezra to see the later set" sh_on ezra "hk anchor show '$view' | head -1 | grep -q '$later'"
    wait_for "ezra to fetch the later note from two" on ezra hk dag fetch "$later"
    # Let write, by the owner's other machine: what ezra sets for the
    # owner's view reaches two, which fetches what it is from ezra
    on two hk anchor share "$anchor" "$ezra_user" write >/dev/null || fail "two can't let ezra's user write"
    wait_for "ezra to have write" sh_on ezra "hk anchor shared | grep '	$anchor	$ezra_user	' | grep -q /anchor/write"
    on ezra hk anchor set "$view" "$theirs" >/dev/null || fail "ezra can't set one's owner's view"
    ! on ezra hk anchor show "$anchor" 2>/dev/null | head -1 | grep -q "$theirs" || fail "ezra's own view of the anchor was set"
    wait_for "two to see ezra's set" sh_on two "hk anchor show '$anchor' | head -1 | grep -q '$theirs'"
    wait_for "two to fetch what ezra set" on two hk block get "$theirs"
    put_back one
    wait_for "one to see ezra's set" sh_on one "hk anchor show '$anchor' | head -1 | grep -q '$theirs'"
}

# A client of one: a device of ezra's user which is no member, connecting
# to one alone, where it listens for clients, and seeing what ezra's user
# may, and only that
scenario_client() {
    local peer one_peer ticket theirs ours mine
    machine laptop
    peer=$(on laptop hk node id)
    one_peer=$(on one hk node id)
    ticket=$(on one hk node invite "$peer" --client --account 4000000001 2>/dev/null)
    on laptop hk node join "$ticket" >/dev/null
    node_up laptop
    wait_for "the client to connect" sh_on one "hk node peers | grep -q '^$peer	connected	client	4000000001	'"
    on laptop hk node status | grep -q "^client of	$one_peer$" || fail "the laptop doesn't say it's one's client"
    [ "$(on one hk node grant ls | grep "^$peer	")" = "$peer	/mesh/client" ] || fail "the client wasn't given /mesh/client, and that alone"
    [ "$(on laptop hk node peers | cut -f1)" = "$one_peer" ] || fail "the client was told of members"
    ! on two hk node peers | grep -q "$peer" || fail "two was told of the client"
    # It reads what ezra's user has, through one, and nothing else
    theirs=$(sh_on ezra 'echo "a note for the laptop" | hk add -q -')
    ours=$(sh_on one 'echo "a note of one'"'"'s alone" | hk add -q -')
    wait_for "the laptop to fetch ezra's note" on laptop hk dag fetch "$theirs"
    ! on laptop hk dag fetch "$ours" >/dev/null 2>&1 || fail "the laptop fetched one's owner's note"
    # What it adds goes to one, and on to ezra's machine, not to two
    mine=$(sh_on laptop 'echo "a note from the laptop" | hk add -q -')
    wait_for "ezra to fetch the laptop's note" on ezra hk dag fetch "$mine"
    ! on two hk dag fetch "$mine" >/dev/null 2>&1 || fail "two fetched the laptop's note"
    # Its mount is ezra's user's soup, read and written both ways
    mount_up laptop
    mount_up ezra
    sh_on laptop 'mkdir /soup/notes && echo "written on the laptop" > /soup/notes/laptop.md'
    wait_for "ezra to read the laptop's page" holds ezra /soup/notes/laptop.md "written on the laptop"
    sh_on ezra 'echo "and ezra replies" > /soup/notes/ezra.md'
    wait_for "the laptop to read ezra's page" holds laptop /soup/notes/ezra.md "and ezra replies"
    # Forgotten, it's shut out at once
    ! on one hk node forget "$peer" 2>/dev/null || fail "forgot a client the grants say is one"
    on one hk node grant rm "$peer" /mesh/client >/dev/null
    wait_for "one to stop listing the client" sh_on one "! hk node peers | grep -q '$peer'"
    wait_for "the laptop to be cut off" sh_on laptop "hk node status | grep -q '^connected	0$'"
}

# Each device names itself by its hostname, and any may name another,
# which every member then shows it by
# What one keeps once, pinned on two by its name, two fetches and holds,
# though space there costs more than a spare copy is worth: two's restarted
# with room for little more than the pin, a megabyte of its own in it
scenario_pinned() {
    local args cid leaves
    args=$(node_args two)
    node_down two
    node_up two ${args/--capacity 100G/} --capacity 4M
    sh_on two 'head -c 1000000 /dev/urandom > /tmp/own && hk add -q /tmp/own >/dev/null'
    sh_on one 'head -c 2000000 /dev/urandom > /tmp/pinned'
    cid=$(sh_on one 'hk add -q --copies 1 /tmp/pinned | tail -1')
    leaves=$(sh_on one "hk dag get $cid Links" | grep -o '"/":"bafk[a-z2-7]*' | grep -o 'bafk.*' | tr '\n' ' ')
    [ "$(wc -w <<<"$leaves")" = 2 ] || fail "it isn't two leaves: $leaves"
    # Unpinned, two takes no copy
    sleep 15
    ! sh_on two "for l in $leaves; do hk block get \$l >/dev/null 2>&1 && exit 0; done; exit 1" || fail "two took a copy unpinned, so the pin's shown nothing"
    on one hk keep add --copies 1 --on two "$cid" >/dev/null || fail "one couldn't pin it on two"
    sh_on one "hk keep ls" | grep -q "	pinned on two$" || fail "one doesn't list the pin"
    wait_for "two to hold what's pinned on it" sh_on two "for l in $cid $leaves; do hk block get \$l >/dev/null 2>&1 || exit 1; done"
    node_down two
    node_up two $args
}

# Which machine a node says runs the standing job walk
runs_walk() {
    local said
    said=$(sh_on "$1" 'hk job ls' | awk -F'\t' '$1 == "walk" { print $2 }')
    case $said in
        "run here"*) echo "$1" ;;
        "run by none"*) ;;
        "run by "*) said=${said#run by }; echo "${said%%,*}" ;;
    esac
}
same_walk_runner() { [ -n "$(runs_walk one)" ] && [ "$(runs_walk one)" = "$(runs_walk two)" ]; }
# How many times a node's run walk
walk_runs() { sh_on "$1" 'grep -c "^standing job walk ran" /tmp/node.log || true'; }

# A standing job in the soup's jobs/ is run by one of the machines holding
# it, the same one whichever is asked, fetching what it reads; pinned on
# the other, it's run there
scenario_standing() {
    local program runner other before
    program=$(on one hk add -q /fixtures/walk.wasm | tail -1)
    sh_on one 'mkdir /soup/standing-in /soup/standing-out && echo one > /soup/standing-in/a'
    # Refused till the folder's committed as an anchor of its own
    wait_for "one to write a standing job" on one hk job add /soup/jobs/walk.job "$program" --in in=/soup/standing-in --out /soup/standing-out
    ! on one hk job add /tmp/walk.job "$program" 2>/dev/null || fail "a standing job was written outside the soup's jobs/"
    wait_for "the job to have run" holds one /soup/standing-out/counts "in/a 1"
    wait_for "one and two to say the same machine runs it" same_walk_runner
    runner=$(runs_walk one)
    case $runner in one) other=two ;; two) other=one ;; *) fail "run by $runner" ;; esac
    # What it reads changes: the machine said runs it, and it alone
    before=$(walk_runs "$other")
    sh_on two 'echo two > /soup/standing-in/b'
    wait_for "the job to have run again" holds one /soup/standing-out/counts "$(printf 'in/a 1\nin/b 1')"
    [ "$(walk_runs "$other")" = "$before" ] || fail "$other ran the job, though $runner's said to"
    # Pinned on the other, it's run there
    on one hk keep add --on "$other" /soup/jobs/walk.job >/dev/null || fail "one couldn't pin the job on $other"
    wait_for "both to say $other runs it" eval '[ "$(runs_walk one)" = "$other" ] && [ "$(runs_walk two)" = "$other" ]'
    sh_on one 'hk job ls' | grep -q "^walk	run [^	]*, pinned on $other	" || fail "one doesn't say where it's pinned"
    before=$(walk_runs "$runner")
    sh_on one 'echo three > /soup/standing-in/c'
    wait_for "the job to have run on $other" holds two /soup/standing-out/counts "$(printf 'in/a 1\nin/b 1\nin/c 1')"
    [ "$(walk_runs "$runner")" = "$before" ] || fail "$runner ran the job, though it's pinned on $other"
    [ "$(walk_runs "$other")" -ge 1 ] || fail "$other never ran it"
    # one's node key isn't its account's, as a machine set up first's isn't:
    # pinned on it by its name, the pin's still its own
    if [ "$other" = two ]; then
        on one hk keep rm /soup/jobs/walk.job >/dev/null || fail "one couldn't unpin the job"
        on one hk keep add --on one /soup/jobs/walk.job >/dev/null || fail "one couldn't pin the job on itself"
        wait_for "both to say one runs it" eval '[ "$(runs_walk one)" = one ] && [ "$(runs_walk two)" = one ]'
    fi
    sh_on one 'rm /soup/jobs/walk.job'
    wait_for "the job to be gone" sh_on two '! hk job ls | grep -q "^walk	"'
}

# A model server on two, speaking chat completions on port 8090 with no
# json module to hand: it answers each request "answer <n> to <what was
# last said>", counting them in /tmp/asks
model_server() {
    podman exec -d "$run-two" python3 -I -c 'import socket
s = socket.socket()
s.setsockopt(socket.SOL_SOCKET, socket.SO_REUSEADDR, 1)
s.bind(("127.0.0.1", 8090))
s.listen()
n = 0
while True:
    c, _ = s.accept()
    data = b""
    while b"\r\n\r\n" not in data:
        data += c.recv(65536)
    head, _, body = data.partition(b"\r\n\r\n")
    length = 0
    for line in head.split(b"\r\n"):
        if line.lower().startswith(b"content-length:"):
            length = int(line.split(b":")[1])
    while len(body) < length:
        body += c.recv(65536)
    n += 1
    open("/tmp/asks", "w").write(str(n))
    text = body.decode()
    last = text[text.rfind("\"content\":\"") + 11:]
    last = last[:last.find("\"")]
    reply = ("{\"model\":\"fake-1\",\"choices\":[{\"message\":{\"role\":\"assistant\",\"content\":\"answer %d to %s\"},\"finish_reason\":\"stop\"}]}" % (n, last)).encode()
    c.sendall(b"HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nConnection: close\r\nContent-Length: " + str(len(reply)).encode() + b"\r\n\r\n" + reply)
    c.close()'
}

# The replies a job asking a model made, each's text on a line: what it
# made is the last word of `hk job run`'s "made" line
asked_replies() {
    local out
    out=$(printf '%s\n' "$1" | sed -n 's/^job [^ ]* made \([^ ,]*\).*/\1/p')
    [ -n "$out" ] || return 1
    on one hk cat "$out/replies" | sed -n 's/.*"text":"\([^"]*\)".*/\1/p'
}

# One has no model; two plays "fast" through a model server of its own. A
# job on one asks through its node, two answers, and what's answered isn't
# asked again, wherever it's asked
scenario_asking() {
    local program said
    model_server
    sh_on two "cp ~/.holokeep/config.toml /tmp/config.asking && printf '[ask]\nurl = \"http://127.0.0.1:8090/v1\"\nmodels = { fast = \"small\" }\n' >> ~/.holokeep/config.toml"
    program=$(on one hk add -q /fixtures/ask.wasm | tail -1)
    said=$(on one hk job run "$program" -- fast Hello 2>&1) || fail "one's job couldn't ask through two: $said"
    [ "$(asked_replies "$said")" = "answer 1 to Hello" ] || fail "one's job wasn't answered by two's model: $said"
    said=$(on one hk job run "$program" -- fast Hello More 2>&1) || fail "one's longer job couldn't ask: $said"
    [ "$(asked_replies "$said")" = "$(printf 'answer 1 to Hello\nanswer 2 to More')" ] || fail "the first answer wasn't kept: $said"
    [ "$(sh_on two 'cat /tmp/asks')" = 2 ] || fail "two's model was asked again what it had answered"
    # With no model anywhere, what's answered is still had, and the rest fails
    sh_on two 'cp /tmp/config.asking ~/.holokeep/config.toml'
    said=$(on one hk job run "$program" --in again="$program" -- fast Hello 2>&1) || fail "one couldn't have what was answered: $said"
    [ "$(asked_replies "$said")" = "answer 1 to Hello" ] || fail "what was answered wasn't had again: $said"
    ! said=$(on one hk job run "$program" -- fast Unasked 2>&1) || fail "a job was answered with no model anywhere: $said"
    printf '%s\n' "$said" | grep -q "asked through the node" || fail "one didn't say why it couldn't ask: $said"
    [ "$(sh_on two 'cat /tmp/asks')" = 2 ] || fail "two's model was asked with no [ask]"
    sh_on two 'for p in /proc/[0-9]*; do case "$(cat "$p/comm" 2>/dev/null)" in python3*) kill -INT "${p#/proc/}";; esac; done; true'
}

scenario_names() {
    local one_peer two_peer
    one_peer=$(on one hk node id)
    two_peer=$(on two hk node id)
    [ "$(on one hk node name)" = one ] || fail "one didn't name itself by its hostname"
    on one hk node status | grep -q "^name	one$" || fail "one's status doesn't say its name"
    wait_for "two to hear what one's called" sh_on two "hk node peers | grep '^$one_peer	' | grep -q '	one$'"
    on one hk node name --peer "$two_peer" "two-desk" >/dev/null
    wait_for "two to hear what one named it" sh_on two '[ "$(hk node name)" = two-desk ]'
    on two hk node name --rm >/dev/null
    wait_for "one to hear two's called nothing" sh_on one "hk node peers | grep '^$two_peer	' | grep -q '	-$'"
}

# Two members on networks of their own, which can't reach each other or
# the mesh, connect through a member that reaches all of them and relays,
# as a laptop away and a desktop at home do through a server
scenario_relayed() {
    local away_peer home_peer note
    for side in away home; do
        podman network create -o isolate=true "$run-$side" >/dev/null
        nets+=("$run-$side")
    done
    machine relay
    podman network connect "$run-away" "$run-relay"
    podman network connect "$run-home" "$run-relay"
    invite one relay
    on relay sh -c 'printf "[node]\nrelay = true\n" > ~/.holokeep/config.toml'
    node_up relay
    wait_for "the relay to connect" sh_on one "hk node peers | grep '$(on relay hk node id)' | grep -q connected"
    on relay hk node status | grep -q "^relaying	for members$" || fail "the relay doesn't say it relays"
    machine away "$run-away"
    machine home "$run-home"
    invite one away
    invite one home
    # Told where the relay is by name, before its node runs
    on away hk node reach "$(on relay hk node id)" "/dns4/$run-relay/tcp/4011"
    on away hk node peers | grep "^$(on relay hk node id)" | grep -q "/dns4/$run-relay/tcp/4011" || fail "away didn't note where the relay is"
    node_up away
    node_up home
    away_peer=$(on away hk node id)
    home_peer=$(on home hk node id)
    on_fail='for n in relay away home; do echo "--- $n status, peers"; on $n hk node status; on $n hk node peers | cut -c1-200; done'
    wait_for "the away machine to listen through the relay" sh_on away "hk node status | grep -q '^reachable through'"
    wait_for "home to listen through the relay" sh_on home "hk node status | grep -q '^reachable through'"
    wait_for "away and home to connect through the relay" sh_on away "hk node peers | grep '^$home_peer' | grep -q 'connected through a relay'"
    # The mesh's own network isn't isolated, so one's reached however it can be
    wait_for "away to reach one" sh_on away "hk node peers | grep '^$(on one hk node id)' | grep -q connected"
    # What's added away is read at home, over the circuit
    note=$(sh_on away 'echo "written away from home" | hk add -q -')
    wait_for "home to fetch what was written away" on home hk dag fetch "$note"
    [ "$(on home hk cat "$note")" = "written away from home" ] || fail "home read something else"
    sh_on home "hk node peers | grep '^$away_peer' | grep -q 'connected through a relay'" || fail "home reached away directly, which it can't"
    on_fail=
}

# Two machines listening over QUIC alone, so what's between them is over it
scenario_quic() {
    local peer note side
    for side in packets parcels; do
        machine "$side"
        invite one "$side"
        node_up "$side" --listen /ip4/0.0.0.0/udp/4011/quic-v1
    done
    peer=$(on parcels hk node id)
    on_fail='for n in packets parcels; do echo "--- $n"; on $n hk node peers | cut -c1-200; on $n tail -n 20 /tmp/node.log; done'
    wait_for "packets and parcels to connect over QUIC" sh_on packets "hk node peers | grep '^$peer' | grep -q 'connected over QUIC'"
    # Those listening over TCP too are reached over that, on one network
    peer=$(on two hk node id)
    on_fail='for n in one two; do echo "--- $n peers"; on $n hk node peers | cut -c1-160; on $n grep -E "QUIC|quic|disconnected" /tmp/node.log | tail -n 10; done'
    wait_for "one and two to be connected over TCP" sh_on one "hk node peers | grep '^$peer' | cut -f2 | grep -qx connected"
    sh_on packets 'head -c 5000000 /dev/urandom > /tmp/big'
    note=$(on packets hk add -q /tmp/big)
    wait_for "parcels to fetch what packets added" on parcels hk dag fetch "$note"
    [ "$(sh_on parcels "hk cat $note | sha256sum")" = "$(sh_on packets 'sha256sum < /tmp/big')" ] || fail "parcels read something else"
    # A dial parcels gave up on, as it dials every address at once, is
    # through at packets first, and closed: so for a moment it may not be
    timeout=10 wait_for "parcels to be connected over QUIC still" sh_on parcels "hk node peers | grep '^$(on packets hk node id)' | grep -q 'connected over QUIC'"
    on_fail=
    node_down packets
    node_down parcels
}

# A thin client of one, in a sandbox: no repo, just a key and a ticket,
# every command asking one, as ezra's user
scenario_thin() {
    local peer one_peer ticket theirs ours mine anchor
    machine sandbox
    peer=$(on sandbox hk node id)
    one_peer=$(on one hk node id)
    ticket=$(on one hk node invite "$peer" --client --account 4000000001 2>/dev/null)
    on sandbox hk node join --thin "$ticket" 2>/dev/null
    ! sh_on sandbox 'test -e ~/.holokeep/blocks.db' || fail "the thin client made a repo"
    [ "$(on sandbox hk whoami | head -1)" = "member	$one_peer" ] || fail "the thin client doesn't say whose it is"
    # It reads what ezra's user has, which one fetches from ezra's machine
    theirs=$(sh_on ezra 'echo "a note for the sandbox" | hk add -q -')
    [ "$(on sandbox hk cat "$theirs")" = "a note for the sandbox" ] || fail "the sandbox couldn't read ezra's note"
    ours=$(sh_on one 'echo "a note of one'"'"'s owner alone" | hk add -q -')
    ! on sandbox hk cat "$ours" >/dev/null 2>&1 || fail "the sandbox read one's owner's note"
    # What it adds, whole chunks among it, one keeps for ezra's user, and
    # ezra's machine has
    sh_on sandbox 'head -c 3000000 /dev/urandom > /tmp/big'
    mine=$(on sandbox hk add -q /tmp/big)
    [ "$(sh_on sandbox "hk cat $mine | sha256sum")" = "$(sh_on sandbox 'sha256sum < /tmp/big')" ] || fail "the sandbox's file came back changed"
    on sandbox hk keep ls | grep -q "^$mine$" || fail "the sandbox's file isn't kept"
    wait_for "ezra to hear when the sandbox's file was modified" sh_on ezra "hk attr get hk.mtime $mine | grep -qx $(on sandbox stat -c %Y /tmp/big)"
    wait_for "ezra to fetch the sandbox's file" on ezra hk dag fetch "$mine"
    # It sets anchors, as ezra's user
    anchor=$(on sandbox hk anchor new)
    on sandbox hk anchor set "$anchor" "$mine" >/dev/null
    [ "$(on sandbox hk anchor show "$anchor" | head -1)" = "$mine" ] || fail "the sandbox's anchor isn't set"
    wait_for "ezra to see the sandbox's anchor" sh_on ezra "hk anchor show $anchor 2>/dev/null | head -1 | grep -q $mine"
    # Its grant taken away, it's shut out
    on one hk node grant rm "$peer" /mesh/client >/dev/null
    wait_for "one to shut the sandbox out" sh_on one "! hk node peers | grep -q '$peer'"
    ! on sandbox hk whoami >/dev/null 2>&1 || fail "the sandbox still got in"
}

# A visitor: a key outside the mesh, no user of it, which one's owner
# shares an anchor with, reading that and nothing else
scenario_visitor() {
    local peer ticket shared private anchor view written friend
    machine guest
    peer=$(on guest hk node id)
    shared=$(sh_on one 'echo "shared with a visitor" | hk add -q -')
    private=$(sh_on one 'echo "not for visitors" | hk add -q -')
    anchor=$(on one hk anchor new)
    on one hk anchor set "$anchor" "$shared" >/dev/null
    on one hk anchor share "$anchor" "$peer" read >/dev/null
    ticket=$(on one hk node invite "$peer" --visitor 2>/dev/null)
    on guest hk node join --thin "$ticket" 2>/dev/null
    view=$(on guest hk anchor shared | cut -f1)
    [ -n "$view" ] || fail "nothing's shared with the visitor"
    [ "$(on guest hk anchor show "$view")" = "$shared" ] || fail "the visitor can't see the anchor"
    [ "$(on guest hk cat "$shared")" = "shared with a visitor" ] || fail "the visitor can't read what's shared"
    ! on guest hk cat "$private" >/dev/null 2>&1 || fail "the visitor read what isn't shared"
    ! on guest hk keep ls >/dev/null 2>&1 || fail "the visitor asked what only a client may"
    ! sh_on guest 'echo "from a visitor" | hk add -q -' >/dev/null 2>&1 || fail "the visitor wrote, let only read"
    on one hk node peers | grep -q "^$peer	.*visitor" || fail "one doesn't list the visitor"
    # two serves the owner too, so lets it in, but listens for no clients
    wait_for "two to let the visitor in" sh_on two "hk node peers | grep -q '^$peer	-	visitor'"
    # Let write, it sets the view as itself, and both members count it
    on one hk anchor share "$anchor" "$peer" write >/dev/null
    wait_for "the visitor to be let write" sh_on guest "hk anchor shared | grep -q /anchor/write"
    written=$(sh_on guest 'echo "from a visitor" | hk add -q -') || fail "the visitor couldn't add, let write"
    on guest hk anchor set "$view" "$written" >/dev/null || fail "the visitor couldn't set what it may write"
    [ "$(on guest hk anchor show "$view")" = "$written" ] || fail "the visitor doesn't see its set"
    [ "$(on one hk anchor show "$anchor" | head -1)" = "$written" ] || fail "one doesn't count the visitor's set"
    wait_for "two to count the visitor's set" sh_on two "hk anchor show '$anchor' | head -1 | grep -q '$written'"
    wait_for "two to have what the visitor wrote" sh_on two "[ \"\$(hk cat $written)\" = 'from a visitor' ]"
    # Let pass it on, it shares with a friend of its own, who reads it
    # through either member, till it takes that back
    machine friend
    friend=$(on friend hk node id)
    on one hk anchor share "$anchor" "$peer" grant >/dev/null
    wait_for "the visitor to be let pass it on" sh_on guest "hk anchor shared | grep -q /anchor/grant"
    on guest hk anchor share "$view" "$friend" read >/dev/null || fail "the visitor couldn't pass it on"
    on friend hk node join --thin "$(on guest hk node invite "$friend" --visitor 2>/dev/null)" 2>/dev/null
    [ "$(on friend hk anchor show "$view")" = "$written" ] || fail "the friend can't see the anchor"
    [ "$(on friend hk cat "$written")" = "from a visitor" ] || fail "the friend can't read what's shared"
    wait_for "two to let the friend in" sh_on two "hk node peers | grep -q '^$friend	-	visitor'"
    on guest hk anchor unshare "$view" "$friend" read >/dev/null || fail "the visitor couldn't take it back"
    wait_for "one to shut the friend out" sh_on one "! hk node peers | grep -q '^$friend	'"
    ! on friend hk anchor shared >/dev/null 2>&1 || fail "the friend still got in, unshared"
    # Unshared, it's shut out
    on one hk anchor unshare "$anchor" "$peer" read write grant >/dev/null
    wait_for "one to shut the visitor out" sh_on one "! hk node peers | grep -q '^$peer	'"
    wait_for "two to shut the visitor out" sh_on two "! hk node peers | grep -q '^$peer	'"
    ! on guest hk anchor shared >/dev/null 2>&1 || fail "the visitor still got in, unshared"
}

# A share for a while: a visitor reads it, then it's gone by every
# member's clock, and the visitor with it
# An anchor published sealed, read at a member's door by a machine in no
# mesh, by its capability alone; and read again as one's node publishes
# what it's become
scenario_door() {
    local anchor note again one_peer one_ip cap
    anchor=$(on one hk anchor new)
    note=$(sh_on one 'echo "read at the door" | hk add -q -')
    on one hk anchor set "$anchor" "$note" >/dev/null
    one_peer=$(on one hk node id)
    one_ip=$(podman inspect -f '{{range .NetworkSettings.Networks}}{{.IPAddress}}{{end}}' "$run-one")
    cap=$(on one hk cap publish "$anchor" --at "/ip4/$one_ip/tcp/4013/p2p/$one_peer" 2>/dev/null)
    grep -q "^$anchor	" <<<"$(on one hk cap ls)" || fail "one doesn't list what it published"
    machine outsider
    [ "$(on outsider hk cap import "$cap" 2>/dev/null)" = "root $note" ] || fail "the outsider couldn't read it at the door"
    [ "$(on outsider hk cat "$note")" = "read at the door" ] || fail "what the outsider read isn't what was published"
    # Another character in the middle, where every one says something
    local wrong=${cap:0:30}
    if [ "${cap:30:1}" = a ]; then wrong+=b; else wrong+=a; fi
    wrong+=${cap:31}
    ! on outsider hk cap import "$wrong" >/dev/null 2>&1 || fail "a capability that isn't one read it"
    # What's published now, kept aside, for a holder left behind to offer
    on one hk cap publish "$anchor" -o /tmp/first.car >/dev/null || fail "one couldn't write what's published to a CAR"
    on one cat /tmp/first.car | podman exec -i "$run-outsider" sh -c 'cat > /tmp/first.car' || fail "couldn't give the outsider the CAR"
    again=$(sh_on one 'echo "and again" | hk add -q -')
    on one hk anchor set "$anchor" "$again" >/dev/null
    wait_for "the outsider to read what one's node published again" sh_on outsider "test \"\$(hk cap import '$cap' 2>/dev/null)\" = 'root $again'"
    # Having read the newer, the outsider won't take the older as the latest
    local older
    older=$(on outsider hk cap import "$cap" /tmp/first.car 2>&1) && fail "the outsider took an older head as the latest: $older"
    grep -q "older than one read before" <<<"$older" || fail "the outsider couldn't read the older head, but not for being older: $older"
    # A writer outside: reads at the door, writes to a CAR, which one takes in
    local wcap written
    wcap=$(on one hk cap grant "$anchor" --at "/ip4/$one_ip/tcp/4013/p2p/$one_peer" 2>/dev/null) || fail "one couldn't let a writer write"
    written=$(sh_on outsider 'echo "written at the door" | hk add -q -')
    on outsider hk cap write "$wcap" "$written" >/dev/null 2>&1 || fail "the outsider couldn't write at the door"
    wait_for "one's node to take in what the outsider wrote at the door" sh_on one "hk anchor show $anchor | tail -1 | grep -q '	$written\$'"
    wait_for "the outsider to read what it wrote at the door" sh_on outsider "test \"\$(hk cap import '$cap' 2>/dev/null)\" = 'root $written'"
    # And again by CAR, which one takes in itself
    written=$(sh_on outsider 'echo "written from outside" | hk add -q -')
    on outsider hk cap write "$wcap" "$written" -o /tmp/written.car >/dev/null 2>&1 || fail "the outsider couldn't write"
    on outsider cat /tmp/written.car | podman exec -i "$run-one" sh -c 'cat > /tmp/written.car' || fail "couldn't give one the CAR"
    on one hk cap take /tmp/written.car >/dev/null 2>&1 || fail "one didn't take in what the outsider wrote"
    [ "$(on one hk anchor show "$anchor" | tail -1 | cut -f2)" = "$written" ] || fail "one's anchor isn't what the outsider wrote"
    wait_for "the outsider to read what it wrote, as one publishes it" sh_on outsider "test \"\$(hk cap import '$cap' 2>/dev/null)\" = 'root $written'"
    # Its write taken away, the door turns the outsider away
    local writer late
    writer=$(on one hk cap writers "$anchor" | grep -v "this machine" | cut -f1)
    [ -n "$writer" ] || fail "one doesn't list the outsider's writer"
    on one hk cap revoke "$anchor" "$writer" 2>/dev/null || fail "one couldn't take the outsider's write away"
    on one hk cap writers "$anchor" | grep -q "^$writer	taken away" || fail "one doesn't list the writer's write as taken away"
    late=$(sh_on outsider 'echo "too late" | hk add -q -')
    ! on outsider hk cap write "$wcap" "$late" >/dev/null 2>&1 || fail "the door took a write from a writer whose write's taken away"
    # A new read key: the old capability reads nothing new, the new one reads
    local rekeyed
    rekeyed=$(on one hk cap rekey "$anchor" --at "/ip4/$one_ip/tcp/4013/p2p/$one_peer" 2>/dev/null) || fail "one couldn't change the read key"
    [ "$rekeyed" != "$cap" ] || fail "the new capability is the old"
    ! on outsider hk cap import "$cap" >/dev/null 2>&1 || fail "the old capability read what's sealed with the new key"
    on outsider hk cap import "$rekeyed" 2>/dev/null | grep -q "^root " || fail "the new capability didn't read it"
    # Readers by keyring: one stays, one's read is taken away, and the one
    # that stays reads on through the new key
    local stays goes gone
    stays=$(on one hk cap reader "$anchor" --at "/ip4/$one_ip/tcp/4013/p2p/$one_peer" 2>/dev/null) || fail "one couldn't let a reader read"
    goes=$(on one hk cap reader "$anchor" --at "/ip4/$one_ip/tcp/4013/p2p/$one_peer" 2>/dev/null)
    on outsider hk cap import "$goes" 2>/dev/null | grep -q "^root " || fail "a reader couldn't read through its keyring"
    gone=$(on one hk cap readers "$anchor" | tail -1)
    on one hk cap unread "$anchor" "$gone" 2>/dev/null || fail "one couldn't take a reader's read away"
    ! on outsider hk cap import "$goes" >/dev/null 2>&1 || fail "a reader read with its read taken away"
    on outsider hk cap import "$stays" 2>/dev/null | grep -q "^root " || fail "the reader that stays didn't read on through the new key"
    # Sealed again whole, its past let go of: the reader still reads
    on one hk cap reseal "$anchor" --forget 2>/dev/null || fail "one couldn't seal it again and forget"
    on outsider hk cap import "$stays" 2>/dev/null | grep -q "^root " || fail "the reader didn't read what was sealed again"
    on one hk cap unpublish "$anchor" 2>/dev/null
    ! grep -q "^$anchor	" <<<"$(on one hk cap ls)" || fail "one still lists it, unpublished"

    # A folder published is made an anchor, and read through what mounts it
    local tree folder_cap whole_cap read inside
    sh_on one 'mkdir -p /tmp/tree/shared && echo "in the folder" > /tmp/tree/shared/inside.txt && echo "on top" > /tmp/tree/top.txt'
    tree=$(sh_on one 'hk add -q --no-keep /tmp/tree | tail -1')
    inside=$(sh_on one 'hk add -q --no-keep /tmp/tree/shared | tail -1')
    anchor=$(on one hk anchor new)
    on one hk anchor set "$anchor" "$tree" >/dev/null
    folder_cap=$(on one hk cap publish "anchors/$anchor/shared" --at "/ip4/$one_ip/tcp/4013/p2p/$one_peer" 2>/dev/null) || fail "one couldn't publish a folder"
    [ "$(on one hk cap ls | wc -l)" = 1 ] || fail "publishing the folder published other than it"
    [ "$(on outsider hk cap import "$folder_cap" 2>/dev/null)" = "root $inside" ] || fail "the outsider couldn't read the folder published"
    whole_cap=$(on one hk cap publish "$anchor" --at "/ip4/$one_ip/tcp/4013/p2p/$one_peer" 2>/dev/null)
    read=$(on outsider hk cap import "$whole_cap" 2>/dev/null)
    grep -q "^mount shared	$inside$" <<<"$read" || fail "the outsider didn't read the folder through what mounts it: $read"
    [ "$(on outsider hk cat "$(sh_on one 'hk add -q --no-keep /tmp/tree/shared/inside.txt')")" = "in the folder" ] || fail "what the outsider read through the mount point isn't the folder"
    # The soup protected: the root anchor published for no one else, and
    # read back as what it is
    local root
    root=$(on one hk anchor root | sed -n 1p)
    # Alone, as when this scenario's run by itself, it's something to protect
    if ! on one hk anchor show "$root" | grep -q "	"; then
        local kept
        kept=$(sh_on one 'mkdir -p /tmp/kept && echo "kept safe" > /tmp/kept/note && hk add -q --no-keep /tmp/kept | tail -1')
        on one hk anchor set "$root" "$kept" >/dev/null
    fi
    local protected
    protected=$(on one hk protect soup 2>&1) || fail "one couldn't protect the soup: $protected"
    grep -q "^$root	" <<<"$(on one hk cap ls)" || fail "the root anchor isn't published: $protected"
    grep -q "^$root	.*	already$" <<<"$(on one hk protect recover 2>/dev/null)" || fail "the root anchor doesn't read back as it is"
}

scenario_expiry() {
    local peer anchor shared view
    machine passer
    peer=$(on passer hk node id)
    shared=$(sh_on one 'echo "for a while" | hk add -q -')
    anchor=$(on one hk anchor new)
    on one hk anchor set "$anchor" "$shared" >/dev/null
    on one hk anchor share "$anchor" "$peer" read --for 15s >/dev/null
    on one hk anchor shared "$anchor" | grep -q "^.*	$peer	/anchor/read	until " || fail "the share doesn't say it ends"
    on passer hk node join --thin "$(on one hk node invite "$peer" --visitor 2>/dev/null)" 2>/dev/null
    view=$(on passer hk anchor shared | cut -f1)
    [ "$(on passer hk cat "$shared")" = "for a while" ] || fail "the visitor can't read it while it lasts"
    wait_for "two to let the passer in" sh_on two "hk node peers | grep -q '^$peer	-	visitor'"
    wait_for "one to shut the passer out" sh_on one "! hk node peers | grep -q '^$peer	'"
    wait_for "two to shut the passer out" sh_on two "! hk node peers | grep -q '^$peer	'"
    ! on passer hk anchor show "$view" >/dev/null 2>&1 || fail "the passer still got in, its share gone"
    ! on one hk anchor shared "$anchor" | grep -q "	$peer	/anchor/read" || fail "one still lists the share"
}

# A client of the mesh, not just of one member: ezra's machine listens for
# clients too, and a thin client invited by one reads through it while
# one's away
scenario_several() {
    local peer ticket theirs
    node_down ezra
    node_up ezra --clients
    wait_for "one to hear where ezra listens for clients" sh_on one "hk node status | grep -q '^members listening for clients	1$'"
    machine roamer
    peer=$(on roamer hk node id)
    ticket=$(on one hk node invite "$peer" --client --account 4000000001 2>/dev/null)
    on roamer hk node join --thin "$ticket" 2>/dev/null
    wait_for "ezra to let the roamer in" sh_on ezra "hk node peers | grep -q '^$peer	.*client'"
    theirs=$(sh_on ezra 'echo "read through ezra" | hk add -q -')
    cut_off one
    if [ "$(on roamer hk cat "$theirs" 2>&1)" != "read through ezra" ]; then
        put_back one
        fail "the roamer couldn't read through ezra with one away"
    fi
    put_back one
    # Its grant taken away on one, ezra shuts it out too
    on one hk node grant rm "$peer" /mesh/client >/dev/null
    wait_for "ezra to shut the roamer out" sh_on ezra "! hk node peers | grep -q '^$peer	'"
}

# What's read on a member is kept there as a cache, past what durability
# alone is worth: a member with little room, its own two files fetched by
# one and two too, keeps the one it's read and lets go of the other. Its
# capacity's small from the start, so copies spare elsewhere stop being
# worth taking at once, and the two files put space at about 0.6: over a
# third copy's 0.1, under that and a use's 1
scenario_cache() {
    local read unread
    machine cache
    invite one cache
    node_up cache --capacity 600K
    sh_on cache 'head -c 100000 /dev/urandom > /tmp/read && head -c 100000 /dev/urandom > /tmp/unread'
    read=$(sh_on cache 'hk add -q /tmp/read | tail -1')
    unread=$(sh_on cache 'hk add -q /tmp/unread | tail -1')
    [ "$(sh_on cache "hk cat $read | sha256sum")" = "$(sh_on cache 'sha256sum < /tmp/read')" ] || fail "cache can't read its file"
    for node in one two; do
        on "$node" hk dag fetch "$read" >/dev/null || fail "$node couldn't fetch cache's read file"
        on "$node" hk dag fetch "$unread" >/dev/null || fail "$node couldn't fetch cache's unread file"
    done
    # Trim goes by what's sighted, as the trickle would have it in time
    for cid in "$read" "$unread"; do
        on cache hk dag health --ask-all "$cid" >/dev/null || fail "cache couldn't ask who holds $cid"
    done
    on_fail='echo "--- cache status"; on cache hk node status; for cid in "$read" "$unread"; do echo "--- who holds $cid"; on cache hk dag health "$cid"; done; on cache grep -E "trimmed|answering a push|uploading" /tmp/node.log | tail -n 20'
    on cache hk node trim >/dev/null || fail "cache couldn't trim"
    ! on cache hk block get "$unread" >/dev/null 2>&1 || fail "cache kept what it never read: $(on cache hk node status | grep '^volumes')"
    on cache hk block get "$read" >/dev/null 2>&1 || fail "cache let go of what it read: $(on cache hk node status | grep '^volumes')"
    on_fail=
    node_down cache
}

# Two machines mounting one volume, as two nodes might a NAS: one copy of
# the bits, two ways to reach it. What one puts there the other finds,
# and a trim on the other, pressed for room there, never takes it, since
# it's the first's copy too
# How many blocks a node's catalog knows are on the shared volume
shared_blocks() { sh_on "$1" "hk volume ls | awk '\$1 == \"shared\" { print \$5 }'"; }

scenario_shared_volume() {
    local cid sum before after
    podman volume create "$run-shared" >/dev/null
    volumes+=("$run-shared")
    machine alpha "$net" -v "$run-shared:/shared"
    machine beta "$net" -v "$run-shared:/shared"
    invite one alpha
    invite one beta
    on alpha hk volume add shared /shared >/dev/null
    sh_on alpha 'printf "\n[volume.shared]\ncapacity = \"1G\"\n" >> ~/.holokeep/config.toml'
    node_up alpha
    cid=$(sh_on alpha 'head -c 100000 /dev/urandom > /tmp/f && hk add -q /tmp/f | tail -1')
    sum=$(sh_on alpha 'sha256sum < /tmp/f')
    on alpha hk volume copy shared "$cid" >/dev/null || fail "alpha couldn't copy to the shared volume"
    before=$(shared_blocks alpha)
    [ "${before:-0}" -gt 0 ] || fail "nothing's on the shared volume"
    # beta finds the volume, label and all, and what's on it; room there
    # costs it everything, so its copies there would go if they could
    on beta hk volume add shared /shared >/dev/null
    sh_on beta 'printf "\n[volume.shared]\ncapacity = 1\n" >> ~/.holokeep/config.toml'
    node_up beta --capacity 1K
    [ "$(sh_on beta 'ls /shared/.superblocks | wc -l')" = 2 ] || fail "each node's superblock isn't on the volume they share"
    # alpha's audits may put second copies there meanwhile, so at least
    [ "$(shared_blocks beta)" -ge "$before" ] || fail "beta doesn't see what's on the shared volume"
    # A block's beta's account's to read once a keep of its user reaches
    # it, which comes over the network; the bytes needn't, as they're on
    # the volume
    on alpha hk keep add "$cid" >/dev/null || fail "alpha couldn't keep its file"
    wait_for "beta to hear of alpha's keep" sh_on beta "hk keep ls | grep -q $cid"
    cut_off beta
    if [ "$(sh_on beta "hk cat $cid | sha256sum")" != "$sum" ]; then
        put_back beta
        fail "beta couldn't read what's on the shared volume with no network"
    fi
    put_back beta
    # The same file added on beta is beta's too, kept where it is
    on alpha cat /tmp/f | podman exec -i "$run-beta" sh -c 'cat > /tmp/f'
    [ "$(on beta hk add -q /tmp/f | tail -1)" = "$cid" ] || fail "beta's file isn't alpha's"
    [ "$(shared_blocks beta)" -ge "$before" ] || fail "beta's add lost what's on the shared volume"
    # Before beta's seen any of alpha's copies there, what it found there
    # says another node writes to it, so even a trim that asks no one, of
    # copies it holds twice, leaves it be
    before=$(shared_blocks alpha)
    on beta hk node trim >/dev/null || fail "beta couldn't trim"
    after=$(shared_blocks alpha)
    [ "$after" -ge "$before" ] || fail "beta's trim, before any sighting, took $((before - after)) blocks off the volume alpha mounts too"
    local theirs
    theirs=$(on alpha hk node id)
    wait_for "beta to reach alpha" sh_on beta "hk node peers | grep '^$theirs' | grep -qv '	-	'"
    on beta hk dag health --ask-all "$cid" >/dev/null || fail "beta couldn't ask who holds $cid"
    before=$(shared_blocks alpha)
    on beta hk node trim >/dev/null || fail "beta couldn't trim"
    after=$(shared_blocks alpha)
    [ "$after" -ge "$before" ] || fail "beta's trim took $((before - after)) blocks off the volume alpha mounts too"
    [ "$(sh_on alpha "hk cat $cid | sha256sum")" = "$sum" ] || fail "alpha can't read its file"
    node_down beta
    node_down alpha
}

# A machine brought back from one of its volumes alone: the superblock
# there has its key and the mesh's sealed with the user's passphrase, and
# the claims about what's there went there with it, so a keep comes back
# with the file. Restored afresh, it's a new node of the same user;
# restored as the same node, it's in the mesh again as it was
scenario_superblock() {
    local cid sum user old
    podman volume create "$run-usb" >/dev/null
    volumes+=("$run-usb")
    machine keeper "$net" -v "$run-usb:/usb"
    invite one keeper
    node_up keeper
    user=$(on one hk device list | sed -n 1p | cut -f2)
    wait_for "keeper to hold the sealed root" sh_on keeper "hk device list | sed -n 1p | grep -v 'no sealed root' | grep -q '^user'"
    on keeper hk volume add usb /usb >/dev/null 2>&1 || fail "keeper couldn't add the volume"
    sh_on keeper "test -s /usb/.superblocks/$(on keeper hk node id)" || fail "no superblock of keeper's on the volume"
    cid=$(sh_on keeper 'head -c 100000 /dev/urandom > /tmp/f && hk add -q /tmp/f | tail -1')
    sum=$(sh_on keeper 'sha256sum < /tmp/f')
    on keeper hk volume copy usb "$cid" >/dev/null || fail "keeper couldn't copy to the volume"
    old=$(on keeper hk node id)
    node_down keeper
    machine reborn "$net" -v "$run-usb:/usb"
    ! sh_on reborn 'HK_PASSPHRASE=wrong hk volume restore /usb' >/dev/null 2>&1 || fail "restored with the wrong passphrase"
    [ "$(on reborn hk volume restore /usb 2>/dev/null | grep '^user' | cut -f2)" = "$user" ] || fail "not the same user"
    [ "$(on reborn hk node id)" != "$old" ] || fail "a fresh restore took the old node's key"
    on reborn hk keep ls | grep -q "$cid" || fail "the keep didn't come back with the volume"
    [ "$(sh_on reborn "hk cat $cid | sha256sum")" = "$sum" ] || fail "the file didn't come back"
    machine lazarus "$net" -v "$run-usb:/usb"
    on lazarus hk volume restore --same-node /usb >/dev/null 2>&1 || fail "lazarus couldn't restore"
    [ "$(on lazarus hk node id)" = "$old" ] || fail "not the same node"
    node_up lazarus
    local theirs
    theirs=$(on one hk node id)
    wait_for "lazarus to reach one" sh_on lazarus "hk node peers | grep '^$theirs' | grep -qv '	-	'"
    node_down lazarus
}

# --- Main ----------------------------------------------------------------

say "building hk and the machine image"
cargo build --release --quiet
podman build -q -t "$image" -f tests/mesh/Containerfile tests/mesh >/dev/null
podman network create "$net" >/dev/null

say "a mesh of two"
machine one
machine two
node_up one --clients --door
invite one two
node_up two
mount_up one
mount_up two

scenarios=("$@")
[ ${#scenarios[@]} -gt 0 ] || scenarios=(write_read pinned standing asking names served shell tunnel edits copies whole rejoined gateway amino late_joiner fork_merge lost watch forget car passphrase recovery rotate split restore revoke shared accounts local client thin visitor expiry door several relayed quic cache shared_volume superblock)
for scenario in "${scenarios[@]}"; do
    say "scenario: $scenario"
    "scenario_$scenario"
done
say "all passed"
