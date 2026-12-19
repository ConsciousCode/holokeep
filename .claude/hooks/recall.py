#!/usr/bin/env python3
"""Brings up notes and wiki pages related to the user's message, unasked.

Matches by words (BM25), and shows only what stands out from the rest: a
note scoring well above the fourth best. Most messages bring up nothing.
Why it's done so: agents/memory/decisions/recall-is-pushed.md.

Each message leaves a line in agents/primary/private/recalled.jsonl (git
ignores it), so a note isn't shown twice and the hook can be judged later.
"""
import collections, datetime, json, math, os, pathlib, re, sys

FOLDERS = ('agents/memory', 'agents/harness', 'docs/wiki')
# Indexes and lists, which would match anything; the session has most already
SKIP = {'MEMORY.md', 'state.md', 'todo.md', 'index.md'}
SHOWN = 3
# How far above the fourth best a note must score. In the trial 41% of what
# stood this far out was right, against 24% of all in the first three.
STANDS_OUT = 1.3
# Shorter messages ("yes go ahead") say too little to go by
SHORTEST = 60
LOG = 'agents/primary/private/recalled.jsonl'
STOP = set("the a an and or of to in is it that i be for on as with this we if not but so are at do have by from would what can you my just was there they them then than more like about how should could also s t m d ll re ve".split())
# What the harness puts in a message, which the user didn't write
NOT_SAID = re.compile(r'<(system-reminder|pasted_content|bash-\w+|command-\w+|local-command-\w+|task-notification)[^>]*>.*?</\1[^>]*>', re.S)


def words(text):
    return re.findall(r'[a-z0-9@~^]+', text.lower())


def parts(path, text):
    """A note's description, and its parts of about a screen each."""
    name = pathlib.PurePath(path).stem.replace('-', ' ')
    about, out = '', []
    if front := re.match(r'---\n(.*?)\n---\n', text, re.S):
        if said := re.search(r'^description: *"?(.*?)"?$', front[1], re.M):
            about = said[1]
            out.append(f'{name}: {about}')
        text = text[front.end():]
    for section in re.split(r'(?m)^(?=#{1,4} )', text):
        head = re.match(r'#+ (.*)', section)
        title, part = f'{name}, {head[1]}' if head else name, ''
        for para in [*re.split(r'\n\s*\n', section), None]:
            if para is None or len(part) + len(para) > 1400:
                if len(part.strip()) > 40:
                    out.append(f'{title}: {part.strip()[:1800]}')
                part = ''
            if para:
                part += para + '\n\n'
    return about, out


def rank(message, notes):
    """Notes by their best part's score, as (path, score, words shared)."""
    held = [(path, collections.Counter(words(part))) for path, found in notes.items() for part in found]
    if not held:
        return []
    mean = sum(sum(has.values()) for _, has in held) / len(held)
    within = collections.Counter(word for _, has in held for word in has)
    asked = {w: math.log(1 + (len(held) - within[w] + .5) / (within[w] + .5)) for w in set(words(message)) - STOP if w in within}
    best = {}
    for path, has in held:
        length = .25 + .75 * sum(has.values()) / mean
        gives = {w: rare * has[w] * 2.2 / (has[w] + 1.2 * length) for w, rare in asked.items() if w in has}
        score = sum(gives.values())
        if score > best.get(path, (0,))[0]:
            best[path] = score, sorted(gives, key=gives.get, reverse=True)
    return sorted(((path, *found) for path, found in best.items()), key=lambda x: (-x[1], x[0]))


def standing_out(ranked):
    """The first few that score well above what comes next."""
    if len(ranked) <= SHOWN:
        return []
    return [found for found in ranked[:SHOWN] if found[1] >= STANDS_OUT * ranked[SHOWN][1]]


def shown_before(log, session):
    """What this session was shown and still has, as a compaction drops it."""
    shown = set()
    if log.exists():
        for line in log.read_text().splitlines():
            said = json.loads(line)
            if said['session'] == session:
                shown = set() if said.get('compacted') else shown | {path for path, _ in said['shown']}
    return shown


def main():
    given = json.load(sys.stdin)
    message = NOT_SAID.sub('', given.get('prompt', '')).strip()
    if len(message) < SHORTEST or message.startswith('/'):
        return
    root = pathlib.Path(os.environ.get('CLAUDE_PROJECT_DIR', '.'))
    about, notes = {}, {}
    for folder in FOLDERS:
        for file in sorted((root / folder).rglob('*.md')):
            path = file.relative_to(root).as_posix()
            if file.name not in SKIP and 'private' not in file.parts:
                about[path], notes[path] = parts(path, file.read_text(errors='replace'))
    log, session = root / LOG, given.get('session_id', 'unknown')
    before = shown_before(log, session)
    found = [x for x in standing_out(rank(message, notes)) if x[0] not in before]
    log.parent.mkdir(parents=True, exist_ok=True)
    now = datetime.datetime.now(datetime.timezone.utc).isoformat(timespec='seconds')
    with log.open('a') as out:
        out.write(json.dumps({'at': now, 'session': session, 'shown': [(path, round(score, 1)) for path, score, _ in found]}) + '\n')
    if found:
        lines = [f"- {path} (shares: {', '.join(shared[:5])}){': ' + about[path] if about[path] else ''}" for path, _, shared in found]
        text = "Notes that may bear on this message, matched by its words alone. Under half are to the point, so open one only if it looks so:\n" + '\n'.join(lines)
        print(json.dumps({'hookSpecificOutput': {'hookEventName': 'UserPromptSubmit', 'additionalContext': text}}))


if __name__ == '__main__':
    main()
