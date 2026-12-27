---
name: memory
description: Which notes are worth keeping in memory and how to write one the next conversation can use. Useful when you have just learned something or are tidying notes.
license: MIT OR Apache-2.0
---

# Which notes are worth keeping?

Ask what you would do differently in another conversation because of this note.
If nothing, leave it out. A store full of small things hides the few that matter.

Keep a correction or a way of working someone confirmed, with the reason so
you can tell when it stops applying. Keep local meanings, who looks after
what, where to find something you couldn't search for, a decision nobody
recorded, or a dead end nobody should walk into twice.

Skip conversation summaries, work in progress, one-off results and small talk.
Keep where to look for code, settings or documentation. Copies go stale.
Leave out secrets and anything private. A note grants no permission. Check
it against the current request and what you can see today.

# Writing one

Run `memory` to see which memories are open and which are read-only. Read the
description before choosing. Look for an existing note with `memory --help`'s
first query. Correct that note or delete it if you wouldn't save it today.

The next conversation sees the key first. Name the subject the way someone
would ask about it. Use one or two sentences for the fact and what to do
about it. Give the source and date.

For example, use `staging-data` and “Rebuilt every Monday, so seed the test
data again.” A dated key like `staging-discussion-04` and “We investigated
why staging was empty” won't help the next reader.
