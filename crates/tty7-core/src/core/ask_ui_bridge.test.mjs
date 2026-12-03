import test from "node:test";
import assert from "node:assert/strict";
import { existsSync, mkdtempSync, readdirSync, readFileSync, rmSync, utimesSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";

import { ASK_NOTICE_PREFIX, installAskUiBridge } from "./ask_ui_bridge.mjs";

const PANE = "42";

function tempDir() {
  return mkdtempSync(join(tmpdir(), "tty7-ask-bridge-"));
}

function parsePairs(body) {
  const pairs = new Map();
  for (const pair of String(body).split(":")) {
    const at = pair.indexOf("=");
    if (at > 0) pairs.set(pair.slice(0, at), pair.slice(at + 1));
  }
  return pairs;
}

const unb64 = (value) => Buffer.from(value ?? "", "base64").toString("utf8");
const b64 = (value) => Buffer.from(String(value ?? ""), "utf8").toString("base64");

async function waitFor(predicate, what, timeout = 3000) {
  const deadline = Date.now() + timeout;
  for (;;) {
    const value = predicate();
    if (value) return value;
    if (Date.now() > deadline) throw new Error(`timed out waiting for ${what}`);
    await new Promise((resolve) => setTimeout(resolve, 5));
  }
}

function requestFile(dir) {
  const name = readdirSync(dir).find((entry) => /^ask-request-[0-9a-f]{16}\.txt$/.test(entry));
  return name ? join(dir, name) : null;
}

async function waitRequest(dir) {
  const path = await waitFor(() => requestFile(dir), "ask-request file");
  const id = path.slice(path.indexOf("ask-request-") + "ask-request-".length, -".txt".length);
  return { path, id, body: readFileSync(path, "utf8") };
}

function claim(dir, id, body = "1") {
  writeFileSync(join(dir, `ask-claim-${id}.txt`), body, { mode: 0o600 });
}

function answer(dir, id, { v = "1", pane = PANE, req = id, tool = id, cancel, answers } = {}) {
  const parts = [`v=${v}`, `pane=${pane}`, `req=${req}`, `tool=${b64(tool)}`];
  if (cancel !== undefined) parts.push(`cancel=${cancel}`);
  if (answers !== undefined) parts.push(`ans=${b64(JSON.stringify(answers))}`);
  const path = join(dir, `ask-answer-${id}.txt`);
  writeFileSync(path, parts.join(":"), { mode: 0o600 });
  return path;
}

function fakeUi(overrides = {}) {
  const calls = [];
  const ui = {
    select(...args) {
      calls.push({ method: "select", self: this, args });
      return "native-select";
    },
    confirm(...args) {
      calls.push({ method: "confirm", self: this, args });
      return "native-confirm";
    },
    input(...args) {
      calls.push({ method: "input", self: this, args });
      return "native-input";
    },
    ...overrides,
  };
  return { ui, calls };
}

function install(dir, { ui, ...rest } = {}) {
  const fake = fakeUi();
  const target = ui ?? fake.ui;
  const events = [];
  const dispose = installAskUiBridge(target, {
    directory: dir,
    pane: PANE,
    emit: (event, details) => events.push({ event, details }),
    pollMs: 10,
    claimTimeoutMs: 150,
    timeoutMs: 1200,
    ...rest,
  });
  return { ui: target, calls: fake.calls, events, dispose };
}

test("select: card answer returns the original choice element", async () => {
  const dir = tempDir();
  const { ui, calls, events, dispose } = install(dir);
  const choices = ["Postgres", { label: "SQLite", description: "embedded" }, "MySQL"];

  const pending = ui.select("Which database?", choices);
  const request = await waitRequest(dir);

  // Request file format.
  const pairs = parsePairs(request.body);
  assert.equal(pairs.get("v"), "1");
  assert.equal(pairs.get("pane"), PANE);
  assert.equal(pairs.get("req"), request.id);
  assert.match(request.id, /^[0-9a-f]{16}$/);
  assert.equal(unb64(pairs.get("tool")), request.id);
  assert.equal(unb64(pairs.get("q")), "Which database?");
  assert.equal(pairs.has("permission"), false);
  const questions = JSON.parse(unb64(pairs.get("opts")));
  assert.equal(questions.length, 1);
  assert.equal(questions[0].question, "Which database?");
  assert.equal(questions[0].multiSelect, false);
  assert.deepEqual(
    questions[0].options.map((option) => [option.index, option.label, option.description]),
    [
      [0, "Postgres", ""],
      [1, "SQLite", "embedded"],
      [2, "MySQL", ""],
    ],
  );

  // Notice emitted before the answer exists.
  assert.equal(events[0].event, "question-asked");
  assert.equal(events[0].details.message, `${ASK_NOTICE_PREFIX}${PANE}|${request.id}`);
  assert.equal(events[0].details.tool_call_id, request.id);

  claim(dir, request.id);
  answer(dir, request.id, { cancel: "0", answers: [{ questionIndex: 0, optionIndexes: [1] }] });

  const value = await pending;
  assert.equal(value, choices[1], "returns the original choice element, not a copy");

  assert.deepEqual(events.at(-1), {
    event: "tool-complete",
    details: { tool_call_id: request.id },
  });
  assert.equal(calls.length, 0, "the native select is never called");
  for (const name of ["ask-request", "ask-answer", "ask-claim"]) {
    assert.equal(existsSync(join(dir, `${name}-${request.id}.txt`)), false, `${name} cleaned`);
  }
  dispose();
  rmSync(dir, { recursive: true, force: true });
});

test("select: a typed answer replaces the options and is returned as text", async () => {
  const dir = tempDir();
  const { ui, calls, dispose } = install(dir);
  const pending = ui.select("Which database?", ["Postgres", "SQLite"]);
  const request = await waitRequest(dir);
  claim(dir, request.id);
  // No option picked, text typed: the card allows this, so the bridge must too.
  answer(dir, request.id, {
    cancel: "0",
    answers: [{ questionIndex: 0, optionIndexes: [], text: "MySQL" }],
  });
  const value = await pending;
  // Pi's select has no "other": a typed-only answer cannot map back to one of
  // its choices, so it ends with no value instead of inventing a string the
  // caller would compare against its own list.
  assert.equal(value, undefined, "an unmappable typed answer ends with no value");
  assert.equal(calls.length, 0, "the native select is never called");
  dispose();
  rmSync(dir, { recursive: true, force: true });
});

test("select: an option plus typed text falls back for a single select", async () => {
  const dir = tempDir();
  const { ui, calls, dispose } = install(dir, { timeoutMs: 400 });
  const pending = ui.select("Which database?", ["Postgres", "SQLite"]);
  const request = await waitRequest(dir);
  claim(dir, request.id);
  // The Rust validator rejects option + text for a single select; so must the
  // bridge, or the card and the agent disagree. The safe recovery is Pi's own
  // prompt, never a silently empty choice.
  answer(dir, request.id, {
    cancel: "0",
    answers: [{ questionIndex: 0, optionIndexes: [0], text: "typed" }],
  });
  const value = await pending;
  assert.equal(value, "native-select", "an invalid answer never becomes a choice");
  assert.equal(calls.length, 1, "the native prompt takes over");
  assert.equal(existsSync(join(dir, `ask-answer-${request.id}.txt`)), false);
  dispose();
  rmSync(dir, { recursive: true, force: true });
});

test("request file carries an expires deadline", async () => {
  const dir = tempDir();
  const { ui, dispose } = install(dir);
  const pending = ui.input("Name?");
  const request = await waitRequest(dir);
  const expires = Number(parsePairs(request.body).get("expires"));
  assert.ok(Number.isFinite(expires), "expires is on the wire");
  assert.ok(expires > Date.now(), "expires is in the future");
  claim(dir, request.id);
  answer(dir, request.id, { cancel: "1" });
  await pending;
  dispose();
  rmSync(dir, { recursive: true, force: true });
});

test("a stale request lease falls back instead of waiting out the timeout", async () => {
  const dir = tempDir();
  const { ui, calls, dispose } = install(dir, { timeoutMs: 5000 });
  const pending = ui.select("Which database?", ["Postgres", "SQLite"]);
  const request = await waitRequest(dir);
  claim(dir, request.id);
  // The UI stopped refreshing the lease: treat it as gone and hand back to Pi.
  const old = new Date(Date.now() - 20000);
  utimesSync(request.path, old, old);
  const value = await pending;
  assert.equal(value, "native-select", "falls back to the native method");
  assert.equal(calls.length, 1, "the native select ran once");
  dispose();
  rmSync(dir, { recursive: true, force: true });
});

test("confirm: Yes is index 0, No is index 1", async () => {
  const dir = tempDir();
  const { ui, calls, events, dispose } = install(dir);

  const yes = ui.confirm("Run tests?", "This may take a while");
  const first = await waitRequest(dir);
  const pairs = parsePairs(first.body);
  assert.equal(unb64(pairs.get("tool")), first.id);
  assert.deepEqual(JSON.parse(unb64(pairs.get("permission"))), {
    summary: "Run tests?",
    detail: "This may take a while",
  });
  const question = JSON.parse(unb64(pairs.get("opts")))[0];
  assert.equal(question.question, "This may take a while");
  assert.deepEqual(
    question.options.map((option) => option.label),
    ["Yes", "No"],
  );
  assert.equal(events[0].event, "permission-request");
  claim(dir, first.id);
  answer(dir, first.id, { cancel: "0", answers: [{ questionIndex: 0, optionIndexes: [0] }] });
  assert.equal(await yes, true);
  assert.deepEqual(readdirSync(dir), []);
  assert.deepEqual(events, [
    { event: "permission-request", details: { message: `${ASK_NOTICE_PREFIX}${PANE}|${first.id}`, tool_call_id: first.id } },
    { event: "tool-complete", details: { tool_call_id: first.id } },
  ]);

  const no = ui.confirm("Delete branch?");
  const second = await waitFor(() => {
    const path = requestFile(dir);
    if (!path) return null;
    const id = path.slice(path.indexOf("ask-request-") + 12, -4);
    return id === first.id ? null : { id, path };
  }, "second ask-request");
  claim(dir, second.id);
  answer(dir, second.id, { cancel: "0", answers: [{ questionIndex: 0, optionIndexes: [1] }] });
  assert.equal(await no, false);
  assert.equal(calls.length, 0);
  dispose();
  rmSync(dir, { recursive: true, force: true });
});

test("confirm: only the optional description yields at the serialized request limit", async (t) => {
  const dir = tempDir();
  const { ui, calls, dispose } = install(dir);
  t.after(() => { dispose(); rmSync(dir, { recursive: true, force: true }); });
  const title = "Write report?";
  const limit = 256 * 1024;
  // With the full description: limit - 3, limit + 1, then a legacy body
  // that is itself at limit - 3. All sizes include the expiry field.
  for (const [characters, fits] of [[64413, true], [64414, false], [65429, false]]) {
    const message = "界".repeat(characters);
    const pending = ui.confirm(title, message);
    const { id, body } = await waitRequest(dir);
    const pairs = parsePairs(body);
    const expires = pairs.get("expires");
    assert.match(expires, /^\d{13}$/);
    const questions = [{
      index: 0, header: title, title, question: message, preview: "", multiSelect: false,
      options: ["Yes", "No"].map((label, index) => ({ index, label, description: "", preview: "" })),
    }];
    const original = `v=1:pane=${PANE}:req=${id}:tool=${b64(id)}:q=${b64(title)}:opts=${b64(JSON.stringify(questions))}:expires=${expires}`;
    const permission = b64(JSON.stringify({ summary: title, detail: "界".repeat(1000) }));
    const described = `${original}:permission=${permission}`;
    assert.ok(Buffer.byteLength(original, "utf8") <= limit);
    assert.equal(Buffer.byteLength(described, "utf8") <= limit, fits);
    assert.ok(Buffer.byteLength(body, "utf8") <= limit, "the desktop must be able to read it");
    assert.equal(pairs.get("permission"), fits ? permission : undefined);
    assert.ok(body.replace(/:permission=[^:]*/, "") === original, "only the optional field can change");
    claim(dir, id);
    answer(dir, id, { cancel: "0", answers: [{ questionIndex: 0, optionIndexes: [0] }] });
    assert.equal(await pending, true);
    assert.deepEqual(readdirSync(dir), []);
  }
  assert.equal(calls.length, 0);
});

test("unclaimed confirm preserves native arguments and finishes the described request", async (t) => {
  const dir = tempDir();
  const { ui, calls, events, dispose } = install(dir);
  t.after(() => { dispose(); rmSync(dir, { recursive: true, force: true }); });
  const message = "📋".repeat(1001);
  const args = ["Allow?", message, { timeout: 5 }];
  const pending = ui.confirm(...args);
  const { id, body } = await waitRequest(dir);
  const description = JSON.parse(unb64(parsePairs(body).get("permission")));
  assert.deepEqual(description, { summary: "Allow?", detail: "📋".repeat(1000) });
  assert.equal(await pending, "native-confirm");
  assert.deepEqual(calls, [{ method: "confirm", self: ui, args }]);
  assert.deepEqual(readdirSync(dir), []);
  assert.deepEqual(events.at(-1), { event: "tool-complete", details: { tool_call_id: id } });
});

test("input: returns the answer text", async () => {
  const dir = tempDir();
  const { ui, calls, dispose } = install(dir);

  const pending = ui.input("Branch name", "feat/");
  const request = await waitRequest(dir);
  const question = JSON.parse(unb64(parsePairs(request.body).get("opts")))[0];
  assert.deepEqual(question.options, []);
  claim(dir, request.id);
  answer(dir, request.id, {
    cancel: "0",
    answers: [{ questionIndex: 0, optionIndexes: [], text: "feat/ask-bridge" }],
  });

  assert.equal(await pending, "feat/ask-bridge");
  assert.equal(calls.length, 0);
  dispose();
  rmSync(dir, { recursive: true, force: true });
});

test("user cancel is not a fallback and never allows", async () => {
  const dir = tempDir();
  const { ui, calls, dispose } = install(dir);

  const selected = ui.select("Pick", ["a", "b"]);
  const first = await waitRequest(dir);
  claim(dir, first.id);
  answer(dir, first.id, { cancel: "1" });
  assert.equal(await selected, undefined);
  assert.equal(existsSync(join(dir, `ask-request-${first.id}.txt`)), false);

  const confirmed = ui.confirm("Allow?", "Write the report");
  const second = await waitFor(() => {
    const path = requestFile(dir);
    if (!path) return null;
    const id = path.slice(path.indexOf("ask-request-") + 12, -4);
    return id === first.id ? null : { id };
  }, "second ask-request");
  claim(dir, second.id);
  answer(dir, second.id, { cancel: "1" });
  assert.equal(await confirmed, false, "a cancelled permission is false, never true");
  assert.deepEqual(readdirSync(dir), []);

  assert.equal(calls.length, 0, "cancel must not resurrect the native prompt");
  dispose();
  rmSync(dir, { recursive: true, force: true });
});

test("no claim falls back to the native method with this and arguments", async () => {
  const dir = tempDir();
  const { ui, calls, dispose } = install(dir, { claimTimeoutMs: 60 });

  const result = await ui.select("Pick", ["a", "b"], { timeout: 5 });
  assert.equal(result, "native-select");
  assert.equal(calls.length, 1);
  assert.equal(calls[0].self, ui, "fallback keeps the caller's this");
  assert.deepEqual(calls[0].args, ["Pick", ["a", "b"], { timeout: 5 }]);
  const leftovers = readdirSync(dir).filter((entry) => /^ask-(request|answer|claim)-/.test(entry));
  assert.deepEqual(leftovers, [], "files are cleaned before falling back");
  dispose();
  rmSync(dir, { recursive: true, force: true });
});

test("fallback propagates the native exception", async () => {
  const dir = tempDir();
  const boom = new Error("native select exploded");
  const { ui, dispose } = install(dir, {
    claimTimeoutMs: 60,
    ui: {
      select() {
        throw boom;
      },
    },
  });
  await assert.rejects(ui.select("Pick", ["a"]), (error) => error === boom);
  dispose();
  rmSync(dir, { recursive: true, force: true });
});

test("AbortSignal stops the wait without falling back", async () => {
  const dir = tempDir();
  const { ui, calls, dispose } = install(dir);
  const controller = new AbortController();

  const pending = ui.select("Pick", ["a", "b"], { signal: controller.signal });
  const request = await waitRequest(dir);
  claim(dir, request.id);
  controller.abort();

  assert.equal(await pending, undefined);
  assert.equal(calls.length, 0, "an aborted ask does not open the native prompt");
  assert.equal(existsSync(join(dir, `ask-request-${request.id}.txt`)), false);

  // Aborting before a claim must not fall back either.
  const early = new AbortController();
  const second = ui.input("Name", "", { signal: early.signal });
  const another = await waitRequest(dir);
  early.abort();
  assert.equal(await second, undefined);
  assert.equal(calls.length, 0);
  assert.equal(existsSync(join(dir, `ask-request-${another.id}.txt`)), false);
  dispose();
  rmSync(dir, { recursive: true, force: true });
});

test("invalid answers fall back to the native prompt and never allow", async () => {
  const invalid = [
    { label: "wrong req", body: { req: "0000000000000000", cancel: "0", answers: [{ questionIndex: 0, optionIndexes: [0] }] } },
    { label: "wrong tool", body: { tool: "ffffffffffffffff", cancel: "0", answers: [{ questionIndex: 0, optionIndexes: [0] }] } },
    { label: "wrong pane", body: { pane: "99", cancel: "0", answers: [{ questionIndex: 0, optionIndexes: [0] }] } },
    { label: "wrong version", body: { v: "2", cancel: "0", answers: [{ questionIndex: 0, optionIndexes: [0] }] } },
    { label: "option out of range", body: { cancel: "0", answers: [{ questionIndex: 0, optionIndexes: [7] }] } },
    { label: "question out of range", body: { cancel: "0", answers: [{ questionIndex: 3, optionIndexes: [0] }] } },
    { label: "two options on a single select", body: { cancel: "0", answers: [{ questionIndex: 0, optionIndexes: [0, 1] }] } },
    { label: "no option chosen", body: { cancel: "0", answers: [{ questionIndex: 0, optionIndexes: [] }] } },
    { label: "missing question", body: { cancel: "0", answers: [] } },
    { label: "missing cancel flag", body: { answers: [{ questionIndex: 0, optionIndexes: [0] }] } },
    { label: "garbage json", body: { cancel: "0", rawAns: "not-json" } },
  ];

  for (const item of invalid) {
    const dir = tempDir();
    const { ui, calls, dispose } = install(dir, { claimTimeoutMs: 60 });
    const pending = ui.select("Pick", ["a", "b"]);
    const request = await waitRequest(dir);
    claim(dir, request.id);
    const parts = [
      `v=${item.body.v ?? "1"}`,
      `pane=${item.body.pane ?? PANE}`,
      `req=${item.body.req ?? request.id}`,
      `tool=${b64(item.body.tool ?? request.id)}`,
    ];
    if (item.body.cancel !== undefined) parts.push(`cancel=${item.body.cancel}`);
    if (item.body.rawAns !== undefined) parts.push(`ans=${b64(item.body.rawAns)}`);
    else if (item.body.answers !== undefined) {
      parts.push(`ans=${b64(JSON.stringify(item.body.answers))}`);
    }
    writeFileSync(join(dir, `ask-answer-${request.id}.txt`), parts.join(":"), { mode: 0o600 });

    assert.equal(await pending, "native-select", `falls back: ${item.label}`);
    assert.equal(calls.length, 1, `native prompt ran once: ${item.label}`);
    assert.equal(existsSync(join(dir, `ask-answer-${request.id}.txt`)), false, `answer cleaned: ${item.label}`);
    dispose();
    rmSync(dir, { recursive: true, force: true });
  }
});

test("timeout returns empty without allowing", async () => {
  const dir = tempDir();
  const { ui, calls, dispose } = install(dir, { timeoutMs: 80 });

  const selection = ui.select("Pick", ["a", "b"]);
  const request = await waitRequest(dir);
  claim(dir, request.id);
  assert.equal(await selection, undefined);

  const confirmation = ui.confirm("Allow?", "Write the report");
  const second = await waitFor(() => {
    const path = requestFile(dir);
    if (!path) return null;
    const id = path.slice(path.indexOf("ask-request-") + 12, -4);
    return id === request.id ? null : { id };
  }, "second ask-request");
  claim(dir, second.id);
  assert.equal(await confirmation, false, "a timed-out permission is false");
  assert.deepEqual(readdirSync(dir), []);
  assert.equal(calls.length, 0);
  dispose();
  rmSync(dir, { recursive: true, force: true });
});

test("dispose restores the native methods and cancels in-flight asks", async () => {
  const dir = tempDir();
  const { ui, calls } = fakeUi();
  const native = { select: ui.select, confirm: ui.confirm, input: ui.input };
  const events = [];
  const dispose = installAskUiBridge(ui, {
    directory: dir,
    pane: PANE,
    emit: (event, details) => events.push({ event, details }),
    pollMs: 10,
    claimTimeoutMs: 5000,
    timeoutMs: 10000,
  });

  const pending = ui.select("Pick", ["a", "b"]);
  const request = await waitRequest(dir);
  claim(dir, request.id);

  dispose();

  assert.equal(ui.select, native.select, "the native method is back immediately");
  assert.equal(await pending, undefined, "an in-flight ask resolves empty on dispose");
  assert.equal(calls.length, 0, "dispose must not open the native prompt");
  assert.equal(existsSync(join(dir, `ask-request-${request.id}.txt`)), false);
  assert.equal(events.at(-1).event, "tool-complete");
  assert.equal(events.at(-1).details.tool_call_id, request.id);
  rmSync(dir, { recursive: true, force: true });
});

test("dispose is idempotent and restores every wrapped method", async () => {
  const dir = tempDir();
  const { ui } = fakeUi();
  const originals = { select: ui.select, confirm: ui.confirm, input: ui.input };
  const dispose = installAskUiBridge(ui, { directory: dir, pane: PANE, emit() {}, pollMs: 10 });

  assert.notEqual(ui.select, originals.select);
  assert.notEqual(ui.confirm, originals.confirm);
  assert.notEqual(ui.input, originals.input);

  dispose();
  dispose();
  assert.equal(ui.select, originals.select);
  assert.equal(ui.confirm, originals.confirm);
  assert.equal(ui.input, originals.input);
  rmSync(dir, { recursive: true, force: true });
});

test("pre-aborted signals create no request and never fall back", async () => {
  const dir = tempDir();
  const { ui, calls, events, dispose } = install(dir);
  const controller = new AbortController();
  controller.abort();
  const options = { signal: controller.signal };
  assert.equal(await ui.select("Pick", ["a"], options), undefined);
  assert.equal(await ui.confirm("Allow?", "Message", options), false);
  assert.equal(await ui.input("Name", "placeholder", options), undefined);
  assert.equal(calls.length, 0);
  assert.deepEqual(events, []);
  assert.deepEqual(readdirSync(dir), []);
  dispose();
  rmSync(dir, { recursive: true, force: true });
});

test("claim content must be exactly 1", async () => {
  const dir = tempDir();
  const { ui, calls, dispose } = install(dir, { claimTimeoutMs: 80 });
  const pending = ui.select("Pick", ["a"]);
  const request = await waitRequest(dir);
  claim(dir, request.id, "10");
  answer(dir, request.id, { cancel: "0", answers: [{ questionIndex: 0, optionIndexes: [0] }] });
  assert.equal(await pending, "native-select");
  assert.equal(calls.length, 1);
  assert.deepEqual(readdirSync(dir), []);
  dispose();
  rmSync(dir, { recursive: true, force: true });
});

test("nothing to wrap returns a noop", async () => {
  const dir = tempDir();
  assert.equal(typeof installAskUiBridge(undefined, { directory: dir, pane: PANE }), "function");
  assert.equal(installAskUiBridge({}, { directory: dir, pane: PANE })(), undefined);

  const empty = {};
  installAskUiBridge(empty, { directory: dir, pane: PANE })();
  assert.deepEqual(Object.keys(empty), [], "no methods are added");

  const { ui } = fakeUi();
  const native = ui.select;
  installAskUiBridge(ui, { directory: dir, pane: "not-digits" })();
  assert.equal(ui.select, native, "a non-numeric pane is not installable");
  rmSync(dir, { recursive: true, force: true });
});
