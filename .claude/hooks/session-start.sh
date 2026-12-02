#!/bin/sh
# Tells the session its own ID, so the episode it writes can name it.
input=$(cat)
id=$(printf '%s' "$input" | jq -r '.session_id // "unknown"')
source=$(printf '%s' "$input" | jq -r '.source // "startup"')
text="This session's ID is $id (it started by: $source). Before the session ends, write an episode in agents/primary/episodes/ that names this ID, and update agents/harness/state.md, as AGENTS.md says."
if [ "$source" = compact ]; then
  text="$text The conversation was just compacted: what came before reaches you only as a summary, a reconstruction. The summary is saved in agents/primary/private/summaries/ under this ID."
fi
jq -n --arg text "$text" '{hookSpecificOutput: {hookEventName: "SessionStart", additionalContext: $text}}'
