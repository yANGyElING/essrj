# Subagent upstream mapping

Emma's subagent runtime is a direct, scoped port of the Pi extension shipped by Trellis v0.6.16.

- Repository: `D:/Personal/vibe-coding/Trellis-main`
- Commit: `88f4834449da9b4f607ec05e322408a0aa66f2ce`
- Source: `packages/cli/src/templates/pi/extensions/trellis/index.ts.txt`
- Emma runtime: `emma/runtime/subagent.ts`

## Preserved Trellis runtime

The following behavior stays on the Trellis execution path and in the same lifecycle order:

- cross-platform Pi CLI resolution
- model, thinking, and tool-list precedence
- `pi --mode json -p --no-session` child invocation with prompt on stdin
- bounded stdout, stderr, line, text, thinking, and tool-trace buffers
- Pi JSON event parsing and usage aggregation
- `single`, `parallel` (maximum 6), and `chain` orchestration
- AbortSignal termination with hard-kill escalation
- native progress card, result renderer, and `Alt+O` detail toggle
- process-level recursion guard

## Emma adapter

Blocks marked `EMMA ADAPTER` are the only product substitutions:

- keep bounded Emma task-artifact preparation in `review.ts`; the generic runner and Channel do not query workflow state
- pass the Review adapter's explicitly prepared context in its delegated prompt
- use configured agent names without the `trellis-` prefix
- export `runEmmaSubagent` for the private `emma_review` caller
- let `extensions/subagents/index.ts` own public `subagent`/`channel` registration and default-hidden lifecycle; Emma's `load_tools` activates them
- load `channel-worker.ts` only through the child CLI's explicit extension argument, not the ambient project manifest
- resolve roles from project `.pi/agents` before the global Pi agent directory's `agents` folder
- expose only the bounded HOW-TO protocol in loaded tool schemas; no system-prompt injection or public model/administrative overrides
- reject ambiguous mode inputs and action-inapplicable fields instead of silently discarding them
- reject empty tool lists and realpath escapes at agent/context trust boundaries

Review context resolution remains keyed by the parent Pi session. The public runtime has no task pointer or implicit task-context injection.

## Pi 0.84 compatibility patch

Trellis v0.6.16 waits for the child OS process to close after the Pi protocol finishes. In the current Pi 0.84.4 installation, ambient extensions can keep the event loop alive after `agent_settled`.

The block marked `PI 0.84 COMPATIBILITY PATCH` gives a settled child 1 second to exit, sends SIGTERM, then escalates to SIGKILL after 3 seconds. Forced termination is eligible for success only after `agent_settled` and a valid final assistant result. This prevents an extension-owned handle from hanging the parent forever.

Pi JSON mode can exit with code zero after a model error. The compatibility patch therefore also requires the latest completed assistant message to have `stopReason: stop`, non-empty text, and no error. New assistant messages invalidate previous results; successful retries replace earlier errors. Intermediate text and raw stdout/stderr are diagnostics, never substitute final results. Error, aborted, length, unfinished tool calls, missing messages and empty output fail the shared runner, including Review and chain execution.

## Updating from Trellis

When Trellis changes its Pi subagent runtime, compare the upstream source against `emma/runtime/subagent.ts`. Port execution, parser, buffer, cancellation, orchestration, and renderer changes directly. Rework only the marked Emma adapter blocks and retain the compatibility patch until Pi children with the configured ambient extensions exit naturally after `agent_settled`.
