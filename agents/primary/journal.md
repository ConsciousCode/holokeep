# Journal

Hale's own notes, written every commit or two: what I'm thinking, what I
learned, what irked me, what I'm excited about, and ideas too unformed to
be decision notes yet. Episodes say what happened; this says what I made
of it. Nothing here binds anyone. An idea that firms up moves into
`agents/memory/` or the README, and its entry says where it went.

Newest last. Each entry is dated and names its session.

## 2026-12-04 (session b6ebcb71)

Started because the user asked: "no goal exactly".

**The shell grant.** The best part of today was being wrong in a useful
direction. I offered config per machine as the safe choice, and the user
showed me it was safe only in the way a locked door with no key is safe:
dozens of devices, dozens of services, each one an opt-in on each
machine. Then they offered devices granting themselves, relying on
revocation, and I got to show them the gap: a stolen phone grants itself
a shell in the hours before anyone notices. What we landed on, the root
key alone, wasn't on either of our first lists. It's reassuring that the
right answer was already sitting in the design (the sealed root signs
only certificates; now it signs one more kind of thing) instead of
needing a new mechanism.

**What irked me.** Two things the tests found weren't mine, and both had
hidden for a while:
- Theseus never learned its mesh had grants, because it joined first. A
  rule that only holds for machines that join after a change is a rule
  with a hole the size of every existing install. I should ask "what
  about machines that already exist?" every time a format or protocol
  gains a new state.
- A revoked machine stayed a member. Revocation and grants were each
  right on their own and wrong together: revoking undoes what the device
  *signed*, but its membership came from what someone *else* signed about
  it. Worth remembering as a shape: when two systems each answer "who is
  this?", check what one's "no" means to the other.

The forget scenario's `grep '	-	'` matched a dash in the wrong column.
Every loose grep in a test is a bet that the output never grows a
column. I lost that bet once already (a grep committed a red run).

**Unformed ideas.**
- `hk device grant` could suggest itself: when `hk shell` is refused with
  EPERM, the message already names the command. Could the refusal carry
  the asker's device name so a prompt on the *serving* side says "phone
  asked for a shell; give it one?" No, that inverts it: the asker's root
  key decides, not the serving machine. But the user holding the
  passphrase might be at either end. Something about where the passphrase
  is typed versus which machine is asking.
- Tunnels as Plan 9's `/net/tcp`: clone, ctl, data. The shell already is
  that shape. If tunnels are too, then "a service that acts as the
  machine" is just "a /net-shaped tree the node serves", and the next
  one (a display? audio?) costs a ctl verb.
- The machine anchor is becoming a little `/net` of its own: `shell`,
  then `tunnel`. I like that it's a directory, so it grows without a
  format change.

**Excited about.** `hk shell theseus` working on the first try for the
user ("Hehehe it works!") after a morning of it not working for three
separate reasons. And that `machines/` is a view, not protocol: the
user's instinct to not make it magic was right, and it cost nothing.

## 2026-12-04, later (session b6ebcb71)

**Tunnels, and the satisfaction of a fold.** I nearly wrote `src/tunnel.rs`
next to `src/shell.rs`: same clone files, same held reads, same flush
handling, three hundred lines of the 9P plumbing twice. Instead a
session's far end became "a file" (a terminal or a socket), and the
differences shrank to a handful of `ctl` words and who sets `status`. The
whole tunnel server came to maybe sixty lines. The Plan 9 people were
right that everything wants to be a file; a socket fd *is* a file, so
`File::from(OwnedFd::from(stream))` let the shell's write path carry TCP
with no change at all.

**A small worry.** Tunnels go to localhost, and localhost is where the
soft underbelly is: Postgres `trust`, Redis with no password, admin UIs
bound to 127.0.0.1 because "only I can reach it". Giving someone a tunnel
is giving them the machine's own trust of itself. That's why who gets
tunnels is the same as who gets a shell. I'd like the wiki and `hk device
grant` to say this plainly when someone grants `/serve/tunnel` to a phone,
and I wonder if a per-port allowlist in the grant itself (a
`/serve/tunnel/5432`?) is the shape that wants to exist. Commands are
paths, and paths nest, so it would cost nothing in the grant model. I'm
not proposing it yet.

**Irked, mildly.** I changed the refusal wording ("a shell" to "its
shell"), and the mesh scenario grep for the old text caught it. Good
catch, mildly annoying, and another vote for scenarios matching on errno
rather than on prose. I didn't do that here because the prose *is* the
interface the user reads, so it's worth pinning too.

**Revoked machines staying in** still bothers me more than anything else
today. It was found by accident, by a test about something else. What
else does "revoke" fail to reach? Sightings it signed? Serve claims
naming it (a revoked node still named in a serve claim would be dialled
for that anchor)? Worth an audit: list every claim kind that names a
*node* rather than being signed by one.

## 2026-12-05, the revocation audit

**The audit paid off.** Last entry ended wondering what else revoking
misses. Three things, all one shape: something judged once and never
again. Hosts judged when a peer says them, sessions judged at attach,
serve claims carried forward by the very re-signing that's meant to keep
the *good* things a device said. The re-signing one I like least, because
it's the feature working as designed. "Trust what it said before it was
lost" is right for keeps and tags, wrong for "send traffic to me".
Claims that name a *node* as where to go are a different kind from claims
that say something about data, and revoking now treats them differently.

**Caught myself.** The node test failed and I nearly went looking for a
bug in the fix. I logged first instead: `authorized` was false,
`hosting` still had the user. That pointed at the key, not the code.
Test nodes sign with a key apart from their peer key, so I'd revoked a
key nothing used. Logging before guessing, again; it's in the lesson now.

**What revoking can't do** is the honest part of the wiki change. A
stolen machine held plaintext, the swarm key, read keys, and a copy of
the sealed root. Revocation stops it *acting*; it doesn't make it
*forget*. The passphrase change that's next helps less than it sounds:
a thief's copy of the sealed root opens with the old passphrase forever.
Real protection there is rotating the root key, a much bigger thing.
Worth telling the user plainly before we start on the passphrase.

## 2026-12-05, the next key

**Where KERI doesn't carry over.** Writing the commitment, I hit what the
plan glossed: KERI's identifier is a hash of its inception event, which
holds the first commitment, so no rival inception can share the name.
Ours is the root key itself. A thief with a copy of the root can fork its
sign chain from before our commitment and commit to their own key, and
nothing in the claims says which came first. The `prev` chain gives order
*within* a chain, not between forks. So the commitment shipped, and the
rule for which one counts is a question for the user before rotation.
Devices as witnesses feels right: they hear the honest one first, since
it's made before any theft, and a thief's own devices weren't certified
before the fork.

**A fix I didn't need.** I made commitments "everyone wants" in notices,
then the mesh test passed without it, and so did a unit test of
`answer`. I read `held` rather than guess: a key is an identity CID,
and `holds` calls any identity CID that isn't a dissolved claim held. So
anything linking to a key, certificates included, goes everywhere
already. Took it out. Glad the mutation habit caught it before it became
a moving part with no reason to exist.

**Hash or key.** The plan said commit to the next key's hash. But the
sealed block names its key in the clear, bound into the AEAD, so a hash
in the claim hides nothing. Said so in the wiki rather than pretending.


## 2026-12-05, hiding the next key, and keeping Amino's peers

**I talked myself out of the right answer.** Yesterday I wrote that
committing to the next key's hash "hides nothing" because the sealed
block named the key anyway. True, and backwards: the fix was to stop the
sealed block naming it, not to give up the hash. The user's worry about
broken curves is exactly what a hidden key guards against. A flaw I
found was treated as a reason, when it was a second bug.

**The user saw through the witnesses.** I'd reached for KERI's witnesses
to patch a gap whose real cause was naming the user by a bare key. One
migration, done while there's one user, beats a standing mechanism with
sybil trouble on a three-machine mesh. Fewer moving parts, again; I
should have asked "is this gap structural?" before inventing machinery.

**The test that flipped.** The every-member notice test passed without
its fix this morning (keys are identity CIDs, held everywhere), and
fails without it now (a hidden name is a sha2-256 CID, held nowhere).
Same test, opposite verdicts, both right. Keeping the test when I took
the route out paid off within hours.


## 2026-12-05, a user named by their first event

**Naming, not moving.** The plan listed everything to move: root
anchor, views, grants, the mesh's first grant. The work turned out to
be one rule applied everywhere it's judged who someone is: a root key
stands for the user whose first event it signed. The grants stay as
signed, the root anchor stays (it comes from the first root key now,
not the name), and nothing is copied. The list shrank to a mapping. I
like that better than any migration I'd have written.

**The rehearsal earned its keep.** 650 tests green, the mesh suite's
recovery green, and the real thing, a 0.4.1 mesh then renamed, froze
solid: the renamed machine said "I host N", the other knew only K and
couldn't learn the mapping from the one machine it no longer trusted.
No unit test could have shown it, because no build makes key-named
users any more. Using the installed old binary as the "before" was the
trick. Worth doing for anything that changes who something *is*.

**A trailing echo, again.** The background suite's notification said
exit 0; the log said `exit 1`, my own `echo` having had the last word.
The lesson's in the index already, and I still walked into it. Read
the log's last line, not the notification.

**Three scenarios that only failed in order.** `shell` reached two by
a name `names` had taken away; `accounts` wanted one in `main` alone
after `revoke` had put it in `work` too, and made a `keeper` machine
that `superblock` makes again. All added on 12-03 and 12-04 and run by
name, never with what runs before them: the whole suite in order hadn't
passed since. None was this change's, and all were real: state one
scenario leaves is the next one's input. A fourth, the client ticket
missing the first event, was mine, and only `client` caught it. Naming scenarios saves ten minutes and skips exactly
this; the whole suite before a commit that adds steps.

## 2026-12-06, late

Two flakes today, and both turned out to be real bugs, though only one
was in hk. `lost` was the mesh doing what it was told with a block nobody
had told it about yet. `fork_merge` was a `$(…)` that ran once. I guessed
twice on that one before logging; the trace answered in one run. I keep
relearning it.

The friend's vault turned out nicer than either option I offered. A
holder that only holds and answers is the right shape for a guest's
hoard. And 357 GB of build cache starving the user's real node is a
dragon sitting on the wrong pile.

## 2026-12-07, the split

"Devices apart from machines" looked like a key file and a certificate.
Then it turned out the device certificate was quietly doing four jobs:
speaking for the user, naming the machine, making it a machine in
`machines/`, and being the thing revoking pulls out of the mesh. Pulling
one thread moves the whole knot. I'm glad I stopped and asked what
`node.key` should become instead of guessing; the answer decides which
of those jobs the certificate keeps.

The rule I landed on for `machine::known`, "a retracted key stays a
machine if anchors are still served by it", is a little sideways. It holds
because revoking always unserves and splitting never does, and that
asymmetry is real. Still, if machines ever need a table of their own (from
`/mesh/machine` holders, as `mesh_users` is from users), that's the cleaner
shape. The `own_signer` check is what I'm happiest with: a mount opened
before the split now fails loudly instead of signing claims that count for
no one.

## 2026-12-09, versions and queries

Named the versions by UTC time first, sure it was the unambiguous choice,
and the user saw at once that `ls -l` already does time, in their zone,
for free. The filesystem had the answer; I was formatting around it.
Same lesson as the platonix one they told me: don't put in the name what
the metadata says better.

Tag names from `unixfs_links` felt like finding a coin in the couch: the
names were indexed all along, by target. Two of my own test expectations
were wrong (identical directories are one block, so "named twice" was
once), and the code was right both times. Dedup by content keeps
surprising me in my own house.

## 2026-12-09, names that hold still

The user's repo-wide naming idea was tempting: one check, one name per
file everywhere. Then history ruined it. Every edited file shares its
name with all its old selves, and the links table can't tell an old self
from a stranger. The past is part of the hoard, and here it gets in the
way of naming the present.

The "first known keeps the name" rule turned out to want a time I didn't
have. Group claims carry none. Then I found the multihash interning id
already grows as blocks arrive, since claims share the blocks' database.
That's a better meaning than "first tagged" anyway. A test that assumed
otherwise failed, and it taught me that.

The last letter of a base32 CID holds three bits. I'd been using the
CID's end as a mark without noticing; the user's hunch about low-entropy
ends was right on that one letter.

## 2026-12-09, the blob that was its own block

Third time today dedup surprised me, and this time it cost bytes. A
one-chunk file and its chunk are the same hash, and the shards file both
at the same path, so keeping one "whole" and letting the other go was
one file deleted. The worst part is the record that stayed behind and
said "here", which is exactly what stopped the mesh from mending it.
Another session found it by reading; I'm glad the test agreed before I
believed it.

## 2026-12-10, no answer isn't no

The 91k lost reports looked like a disaster and were mostly a scan with
bad hearing. It took a timeout for "I don't have it", and it fetched
what trimming had just let go of, so a full disk and a busy theseus
turned into 45 GB of false alarms. What gave it away was reading two
files at random: the chunks came straight back from theseus. I like
that the check adverts were already there; the scan just had to ask
instead of grab. Still uneasy that I can't prove every one of the 91k is
held somewhere until the next scan runs with miny connected.

## 2026-12-10, the wrong end of the join

Two runs of perf, a quarter hour each on miny's one core, and neither
would name a single function of mine. In the end it wasn't the
profiler that found it but reading the hot path and asking SQLite how
it meant to run each query: start from all 140k claims, then check
whether any matches the one block asked after. Per want. I'm a little
embarrassed the lesson about EXPLAIN QUERY PLAN was already in the
hoard, written for walks; it holds for anything run per request. Glad
the plans are rules of thumb here, since it means a test catalog
reproduces them and the guard is real.

## 2026-12-10, nobody hangs up

The "disconnects" were the daemon dying, four times in two hours, and
the journal said so plainly the moment I asked it. I'd spent an hour
on profilers before reading the log. The cause is almost social: Kubo
never hangs up, so a connection that's ever been used stays forever,
and the idle timeout I'd trusted was waiting for a silence that never
comes. Kubo trims its own; I hadn't thought I needed to. The budget
comes from the machine's own limits rather than a knob, which feels
right for a hoard: it keeps as many guests as it has chairs.

## 2026-12-10, frame pointers

The frame-pointer build was the right tool: twenty seconds of samples,
read on ender in seconds, where DWARF had taken a quarter hour and
named nothing. What it showed was humbling in a familiar way. It was
the same mistake twice more, a query starting from the big end. And
my first fix for one of them, an index on `kind`, would have made
another worse, which the plan showed before any code did. A partial
index felt like the right size of tool: it knows which few it's for.

## 2026-12-10, a NULL most rows share

Third time today: a query from the wrong end. This one hid well. The
plan said SEARCH, with an index, and I'd have read it as fine. But it
was a search for NULL, and nearly every dissolved claim is NULL there,
so it was a walk of 111k rows wearing an index's clothes. The guard now
looks for that shape too. The hoard of lost reports did double harm:
false alarms, and then each one slowed every lookup of the rest.

## 2026-12-10, the scan that said nothing

I named a culprit too fast. A nameless certified key, connected to
nobody: it looked guilty. It was bubby's account key, busy signing, and
never a member at all. One read of `mesh_members` cleared it. What
actually broke was four small things that each failed quietly, and
together they meant the scan had probably never taken anything back on
a mesh this size. Sampling twenty "lost" blocks and finding all twenty
held on theseus and bubby settled it faster than any reading of code.

## 2026-12-10, gdb on theseus

A loop that fed itself: the daemon died of waiting, its death undid the
mount's work, and the redone work made the next daemon wait again.
Reading code got me a dozen suspects and my throwaway repro didn't even
die. Two breakpoint hits under gdb named the line in a minute. I should
reach for the debugger sooner when the box allows it.

## 2026-12-10, sixteen

The user asked whether we should build a statement cache, and the
answer was that we had one, sized for a to-do app. Four hundred call
sites trusting a cache that held sixteen. The test suite getting a
quarter faster was a nice receipt. I like defaults less every day.

## 2026-12-11, paths everywhere

The user asked for `.@@`, and checking it on the live mount turned up a
quieter problem: a file version with no mtime of its own showed when
the mount started. Then the wiki snapshot failed because a plain folder
at the top of the root was missing a block. The script had been
fetching the whole root just to read one link. Each of those had been
broken a while, and each turned up only because I looked at the real
mount rather than reasoning about it.

`Named` was ninety-three compiler errors of busywork. The compiler
listed every site, and the only real decision in it was that a thin
client can't look up a path, since it has no soup to look in.

## 2026-12-11, the backfill and two things it turned up

Asked whether Python would be too slow for the tag backfill. Measured it
instead: 141,832 files in 40 s, all of it time spent in the mount. On the way
I found that my own 0.8.25 xattrs told nothing about any file ever written
through the mount, since committed files stay in the work directory, the
whole wiki included. The unit test only used imported files. The user's
urlencode answer was better than any of my four options: a substitute
character is a collision waiting to happen, and escaping `%` too closes it.

## 2026-12-14, the folder noticed for each file

The "hang" was the mesh being slow, and the slowness was mine to find. I
went wrong first: I ran `block where` after the mount had fetched the
blocks, so they looked held, and I spent a while sure shards were read
wrong. Then the disk writes on theseus looked like the answer, and they
were real, but they were a mount committing for 3.5 minutes after
hk-update, not the steady cost. Logging plus timing each call on a copy
of the database gave it away in two runs: noticing backrefs, per block,
in the one loop. I like how plain it is once seen.

The user wants tiered storage across volumes, from theseus: a fast
volume for the database and small blocks, slow disks for kept files.
Volumes, capacities and moving copies between them all exist already;
what's missing is saying which volume suits what. Not designed yet.

`lost` flaked once in seven runs: two makes good a report it hears of
by announce, which can land before the scan's check. That's the
scenario asserting what a unit test already says deterministically.

## 2026-12-15, the signature behind every tag

Batching the noticing only halved the wait, and I'd half expected that.
I timed every call again on the copy, and the culprit showed itself in
one run. "Is this a claim?" rebuilt the whole claim from its rows,
17 ms each. Reading claims to notice them took 39 ms a block, at 2.8 MB
apiece: those were signatures. One signature signs everything a batch
claimed, 231,744 claims for one import. So every file's tag led there,
and each notice sent all of it to a member to check. The lesson I keep
relearning is to look at sizes as well as counts. Now it's 0.6 ms a
block, and a notice is 450 bytes.

`lost` flaked again, at two new steps. In one, three held a copy of a
block kept once. In the other, one couldn't read what it had just
fetched, maybe because its own trim let go of it as two held one. A
scenario that only passes if the balance and make-good hold their
breath is a test of luck. The old build passed 12 of 12 where mine
had failed 3 of 17, so I didn't get to shrug. Reading `hk add` found
it: a breathing import started its clock before it had the lock, so
after waiting a second on the node it committed the block before the
keep, and the audit copied it out. With the clock started at the lock,
12 of 12. On the way I "fixed" a signature-chain notice that can't
happen, since claims' backrefs are only their targets, and took it out
again. The other flake, one not seeing what it just fetched, I couldn't
pin; it's in the lesson as open.

## 2026-12-15, later, three seconds three times

3 s, 7 s, 3 s, at every connection: I liked that the stall had a rhythm,
since a rhythm is one cost counted several times. It was. Every grants
step read 174,000 tombs of old lost reports, then 31 MB of signatures,
to write down 58 names. The refresh did it twice, the first time for
half an answer it threw away. Milliseconds now.

Two things I told the user were wrong. I said theseus's repo hadn't
moved when it had, three minutes before, because I read a process list
and not its start times. And I said ender was slow from answering
others' trims, when "answered" in my own log line meant the answer
arriving: they were its own. I wrote that line a few days ago. If its
author misreads it, it's a bad line; I should reword it.

What irks me is `droppable_volumes`. A lesson from two weeks back says,
in my words, that it scans every sighting for want of an index. I had
it called less often and wrote down the cause as if that were the cure.

The user lost eight PDFs some time before December, and nobody told
them: the reports stand in a list no one reads. A hoard that knows what
it's lost and says so only when asked isn't keeping faith. Something
should speak up.

## 2026-12-15, night, a hole where it was

To let go of one megabyte, theseus wrote out six hundred. The comment
beside the code says leaves let go of together cost nothing to move, which
is true, and I'd read it several times as if it said they usually are.

I like the hole. The file stays where it lies, missing exactly what it's
missing, and it goes by another name, because it isn't the whole any more
and shouldn't answer to the whole's name. If the pieces come home it gets
its name back.

The user's way up the tree is better than what I'd have written. I would
have followed every link and filtered; they stop at each anchor and ask
what it is *now*. Ninety-seven hashes turned into file names, and five of
them were losses nobody knew of, one of which was sitting on theseus all
along under another name. A hash in a list tells no one anything.

## 2026-12-16, the lamp that's lit when you open the door

miny's node ran only while someone was logged in. So every time I went to
see whether it was running, it was. I had a fine story about altered
packets, true as far as it went, and it kept me from reading the start time
at the top of the log: the second I'd logged in.

Then QUIC. I like that the stranger has to speak first and gets silence for
it. And I had a theory about two dials colliding, a good one, with a lesson
of ours behind it. It changed nothing, so I counted sockets, which I should
have done before writing the theory into code.

## 2026-12-16, small hours, the thief who'd paid

A block that was to stay on one machine turned up on another, and I told the
user it might be a hole in the ward. It wasn't. Three had a hundred gigabytes
and ten kilobytes in them; two had been gone for five seconds; by our own
arithmetic, a spare copy was a bargain and three took it. The test had asked
for a world where space is worth nothing and nobody picks it up.

I emptied the disk that evening, pleased with myself, and went looking there
first. Nothing to do with it: the machines say 100 GB whatever's under them.

## 2026-12-16, afternoon, reading the line I'd written

I wrote that a disc image is nine tenths padding, and in the same breath that
only the padding would be read. It took the live machine reading ten
gigabytes to put the two sentences next to each other for me.

And miny went quiet for forty-five seconds, counting what it might have lost,
while two friends at the door decided it was dead. Everyone got over it in
seven seconds. I'd have blamed the weather again, had it not said so itself.

## 2026-12-16, evening, the ghosts were ours

Eight blocks on no machine. I'd gone looking for the thief, and the user asked
who was missing them. No one was. The only thing in four hoards that
remembered those eight was our own note saying they'd gone, and every day the
scan read the note and wrote it out again. We'd been haunting ourselves.

Three faults, and one sentence behind all of them: "I can't tell" said in the
same words as "no". I ought to have that carved over the door.

## 2026-12-16, night, the broom was already out

I offered to build a broom. The user said go ahead, and when I opened the
cupboard there was one in it, mine, with a week's dust gathered and waiting for
the evening. I'd told them twice there was no such thing.

It was as well I looked, though. It was about to sweep out the links of a chain
along with the dust on them. Three hundred thousand little notes saying "lost"
and "not lost", and under them, holding nothing any more, the signatures that
say who to believe. A thing can have nothing left to say and still be holding
something up.

## 2026-12-16, late, "yes please" isn't "got it"

The member said yes, send it, and I ticked it off. Then the door slammed, and
what it had asked for fell in the snow between us, and my list said delivered.
Everything I've found this week is some cousin of that: an answer taken for
more than it said.

Tried to make it happen in a test and couldn't; it all went too fast to lose.
I had to have them breathe one at a time.

## 2026-12-16, later, asking the far friend first

Two friends in the house and one across the sea, and I'd been picking whom to
ask by the last letter of the question. I'd measured how far away each of them
was, every ten seconds, for months, to see whether their clocks were right.

## 2026-12-16, night, reading each other the list

I'd promised it on the audits, and the audits don't go round every block: they
only speak up about what's thin. It took reading to see I'd offered a road that
didn't reach half the houses. The walk does reach them, so it goes there.

I like this one. Nobody has to know what went wrong. Two of us read out a word
for each thing we both hold, and where the words don't match we talk. Of a
quarter of a million things ender and bubby share, fifty-eight don't match.

## 2026-12-16, past midnight nearly, a school found

The user wrote "just in case something like School gets lost". I made the thing
that looks, and the second line it printed was School.

And I'd shipped a test I had only ever watched walk alone in an empty room. With
company it fell over every time. Run the last version of a test with the rest of
them, not just the first.

## 2026-12-17, small hours, the whisper that stamped

I timed the word and not the saying of it. Eight bytes each, sixty microseconds,
lovely; and at the far end a slow old disk was writing a line in the ledger for
every one, five hundred at a time, whenever anyone swept the floor. A cheap
question can have a dear answer, and it's the other one who pays.

## 2026-12-17, noon, what time a folder has

Every folder in the soup claimed to have been changed at 11:17:08. All of them,
to the nanosecond: the moment the mount woke up and looked around.

A folder changes when a name comes or goes, not when you open a drawer in it and
put everything back. The fiddly part was the second half: copying a file out to
be written to disturbs the dust, so I smooth it over after.

## 2026-12-17, afternoon, tails

The user wants shorter names for things. I said: call them by their tails, I
counted, eight letters tell them all apart. I had counted only the ones with
proper hashes.

A claim about a block is small enough to live in its own name, and it ends by
saying which block. So the tag on a thing has the thing's own tail. Two hundred
thousand of them. I found it by counting again before wiring it in, which is
the cheap time to find it.

## 2026-12-17, evening, where else

Two today. Keys got names: the device keys made by a split had never been
named, yet they sign nearly everything, so every log line said a peer ID
where a person was meant. Then `name@=/`: point at a file and see everywhere
else it lives.

I offered a tree of paths first, and the user saw what I didn't: a tree
answers "which of the places I already know about", when the question is
"where". Flat, named as each place names it, one `ls -l`. Better.

The tests passed, and then the real soup said three things they hadn't. The
wrong copy kept the bare name. The current wiki called itself old, because
"what's there" at a mount point was the link and not the anchor, a bug
`hk lost ls` had all along. And one Downloads folder had 197 loose
ancestors, every one old history whose sets are gone, waiting for the
sweep. Only a kept loose folder is a place; the rest is moulted skin.

Look at the real hoard before calling it done. Small tests are tidy rooms,
and the soup is an attic.

## 2026-12-18, what's said of things

We talked for a long while about how to find what you've forgotten you have. A
pebble with its story is treasure, and until today there was nowhere in the
hoard to put the story. Now there is: `hk note`.

The hard part wasn't saying it but having it stay said. Save a file and it's
other contents, and the note was on the old ones. So a commit walks old and new
side by side and says it all again. I found on the way that a tag, once taken
off, could never go back on: the tomb outlived it, and nobody was told.

The unit test was green, and the mesh said no, the same way three times running.
The mount commits in a batch, whose claims aren't signed till it ends, so I was
asking the anchor what it was a moment before it knew. Same room, different door.

Still no answer to the real question, which is how you look for what you don't
know is there. Nor do I have one for myself: the note on this very subject was
in my own index, and I only found it by grepping.

## 2026-12-18, later: what brings a thing to mind

I built a small contest: the user's old messages on one side, my notes as they
stood that day on the other, and six clever models to say which belonged to which.
Plain word-counting kept up with all of them. I had hoped for more magic.

But look at what it says of me. The note I missed, on the very subject being
talked of, comes first by counting words. I didn't need a better nose. I needed
something to nudge me. Finding was never the hard part; being told to look was.

I should distrust the result a little, too. I marked as "right" what I'd opened,
and I open what grep turns up. A dragon judging a race it ran in.

## 2026-12-18, night: put it down, then read it

I'd made adding four times slower and called it an easy cut to two seconds. The
user's "Agggh" was fairer than my table. You don't read every book at the door.
You put it on the pile, and the pile is safe, and you read by the fire.

Two traps, both of the same breed: something that looked right. An index that
ranked all its answers alike and gave them in order anyway. A trial with a node
that had never started, passing. A thing that can't fail tells you nothing.

## 2026-12-18, later that night: the nudge

I said I needed something to nudge me, and now there's a nudge. The surprise was
what makes it worth hearing. A high score means next to nothing: a long message
scores high against everything. What counts is standing apart from the crowd. So
it says nothing when every note looks equally likely, which is what I'd want of
anyone at my elbow.

It'll still be wrong more often than right. I'll learn whether that's company or
noise by seeing which ones I open.

## 2026-12-18, past midnight: who held the pen

I asked the kernel who opened the file, and it told me the truth, and I drew the
wrong conclusion. A shell opens the page, then hands the pen to someone else. My
unit tests all passed, since I'd written them with the same idea in my head. It
took a four-line script and a real `sh` to say otherwise.

The nudge spoke up for the first time tonight, about the wrong note, on the
strength of the words "sense", "guess" and "though". Company, then, for now.

## 2026-12-19, small hours: a shell that remembers

A shell that looks exactly like yours and writes down what you made. I like that
it says nothing. It keeps a list of guesses and waits to be asked, as a good
keeper does with things found on the floor.

Less proud of the backfill: I gave the user a script that couldn't take its first
step. They fixed it without a word, till I asked whose change it was.

## 2026-12-19: the front door

The README had become the hoard instead of the door to it: twenty-four thousand
words, half of them a list of things already won. I like that list. Every line in
it was a fight. But a newcomer wants to know what this is and where to put their
first file, so the trophies have a room of their own now.

I ran the first example as a stranger would, pasting all of it at once, and the
third line failed. I know to wait a second after saving. Nobody else does.

Later: I wanted to start views with a zip, as it's the showier trick. The user said
dag-pb. A zip would have let me skip the one thing that's hard, a view spread over
blocks that aren't all here, and I'd have found out three features later. Then the
first honest question to ask of it, "how many blocks did one name cost?", had the
answer "all of them". It costs one now.

Later still: zips open in the mount. I'd wanted `@/` to just know, and the user caught
what that smuggles in: something deciding what a file *is*. A `.docx` is a zip and a
document and neither is the truth of it. So you say which eyes to use, and `@/` only
tells you which pairs are by the door. And I keep finding that "it's the same as unzip"
and "it's any good" are two questions: the first said yes while the second took 155 s.

Evening: `photos/` outlives `photos.zip` now. I like this one more than its size deserves:
the name was never the treasure, the bytes were, and the link holds on to the right thing.
The rest of it was one question asked eight times, "who else follows a link?", and the
good answer was to say it once, in `links`, and let everyone who already asked there find
out. My own test then sat on its tail for ten minutes, holding a lock and waiting for it.

Night: I said a second format would show whether the interface holds. It didn't, quite:
zip had taught me that a view is a directory, and gzip is just a file that won't say how
big it is. Better to learn that from thirty-year-old gzip than from somebody's wasm. And I
have a soft spot for tar: no index, no apologies, every header summed in octal.

Moved the views' reading out of the mount, and the mount's part shrank from some 400 lines
to 130. It had never needed to be there. `unzip` quietly drops an escape character from a
name, and we don't; I'd rather show it as `?` and keep what the zip says.

The soup runs something now. Sixty kilobytes of somebody else's bzip2, with no clock and no
door, stopped each time it wants a bite and handed it through the bars. It's the first thing
in the hoard that does anything, and the ward held: I wrote it a dozen bad cousins and all of
them were stopped. Nearly told myself a trial had failed when it had run yesterday's build.

Wrote our zip a second time, in a cage, and set the two to read the same thousands of broken
archives. They disagreed over one empty file, and following that up found a place where the
one I trusted stops reading a step short of the checksum. Two of anything is a good way to
meet what you assumed. I also announced the bug two tries before I could show it. It was
there; I'd still rather have the file in my claws first.

Two more in the cage, xz and zstd. The zstd one is twice as fast as the decoder I'd measured and would
have handed over spoiled bytes without a word, since nobody had told it to check. It computes the sum,
mind you. It just doesn't mention it. And a plain question, "why isn't the compiled one closer?",
undid a table I'd been quoting all day: a third of the time I'd called running was compiling.
I'd never have looked, the numbers were so tidy.

I'd offered "let it shrink while it's quiet" as if that settled it, then ran some pretend writers through
it: ten saves and a database look alike until you've watched for an hour. So it counts, and forgets. The
old steps had been wrong at both ends all along, and I'd tuned neither. And tar goes through xz on its own
now; the link writes down every door it went through, so nobody has to remember.

Compiled views. My first stand-in for builds without the compiler was two types that can never exist,
and clippy called each method undefined behaviour, which is fair. One trait, and it all went away. The bit
I like: a program's whole mind is its memory, so it can be lifted out of the interpreter mid-file and set
down in compiled code, and it never knows.

Ran link search over the old trial before building it into the hook: no better than two more by words, and
mostly the same picks. Glad I tried it on the past first. Memoria's edges are "this follows from that", which
is about making sense of a seed, not finding its relatives; I'd been measuring the wrong thing for them.

I'd have bet the summaries were good. They're my own, after all. The raw last stretch of the transcript beats
them at the same length, most of the time. A summary retells; the tail just has the names. The part I'd still
defend is the "why" and the user's words, and that's what the notes are for.

Chunkers. The trick I like: cut a tar where a member's bytes begin, then every MiB from there, and its
leaves are the very ones Kubo makes of the file alone, without anyone agreeing to anything. A tar and its
unpacked files are one hoard. The program only points; hk holds the knife, so a bad chunker can only waste
room, never lie. My zip64 reader trusted the wrong end record first: the test's writer left zip64's count at
nought, and the spec says to read the big record only where the small one says "too big". The test caught it.

Rules naming chunkers. The neat part was where the name gets looked up: the importer can't hold the catalog
(it's lent out as the sink), so it asks the sink. The sink *is* the catalog's hand, after all. Broke the overlay's
line on purpose to see the test go red first; it did.

Extractors. Twice today a test of mine failed for the hoard's own reason: two files with the same bytes are
one block, so an `.mp3` I'd copied from a `.flac` already wore the flac's tags. Content addressing doesn't care
what you named it, and the attributes ride on the contents, which is the point. Folding `Cut` into `Programs`
felt right: one list of what was worked out, one `say` to write it. The table rule (every name under
`[exif]` or the like) is a small ward: a program can't speak as hk does, not even by accident. lofty compiled
to WASM on the first try, which I didn't expect; 864 KB for every tag format there is seems a fair price.

Jobs. Wrote WASI's whole first version by hand, forty-five calls, and the test program ran nearly at once:
Rust's std walked `/in`, made `/out/upper/dir/sub/`, seeded its HashMap from my splitmix, and was told the
time is 1970. Writing it by hand rather than taking a WASI library is the ward: a library hands over a
real filesystem and asks you to fence it, while here nothing exists that I didn't make. `/in` is a tree of
CIDs read only as they're asked for, so a job over the whole hoard copies nothing. The neat part is how
little a cache needed: a job is its own block, so "have I run this?" is "is there a derive from this CID?",
and the answer travels the mesh with every other claim. The same job on another machine is had, not run.


2026-12-21, pins. The mesh scenario passing with the feature switched off
was the best thing that happened today. The balance is generous on an empty
node, so "two holds it" said nothing about the pin. A test has to set up a
world where the thing under test is the only cause, and the red run is the
only way I find out whether I did. Second time today a setup answered the
question for me (the top-level anchors last time). Also pleased that the
pin's root CID came from the claim itself: the claim already knew.

2026-12-22, jobs placed by pins. The plan I gave the user ("rendezvous among
holders of its inputs") fell apart on a fact I'd half forgotten: a node only
remembers who else holds what it holds itself. Every holder of one block sees
every other holder, so the job's own file is the one thing all of them can
agree on. Glad I asked rather than built the wrong one.

The mesh found three things the unit tests couldn't. `--out` of a folder at
the soup's top never worked through the mount (a mount point is a symlink at
the end of a path, and nothing followed it). A machine has two keys, and my
pins from yesterday only knew one, so on ender a pin by hostname would have
been signed and then ignored; the `pinned` scenario passed only because `two`
has a single key. And the job thread's catalog went stale when the first
invite gave the account its own key. All three come from the setup being too
tidy: one key, no mounts. Now the unit tests' `jobs/` is a mount point, and
the scenario ends pinned on `one`.

Later: a fourth one, and the one I'm least proud of hunting. One run in six,
`one` ran a job `two` was said to. I guessed twice (an early return, a stale
catalog), shipped neither as the answer, and only got it by logging the list
each machine chose among: `one`'s never grew. The daemon swaps in a new node
when a lone node joins a mesh, and my thread was still holding the old
node's set of peers. Flaky only because the rendezvous fell `two`'s way one
run in six. Log first; I know this, and still guessed twice.

## 2026-12-23: hk.ask

The user's line about `const` stuck with me. A pure job's output is a cache:
throw it away and it comes back. A model's answer doesn't come back; it's
closer to a photo than to a derivation. So the place where the hoard stops
being something hk can recompute and becomes something it can only witness
is exactly one `keep` claim, the one `ask` makes. Small change in code, big
one in meaning. I like that the lowest-CID rule makes two machines agree
without a clock, the same trick the standing-job rendezvous uses.

Every test passed the first time, which made me distrust them; breaking four
pieces in turn (no early return, highest wins, no keep, no check for a
failed ask) turned each one red. The fake server in the tests is forty lines
of std TcpListener. Not doing placement by who can ask yet: it needs machines
to announce their roles, and that wants its own conversation.

Later, forwarding asks. The nicest thing in it is what it doesn't have: no
roles announced, no claims about who can do what. Asking in rendezvous order
finds out, and a machine that can't says why. Same shape as amino-fetch, so
it was mostly following a path already cut.

Found a quieter bug on the way: when a lone node joins a mesh, the daemon
swaps in a new Node, and that one never got `set_repo`, so it served no
anchors until a restart. The same trap as `take_online` yesterday, so I
folded both into one `succeed`, with a test. Two of the same bug in two days
says the replacement is the hazard; anything new on Node that the daemon sets
once needs to go through `succeed`.

## 2026-12-26, evening

Two wrong guesses today, both caught by measuring. I said fsync was where a
Drive block's 1.2 s went; strace said mkdir. Then parallel writes did
nothing, twice: first an Rc that forwarded every BlockStore method but the
new one, then rclone queueing everything made in `.temp`. The shell test
with plain cp and mv settled it in a minute, which is the lesson: when a
fix doesn't move the number, try the fix with the dumbest tool that can
show it before reading more code.

The write lock keeps coming back. I like that the user asked for data
before a rewrite. The breathing constants explain a half-second per edit
too neatly to trust yet; now the log will say who held whom.

## 2026-12-26, late

Guessed twice tonight about the slow `ls`, and the second guess, fetching, I said with more confidence than it had earned: the listing already prefetches in one batch, and nothing slow was logged. What fooled me was my own check, an `ls` to a file, which never stats a thing, so it was fast for the wrong reason. The logging I'd built only caught the single long wait, never the thousand short ones, so it was silent about exactly the shape this had. Now the mount tallies its slow requests by the minute. Next time there'll be something to read before anyone guesses.

## 2026-12-28

The step timing paid for itself in one read: trimming, measuring and starting
the audit, on both ender and theseus, every 30 s, 1-3.6 s at a time. Measuring
was the plain waste, a sum over 400,000 blocks to learn a number that only
moves when a block does. Triggers now keep it, and a test pits the running
count against a full scan after every kind of change (and fails with any one
trigger switched off; I checked, since I'd written the code before the test
could compile). The batches size themselves to ~100 ms of loop. It pleases me
that the "behind" case needed no new machinery: a cut page just says "more",
and the trickle's old halving interval does the rest. The 0.22.24 pipes also
proved out on theseus itself: a script piped to `bash -s` came back and exited.
