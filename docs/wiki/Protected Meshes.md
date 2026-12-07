A **protected mesh** is a group of friends who store your data for you in
encrypted form, so that you replicate each other's data. It's separate from your
private mesh (your own trusted machines; see [[Mesh]]). None of your private claims
are sent to it, and the people holding your data learn how much you store, but not
what it is.

## Vaults

Each account has a **vault**: an internal account with its own ed25519 key and a
32-byte secret (stored in `accounts/<uid>.secret`, with permissions mode 0600).
`hk protect add <cid>` encrypts a DAG (a graph of linked blocks) into the vault.

The encryption keys are derived separately for each block, using HMAC-SHA256 (a
keyed hash) with the vault's secret as the key:

```
derive(label, data) = HMAC-SHA256(secret, label || 0x00 || data)
```

For a block whose unencrypted (plaintext) CID, in binary form, is `p`:

| Label | Use |
|---|---|
| `"key"`, `p` | the XChaCha20-Poly1305 encryption key |
| `"nonce"`, `p` | the first 24 bytes are the nonce |
| `"bat"`, `p` | the block access token (BAT; see [[#Block access tokens]]) |
| `"manifest"`, empty | the key for the encrypted parts of manifests |

Within one vault, a given block therefore always encrypts to the same result. This
means that pushing it again changes nothing, and duplicates are stored once. But no
one without the secret can predict the result. So no one can confirm that a vault
holds a file they know, which the technique of convergent encryption would allow.

## Encrypted block format

An encrypted block is stored as a **raw** block with a sha2-256 hash. Its layout
follows that used by Peergos (an encrypted peer-to-peer file system):

```
offset 0   8 bytes   magic "hkbats\x00\x01"
offset 8   3 bytes   0x81 0x58 0x20   (dag-cbor: a list of one 32-byte string)
offset 11  32 bytes  the BAT
offset 43  …         XChaCha20-Poly1305 ciphertext, with the 43-byte header as associated data
```

(*Associated data* is data that the cipher authenticates but doesn't encrypt.)

## Manifests

A vault keeps a **manifest**, a record of what it has encrypted, as a dag-cbor map:

| Key        | Value                                                                                                                                                                      |
| ---------- | -------------------------------------------------------------------------------------------------------------------------------------------------------------------------- |
| `manifest` | the string `"holokeep-vault-1"`                                                                                                                                            |
| `blocks`   | plain links to the encrypted blocks, at most 1024, so that a holder can keep all of them with a single keep                                                                |
| `next`     | plain links to further manifests (omitted if there are none)                                                                                                               |
| `sealed`   | a random 24-byte nonce, followed by the XChaCha20-Poly1305 encryption of the dag-cbor value `{plain: [CID bytes…], root: CID bytes}` under the `"manifest"` key, with associated data `"holokeep-vault-1"` |
| `bats`     | a list holding one token: `derive("bat", sealed)`                                                                                                                          |

`plain` lists the plaintext CID of each entry in `blocks`, in the same order. The
`root` in the first manifest is the CID of the DAG's root.

A holder learns how many blocks there are and their sizes, but nothing about their
content or how they link to each other. `hk protect restore <manifest>` fetches
whatever is missing through the vault's meshes, decrypts it, checks every block
against its CID, and keeps the root.

## Holding for a friend

`hk node invite <peer> --mesh <name> --protected --device <vault> --quota <size>`
adds your friend's vault as an internal account on your machine. The user of that
account is the vault's key, which your friend obtains on their side with
`hk protect id`. Your daemon (background node process) for that mesh only hears
about, stores and serves that vault's encrypted blocks, manifests and keeps, and it
accepts no more than the quota. `hk node status` totals the space used.

To your node the vault is opaque blobs: it keeps what the vault's keeps name until
they're let go of, answers whether it has a block, and serves it, but never audits
the vault's blocks or sends copies anywhere. How many copies the vault's data has is
for your friend's machines to see to, which send copies where they're short. What a
writer writes at your door (see [[Capabilities#Writes through a door]]) your node keeps until your
friend's machines fetch it: the vault's node there, each time it tends (every 10 s),
fetches what a writer's head that counts names and isn't there yet, a level of the
sealed tree at a time, as only the level above says what's below.

To hold data for each other, each of you invites the other. Each direction is a
separate mesh.

## Recovery from the passphrase

The first time you run `hk protect add`, the vault stores a sealed copy of itself,
encrypted with the user's passphrase (`what: "vault"`, which seals the vault's key
and secret; see [[Keys and Users]]), along with the user's sealed root key.

If you lose everything, you ask a friend for a new protected invite on a new
machine. The invite carries those sealed blocks and the manifests. Joining with
the invite and your passphrase restores the vault and the user, whose root key then
certifies the new machine. `hk protect restore` brings the data back.

## Protecting the soup

`hk protect add` copies one DAG into the vault as it is at that moment.
`hk protect soup`, in contrast, protects your whole soup continuously:

- It publishes the root anchor, and every anchor mounted within it, as *sealed
  anchors* (see [[Capabilities]]). No capability (a key granting access) is handed
  out, so only your account can read them.
- The vault keeps what's published, so friends holding the vault hold it too.
- The node publishes again as the anchors change, encrypting only what has changed.
- It also seals the vault with your passphrase, if `hk protect add` hasn't done so
  already.

Data published this way differs from a protected DAG: it keeps its history as heads
(current versions), it follows mount points, and it's read using keys passed down
the tree. What a holder learns is the same: how many blocks there are and how big
they are (with their sizes padded), but not how they link or what's in them.

To recover, first recover the vault with your passphrase (see
[[#Recovery from the passphrase]]), then run `hk protect recover`. It fetches
everything the vault keeps through its protected meshes. Then it reads back every
anchor the vault publishes, as the anchor's owner, using read keys derived from the
vault secret. It merges each anchor's heads and puts its tree into the repo. If an
anchor has no value here, it's set to the recovered one. If it has a different
value here, it's left alone, and the command says so. The command prints each
anchor, its value, and one of `set`, `already` or
`otherwise here: left be`.

So your passphrase and a friend are enough to bring back the soup itself, not just
DAGs that you protected one at a time.

## Block access tokens

A **block access token** (BAT) lets someone ask for a block by proving that they
know the block's token:

```
proof = HMAC-SHA256(bat, CID bytes || 0x00 || asker peer ID || 0x00 || u64_be(at))
```

A proof is valid only for that block and that asker, within 300 seconds either side
of the time `at`. It's checked in constant time. Nothing requests proofs yet: only
members can connect to a mesh, so sharing beyond the mesh awaits a way for
non-members to get in.

Source: `src/vault.rs`, `src/cap.rs` (`recover`), `src/main.rs`.
