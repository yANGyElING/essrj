---
name: handoff
description: Compact the current conversation into a handoff document for another agent to pick up.
argument-hint: "What will the next session be used for?"
disable-model-invocation: true
---

Write a handoff document summarising the current conversation so a fresh agent can continue the work.

Use the file path specified by the user if provided; otherwise write to `handoff.md` for the current session.

The document shall contain the following sections:
- Current objective and precise stopping‑point of the task
- A "suggested skills" section listing skills the follow‑up agent should invoke
- Concrete next actions or pending decisions
- Non‑obvious constraints, blockers, and verification results that materially affect subsequent work

Do not duplicate content already captured in other artifacts (specifications, plans, ADRs, tickets, commits, code diffs). Reference those artifacts by file path or URL instead.

Redact all sensitive information such as API keys, passwords, and personally identifiable information.

If arguments are passed by the user, treat them as the goal description for the next session and tailor the handoff document accordingly.

If a handoff document already exists, update it in‑place instead of appending a separate entry. Remove stale statements and keep only one concise, self‑contained continuation note.
