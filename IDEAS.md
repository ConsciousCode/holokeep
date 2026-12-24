QoL features:
- Demote anchors to CIDs, "archiving"
- Query unrooted anchors (just in case something like School gets lost)
- Query "trash" (stuff that might be subject to gc)
- Expose claims in xattr

- OrbitDB integration
  - Likely just a NodeJS wrapper proxying holokeep as an IPFS node
  - Potential to model alternative stores with this?
- Trustless gateway support
- Opaque inner block representations
  - eg internally a structure representing edits to a file where CIDs can point into the structure to share common data that can't be represented by blobs and unixfs
- Auto-importing with some kind of adapter
  - "Consume the universe", some kind of archive of mutable clearnet data
    - Make it trivial to import the clearnet into holokeep as an archival system, to eventually shift the center of gravity into it
    - A first test case: a mounted 9P server bridging to Wikipedia, recording each response along with provenance metadata (film plots for `jobs/tag`, say)
  - Connect it to RSS, ATproto, ActivityPub, APIs, on a timer, 
- Dedicated filesystem for holokeep's particular needs
  - ie you give it a raw disk and it stores data that way rather than through sharding on a host filesystem

- A well-known root anchor
  - Every user's root anchor one anchor with a well-known nonce, each user's root being their view of it, so applications can name and index "the root", or other well-known anchors ("inbox", "settings"), without knowing whose
  - Sound now views are per owner and sets say whose view they're for; needs a migration (a set carrying each user's current root, stored `/anchors/<old-root>` links), and rethinking the device-to-user change on making a mesh

- Servers mounted on anchors, Plan 9 style (distant)
  - A service provides part of the namespace live rather than as stored blocks: a machine's shell (SSH into any machine of the mesh through the soup), web 1/2 infrastructure, gateways to other systems
  - Likely connects as a remote client, acting as a user and seeing what they may
  - A step towards the mesh as one abstracted machine of machines: the lain cluster, then the "planetary filesystem"

TODO:
- Flood underreplicated blocks on peer join, intuitively the fluid finding its level

Shell and execution (2026-12-19; speculative, none of it soon; yours unless marked "Hale"):
- WASM programs in the soup, compiled ahead of time once and cached, since the binary is its CID: never recompiled till evicted
  - Kept as a `derive`, or the same bookkeeping outside the soup
  - Hale: key it by the engine's version, its settings and the CPU too, and only load what this machine compiled (see `agents/memory/decisions/wasm-compiled-once.md`)
  - Hale: WASI hands a program its files, so a `derive` from a WASM run is known, not guessed. With no clock, network or randomness, the run itself can be cached, not only the compiling
- A shell with nontraditional cwd semantics
  - Hale: cwd as a tag query, a set of files, or a directory as it was at some time, which stays still while you work in it
- Exposing and walking raw IPLD, maybe by custom commands and primitives
- A process/job model better suited to this, like Plan 9's `cpu`
  - Hale: a job as a block: command, input CIDs, outputs. It can then be run again when stale, skipped when already done, or sent to whichever machine has the inputs
  - Hale: jobs outlive the terminal, and any of your machines can attach to one
- Attaching to the filesystem views of soup processes
  - Hale: `machines/<name>/jobs/<n>/`: what a job sees, has open and has made
- Hale: try a command over a fork of the soup: see what it would change, then keep it or drop it
- Hale: run a command able to open only the files named for it (Landlock, no root needed), which would also settle the config-file problem for `derive`
- An editor made for holokeep (way down the line), its undo tree held explicitly in IPLD

Immediate options (12/20/26):
- Biggest recent addition was wasm compilation and views
  - Views for more than file or directory shapes, ADL?
  - Jobs (prerequisite for ACTs in memoria cognitive architecture)
  - Importing (wasm modules)
- Bittorrent bridging (lots of lost Video files 6 months ago without realizing - also wasm?)
- Gdrive store to use the 5 TB of free storage I just got
- Explicit memory blocks? Unsure what Hale was thinking of in particular
- Double-check how well sqlite databases operate within the soup
- Mount machine roots (as 9P servers?) `machines/<name>/root/`