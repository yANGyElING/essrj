# Emma stage gates owned by tty7

Emma can present its questionnaires through the Pi event bus instead of its
terminal overlay. This document describes the contract tty7 uses for the three
workflow stage gates only:

- `shape_align`
- `hunt_align`
- `build_gate`

Plain `ask` questions and every other questionnaire stay on Emma's existing
terminal UI. That fallback is not a separate code path: it happens whenever no
listener claims the presentation request.

## Ownership contract

Emma emits `emma:ask-user:prompt` once per questionnaire. In addition to the
existing append-only payload (`questions`, `toolCallId`), the payload carries:

```ts
claim?: (claimed: boolean) => boolean;
```

- `payload.claim(true)` returns `true` only for the first caller.
- `false` means another listener already owns presentation.
- Listeners must call it synchronously while handling the event.
- A listener that throws is ignored and cannot block the terminal fallback.
- The legacy `subscribeAskPresentation` hook still works; returning `false`
  claims through the same first-wins flag.

If `claim` is missing, never called, or every listener declines, Emma opens its
normal terminal questionnaire. The event is emitted even when nobody listens.

Answers always use the existing asynchronous channels:

- `emma:ask-user:answer` — `{ toolCallId, requestId?, answers?, cancel? }`
- `emma:ask-user:answer-result` — `{ ok, code?, reason?, requestId?, toolCallId? }`

The prompt event is not an answer channel. The claiming listener must submit
through `emma:ask-user:answer` and may observe the result to clean up.

## tty7 transport

The Pi bridge is generated from
`crates/tty7-core/src/core/agent_hooks.rs`. It claims only when all of these are
true:

- the bridge is attached to a tty7 pane (`TTY7_PANE`, without a leading `%`);
- exactly one question is present and it is not multi-select;
- every option label is one of the extension-authored gate labels
  (`Continue`, `Fix`, `Stash`, `Finish` with their workflow glyph).

For a claimed gate the bridge:

1. Writes the full markdown request to
   `$HOME/.pi/agent/extensions/tty7/gate-request-<pane>-<requestId>.json`
   (private `0600`, temp file + rename).
2. Calls `payload.claim(true)`; if another listener won, removes the file.
3. Emits `question-asked` whose message is only
   `TTY7_GATE_V1|<pane>|<requestId>`.
4. Polls `gate-answer-<pane>.json` every 250 ms.
5. Emits `emma:ask-user:answer`, validates the answer against the pending
   request, then waits for `emma:ask-user:answer-result`.

The OSC/status path is bounded, so the notice contains only the two ids. The UI
reads the request file for the document body. `managed_pi.rs` validates both
ids again before opening or answering, and `notify_agent_ask_for_pane` binds a
notice to the daemon pane id it was delivered for (the notice's `pane_key`),
so a stale or cross-pane notification cannot answer another pane's gate. A
notice that names a different pane degrades to a plain ask.

## UI

`src/ui/emma_gate.rs` opens a persistent 754 px card in the upper-right of the
pane's display. It follows `demo-emma-ask-card.html`: native-looking titlebar,
close control, sparkle mark, heading/subtitle, bordered scrollable markdown,
secondary `Stash` on the left and the non-stash action as the blue primary
button. It never calls `tray::reveal_pane`; a click writes the answer slot.

`src/terminal/notification.rs` carries the optional gate identity alongside the
existing `AgentAsk` fields. `notify_agent_ask_for_pane` parses the one-line
notice. `agent_ask_notification::open_with_display` routes only parsed gates to
the new card; ordinary asks keep the existing 5-second notification behavior.

## Recovery

- Duplicate answers: submitting re-reads the request file first, so a stale card
  cannot answer a settled gate; Emma's answer channel is also first-wins and
  returns `not_found` for a settled questionnaire, so a duplicated click is
  harmless rather than a second answer.
- Missing acknowledgement: the bridge sends `cancel: true` after 10 seconds and
  closes the request, so a gate cannot wait indefinitely.
- Rejected answer (`not_found`, `invalid_answer`, `invalid_payload`): the
  bridge clears the request and answer files.
- Window close / owner close: the card writes `cancel: true` before closing.
- Writer disconnect or stale request: the open card refreshes the request file's
  mtime every four seconds. The bridge cancels a gate whose lease is older than
  30 seconds, so a hard tty7 exit cannot leave Emma waiting. The card also
  removes itself once the bridge has deleted the request.
- Pi session shutdown: the bridge cancels pending gates, stops its poller and
  listeners, and removes the private files.

## Tests

Emma:

```sh
cd D:/Personal/vibe-coding/emma
npx --no-install tsx --test test/pi-core/emma-ask-presentation-claim.test.mjs
```

Covers first-claim-wins, external answers settling the questionnaire, duplicate
answers rejected, fallback with no listener, a listener returning `false`, a
throwing listener, multiple listeners, and JSON-safe payloads after removing
the callback.

tty7:

```sh
cargo test -p tty7-core core::agent_hooks::tests
cargo test -p tty7-core gate_notice_names_only_safe_pane_and_request_keys
cargo test --bin tty7-app agent_ask_notification
cargo check --bin tty7
```

The hook tests assert the generated bridge contains the claim, private request
file write, gate notice and answer-result handling. The UI tests keep the
plain-ask card contract intact.

## Limitations

- Only the three extension-authored gate label sets are claimed. Renaming a
  gate label silently returns it to Emma's terminal UI.
- The reverse transport is a private per-user file slot under
  `$HOME/.pi/agent/extensions/tty7`, scoped by pane and request id. It assumes
  the bridge and tty7 run as the same OS user.
- Both gates of one pane share a single answer slot, so two gates presented at
  the same moment would contend for it. Emma presents stage gates one at a time.
- There is no native click-through UI test; the card's pure layout helpers and
  the existing notification tests are covered, while the native window is
  verified by compilation and manual use.
