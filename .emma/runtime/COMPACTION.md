# Context Compaction Policy

Emma does not proactively compact context during workflow transitions. Context compaction is owned by the configured Pi runtime extension, currently Magic Context when it is installed and enabled.

## Emma Invariants

- Workflow state is committed independently of context compaction.
- Plan, Shape, Build, Hunt, Direct, and Stash transitions never call `context.compact`.
- Emma never sends a compaction-specific resume message after a transition.
- Durable workflow artifacts remain the handoff source of truth: `prd.md`, `design.md`, `implement.md`, `issue.md`, `report.md`, and workspace changes.
- After a runtime-owned compaction or session recovery, the agent must read the current phase method and the relevant durable artifacts instead of relying on omitted conversation history.
- Pi or Magic Context compaction failures must not roll back a successful Emma transition.

## Runtime Ownership

The configured runtime compaction engine decides whether and when to compact. Its threshold, summary format, retention behavior, and fallback are outside Emma's workflow transition contract.
