# Commands

What `hk` does, a line each. `hk help <command>` says the rest, and is right
where the two differ. The repo is `~/.holokeep` unless `--repo` or
`HOLOKEEP_REPO` says otherwise.

```sh
hk add <path> [--no-keep]          # store it, printing CIDs like `ipfs add -r`, and keep it
hk add -n <path>                   # only print CIDs, like `ipfs add --only-hash`
hk add --nocopy <path>             # keep contents in place, like Kubo's filestore
hk add -s tar|zip|fastcdc <path>   # cut where a chunker in the soup's chunkers/ says, and by size between
hk watch add|ls|rm <path>          # import in place and again as it changes, on an anchor
hk overlay ls|rm <anchor>          # the mount's work directories, and letting one go
hk cat <cid>                       # a file's contents
hk get <cid> -o <path>             # a file, directory or symlink
hk mount [--read-only] <dir>       # the soup, anchors writable, until interrupted
hk block get <cid>                 # a block's bytes
hk refs [--back] <cid>             # a block's links, or what links to it
hk tag add <name>[,<name>] <cid>... # tag blocks, with a Group claim each
hk tag ls <cid>                    # a block's tags
hk tag find <name>                 # the blocks with a tag
hk note <path> <text> [--from <url>]  # say something of a file or folder
hk attr ls|get|set|rm ...          # what's said of it, and anything else to say, as extended attributes
hk extract <name> <path>...       # what an extractor (exif, audio) reads in files, said of them as attributes
hk derive add <made> <from>... [--by <how>]  # say what it was made from
hk derive run [--by <how>] <command>...      # run it, and say what each file it wrote was made from
hk derive ls [<path>] [--stale]   # what's made from what, or only what's out of date
hk job run <program> [--in <name>=<path|cid>]... [-- <args>...]  # run a WASI program over what it's given, once; had again after
hk job add <soup>/jobs/<name>.job <program> [--in <name>=<path|cid>]... [--every <while>] [--each <name>=<path|cid>] [--out <anchor>] [-- <args>...]  # a job standing in the soup, run again whenever what it reads changes, each while, or on each file of a folder, by the machine it's pinned on or one holding it; rm the file to stop it
hk job ls                          # the soup's standing jobs, which machine runs each, and what each is now
hk find <word>...                  # what's in the soup, by names, notes, tags and text
hk keep add|rm <cid>...            # keep blocks and what they link to, or stop
hk keep add --on <machine> <cid>...  # pin: that machine holds a copy, within its capacity
hk anchor new                      # an empty identity to hang claims on
hk anchor set <anchor> <cid>       # say what an anchor is now
hk anchor rm <anchor>              # let go of it: tomb its sets, and what only it holds goes
hk anchor show <anchor>            # what it is, and its history
hk view <view> <file> <name>       # what's in a file, as a directory (or file), kept though the file goes: zip, tar, gzip, or a program of the soup's views/
hk fs ls <path>                    # the names in a directory, or in a view of a file (photos.zip@zip)
hk fs log <path>                   # each version of what's at a path, as the mount shows it
hk fs ln [--anchor|--snapshot] <from> <to>  # another name for what's at a path, a directory too, from anywhere: as it is now, an anchor (or with --anchor, a folder made one) live, unless --snapshot
hk serve add <anchor> <service>    # answer an anchor live from this node's [[serve]] service
hk shell                           # your shell here, keeping what its commands make from what
hk derive seen [<path>] [--sign|--forget]   # what they were seen to make, to say so or not
hk shell <machine> [command]       # a shell on a machine (or a shell's anchor or soup path), as you there
hk tunnel <machine> <port> [--here <port>]  # a port of a machine's own, reached from 127.0.0.1 here
hk anchor root                     # this account's root anchor, the top of hk mount
hk keep ls                         # what's kept, and what's pinned where
hk tag rm <name> <cid>...          # untag blocks, with tombs
hk dag get [--as unixfs] <cid> [path]   # what a block says, or what's at a path from it, as dag-json
hk dag export <cid> -o <file.car>  # a DAG as a CARv1, like `ipfs dag export`
hk dag export <anchor> --claims --history -o <file.car>  # all of it: claims, anchors followed, every version here
hk dag export <anchor> --claims --sealed-root -o <file.car>  # and the root key, to restore with its passphrase
hk device restore                  # be the user again, from a sealed root key imported here
hk dag import <file.car>...        # CARv1 or v2 files, like `ipfs dag import`
hk repo stat                       # blocks per volume and form, and each database's bytes and free bytes
hk repo compact --dry-run          # what compacting would give back; prints volume, before, after, outcome
hk repo compact                    # give databases' free pages back to the filesystem
hk volume add <name> <path>        # keep copies on another drive, attached whenever it's there
hk volume add --sqlite <name> <file.db>  # ...as a database, holding structure as rows
hk volume ls                       # volumes known, attached or not
hk volume risk add <name> <risk>   # say what volumes fail together: a house, a person
hk volume risk ls                  # every volume's risks, found or said
hk volume copy <name> [cid...]     # copy DAGs, or everything, to a volume wherever it is
hk node id                         # this node's peer id, to be invited by
hk node invite <peer-id>           # let a machine into the mesh, certifying it as a device, with
                                    # the user's passphrase (the first makes the user); prints a secret ticket
hk node join <ticket>              # join a mesh, and become a device of its user
hk protect add <cid>               # encrypt a DAG into this account's vault, which friends hold; prints its manifest
hk protect restore <manifest>      # fetch, decrypt and keep a protected DAG
hk node meshes                     # the meshes this node is in, and whose each is (any node command takes --mesh)
hk whoami                          # the account this acts for: uid, device key, user
hk account ls                      # every account here: what it is, keys, meshes, keeps, space
hk account as [<user>]             # who a mesh user acts as on this machine, and why
hk device list                     # the user's root key, and each device, certified or revoked, if forked, and what it's given
hk device grant /serve/shell <device>...  # give devices a shell on your machines, with the passphrase (--rm takes it)
hk device log <peer-id>            # a device's chain of signs: CID, the one before, when, how many claims
hk device revoke <peer-id> [--until <sign-cid>|<secs>]  # revoke a device, with the passphrase; what it
                                    # signed up to that sign still counts (HK_PASSPHRASE, if set, is the passphrase)
hk device passphrase               # change the passphrase; the old one opens nothing once the others hear
hk device recovery [--check]       # name a user made before 0.5.0 by a first event, committing the root to the
                                    # key to succeed it under a recovery code printed once; --check says whether
                                    # a code opens it (users made now get theirs at the first invite)
hk node run [--listen <addr>] [--copies n]  # run in the mesh (default /ip4/0.0.0.0/tcp/4011),
                                    # trickling copies to members until it takes n failures to lose each
hk node peers                      # members, and which are connected
hk node status                     # connected members, blocks, the trickle's pace, free space, bytes sent and received by peer
hk node version                    # whether the daemon and mounts run this build, or want restarting
hk node trim                       # let go now of every copy here the mesh can spare
hk node collect                    # condemn what nothing keeps, and let go of what's due
hk node audit [--copies n]         # have the running node audit every block now
hk dag fetch <cid>                 # fetch what isn't here of a DAG from the mesh
```
