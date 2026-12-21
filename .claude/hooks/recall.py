#!/usr/bin/env python3
"""Brings up notes and wiki pages related to the user's message, unasked.

Matches by words (BM25), and shows only what stands out from the rest: a
note scoring well above the fourth best. Most messages bring up nothing.
Why it's done so: agents/memory/decisions/recall-is-pushed.md.

On a session's first message it also brings up passages of earlier sessions'
transcripts: those sharing its words, and what they follow from or led to,
about 14,000 characters. In a trial that did better than what a session loads
by itself (agents/memory/lessons/compaction-keeps-less-than-the-tail.md). The
transcripts are indexed in agents/primary/private/transcripts.db, reading only
what's been added to each since.

Each message leaves a line in agents/primary/private/recalled.jsonl (git
ignores it), so a note isn't shown twice and the hook can be judged later.
"""
import collections, datetime, heapq, json, math, os, pathlib, re, sqlite3, sys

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
INDEX = 'agents/primary/private/transcripts.db'
# How much of earlier sessions is brought up, and of each passage
REMEMBERED = 14000
PASSAGE = 1200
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


def pieces(entry):
    """What one entry of a transcript holds: what was said or written, a tool's input or what it gave."""
    content = entry['message']['content']
    for part in [{'type': 'text', 'text': content}] if isinstance(content, str) else content:
        kind = part.get('type')
        if kind == 'text':
            yield ('said' if entry['type'] == 'user' else 'wrote'), NOT_SAID.sub('', part['text']).strip()
        elif kind == 'tool_use':
            yield 'call', json.dumps(part.get('input', {}))
        elif kind == 'tool_result':
            given = part.get('content')
            given = given if isinstance(given, str) else ' '.join(x.get('text', '') for x in given or [] if isinstance(x, dict))
            yield 'result', NOT_SAID.sub('', given)


def indexed(db, folder):
    """The index of the transcripts in a folder, brought up to date."""
    db.executescript("""
        CREATE TABLE IF NOT EXISTS files (name TEXT PRIMARY KEY, offset INTEGER NOT NULL);
        CREATE TABLE IF NOT EXISTS entries (n INTEGER PRIMARY KEY, id TEXT, parent TEXT, session TEXT, at TEXT, role TEXT, text TEXT);
        CREATE INDEX IF NOT EXISTS entries_id ON entries (id);
        CREATE INDEX IF NOT EXISTS entries_parent ON entries (parent);
        CREATE VIRTUAL TABLE IF NOT EXISTS words USING fts5 (text, content='entries', content_rowid='n');
    """)
    for file in sorted(folder.glob('*.jsonl')):
        offset = (db.execute('SELECT offset FROM files WHERE name = ?', (file.name,)).fetchone() or (0,))[0]
        with file.open('rb') as f:
            f.seek(offset)
            for line in f:
                if not line.endswith(b'\n'):
                    break
                offset += len(line)
                try:
                    entry = json.loads(line)
                except ValueError:
                    continue
                if entry.get('type') not in ('user', 'assistant') or 'message' not in entry or entry.get('isCompactSummary'):
                    continue
                for role, text in pieces(entry):
                    if text:
                        n = db.execute('INSERT INTO entries (id, parent, session, at, role, text) VALUES (?, ?, ?, ?, ?, ?)',
                                       (entry['uuid'], entry.get('parentUuid'), file.stem, entry.get('timestamp', ''), role, text[:6000])).lastrowid
                        db.execute('INSERT INTO words (rowid, text) VALUES (?, ?)', (n, text[:6000]))
        db.execute('INSERT OR REPLACE INTO files VALUES (?, ?)', (file.name, offset))
    db.commit()
    return db


def remembered(db, message, session):
    """Passages of other sessions sharing the message's words, then what they follow from or led
    to, each counting half what led to it, and the end of the latest session, in time order."""
    asked = ' OR '.join(f'"{w}"' for w in sorted(set(words(message)) - STOP) if len(w) > 2)
    if not asked:
        return []
    seeds = db.execute('SELECT words.rowid, -bm25(words) FROM words JOIN entries ON entries.n = words.rowid WHERE words MATCH ? AND session != ? ORDER BY bm25(words) LIMIT 30', (asked, session)).fetchall()
    best = max((score for _, score in seeds), default=0)
    latest = db.execute('SELECT session FROM entries WHERE session != ? ORDER BY at DESC LIMIT 1', (session,)).fetchone()
    ends = db.execute('SELECT n FROM entries WHERE session = ? ORDER BY n DESC LIMIT 6', latest).fetchall() if latest else []
    heap = [(-score, n) for n, score in seeds] + [(-best, n) for n, in ends]
    heapq.heapify(heap)
    chosen, used = {}, 0
    while heap and used < REMEMBERED:
        score, n = heapq.heappop(heap)
        if n in chosen:
            continue
        row = db.execute('SELECT id, parent, session, at, role, text FROM entries WHERE n = ?', (n,)).fetchone()
        chosen[n] = row
        used += min(len(row[5]), PASSAGE)
        for (near,) in db.execute('SELECT n FROM entries WHERE (id = ? OR id = ? OR parent = ?) AND n != ? AND session != ?', (row[1], row[0], row[0], n, session)):
            if near not in chosen:
                heapq.heappush(heap, (score / 2, near))
    return [chosen[n] for n in sorted(chosen)]


def first_of(log, session):
    """Whether earlier sessions have yet to be brought up in this one."""
    return not log.exists() or not any(json.loads(line).get('session') == session and 'remembered' in json.loads(line) for line in log.read_text().splitlines())


def told(rows):
    """Passages as text, by session and time."""
    out, last = [], None
    for _, _, session, at, role, text in rows:
        if session != last:
            out.append(f'\n## Session {session[:8]}')
            last = session
        out.append(f'[{at[:16].replace("T", " ")} {role}] {text[:PASSAGE]}')
    return '\n'.join(out)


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
    said = {'at': now, 'session': session, 'shown': [(path, round(score, 1)) for path, score, _ in found]}
    text = ''
    if found:
        lines = [f"- {path} (shares: {', '.join(shared[:5])}){': ' + about[path] if about[path] else ''}" for path, _, shared in found]
        text = "Notes that may bear on this message, matched by its words alone. Under half are to the point, so open one only if it looks so:\n" + '\n'.join(lines)
    transcript = pathlib.Path(given.get('transcript_path', ''))
    if given.get('transcript_path') and transcript.parent.is_dir() and first_of(log, session):
        try:
            with sqlite3.connect(root / INDEX) as db:
                rows = remembered(indexed(db, transcript.parent), message, transcript.stem)
        # A trial: if it fails, the notes are still shown
        except (sqlite3.Error, OSError, ValueError, KeyError) as e:
            rows, said['failed'] = [], str(e)
        said['remembered'] = [(row[2][:8], row[0]) for row in rows]
        if rows:
            text += ("\n\n" if text else "") + "Passages of earlier sessions sharing this first message's words, with what they followed from or led to, and the end of the latest one. A trial, unasked for by this message: they may be stale or beside the point." + told(rows)
    with log.open('a') as out:
        out.write(json.dumps(said) + '\n')
    if text:
        print(json.dumps({'hookSpecificOutput': {'hookEventName': 'UserPromptSubmit', 'additionalContext': text}}))


if __name__ == '__main__':
    main()
