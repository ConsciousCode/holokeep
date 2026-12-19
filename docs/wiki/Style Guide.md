This page says how the pages of this wiki are written. People mostly read
the wiki in Obsidian, straight from `~/soup/wiki`, so Obsidian's
conventions come first.

## What belongs here

- **Reference, not rationale.** A page says what Holokeep does, precisely
  enough that someone could reimplement it or interoperate with it: its
  formats, encodings, algorithms and constants. The reasons behind the
  design belong in the repository's `docs/design.md`. A page can link to it, or give a
  reason in one sentence.
- **What exists.** Describe what the code does now. Mark anything planned
  plainly as "not yet implemented", or list it under a heading that says
  so. Never describe a plan as if it worked.
- **One topic per page.** If several pages link to a section, or a section
  grows longer than a screen or two, it probably deserves a page of its
  own.

## Pages

- **Titles are file names.** Use Title Case with spaces, keeping short
  words (and, of, the) in lower case: `Anchors and Names.md`. Obsidian
  shows the file name as the title, so a page has no `#` heading of its
  own.
- Use `##` for sections and `###` for subsections, and go no deeper.
- [[Data Soup]] is the index. List every page there with a one-line
  summary, and add new terms to its vocabulary tables.
- A page that describes code ends with a `Source:` line naming the files
  the page was checked against, so it can be checked again when those
  files change.
- Front matter may have `aliases` where a page has another obvious name
  (`aliases: [CIDs]`). Nothing else goes in front matter yet.

## Links

- Link between pages with wiki links: `[[Claims]]`, `[[Mesh#Protocols]]`,
  or with different link text, `[[Claims|a keep]]`.
- Link a concept the first time a page mentions it, not every time.
- Links to places outside the wiki are ordinary Markdown links.
- Write a path in the Holokeep repository as code, not as a link:
  `src/claim.rs`.

## Precision

- **Show formats as tables or layouts.** Describe the fields of a map with
  a table of key, type and meaning. Show a byte layout as a code block
  with offsets. Say which encoding applies: canonical dag-cbor for blocks
  and tickets, serde CBOR for messages sent over the network.
- **Give exact constants.** Write sizes, limits and intervals with their
  units (1 MiB, 64 KiB, 300 s, 2G). Quote byte strings with escapes
  (`"hkbats\x00\x01"`), and write literal bytes in hex (`0x81 0x58 0x20`).
- **Use real examples.** A CID in an example is either one that was
  actually computed, or is elided (`bafybei…`). Never make one up.
- Write each formula once, in a code block, in plain notation
  (`sha256(a || b)`, `u32_be(x)`, `[0..16]` for a range of bytes).

## Wording

- **Write for someone reading the page for the first time**, who doesn't
  know the project yet. Aim for text that's understood on the first pass,
  not for the fewest words.
- Define a term before using it, or link to where it's defined. Do the
  same before using a shorthand for something.
- Give each sentence an explicit subject and verb. When a sentence nests
  one relationship inside another, split it into several sentences.
- Keep the words that connect ideas ("because", "so", "which means"),
  even though removing them would be shorter.
- Use plain English, present tense and active voice: "the node fetches",
  not "blocks will be fetched".
- Use the vocabulary on [[Data Soup]] consistently. A *block* is not a
  file, a *node* is not a device, and *dissolved* and *precipitated* mean
  exactly what's defined there.
- Write code identifiers, commands, protocol names, table names and field
  names in backticks: `hk mount`, `/holokeep/blocks/1.0.0`,
  `claim_targets`.
- Call things what the code calls them. When the code's name is odd, use
  it and explain it once, rather than inventing a second name.

## Keeping it current

A change to a format, protocol or constant isn't finished until the page
that describes it says so. From time to time,
`scripts/snapshot-wiki.sh` copies the wiki into `docs/wiki` in the
Holokeep repository as a fallback. Edit the pages here, never the
snapshot.
