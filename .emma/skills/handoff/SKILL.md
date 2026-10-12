---
name: handoff
description: Save the context needed to continue work later, and pause an active Emma task.
argument-hint: "What should the next session do?"
---

Write one concise, self-contained continuation note for an agent with no conversation history. Preserve useful context, confirmed decisions and authorization, progress and verification, boundaries and things not to do, relevant user preferences, and instructions for the next work. Distinguish facts from assumptions and pending decisions from approval.

Reference existing artifacts instead of duplicating them; use task-relative paths for task artifacts so references survive task adoption. Update the existing note, remove stale statements, and redact secrets. Include concrete next actions and suggested skills when useful.

Use the user’s requested path; otherwise use the active Emma task’s `handoff.md`, or project `handoff.md` for ordinary work. Call the `handoff` tool with the note as `content`, optional `path`, and the active task directory name as `session` (omit for ordinary work). It saves the document and pauses the matching task only after a successful save. On failure, report the error and keep the task active. Never edit task state manually.

Preserve the working files and tell the user the saved path and how to resume. Ordinary work creates no Emma session. This is a pause, not completion, a commit, or a new workflow stage.
