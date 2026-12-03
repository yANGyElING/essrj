/**
 * ask_ui_bridge — route Pi's `ctx.ui.select/confirm/input` through tty7's ask
 * card instead of drawing a prompt inside the terminal.
 *
 * The bridge owns only the *request* side of tty7-ask/v1 (see
 * `core/ask_protocol.rs` and `docs/ask-protocol.md`):
 *
 *   ask-request-<id>.txt : v=1:pane=<digits>:req=<id>:tool=<b64>:q=<b64>:opts=<b64 json>
 *   ask-claim-<id>.txt   : 1                      (written by the UI when the card is up)
 *   ask-answer-<id>.txt  : v=1:pane=..:req=..:tool=<b64>:cancel=0|1[:ans=<b64 json>]
 *
 * Flow of one ask:
 *
 *   1. write the request file, then `emit("question-asked" |
 *      "permission-request", { message: "TTY7_ASK_V1|<pane>|<id>",
 *      tool_call_id: <id> })` so the pane knows which request to open;
 *   2. poll for the claim marker. A UI that never claims (no card on screen,
 *      another listener won, a headless run) means the answer must come from
 *      Pi itself: after `claimTimeoutMs` the bridge removes its files and calls
 *      the original `ui.*` method with the caller's `this` and arguments;
 *   3. once claimed, poll for the answer, validating *every* piece of identity
 *      (v, pane, req, tool) plus the question/option indexes. Garbage is not
 *      an answer and is never interpreted;
 *   4. on success return the natural value of the method — the original choice
 *      for `select`, `true`/`false` for `confirm`, the text for `input`.
 *
 * Two outcomes are deliberately *not* answers: a user cancel and a timeout.
 * Both return `undefined` (`false` for `confirm`) and never allow anything —
 * falling back to Pi's own prompt there would resurrect a card the user just
 * dismissed, and "assume yes" is never an option for a permission.
 *
 * `dispose()` restores the original methods and cancels in-flight asks; a
 * session shutdown must not leave a card waiting on a dead bridge.
 *
 * Only `node:fs`, `node:path`, `node:crypto` and `node:timers` are used: this
 * module is embedded verbatim into the Pi bridge, which runs with no bundler.
 */

import { randomBytes } from "node:crypto";
import { mkdirSync, readFileSync, renameSync, rmSync, statSync, writeFileSync } from "node:fs";
import { join } from "node:path";
import { clearTimeout, setTimeout } from "node:timers";

/** Prefix of the one-line notice that points a pane at its request file. */
export const ASK_NOTICE_PREFIX = "TTY7_ASK_V1|";

const DEFAULTS = { pollMs: 150, claimTimeoutMs: 5000, timeoutMs: 590000 };

/** A request whose lease stopped moving this long means the UI is gone. */
const LEASE_STALE_MS = 15000;

const NOOP = () => {};

function b64(value) {
  return Buffer.from(String(value ?? ""), "utf8").toString("base64");
}

function unb64(value) {
  return Buffer.from(String(value ?? ""), "base64").toString("utf8");
}

function text(value) {
  if (typeof value === "string") return value;
  return value === undefined || value === null ? "" : String(value);
}

function positive(value, fallback) {
  const number = Number(value);
  return Number.isFinite(number) && number > 0 ? number : fallback;
}

/** `key=value:key=value`, first `=` wins; base64 never contains `:`. */
function parsePairs(body) {
  const pairs = [];
  for (const pair of String(body ?? "").split(":")) {
    const at = pair.indexOf("=");
    if (at <= 0) continue;
    const key = pair.slice(0, at).trim();
    if (!key) continue;
    pairs.push([key, pair.slice(at + 1).trim()]);
  }
  return pairs;
}

function pick(pairs, name) {
  for (let index = pairs.length - 1; index >= 0; index -= 1) {
    if (pairs[index][0] === name) return pairs[index][1];
  }
  return undefined;
}

function writeAtomic(path, body) {
  const temp = `${path}.${randomBytes(6).toString("hex")}.tmp`;
  try {
    writeFileSync(temp, body, { mode: 0o600 });
    renameSync(temp, path);
  } catch (error) {
    try {
      rmSync(temp, { force: true });
    } catch {
      // The temp name is unique; a leftover file is harmless.
    }
    throw error;
  }
}

function readText(path) {
  try {
    return readFileSync(path, "utf8");
  } catch {
    return null;
  }
}

// Match the description limits in ask_protocol.rs without cutting a Unicode
// code point or duplicating an unbounded prompt in the request file.
function clipDescription(value, max) {
  let clipped = "";
  for (const char of value.trim()) {
    if (max-- === 0) break;
    clipped += char;
  }
  return clipped;
}

function requestBody({ id, paneKey, toolCallId, title, questions, permission, expiresAt }) {
  const body = [
    "v=1",
    `pane=${paneKey}`,
    `req=${id}`,
    `tool=${b64(toolCallId)}`,
    `q=${b64(title)}`,
    `opts=${b64(JSON.stringify(questions))}`,
  ];
  if (Number.isFinite(expiresAt)) body.push(`expires=${Math.trunc(expiresAt)}`);
  const request = body.join(":");
  if (permission) {
    const described = `${request}:permission=${b64(JSON.stringify(permission))}`;
    // Match AskRequest::parse's limit. Optional metadata must not make a
    // request that the desktop could otherwise claim unreadable.
    if (Buffer.byteLength(described, "utf8") <= 256 * 1024) return described;
  }
  return request;
}

/**
 * Check an answer file against the ask that produced it. Returns `null` for
 * anything that does not match exactly — a wrong id, a forged tool call, an
 * out-of-range option, two answers for a single-select question. The caller
 * keeps waiting; an invalid answer is never a fallback and never an allow.
 */
function parseAnswer(body, { id, paneKey, toolCallId, questions }) {
  const pairs = parsePairs(body);
  if (pick(pairs, "v") !== "1") return null;
  if (pick(pairs, "pane") !== paneKey) return null;
  if (pick(pairs, "req") !== id) return null;
  const tool = pick(pairs, "tool");
  if (tool === undefined || tool !== b64(toolCallId)) return null;

  const cancel = pick(pairs, "cancel");
  if (cancel === "1") return { cancel: true, answers: [] };
  if (cancel !== "0") return null;

  let raw;
  try {
    const encoded = pick(pairs, "ans");
    if (typeof encoded !== "string") return null;
    const decoded = unb64(encoded);
    if (b64(decoded) !== encoded) return null;
    raw = JSON.parse(decoded);
  } catch {
    return null;
  }
  const answers = checkAnswers(raw, questions);
  return answers ? { cancel: false, answers } : null;
}

function checkAnswers(raw, questions) {
  if (!Array.isArray(raw) || raw.length !== questions.length) return null;
  const seen = new Set();
  const answers = [];
  for (const entry of raw) {
    if (!entry || typeof entry !== "object") return null;
    const questionIndex = entry.questionIndex;
    if (!Number.isInteger(questionIndex)) return null;
    if (questionIndex < 0) return null;
    if (seen.has(questionIndex)) return null;
    seen.add(questionIndex);

    // Questions are matched by their own `index`, not their array position:
    // the same id the Rust side validates against.
    const question = questions.find(item => item.index === questionIndex);
    if (!question) return null;
    const optionCount = question.options.length;
    // Options are matched by their own `index`, the same way the Rust
    // validator does, so a non-dense index set behaves identically.
    const known = new Set(question.options.map(option => option.index));
    const rawIndexes = entry.optionIndexes ?? [];
    if (!Array.isArray(rawIndexes)) return null;
    const optionIndexes = [];
    for (const optionIndex of rawIndexes) {
      if (!Number.isInteger(optionIndex)) return null;
      if (!known.has(optionIndex)) return null;
      if (optionIndexes.includes(optionIndex)) return null;
      optionIndexes.push(optionIndex);
    }

    const answerText = entry.text ?? null;
    if (answerText !== null && typeof answerText !== "string") return null;
    const notes = entry.notes ?? null;
    if (notes !== null && typeof notes !== "string") return null;

    const typed = typeof answerText === "string" && answerText.trim().length > 0;
    if (optionCount === 0) {
      // A free-text question: the text *is* the answer.
      if (optionIndexes.length) return null;
      if (!typed) return null;
    } else if (question.multiSelect) {
      // Multi-select takes options or a typed "other"; either is an answer.
      if (!optionIndexes.length && !typed) return null;
    } else if (optionIndexes.length === 1 && !typed) {
      // One picked option, no typed "other" mixed in (the Rust validator
      // rejects option + text for a single select).
    } else if (optionIndexes.length === 0 && typed) {
      // Typed "other" replaces the option list, matching the Rust validator.
    } else {
      return null;
    }

    answers.push({ questionIndex, optionIndexes, text: answerText, notes });
  }
  return answers.sort((left, right) => left.questionIndex - right.questionIndex);
}

function choiceOption(choice, index) {
  if (choice && typeof choice === "object") {
    return {
      index,
      label: text(choice.label ?? choice.value ?? choice.name ?? choice.title),
      description: text(choice.description),
      preview: text(choice.preview ?? choice.detail),
    };
  }
  return { index, label: text(choice), description: "", preview: "" };
}

function signalFrom(args) {
  for (const arg of args) {
    const candidate = arg && typeof arg === "object" ? arg.signal : undefined;
    if (candidate && typeof candidate.addEventListener === "function") return candidate;
  }
  return undefined;
}

/**
 * Wrap `ui.select/confirm/input` so Pi's own prompts become tty7 ask cards.
 *
 * @param {object} ui      Pi's ui context (`runner.uiContext`).
 * @param {object} options `{ directory, pane, emit, pollMs?, claimTimeoutMs?, timeoutMs? }`
 *   - `directory`      control dir shared with the Rust side.
 *   - `pane`           pane key the request is addressed to (digits).
 *   - `emit(event, details)` called with `question-asked` / `permission-request`
 *     and `tool-complete`.
 * @returns {() => void} `dispose`, or a no-op when there is nothing to wrap.
 */
export function installAskUiBridge(ui, options = {}) {
  if (!ui || typeof ui !== "object") return NOOP;

  const { directory, pane, emit } = options;
  if (typeof directory !== "string" || !directory) return NOOP;
  const paneKey = text(pane);
  if (!/^\d+$/.test(paneKey)) return NOOP;

  const pollMs = positive(options.pollMs, DEFAULTS.pollMs);
  const claimTimeoutMs = positive(options.claimTimeoutMs, DEFAULTS.claimTimeoutMs);
  const timeoutMs = positive(options.timeoutMs, DEFAULTS.timeoutMs);
  const emitFn = typeof emit === "function" ? emit : NOOP;

  const original = { select: ui.select, confirm: ui.confirm, input: ui.input };
  const wrapped = ["select", "confirm", "input"].filter(
    (name) => typeof original[name] === "function",
  );
  if (!wrapped.length) return NOOP;

  const pending = new Set();
  let installed = true;

  const requestPath = (id) => join(directory, `ask-request-${id}.txt`);
  const answerPath = (id) => join(directory, `ask-answer-${id}.txt`);
  const claimPath = (id) => join(directory, `ask-claim-${id}.txt`);

  function cleanup(id) {
    for (const path of [requestPath(id), answerPath(id), claimPath(id)]) {
      try {
        rmSync(path, { force: true });
      } catch {
        // Cleanup is best effort: a file we cannot remove is not an answer.
      }
    }
  }

  /** The UI refreshes the request mtime while its card is on screen. */
  function requestFresh(id) {
    try {
      return Date.now() - statSync(requestPath(id)).mtimeMs < LEASE_STALE_MS;
    } catch {
      return false;
    }
  }

  function claimed(id) {
    const body = readText(claimPath(id));
    return body !== null && body.trim() === "1";
  }

  /**
   * One in-flight ask. `cancel()` stops the wait loops, `sleep()` is woken by
   * cancel so an abort is immediate instead of one poll tick away.
   */
  function makeCall(signal) {
    let stopped = false;
    const waiters = new Set();
    const onAbort = () => cancel();

    function cancel() {
      stopped = true;
      for (const wake of [...waiters]) wake();
    }

    if (signal) {
      if (signal.aborted) stopped = true;
      else signal.addEventListener("abort", onAbort, { once: true });
    }

    return {
      get stopped() {
        return stopped;
      },
      cancel,
      sleep(ms) {
        if (stopped) return Promise.resolve();
        return new Promise((resolve) => {
          const wake = () => {
            clearTimeout(timer);
            waiters.delete(wake);
            resolve();
          };
          const timer = setTimeout(wake, ms);
          waiters.add(wake);
        });
      },
      release() {
        if (signal) signal.removeEventListener("abort", onAbort);
        for (const wake of [...waiters]) wake();
      },
    };
  }

  /**
   * Wait for a claim, then for a valid answer.
   *
   * status: `unclaimed` (fall back to Pi's prompt) · `answered` · `cancelled`
   * · `timeout` · `stopped` (abort or dispose).
   */
  async function waitForOutcome({ id, toolCallId, questions, call }) {
    const claimDeadline = Date.now() + claimTimeoutMs;
    for (;;) {
      if (call.stopped) return { status: "stopped", claimed: false };
      if (claimed(id)) break;
      if (Date.now() >= claimDeadline) return { status: "unclaimed", claimed: false };
      await call.sleep(pollMs);
    }

    const answerDeadline = Date.now() + timeoutMs;
    for (;;) {
      if (call.stopped) return { status: "stopped", claimed: true };
      const body = readText(answerPath(id));
      if (body !== null) {
        const answer = parseAnswer(body, { id, paneKey, toolCallId, questions });
        if (answer?.cancel) return { status: "cancelled", claimed: true };
        if (answer) return { status: "answered", claimed: true, answers: answer.answers };
        // A malformed or misrouted answer is a bug, not the user thinking
        // longer: hand back to Pi's native prompt instead of re-reading the
        // same file until the deadline. Nothing here is ever an allow.
        return { status: "unclaimed", claimed: true };
      }
      // The UI refreshes the request lease while its card is up. A lease that
      // stopped moving means the window is gone, so stop waiting and let Pi
      // draw its own prompt instead of hanging on a dead card.
      if (!requestFresh(id)) return { status: "unclaimed", claimed: false };
      if (Date.now() >= answerDeadline) return { status: "timeout", claimed: true };
      await call.sleep(pollMs);
    }
  }

  /**
   * @param {object} spec
   * @param {"question-asked"|"permission-request"} spec.event
   * @param {string} spec.title
   * @param {object[]} spec.questions  camelCase questions for the request file.
   * @param {{summary: string, detail?: string}} [spec.permission]  Card description only.
   * @param {AbortSignal} [spec.signal]
   * @param {(answers: object[]) => any} spec.extract  validated answers → method value.
   * @param {any} spec.empty  what a cancel/timeout/dispose returns (never an allow).
   * @param {() => any} spec.fallback  the original method, bound to the caller.
   */
  async function run(spec) {
    const { event, title, questions, permission, signal, extract, empty, fallback } = spec;
    const id = randomBytes(8).toString("hex");
    const toolCallId = id;
    const call = makeCall(signal);
    pending.add(call);
    let announced = false;

    try {
      if (call.stopped) return empty;
      try {
        mkdirSync(directory, { recursive: true });
        writeAtomic(
          requestPath(id),
          requestBody({ id, paneKey, toolCallId, title, questions, permission, expiresAt: Date.now() + timeoutMs }),
        );
      } catch {
        // No request file, so no card can ever exist: Pi must ask by itself.
        cleanup(id);
        return call.stopped ? empty : fallback();
      }

      announced = true;
      try {
        emitFn(event, {
          message: `${ASK_NOTICE_PREFIX}${paneKey}|${id}`,
          tool_call_id: toolCallId,
        });
      } catch {
        cleanup(id);
        announced = false;
        return fallback();
      }

      const outcome = await waitForOutcome({ id, toolCallId, questions, call });

      if (outcome.status === "unclaimed") {
        cleanup(id);
        return fallback();
      }
      if (outcome.status === "answered") {
        const value = extract(outcome.answers);
        cleanup(id);
        return value;
      }

      // Cancel, timeout, abort, dispose: the ask ends with no answer.
      cleanup(id);
      return empty;
    } finally {
      pending.delete(call);
      call.release();
      if (announced) {
        try {
          emitFn("tool-complete", { tool_call_id: toolCallId });
        } catch {
          // The pane is gone; nothing left to clear.
        }
      }
    }
  }

  const bridge = {
    select(title, choices) {
      if (!installed) return original.select.apply(this, arguments);
      if (!Array.isArray(choices) || !choices.length) {
        return original.select.apply(this, arguments);
      }
      const label = text(title);
      const questions = [
        {
          index: 0,
          header: label,
          title: label,
          question: label,
          preview: "",
          multiSelect: false,
          options: choices.map(choiceOption),
        },
      ];
      return run({
        event: "question-asked",
        title: label,
        questions,
        signal: signalFrom(arguments),
        extract: (answers) => {
          const entry = answers[0];
          // A typed "other" has no counterpart in `choices`; returning the raw
          // text would break callers that compare against a real choice. Pi's
          // own select has no "other" either, so an unmappable answer ends it.
          return entry.optionIndexes.length ? choices[entry.optionIndexes[0]] : undefined;
        },
        empty: undefined,
        fallback: () => original.select.apply(this, arguments),
      });
    },

    confirm(title, message) {
      if (!installed) return original.confirm.apply(this, arguments);
      const label = text(title);
      const body = text(message);
      const questions = [
        {
          index: 0,
          header: label,
          title: label,
          question: body || label,
          preview: "",
          multiSelect: false,
          options: [
            { index: 0, label: "Yes", description: "", preview: "" },
            { index: 1, label: "No", description: "", preview: "" },
          ],
        },
      ];
      // confirm supplies only title and message, not a tool name. Keep the
      // original question for older readers; do not use the call id as tool.
      const summary = clipDescription(label.trim() || body, 500);
      const detail = body.trim() === label.trim() || !label.trim()
        ? ""
        : clipDescription(body, 1000);
      const permission = summary || detail ? { summary, detail: detail || undefined } : undefined;
      return run({
        event: "permission-request",
        permission,
        title: label || body,
        questions,
        signal: signalFrom(arguments),
        // Index 0 is Yes and index 1 is No. A typed-only answer cannot grant
        // permission, so it reads as No rather than as an allow.
        extract: (answers) =>
          answers[0].optionIndexes.length > 0 && answers[0].optionIndexes[0] === 0,
        empty: false,
        fallback: () => original.confirm.apply(this, arguments),
      });
    },

    input(title, placeholder) {
      if (!installed) return original.input.apply(this, arguments);
      const label = text(title);
      const questions = [
        {
          index: 0,
          header: label,
          title: label,
          question: label,
          preview: "",
          multiSelect: false,
          options: [],
        },
      ];
      return run({
        event: "question-asked",
        title: label,
        questions,
        signal: signalFrom(arguments),
        extract: (answers) => answers[0].text ?? "",
        empty: undefined,
        fallback: () => original.input.apply(this, arguments),
      });
    },
  };

  for (const name of wrapped) ui[name] = bridge[name];

  return function dispose() {
    if (!installed) return;
    installed = false;
    for (const call of [...pending]) call.cancel();
    pending.clear();
    for (const name of wrapped) {
      if (ui[name] === bridge[name]) ui[name] = original[name];
    }
  };
}
