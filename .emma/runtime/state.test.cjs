"use strict";

const test = require("node:test");
const assert = require("node:assert/strict");
const fs = require("node:fs");
const os = require("node:os");
const path = require("node:path");
const { spawnSync } = require("node:child_process");
const { pathToFileURL } = require("node:url");
const workflow = require("./workflow.cjs");
const helper = require("./helper.cjs");

function fixture(t, piSessionId = "pi_full_id") {
	const projectDir = fs.mkdtempSync(path.join(os.tmpdir(), "emma-state-"));
	t.after(() => fs.rmSync(projectDir, { recursive: true, force: true }));
	return { projectDir, piSessionId, piSessionPersisted: true };
}
function enter(options, command = "shape", intent = "first goal") {
	return workflow.enterCommand({ ...options, command, intent });
}
function state(task) { return workflow.readStatus(task.sessionDir); }
function pause(options, task, extra = {}) {
	return workflow.handoffSession({ ...options, session: task.sessionId, content: "Continue this task", ...extra });
}
function inject(t, method, replacement) {
	const original = fs[method];
	fs[method] = (...args) => replacement(original, ...args);
	t.after(() => { fs[method] = original; });
}

test("minimal single-file lifecycle and same-stage intent persistence", t => {
	const options = fixture(t);
	const task = enter(options);
	const original = state(task);
	assert.deepEqual(Object.keys(original).sort(), ["status", "command", "intent", "planStatus", "updatedAt"].sort());
	assert.equal(original.planStatus, "draft");
	enter(options, "shape", "second goal");
	assert.equal(state(task).intent, "second goal");
	const unchanged = fs.readFileSync(path.join(task.sessionDir, "status.json"), "utf8");
	enter(options, "shape", "second goal");
	assert.equal(fs.readFileSync(path.join(task.sessionDir, "status.json"), "utf8"), unchanged);
	fs.writeFileSync(path.join(task.sessionDir, "implement.md"), "# Approved applicable plan\n");
	const build = enter(options, "build", "");
	assert.equal(build.artifact, path.join(task.sessionDir, "implement.md"));
	assert.equal(state(task).planStatus, "approved");
	assert.ok(fs.existsSync(path.join(task.sessionDir, "report.md")));
	enter(options, "hunt", "Investigate");
	assert.equal(state(task).status, "hunt");
	const saved = pause(options, task);
	assert.equal(saved.paused, true);
	assert.equal(state(task).status, "stashed");
	assert.equal(state(task).command, "hunt");
	assert.equal(fs.existsSync(path.join(task.sessionDir, "resume.json")), false);
	assert.equal(workflow.latestSessionState(options.projectDir, options.piSessionId).active, false);
	assert.equal(helper.sessionStatus(options.projectDir, options.piSessionId).status, null);
	assert.throws(() => enter(options, "hunt"), /paused/);
	const adopted = workflow.adoptSession({ ...options, session: task.sessionId });
	assert.equal(adopted.sessionDir, task.sessionDir);
	assert.equal(adopted.talk, path.join(task.sessionDir, "talk.md"));
	assert.equal(state(task).status, "hunt");
	workflow.closeSession(options);
	assert.equal(state(task).status, "completed");
	assert.equal(workflow.latestSessionState(options.projectDir, options.piSessionId), null);
	assert.throws(() => workflow.adoptSession({ ...options, session: task.sessionId }), /completed or released/);
	assert.equal(enter(options, "shape", "new task").action, "created");
	workflow.closeSession(options, "leave");
	assert.equal(workflow.latestSessionState(options.projectDir, options.piSessionId), null);
});

test("automatic pause needs no handoff; latest closed never falls back", t => {
	const options = fixture(t, "exact_id");
	const first = enter(options);
	workflow.invalidateLatestSession(options.projectDir, options.piSessionId);
	assert.equal(state(first).status, "stashed");
	assert.equal(fs.existsSync(path.join(first.sessionDir, "handoff.md")), false);
	workflow.adoptSession({ ...options, session: first.sessionId });
	workflow.closeSession(options, "leave");
	const second = enter(options, "hunt", "new diagnostic task");
	workflow.closeSession(options);
	assert.equal(workflow.latestSession(options.projectDir, options.piSessionId), null);
	assert.equal(helper.sessionStatus(options.projectDir, options.piSessionId).status, null);
	assert.equal(state(second).status, "completed");
});

test("Pi ID matches entire suffix including underscores", t => {
	const options = fixture(t, "prefix_foo");
	const task = enter(options);
	assert.equal(workflow.latestSessionState(options.projectDir, "foo"), null);
	assert.equal(workflow.piIdFromSessionName(task.sessionId), "prefix_foo");
	assert.equal(workflow.latestSessionState(options.projectDir, "prefix_foo").sessionId, task.sessionId);
	const listed = workflow.listResumableSessions(options.projectDir, "foo");
	assert.equal(listed.sessions[0].sessionId, task.sessionId);
});

test("invalid authorization and retired stages are readable, never executable", t => {
	const options = fixture(t);
	const task = enter(options);
	const file = path.join(task.sessionDir, "status.json");
	const original = state(task);
	for (const invalid of [
		{ ...original, status: "build", command: "build", planStatus: undefined },
		{ ...original, status: "stashed", command: "build", planStatus: "draft" },
		{ ...original, status: "plan", command: "plan" },
	]) {
		fs.writeFileSync(file, JSON.stringify(invalid));
		assert.equal(workflow.readStatus(task.sessionDir).command, invalid.command);
		assert.throws(() => workflow.latestSessionState(options.projectDir, options.piSessionId));
		assert.throws(() => workflow.adoptSession({ ...options, session: task.sessionId }));
	}
	fs.writeFileSync(file, JSON.stringify({ ...original, command: "hunt" }));
	assert.throws(() => workflow.readStatus(task.sessionDir), /must equal command/);
});

test("handoff commit failure keeps active status and does not report pause", t => {
	const options = fixture(t);
	const task = enter(options);
	const before = fs.readFileSync(path.join(task.sessionDir, "status.json"));
	inject(t, "renameSync", (original, from, to) => {
		if (to === path.join(task.sessionDir, "status.json")) throw new Error("injected status failure");
		return original(from, to);
	});
	assert.throws(() => pause(options, task), /injected status failure/);
	assert.deepEqual(fs.readFileSync(path.join(task.sessionDir, "status.json")), before);
	assert.equal(state(task).status, "shape");
	assert.equal(fs.existsSync(path.join(task.sessionDir, "handoff.md")), true);
});

test("adopt moves only paused source, returns new materials, and pauses current", t => {
	const sourceOptions = fixture(t, "source_id");
	const source = enter(sourceOptions);
	fs.writeFileSync(path.join(source.sessionDir, "talk.md"), "talk context");
	pause(sourceOptions, source);
	const targetOptions = { ...sourceOptions, piSessionId: "target_id" };
	const current = enter(targetOptions, "hunt", "other task");
	const original = fs.renameSync;
	inject(t, "renameSync", (rename, from, to) => {
		if (from === source.sessionDir) assert.equal(workflow.readStatus(from).status, "stashed");
		return rename(from, to);
	});
	const adopted = workflow.adoptSession({ ...targetOptions, session: source.sessionId });
	assert.notEqual(adopted.sessionDir, source.sessionDir);
	assert.equal(fs.existsSync(source.sessionDir), false);
	assert.equal(fs.readFileSync(adopted.talk, "utf8"), "talk context");
	assert.equal(fs.readFileSync(adopted.handoff, "utf8"), "Continue this task\n");
	assert.equal(state(current).status, "stashed");
	assert.equal(workflow.readStatus(adopted.sessionDir).status, "shape");
	assert.notEqual(original, fs.renameSync);
});

test("adopt rollback restores both snapshots on move or activation failure", t => {
	for (const failure of ["move", "activate"]) {
		const options = fixture(t, `source_${failure}`);
		const source = enter(options);
		const targetOptions = { ...options, piSessionId: `target_${failure}` };
		const current = enter(targetOptions, "hunt", "other task");
		const beforeSource = fs.readFileSync(path.join(source.sessionDir, "status.json"));
		const beforeCurrent = fs.readFileSync(path.join(current.sessionDir, "status.json"));
		const rename = fs.renameSync;
		let failed = false;
		fs.renameSync = (from, to) => {
			if (!failed && (failure === "move" ? from === source.sessionDir
				: path.basename(to) === "status.json" && to !== path.join(source.sessionDir, "status.json") && to !== path.join(current.sessionDir, "status.json"))) {
				failed = true; throw new Error(`injected ${failure}`);
			}
			return rename(from, to);
		};
		try { assert.throws(() => workflow.adoptSession({ ...targetOptions, session: source.sessionId }), /injected/); }
		finally { fs.renameSync = rename; }
		assert.equal(failed, true);
		assert.deepEqual(fs.readFileSync(path.join(source.sessionDir, "status.json")), beforeSource);
		assert.deepEqual(fs.readFileSync(path.join(current.sessionDir, "status.json")), beforeCurrent);
		assert.equal(fs.readdirSync(path.join(options.projectDir, ".emma", "sessions")).length, 2);
	}
});

test("older same-Pi paused task rebinds rather than activating under newer task", t => {
	const options = fixture(t);
	const source = enter(options);
	pause(options, source);
	// Simulate a newer record already present in the same native Pi conversation.
	const newerName = workflow.sessionIdForPiSession(options.piSessionId, new Date(Date.now() + 1000));
	const newerDir = path.join(options.projectDir, ".emma", "sessions", newerName);
	fs.mkdirSync(newerDir);
	fs.writeFileSync(path.join(newerDir, "status.json"), JSON.stringify({ ...state(source), status: "completed" }));
	const adopted = workflow.adoptSession({ ...options, session: source.sessionId });
	assert.notEqual(adopted.sessionId, source.sessionId);
	assert.ok(adopted.sessionId > newerName);
	assert.equal(workflow.latestSessionState(options.projectDir, options.piSessionId).sessionId, adopted.sessionId);
});

test("custom handoff pointer survives adoption; explicit default pointer follows the moved task", t => {
	for (const custom of [false, true]) {
		const options = fixture(t, `source_${custom}`);
		const source = enter(options);
		const customPath = path.join(options.projectDir, "notes", "custom.md");
		pause(options, source, custom ? { path: customPath } : {});
		if (!custom) {
			const file = path.join(source.sessionDir, "status.json");
			fs.writeFileSync(file, JSON.stringify({ ...state(source), handoff: path.join(source.sessionDir, "handoff.md") }));
		}
		const adopted = workflow.adoptSession({ ...options, piSessionId: `target_${custom}`, session: source.sessionId });
		assert.equal(adopted.handoff, custom ? customPath : path.join(adopted.sessionDir, "handoff.md"));
		assert.equal(workflow.readStatus(adopted.sessionDir).handoff, custom ? customPath : undefined);
		assert.equal(fs.readFileSync(adopted.handoff, "utf8"), "Continue this task\n");
	}
});

test("adopt rollback also restores source after failure pausing the current binding", t => {
	const options = fixture(t, "source");
	const source = enter(options);
	pause(options, source);
	const target = { ...options, piSessionId: "target" };
	const current = enter(target, "hunt", "other");
	const before = [source, current].map(task => fs.readFileSync(path.join(task.sessionDir, "status.json")));
	let failed = false;
	inject(t, "renameSync", (rename, from, to) => {
		if (!failed && to === path.join(current.sessionDir, "status.json")) {
			failed = true; throw new Error("current pause failed");
		}
		return rename(from, to);
	});
	assert.throws(() => workflow.adoptSession({ ...target, session: source.sessionId }), /current pause failed/);
	for (const [i, task] of [source, current].entries())
		assert.deepEqual(fs.readFileSync(path.join(task.sessionDir, "status.json")), before[i]);
});

test("paused and closed status files grant no write scope; active build derives scope from contract", t => {
	const options = fixture(t);
	const source = enter(options);
	assert.equal(helper.guardToolCall({ toolName: "write", input: { path: "business.js" } }, options.projectDir, options.piSessionId).block, true);
	fs.writeFileSync(path.join(source.sessionDir, "implement.md"), "# Approved plan");
	enter(options, "build", "");
	assert.equal(helper.guardToolCall({ toolName: "write", input: { path: "business.js" } }, options.projectDir, options.piSessionId), undefined);
	pause(options, source);
	assert.equal(helper.sessionStatus(options.projectDir, options.piSessionId).status, null);
	workflow.adoptSession({ ...options, session: source.sessionId });
	workflow.closeSession(options);
	assert.equal(helper.sessionStatus(options.projectDir, options.piSessionId).status, null);
});

test("ESSRJ reads single status, exact Pi suffix and hides closed bindings", t => {
	const options = fixture(t, "prefix_footer_id");
	const source = enter(options);
	const dataUrl = pathToFileURL(path.join(__dirname, "essrj", "data.ts")).href;
	function footer(piId) {
		const run = spawnSync(process.execPath, ["--experimental-strip-types", "--input-type=module", "-e",
			`import { collectEmmaData } from ${JSON.stringify(dataUrl)}; console.log(JSON.stringify(collectEmmaData(${JSON.stringify(options.projectDir)}, {session_id: ${JSON.stringify(piId)}})));`], { encoding: "utf8" });
		assert.equal(run.status, 0, run.stderr);
		return JSON.parse(run.stdout);
	}
	assert.equal(footer(options.piSessionId).workflowStatus, "shape");
	assert.equal(footer("footer_id").workflowStatus, "no_session");
	pause(options, source);
	assert.equal(footer(options.piSessionId).workflowStatus, "stashed");
	workflow.adoptSession({ ...options, session: source.sessionId });
	workflow.closeSession(options);
	assert.equal(footer(options.piSessionId).workflowStatus, "no_session");
});

test("ordinary handoff creates no Emma state", t => {
	const options = fixture(t);
	const saved = workflow.handoffSession({ projectDir: options.projectDir, content: "ordinary continuation" });
	assert.equal(saved.paused, false);
	assert.equal(fs.existsSync(path.join(options.projectDir, ".emma")), false);
});
