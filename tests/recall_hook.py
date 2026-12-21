#!/usr/bin/env python3
"""Checks .claude/hooks/recall.py: python3 tests/recall_hook.py"""
import json, os, pathlib, subprocess, tempfile, unittest

HOOKS = pathlib.Path(__file__).resolve().parent.parent / '.claude/hooks'
ASKED = 'Why does the mount hang when the rhubarb relay drops its circuit halfway through?'


class Recall(unittest.TestCase):
    def setUp(self):
        self.root = pathlib.Path(tempfile.mkdtemp())
        (self.root / 'docs/wiki').mkdir(parents=True)
        for i in range(8):
            self.note(f'plain-{i}', f'The mount keeps page {i} of what was read, and lets it go when the disk is full.')

    def note(self, name, text):
        (self.root / f'docs/wiki/{name}.md').write_text(f'---\ndescription: "about {name}"\n---\n\n{text}\n')

    def hook(self, name, **given):
        done = subprocess.run([HOOKS / name], input=json.dumps({'session_id': 'one', **given}), capture_output=True, text=True, env={**os.environ, 'CLAUDE_PROJECT_DIR': str(self.root)}, check=True)
        return done.stdout

    def ask(self, prompt=ASKED, **given):
        out = self.hook('recall.py', prompt=prompt, **given)
        return json.loads(out)['hookSpecificOutput']['additionalContext'] if out else ''

    def test_only_what_stands_out_is_shown(self):
        self.assertEqual(self.ask(), '')
        self.note('relays', 'A rhubarb relay that drops a circuit leaves the mount waiting for it.')
        said = self.ask()
        self.assertIn('docs/wiki/relays.md', said)
        self.assertIn('about relays', said)
        self.assertIn('rhubarb', said)
        self.assertNotIn('plain-', said)

    def test_it_is_shown_once_till_a_compaction(self):
        self.note('relays', 'A rhubarb relay that drops a circuit leaves the mount waiting for it.')
        self.assertTrue(self.ask())
        self.assertFalse(self.ask())
        self.assertTrue(self.ask(session_id='two'))
        self.hook('post-compact.sh', compact_summary='')
        self.assertTrue(self.ask())

    def test_short_messages_commands_and_pastes_bring_up_nothing(self):
        self.note('relays', 'A rhubarb relay that drops a circuit leaves the mount waiting for it.')
        self.assertFalse(self.ask('rhubarb relay?'))
        self.assertFalse(self.ask('/' + ASKED))
        self.assertFalse(self.ask(f'<pasted_content id="1">{ASKED}</pasted_content id="1">'))


    def test_a_first_message_brings_up_earlier_sessions(self):
        talks = self.root / 'talks'
        talks.mkdir()
        entry = lambda id, parent, kind, text: json.dumps({'type': kind, 'uuid': id, 'parentUuid': parent, 'timestamp': f'2026-12-01T00:00:0{id[-1]}Z', 'message': {'content': text}})
        (talks / 'old.jsonl').write_text('\n'.join([
            entry('a1', None, 'user', 'Why is the porridge pump stalling?'),
            entry('a2', 'a1', 'assistant', 'Its valve sticks when cold.'),
            entry('a3', 'a2', 'user', 'Thanks, all else is fine.')] + [entry(f'b{i}', None, 'user', f'Unrelated talk number {i}') for i in range(8)]) + '\n')
        (talks / 'now.jsonl').write_text(entry('c1', None, 'user', 'What about the porridge pump today?') + '\n')
        asked = lambda prompt=ASKED: self.ask(prompt + ' And the porridge pump?', transcript_path=str(talks / 'now.jsonl'))
        self.assertFalse(self.ask('porridge pump?', transcript_path=str(talks / 'now.jsonl')), 'too short to go by')
        said = asked()
        self.assertIn('Its valve sticks when cold', said, 'what followed')
        self.assertIn('Why is the porridge pump stalling', said)
        self.assertNotIn('today?', said, "this session's own")
        self.assertNotIn('valve', asked(), 'only on the first message')

if __name__ == '__main__':
    unittest.main()
