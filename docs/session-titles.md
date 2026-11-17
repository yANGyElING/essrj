# Automatic session titles (Pi backend)

TTY7 can summarize the first nonempty user input of a local Pi or Claude Code
session into a short title, without waiting for the main agent's response. The
lifecycle belongs to the daemon; an isolated, noninteractive Pi process performs
the text generation. Emma is an optional source of explicit titles, not a
prerequisite.

## Configuration

`config.json` accepts:

```json
{
  "session_titles": {
    "enabled": true,
    "provider_uuid": null,
    "model": null
  }
}
```

When neither title-specific route field is set, TTY7 reuses the configured
`agent_provider` / `agent_model` selection. If neither of those is configured,
it uses Pi's own authenticated default model. To pin the title backend, set
both `provider_uuid` (an existing TTY7 provider UUID) and `model`. Partial or
unavailable explicit routes fail closed; they do not fall back to another
provider/model. Setting `enabled` to false disables generation, but does not
remove previously stored titles.

The helper needs `node` on PATH and an installed
`@earendil-works/pi-coding-agent` SDK (or `TTY7_PI_SDK`). A Claude Code subscription
alone does not authenticate Pi. There is no automatic choice of a cheaper model.
Each newly summarized session makes one additional model request and consumes
the selected provider's quota.

## Behavior

- The existing 200-character first-line outline label is unchanged. A separate
  input field carries up to 3000 UTF-8 bytes of multiline source text, bounded
  by the entire OSC event's 8 KiB wire budget.
- Generation runs off the PTY reader thread. The model process has a 45-second
  timeout and is killed if the originating pane/session is replaced, closed,
  becomes remote, or receives an explicit task title.
- Pi SDK discovery uses the existing resolver; its discovery subprocesses are
  not currently interruptible by the model-process timeout.
- Tools, context files, extensions, MCP, skills, prompt templates, and auxiliary
  session persistence are disabled for the helper. Its cwd is a private empty
  temporary directory. This is resource isolation, not an OS sandbox.
- Existing task titles win over a generated result. Manual TTY7 tab names keep
  their existing UI priority. Helper failure retains the existing placeholder;
  it does not retry on every following turn in that pane/session.
- Only a validated single-line title of at most 15 Unicode characters is
  accepted. Prompts and helper stderr are not persisted or logged.
- The helper answers with two lines: the title, then `TYPE:` naming the kind of
  work the message asked for — one of `feature`, `bug`, `enhance`, `refactor`,
  `docs`. The kind is stored beside the title and shown as a chip on the Recent
  page; a title without one (older sidecars, or an unrecognised type) simply has
  no chip.

## Persistence and resume

Title sidecars live in
`~/.pi/agent/extensions/tty7/session-titles/<sha256>.json`. The key is SHA-256 of
`agent-slug + NUL + session-id`. Records contain only agent, session ID, title,
and the optional kind of work, not credentials or prompt content. TTY7 reloads
the title when that session is announced again.

The generated Pi bridge uses the supported `getSessionName` / `setSessionName`
API to name otherwise unnamed Pi sessions. It watches for a sidecar for up to
60 seconds after session start/input. Named native sessions are not renamed.
This makes newly named Pi sessions visible by title in Pi's native `/resume`.

Claude Code titles are restored in TTY7, but are **not** written into Claude
Code's native history or `/resume` index. No supported live rename interface was
established for that path. Conversation JSONL files are never rewritten.

TTY7's Recent page lists conversations from both stores — Pi's
`~/.pi/agent/sessions` and Claude Code's `~/.claude/projects` — newest first,
whichever workspace they were held in. A row's title is the sidecar above when
one exists, and otherwise the conversation's first real user prompt; its second
line is the last prompt the user typed, read from the end of the log — not the
agent's answer. Ideas are not part of this page; they live in the Inbox.

A row whose conversation is also one of the open tabs reports that tab's live
status, and its 继续 button goes to that tab while the turn is still running or
waiting on the user. Every other row resumes the conversation in a new tab, in
the workspace it was held in.

## Activation and verification

Rebuild/restart TTY7 with the new daemon and regenerate the installed agent hooks
using TTY7's existing hook installation flow, then start/restart the agent so it
loads the updated bridge. Merely changing this repository does not update an
already running daemon or the generated extension installed in the user's home.

Offline tests:

```sh
cargo test -p tty7-core --lib
```

Tests use temporary files, Node fixtures, and loopback fake providers where
available; they do not require a paid model request. A real-provider smoke test
must be explicitly approved separately.
