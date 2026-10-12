---
name: continue
description: Use when the user wants to resume an earlier Emma task or list resumable sessions.
---

1. Call `continue` with `{"action":"list"}` for the current project. Empty result: say no resumable task was found and stop. The list is capped at 10; mention the total if larger.
2. Ask the user to choose a session. Show date, title, goal and status; titles may come from a PRD or recorded intent.
3. Read the selected session's `status.json`, or `resume.json` if stashed, and its `handoff.md` (or the handoff path recorded in state), then the necessary referenced artifacts. Use the stopping point, confirmed decisions, boundaries, user preferences and next-work instructions as continuation context; a handoff does not grant new approval. Use the recorded phase as context. Only current status/resume formats are supported. Retired `direct`, `plan`, `define`, `review` and `build.ready`, missing commands and damaged state are unsupported; preserve their files unchanged and report the problem rather than guessing another phase. No PRD is required. A design file is not approval to build.
4. Show the pending work, blockers and proposed phase; offer only transitions allowed by the target command's `allowedFrom` and its METHOD entry conditions. Build needs an approved, applicable plan. Do not infer a phase or approval from artifact existence. An unsupported task cannot be adopted; manual archival or a separately authorized new task is required.
5. On confirmation, call `continue` with `{"action":"adopt","session":"<sessionId>"}`. Use its returned `command` for `next(c=<command>)`; if the user chose a different allowed phase, transition there after adoption. Adoption validates the target before moving it and pausing any active task; a failure restores both tasks. Follow the resumed phase's METHOD without restarting completed work or discarding blockers.
6. Cancellation leaves the binding unchanged. Never rebind or move session directories manually.
