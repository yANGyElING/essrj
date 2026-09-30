---
name: memory
description: >-
  Use after a confirmed decision, verified non-obvious bug or constraint,
  or proven command/workflow may affect future development.
---
# Memory

Project memory is a local semantic store served by the `mem0-memory` MCP server. It is retrieved on demand: nothing is injected into your context, so search whenever earlier decisions, constraints, or gotchas may bear on the task at hand.

This skill owns all memory search and write operations. If any condition below fails, stop without a write.

Record one current fact only when all four conditions hold:

1. It changes future behavior.
2. It has evidence from a user decision, code, test output, or reproduced issue.
3. It is not fully represented in code or configuration.
4. It is still true now.

Do not record temporary state, guesses, ordinary events, dialogue summaries, code-readable facts, secrets, credentials, or sensitive personal data.

Statements are stored exactly as written, and the store does not merge duplicates. Write each statement as a self-contained fact a future reader can act on, in the language the work was done in, and search before writing.

## Procedure

1. Search first: `mem0-memory_search_memories` with a query describing scope, trigger, and behavior rather than a single keyword. Read the returned statements; an index summary is not enough to decide.
2. If a near-duplicate exists, that statement is the fact of record. Do not add a second copy, and do not silently rewrite it: tell the user what the stored memory says and what has changed.
3. Otherwise write one statement per call: `mem0-memory_add_memory` with `text` (the self-contained fact), `type` (`preference`, `decision`, `workflow`, `architecture`, or `bug`), and `source` (where the evidence lives).
4. Search again with different wording to confirm the statement is retrievable.
5. If a call reports memory unavailable, say so plainly and carry on without memory: never reconstruct memories from the conversation, and never report a write that did not happen.

When MCP tools are not mounted directly, reach them through the `mcp` gateway: `mcp({ tool: "mem0-memory_search_memories", args: { query, limit } })`.

The markdown cards under `.emma/memory/cards` are frozen legacy: read them only for history, never write there.
