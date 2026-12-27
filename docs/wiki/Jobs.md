A *job* is a WASM program run over files it's handed, once. What it makes is kept,
and asking for the same job again gives back what it made the first time, without
running it again. Jobs are where hk's programs go past [[Views]] and the
[[Importing#Extractors: what a file says of itself|extractors]], which only read
one file: a job reads several, and makes files of its own.

```
hk job run <program> [--in <name>=<path|cid>]... [-- <args>...]
```

The program is found by its name in the soup's `jobs/` (`jobs/<name>.wasm`), by a
path of the soup, or by its CID. Each `--in` puts what it names at `/in/<name>`: a
file as a file, a directory as all that's in it. A path given alone goes by its own
name (`--in ~/soup/notes` is `/in/notes`).

## What a job may do

The program is built for WASI, the WebAssembly system interface, in its first
version (Rust's `wasm32-wasip1` target): an ordinary program, using files, its
arguments and printing, as any other would. What it can reach is only this:

| | |
|---|---|
| `/in` | What it's handed, read only. Nothing in it can be written, made, renamed or removed. Blocks are read as the program reads them, by CID, so nothing's copied first. |
| `/out` | A directory of its own, empty to start with. What's there once it's done is what it made, a directory. |
| Standard output and error | Shown as it runs, and kept. Standard input is empty. |
| Arguments | What follows `--`, after a name of `job`. |
| Environment | None. |
| The clock | Always the epoch (1970-01-01), and a sleep is over at once. |
| Randomness | The same bytes each time the same job is run, worked out from the job. |
| Network | None. |
| A model | Asked through `hk.ask`, where the machine says one may be (since 0.21.0; see [[#Asking a model]]). |

So a job's output depends on nothing but the job: the same program, arguments and
inputs make the same files, on any machine, every time. That's what lets one be run
once and had after. A model's answers fit this too: each is kept the first time it's
given, and is the answer from then on.

## The blocks

A job is a dag-cbor block naming all it depends on:

```
{wasi: <program>, args: [<arg>, ...], in: {<name>: <cid>, ...}}
```

What it made is a second block:

```
{job: <job>, out: <directory>, stdout: <file>, stderr: <file>, exit: <code>}
```

with `trap: <why>` in place of `exit` if the program went wrong (as a WASM trap,
such as a panic). It's said to have been made from the job by a `derive` claim
(see [[Claims]]) with `by: "job"`, signed as any other. That claim is how a job is
found to have been run: `hk job run` looks for it first, and if it's there, shows
what the job printed then and gives its `out` again. A job that ended badly is kept
the same way, since running it again would end the same.

A program that can't be run at all (not WASM, no `_start`, or wanting a call hk
doesn't give) isn't kept: nothing's said, so a later hk that can run it will. Nor
is a run in which something in `/in` couldn't be read, as a block that isn't here
and couldn't be fetched (since 0.22.3): that's the machine's doing, not the job's, so
it's run again later. Before, the program was told there was no such file, and
what it did then was kept as the job's answer.

## Standing jobs

A *standing job* is run again whenever what it reads changes (since 0.18.11). Its
program and inputs may be anchors, or paths in them, read as they are now, and it may
name an anchor to put what it makes in. It stands in the soup, as a file in `jobs/`
(since 0.20.0):

```
hk job add <soup>/jobs/<name>.job <program> [--in <name>=<path|cid>]... [--every <while>] [--each <name>=<path|cid>] [--out <anchor>] [-- <args>...]
hk job ls                # the soup's standing jobs, which machine runs each, and what each is now
rm <soup>/jobs/<name>.job                   # stop one
hk keep add --on <machine> <soup>/jobs/<name>.job   # have it run there
```

A path of the soup is kept as the anchor it's in and the path within it, so it's
whatever's there each time it's looked at; a CID stays that CID, unless it's an
anchor's. A folder that's a mount point, as one made at the soup's top is, is kept
as its anchor, and mount points on a path are followed as the mount does (until
0.20.0 they weren't, so `--out` of such a folder was refused). A program named by its name alone is `jobs/<name>.wasm` at the soup's top,
so putting a new one there runs its standing jobs again. `--out` must be an anchor (a
directory at the soup's top is one) that the job doesn't read, or it would make
itself run for ever.

The node looks at each standing job every two seconds. What its program and inputs
are now makes a [[#The blocks|job]]; if that's been run, it's had, and if not, it's
run. If it ended well, the `--out` anchor is set to what it made, unless it's that
already. Nothing's remembered from one look to the next but to save work: each works
out what's so and makes it so. So a change from anywhere is had at the next look: saved through
the mount, set by `hk anchor set`, or arriving from another machine. While an anchor
it reads is nothing yet, or a path in one isn't there, it waits. What goes wrong is
said in the node's log once, until it's something else.

### Its folder

Beside each job's file, the mount shows `jobs/<name>/` (since 0.22.19), worked out
from the file each time it's looked at, so what a job reads and makes is found by
what it's for, mounted anywhere else or not:

| | |
|---|---|
| `program` | The program, if it's an anchor or a block (not one named by its name alone, which is `jobs/<name>.wasm` beside it). |
| `in/<name>` | Each input, and the folder `--each` runs it on each file of: the anchor, or what's at the path in it. `--every`'s time isn't shown. |
| `out` | The anchor `--out` names. |

What's in it is the anchors themselves, so a file saved in `jobs/tag-movies/out/` is
saved in that anchor, and a folder made at the soup's top for `--out` can be taken
away with `rmdir` (which takes away only the mount point) while it stays reachable
here. The folder itself is read-only, and shown only where nothing real in `jobs/`
has that name. It's the mount's alone: `hk fs` commands don't know it.

### Which machine runs it

Every machine of the account sees the soup's `jobs/`, and each works out which of them
runs each job, by the job's name, as every other that knows the same does:

- **Pinned** (see [[Replication and Retention#Pins]]): of the machines its file's
  pinned on, the online one ranking first. A job pinned on one machine is run there,
  and nowhere while that's away. Pinned on several, they share their jobs out.
- **Not pinned**: of the machines holding a copy of its file, the online one ranking
  first. Each machine knows who else holds the blocks it holds, so the holders all
  agree, and the job's file is always somewhere.

Ranking is by *rendezvous*: each machine's ranked by a hash of the job's name and its
key, and the highest wins, so jobs spread over the machines evenly, and one leaving
moves only its own jobs. "Online" is connected to this machine. While machines
disagree for a moment, as one's just connected, two may both run a job; it makes the
same either way, as a job makes the same of the same, and one that's been run
anywhere is had, not run again, once its result's arrived.

The machine running it fetches what it reads that it doesn't hold, through its node,
as it's read. So a job over a big folder is best pinned on a machine that holds the
folder, which a pin on the folder makes so. The node says in its log which machine
runs each job, and of which it chose (`standing job walk is run here, of 12D3…,
12D3…`), and again whenever those change.

### Every while

`--every 1h` (or `30m`, `1d`: a number and `s`, `m`, `h` or `d`) runs it each hour too
(since 0.18.12). It's given `/in/time`, a file holding when the hour it's in began, in
seconds since 1970: so each hour's is a new job, and run, while within the hour it's
the same, and had. The whiles are counted from 1970 in UTC, so `--every 1d` is run
just after midnight UTC. A while missed, as the node was off, isn't made up for: it's
run for the while it is when it's next looked at. The job's clock is still 0, so what
it makes still depends on what it's given alone.

### On each file

`--each <name>=<folder>` runs it on each file in a folder, and in folders in that
(since 0.18.12): one job a file, given the file as `/in/<name>`, and its path in the
folder after whatever else it's asked (`sub/b.txt`). Each file's job is had once it's
been run, so it's the files that arrive or change that are run, wherever they came
from: saved through the mount, imported by `hk watch`, or arriving from another
machine. `--out` is set to a folder like the one read, holding for each file a
directory by its name of what its job made (`sub/b.txt/counts`). A file whose job
failed, or made nothing, is left out, and so is a folder left empty.

A file whose job couldn't be run at all, as when a model it asks can't be, is left
out too, and said with its path, while the rest go on (since 0.22.2). It's tried
again after a minute, then after twice as long each time, up to a day, for as long as
the node runs. Before, one such file stopped the whole folder at every look, so
`--out` was never set.

**What a job says of a file** (since 0.22.4). What a file's job made may say
something of the file too, and the machine running it says that of the file, as
claims, so it's there under every name the file has, and `hk find` finds it:

- **`attrs.toml`**: each value an attribute of the file (see [[Claims#Attributes]]),
  named `hk.`, the standing job's name and its own: `summary = "…"` from the job
  `tag-movies` is `hk.tag-movies.summary`. Values are as an extractor gives them
  (see [[Importing#Extractors: what a file says of itself]]).
- **`tags`**: a tag a line, each given to the file. A file first tagged so is
  tagged `unreviewed` too, so `tags/unreviewed/` lists what's yet to be looked
  over, and `rm` of one there takes `unreviewed` away (see [[Mount#Tags and queries]]). While it's there, tags the job gives in place of others (as when its guide
  changes) take theirs, and a tag someone's taken away isn't given back; once
  `unreviewed` is taken away, the file's tags are left as they are. Which tags the
  job gave is said as `job.<name>.tags`, so a tag the file had before is never
  taken away. That isn't `hk.`, so it goes with the tags to the file's new
  contents when it's saved, and an edited file that's been looked over isn't
  `unreviewed` again.

A look spends at most 30 seconds running one standing job's files, then sets `--out`
to what's been made so far and lets the others have their turn: a folder of thousands
is worked through a while at a time, with what's done showing as it goes. A folder
the same as at the last look, and all of whose files' jobs have been run, isn't
walked again, but that's remembered only while the node runs.

### As terms

As in a functional language, a standing job is a term with variables in it,
`+ a b`; what it is at a given moment is a job, `+ 1 2`, which is worked out once;
and what that made is its value, `3`.

A standing job is a block shaped as a job is, but whose `wasi` and `in` may be
anchors, or `{anchor, path}`, and with an `out` anchor:

```
{wasi: <program>, args: [...], in: {<name>: <cid> | {anchor, path} | {every: <seconds>}},
 each: {<name>: <cid> | {anchor, path}}, out: <anchor>}
```

Its file in `jobs/` holds that in dag-json, as `hk job add` writes it, so it can be
read, and changed by hand; one that won't read as a standing job is said by `hk job
ls`, and not run. The file is kept as anything in the soup is, history and all, but
what a CID in it names isn't kept by that (see [[Replication and Retention]]). What a
job made is kept while an anchor has it, as `--out` does.

Until 0.20.0, a machine's standing jobs were its own, in `<repo>/standing/`, and ran
only there; those aren't read any more. A pin does that now.

## Asking a model

A job asks a model through two calls hk gives it, imported from the module `hk`,
without any network of its own (since 0.21.0). The machine running the job holds
the network and any key; the program sees neither.

| Call | What it does |
|---|---|
| `ask(request, len, len_at) -> errno` | Asks the request, JSON of `len` bytes at `request`, and puts the reply's length at `len_at`. |
| `answer(buf, len) -> errno` | Copies the reply, JSON, into `buf`, which must hold all of it. |

In Rust:

```rust
#[link(wasm_import_module = "hk")]
unsafe extern "C" {
    fn ask(request: *const u8, len: usize, len_at: *mut usize) -> u32;
    fn answer(buf: *mut u8, len: usize) -> u32;
}
```

The request is the stateless part of an [Open Responses](https://openresponses.org)
request (OpenAI's Responses API, made a neutral spec), plus a nonce:

```json
{"model": "fast", "instructions": "Be brief.",
 "input": [{"role": "user", "content": "Hello"}],
 "temperature": 0.7, "top_p": 1, "max_output_tokens": 200, "seed": 7,
 "nonce": "2"}
```

- `model` is a role, not a model: each machine's config says which model plays it
  there (see [[Configuration#Asking a model]]).
- `input` is words, taken as a user's message, or a list of messages, each a `role`
  (`system`, `developer`, `user` or `assistant`) and its `content`, as words or a
  list of parts that are each `text`. `instructions` come first, as a system message.
- `nonce` is never sent to the model. A different one makes a different question, so
  it's how a job asks again.
- Anything else, such as tools, `store` or `previous_response_id`, is refused. A
  request that can't be read returns `INVAL` (28), with why on standard error.

The reply is `{"text": ..., "model": ..., "answer": <cid>}`: what the model said, the
model that answered, and the answer's block.

The machine sends it as OpenAI's chat completions, which nearly every server and
provider speaks: Ollama, llama.cpp, vLLM, LM Studio, OpenRouter, a LiteLLM proxy.
The whole conversation is sent each time.

### What's kept

Each message is a dag-cbor block, `{role, content, prev: <message before>}`, so a
conversation up to a message is that message's CID, and what two conversations
begin with is kept once. The question is a block linking to its last message:

```
{model: <role>, last: <message>, temperature, top_p, max_output_tokens, seed, nonce}
```

with only what was said. Its CID covers the whole conversation through the links.
The answer is another block:

```
{asked: <question>, text, model, fingerprint, finish, node, at}
```

`model`, `fingerprint` (the reply's `system_fingerprint`) and `finish` are what the
reply said of itself, `node` is the machine that asked, and `at` is when, in seconds
since the epoch. None of them is part of the question.

The first answer to a question is the answer from then on, at any temperature:
asked again, by this job or any other, on any machine, it's given back without asking
the model. Temperature 0 isn't enough to give the same answer twice, as servers
batch requests together and the batch changes the arithmetic, so an answer is the
same because it's kept. A `derive` claim (`by: "ask"`) says the answer is the
question's, and a `keep` holds it. Unlike what a job makes, which could be worked
out again, an answer can't, so it's kept as an added file is, not left for
collection.

Should two machines answer the same question before hearing of each other, the
answer with the lowest CID is the one, on every machine; the other stays as what was
said.

### Asked through another machine

A machine with no model for the role, or no `[ask]` at all, asks through its node
instead (since 0.22.0). The user's other machines that are connected are asked in
turn, over `/holokeep/ask-model/1.0.0` (see [[Mesh#Protocols]]), until one answers:

- The order is by rendezvous on the question's CID, so the same question goes to
  the same machine first wherever it's asked, and two machines seldom answer one
  question twice.
- A machine answers with the answer's block: one it has kept, or one its own model
  gives now. It never asks on in turn. One that can't says why, and the next is
  asked.
- The answer is kept on the machine that asked as if it had asked the model itself,
  with a `derive` and a `keep` of its own, once it's checked to be an answer to the
  question. Its `node` says which machine's model answered.
- Which roles a machine plays is never announced: its config may change at any time,
  and asking is how it's found out.

Only machines hosting the same user ask or answer, so a conversation goes no further
than the user's own machines before it reaches a model. A job's placement doesn't
change: a standing job still runs where its file is pinned or held, and only the ask
travels.

A model that can't be asked anywhere (no machine plays the role, the server is
unreachable or refusing, or no node is running to ask through) stops the program,
and nothing it made is kept, so the job runs again later. A standing job is tried
again at each look, and every answer it was given before is kept, so only the ask
that failed is asked again. The error says why each machine couldn't answer.

## Compiled

A job's program is compiled to the machine's own code before it's run (since
0.18.10), by wasmtime, as [[Views]] are once they've run a while: a
job is long enough that compiling is soon paid for. What it's compiled to is kept in
the user's cache, `~/.cache/holokeep/jobs`, by the program's CID and the engine's
version, settings and CPU, and only what this user compiled on this machine is ever
loaded. So a program is compiled once a machine, however many jobs run it. Built
without the `compile` feature, or on a CPU wasmtime can't compile for, it's
interpreted, which makes the same files, only slower.

Unlike a view, a job isn't counted as it runs: it's stopped as any process is.

## Writing one

Any language that builds for `wasm32-wasip1` will do. In Rust,
`cargo build --release --target wasm32-wasip1` (after
`rustup target add wasm32-wasip1`) builds one, and `std::fs` reads `/in` and writes
`/out` as it would any directory. `scripts/build-views.sh` builds those in the
repository's `jobs/` and `tests/jobs/`.

The repository's `jobs/tag` is one to use: run on each note of a folder, it asks a
model for a line saying what the note is about and a few tags, and leaves
`summary.md` (the line, then the tags as `#tags`), `answer` (the answer's CID), and
`attrs.toml` and `tags`, which a standing job says of the note: the line as
`hk.<job>.summary`, and the tags (see [[#On each file]]). Copy `jobs/tag.wasm`
to the soup's `jobs/`, make the folder it's to fill, and once that's committed:

```
mkdir ~/soup/movie-tags
hk job add ~/soup/jobs/tag-movies.job tag --each note="$HOME/soup/personal/Movies" \
    --out ~/soup/movie-tags -- fast
```

Only `.md` and `.txt` files are tagged, the first 16 KiB of each, at temperature 0,
with up to 1,000 tokens for the answer: a model that thinks before it answers spends
some of them thinking, and one given too few runs out before it says anything, which
the error says as `having stopped: length`.

`--in guide=<note>` guides it: what the note says is added to what the model's asked,
so one folder's summaries and tags can be steered without building the job again,
and changing the guide asks again of every note. For films, say:

```
Each note is a film. Say what happens in it in one sentence, as a blurb would,
without spoilers. Tags are its genres, themes, mood, setting and era: never
"movie" or "film", nor its title, year or anyone's name.
```

A note that's only a title and an IMDb number gives a model little to go on, so the
repository's `jobs/imdb` puts more beside it. Given IMDb's datasets (the
`.tsv.gz` files of <https://datasets.imdbws.com>, free for personal use: about
1.4 GB, 7 GB unpacked) as `/in/imdb` and a folder of notes as `/in/notes`, it copies
each note naming its film by a line `imdb: <id>` with the film's title, year,
runtime, genres, directors, writers, cast and rating at its top, as front matter,
and any other note as it is. It reads the tables a row at a time, keeping only the
rows of the notes' films: about a minute and a half for all of them, run again only
when a note or the datasets change. Standing jobs are run one at a time, so the
machine's others wait meanwhile, and it's best pinned where the datasets are, as
any job over a big folder is. Given `--in facts=<folder>`, `tag` asks about the
facts at a note's path in place of the note, so what it says is still said of
the note:

```
mkdir ~/soup/movie-facts
hk job add ~/soup/jobs/movie-facts.job imdb --in imdb=$HOME/soup/Data/imdb \
    --in notes=$HOME/soup/personal/Movies --out ~/soup/movie-facts
hk job add ~/soup/jobs/tag-movies.job tag --each note=$HOME/soup/personal/Movies \
    --in facts=$HOME/soup/movie-facts --in guide=$HOME/soup/jobs/tag-movies.md \
    --out ~/soup/movie-tags -- fast
```

The datasets needn't be in the soup's folders: added on one machine at one copy
(`hk add --copies 1`) and pinned there, with the job pinned there too, they're
never copied anywhere else, and `--in imdb=<cid>` names them.

What's said of a program's files has every time as the epoch, and the order a
directory's listed in is by name, so neither varies from one run to the next.

## Still to come

Jobs kept running, to be attached to from any machine. A job whose real work is a
model, long conversations with one machine's local model say, would be quicker run
where the model is; for now, pinning its file there does that. The request may grow
past words (images,
tool calls, reasoning) as Open Responses has them, and a node might keep the
server's response IDs to chain requests rather than send the whole conversation.

Source: `src/job.rs`, `src/job/ask.rs`, `src/net/node/ask_model.rs`, `src/job/wasi.rs`, `src/job/wasi/fd.rs`, `src/job/wasi/paths.rs`, `src/job/interpreted.rs`, `src/job/compiled.rs`, `src/job/standing.rs`, `src/fs/viewed.rs` (`job_named`), `tests/jobs/`, `jobs/`.
