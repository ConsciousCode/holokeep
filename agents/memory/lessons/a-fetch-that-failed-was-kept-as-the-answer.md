---
name: a-fetch-that-failed-was-kept-as-the-answer
description: "A job reading a block its machine couldn't fetch was told 'no such file', exited 1, and that was kept as the job's answer for every machine; failures of the machine (a fetch, a model) must not be kept as what a pure job makes; guard a_job_given_what_isn_t_here_and_can_t_be_fetched_makes_nothing_kept_till_it_can_be_read"
kind: lesson
date: 2026-12-24
links: [hk-ask-answers-are-kept, jobs-wasm-first-llm-as-host]
metadata:
  type: project
---

The `movie-facts` job reads IMDb's datasets, 1.4 GB added on theseus at one
copy. Before its pin on theseus landed, ender (on airport wifi) ran it,
couldn't fetch the blocks in time, and `job::wasi` mapped the export
error (NotFound) to ENOENT. The program exited 1, and that Ran was kept
and claimed, so theseus would have had the failure, not run the job.

A job is pure only if everything that varies by machine stays out of what's
kept. `hk.ask` already had this rule (`unasked`, 0.21.0); reading `/in`
didn't. Since 0.22.3 any error reading `/in` sets `unread`, and `run_by`
keeps nothing, as it does for a model that couldn't be asked.

Guard: `a_job_given_what_isn_t_here_and_can_t_be_fetched_makes_nothing_kept_till_it_can_be_read`
(fails without the check). Look for the same in any new host call: what
can fail because of the machine, rather than the inputs, has to abort the
run, never be handed to the program as an answer.
