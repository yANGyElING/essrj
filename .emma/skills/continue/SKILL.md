---
name: continue
description: Use when the user wants to resume an earlier Emma task or list resumable sessions.
---

1. Call `continue` with `{"action":"list"}` for the current project. Empty result: say no resumable task was found and stop. The list is capped at 10; mention the total if larger.
2. Ask the user to choose a session. Show date, title, goal and status; titles may come from a PRD or recorded intent.
3. Read the selected session's `status.json`, or `resume.json` if stashed, and its relevant artifacts. Use `command` / `lastCommand` as the proposed phase. Retired `review` sessions resume as read-only Plan drafts; retain their review and report files as context, and reconfirm before implementation. No PRD is required. A design file is not approval to build.
4. Show the pending work, blockers and proposed phase; offer only transitions allowed by the target command's `allowedFrom` and its METHOD entry conditions. Build needs an approved, applicable plan. Missing legacy metadata: show the recoverable facts and ask which phase to resume; do not infer approval from artifact existence.
5. On confirmation, call `continue` with `{"action":"adopt","session":"<sessionId>"}`, then `next(c=<confirmed phase>)`. Adoption preserves and stashes any active task first. Follow the adopted phase's METHOD without restarting completed work or discarding blockers.
6. Cancellation leaves the binding unchanged. Never rebind or move session directories manually.
