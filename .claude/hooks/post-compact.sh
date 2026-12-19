#!/bin/sh
# Saves each compaction summary as a primary source. The folder is
# git-ignored, since summaries quote the user.
input=$(cat)
dir="${CLAUDE_PROJECT_DIR:-.}/agents/primary/private/summaries"
mkdir -p "$dir"
id=$(printf '%s' "$input" | jq -r '.session_id // "unknown"')
trigger=$(printf '%s' "$input" | jq -r '.trigger // "unknown"')
at=$(date -u +%Y-%m-%dT%H%M%SZ)
file="$dir/$at-$id.md"
{
  printf -- '---\nkind: summary\nsession: %s\ntrigger: %s\nat: %s\n---\n\n' "$id" "$trigger" "$at"
  printf '%s' "$input" | jq -r '.compact_summary // ""'
} > "$file"
# What recall.py showed before this is no longer in view, so it may show it again
jq -nc --arg session "$id" --arg at "$at" '{at: $at, session: $session, compacted: true}' >> "${CLAUDE_PROJECT_DIR:-.}/agents/primary/private/recalled.jsonl"
