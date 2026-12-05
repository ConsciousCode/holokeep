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
