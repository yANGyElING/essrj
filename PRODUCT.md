# Product

<!-- impeccable:product-schema 1 -->

> Source note: no interview round was held; the user said to proceed. Every fact below is inferred from the user's "Inbox 设计树（共同理解稿）" (2026-11-14), earlier decisions (2026-11-08/09), and the repository. Items marked (inferred) await confirmation.

## Platform

web

(inferred) tty7 is a desktop app with a Rust UI; design demos ship as static HTML and are judged as the real product surface.

## Users

One developer running several coding agents (Pi with Emma, Claude) in terminal panes across a few projects. They sit in tty7 for hours, drop ideas in as they occur, and return to see which agent task needs them. (inferred)

## Product Purpose

tty7 is a terminal workspace for agent sessions. The Inbox is its task workbench: capture an idea, start an agent on it, see which stage it is in, answer when it waits for confirmation, close it. Success: the user never has to hunt through panes to learn what is waiting on them.

## Positioning

Tasks are not a tty7-owned list. Each task is an Emma idea file (`~/.emma/ideas/<uuid>.md`); tty7 reads and drives Emma rather than duplicating its lifecycle.

## Operating Context

- Tasks carry `kind` (feature, bug, enhance, refactor, docs), `priority` (high, medium, low), a project, original text, and an editable description.
- Emma task records live at `<workspace>/.emma/sessions/<utc>_<pi-session-id>/status.json`; stages are shape, hunt, build (legacy plan, direct), lifecycle stashed, completed, released.
- Pause = Emma stash; start or resume = Emma continue; completed, released and implemented all close a task.

## Capabilities and Constraints

- Pi sessions report stages. Claude sessions have no Emma record: they show only running, and cannot be confirmed from the Inbox.
- No fresh-Claude launcher exists today; fresh agent sessions are Pi-only. (open: whether v1 offers Claude at all)
- Task ↔ session binding must live in a tty7-side index; `status.json` has no identity fields.
- Description edits are saved to the idea file and read by the agent on its next turn, never injected live.
- Open: hard delete versus recycle; v1 scope beyond add → start → stage → confirm → close.

## Brand Commitments

- Demo and product surfaces read like Linear or Apple Notes: no slogans, hints, or explainer chrome; the layout explains itself.
- iOS-referenced motion and layout (sticky spring).
- Type, priority, status and labelled actions stay visible at a glance.
- Interface language: Simplified Chinese.

## Evidence on Hand

- `demo-inbox-add-entry.html` (incumbent Inbox demo), `demo-todo-workbench.*`, sidebar demos in the repo root.
- `src/ui/recent_sessions.rs` (Emma stage parsing, resume arguments).
- No real usage data; demo tasks are synthetic.

## Product Principles

1. What waits on the user comes first.
2. Show only states the runtime can actually report.
3. Emma owns the lifecycle; tty7 displays and drives it.
4. One obvious next action per task.

## Accessibility & Inclusion

Keyboard operable, ARIA-labelled, reduced-motion honoured.
