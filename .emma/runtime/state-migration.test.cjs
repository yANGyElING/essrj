"use strict";

const test = require("node:test");
const assert = require("node:assert/strict");
const fs = require("node:fs");
const path = require("node:path");
const os = require("node:os");
const { spawnSync } = require("node:child_process");
const { migrateSessions } = require("./state-migration.cjs");
const workflow = require("./workflow.cjs");
const TIME = "2026-09-29T10:00:00.000Z";

function fixture(t) {
	const projectDir = fs.mkdtempSync(path.join(os.tmpdir(), "emma-migration-"));
	t.after(() => fs.rmSync(projectDir, { recursive: true, force: true }));
	return { projectDir };
}
function task(options, suffix, files) {
	const sessionDir = path.join(options.projectDir, ".emma", "sessions", `20260929100000_${suffix}`);
	fs.mkdirSync(sessionDir, { recursive: true });
	for (const [name, value] of Object.entries(files))
		fs.writeFileSync(path.join(sessionDir, name), typeof value === "string" ? value : JSON.stringify(value));
	return sessionDir;
}
function paused(command = "shape", changes = {}) {
	return { status: "stashed", lastCommand: command, intent: "recorded intent", planStatus: "draft",
		stashedAt: TIME, runtime: "shared", ...changes };
}
function canonical(command = "shape", changes = {}) {
	return { status: "stashed", command, intent: "recorded intent", planStatus: "draft", updatedAt: TIME, ...changes };
}

test("empty dry-run and apply create no task records", t => {
	const options = fixture(t);
	assert.deepEqual(migrateSessions(options).tasks, []);
	assert.deepEqual(migrateSessions({ ...options, apply: true }).tasks, []);
	assert.equal(fs.existsSync(path.join(options.projectDir, ".emma")), false);
});

test("dry-run leaves raw bytes; apply backs up and preserves events and custom handoff", t => {
	const options = fixture(t);
	const handoff = path.join(options.projectDir, "custom.md");
	const old = paused("shape", { handoff });
	const dir = task(options, "full_pi_id", { "resume.json": old, "prd.md": "# Task\n" });
	const bytes = fs.readFileSync(path.join(dir, "resume.json"));
	const dry = migrateSessions(options);
	assert.equal(dry.tasks[0].action, "convert");
	assert.deepEqual(fs.readFileSync(path.join(dir, "resume.json")), bytes);
	assert.equal(fs.existsSync(path.join(dir, "status.json")), false);
	assert.equal(fs.existsSync(path.join(options.projectDir, ".emma", "state-backups")), false);
	const applied = migrateSessions({ ...options, apply: true });
	assert.equal(applied.errors, 0);
	assert.deepEqual(fs.readFileSync(path.join(applied.tasks[0].backup, "resume.json")), bytes);
	assert.equal(fs.readFileSync(path.join(dir, "prd.md"), "utf8"), "# Task\n");
	assert.deepEqual(workflow.readStatus(dir), canonical("shape", { handoff }));
	assert.equal(fs.existsSync(path.join(dir, "resume.json")), false);
	assert.equal(migrateSessions({ ...options, apply: true }).tasks[0].action, "unchanged");
	// The byte backup can restore the original historical record exactly.
	fs.copyFileSync(path.join(applied.tasks[0].backup, "resume.json"), path.join(dir, "resume.json"));
	assert.deepEqual(fs.readFileSync(path.join(dir, "resume.json")), bytes);
});

test("active, closed, build with historical from=plan, and retired records keep semantics", t => {
	const options = fixture(t);
	const active = task(options, "active", { "status.json": { status: "shape", command: "shape", intent: "goal", planStatus: "draft",
		updatedAt: TIME, mainArtifact: "prd.md", artifactCommand: "shape", from: "no_session", runtime: "shared" } });
	const closed = task(options, "closed", { "status.json": { status: "completed", command: "hunt", intent: "diagnosis",
		updatedAt: "2026-01-01T00:00:00Z", closedAt: TIME } });
	const build = task(options, "build", { "resume.json": paused("build", { planStatus: "approved", from: "plan" }), "implement.md": "# Plan" });
	const retired = task(options, "retired", { "resume.json": paused("plan") });
	const direct = task(options, "direct", { "status.json": { status: "direct", command: "direct", updatedAt: TIME, intent: "old work" } });
	const result = migrateSessions({ ...options, apply: true });
	assert.equal(result.errors, 0);
	assert.equal(workflow.readStatus(active).status, "shape");
	assert.equal(workflow.readStatus(closed).updatedAt, TIME);
	assert.equal(workflow.readStatus(closed).status, "completed");
	assert.equal(workflow.readStatus(build).command, "build");
	assert.equal(workflow.readStatus(build).planStatus, "approved");
	assert.equal(workflow.readStatus(retired).command, "plan");
	assert.equal(workflow.readStatus(direct).status, "direct");
	assert.throws(() => workflow.validateSessionState(workflow.readStatus(retired), retired), /Unsupported/);
	assert.throws(() => workflow.validateSessionState(workflow.readStatus(direct), direct), /Unsupported/);
});

test("full semantic comparison detects authorization, intent, handoff and event conflicts", t => {
	const options = fixture(t);
	for (const [field, value] of Object.entries({ command: "hunt", intent: "different", planStatus: "approved",
		handoff: "custom.md", updatedAt: "2026-10-01T00:00:00.000Z", status: "shape" })) {
		task(options, field, { "status.json": canonical("shape", { [field]: value }), "resume.json": paused() });
	}
	const result = migrateSessions({ ...options, apply: true });
	assert.equal(result.errors, 6);
	for (const row of result.tasks) assert.match(row.error, /Conflicting|authorization/);
	for (const row of result.tasks) {
		const dir = path.join(options.projectDir, ".emma", "sessions", row.session);
		assert.equal(fs.existsSync(path.join(dir, "resume.json")), true);
	}
});

test("corrupt, unknown, and missing authorization are reported without modification", t => {
	const options = fixture(t);
	const dirs = [
		task(options, "corrupt", { "status.json": "not json" }),
		task(options, "approval", { "resume.json": paused("build", { planStatus: undefined }), "implement.md": "# Existing file" }),
		task(options, "draft", { "status.json": { status: "shape", command: "shape", intent: "goal", updatedAt: TIME } }),
		task(options, "unknown", { "resume.json": paused("shape", { surprise: "data" }) }),
		task(options, "time", { "resume.json": paused("shape", { stashedAt: undefined }) }),
	];
	const before = dirs.map(dir => fs.readdirSync(dir).map(name => [name, fs.readFileSync(path.join(dir, name), "utf8")]));
	const result = migrateSessions({ ...options, apply: true });
	assert.equal(result.errors, dirs.length);
	for (let i = 0; i < dirs.length; i++) assert.deepEqual(fs.readdirSync(dirs[i]).map(name => [name, fs.readFileSync(path.join(dirs[i], name), "utf8")]), before[i]);
});

test("equivalent residue cleanup failure blocks task writes, retry only cleans without time refresh", t => {
	const options = fixture(t);
	const dir = task(options, "pi_id", { "resume.json": paused() });
	const healthy = task(options, "healthy_id", { "resume.json": paused() });
	const originalUnlink = fs.unlinkSync;
	fs.unlinkSync = file => {
		if (file === path.join(dir, "resume.json")) throw new Error("injected cleanup failure");
		return originalUnlink(file);
	};
	let result;
	try { result = migrateSessions({ ...options, apply: true }); }
	finally { fs.unlinkSync = originalUnlink; }
	assert.equal(result.errors, 1);
	assert.equal(result.tasks.find(row => row.session.endsWith("_pi_id")).action, "incomplete");
	assert.equal(fs.existsSync(path.join(healthy, "resume.json")), false);
	const before = fs.readFileSync(path.join(dir, "status.json"));
	const current = workflow.readStatus(dir);
	assert.equal(current.updatedAt, TIME);
	assert.throws(() => workflow.validateSessionState(current, dir), /migration incomplete/);
	assert.throws(() => workflow.adoptSession({ ...options, piSessionId: "pi_id", piSessionPersisted: true,
		session: path.basename(dir) }), /migration incomplete/);
	const retry = migrateSessions({ ...options, apply: true });
	assert.equal(retry.errors, 0);
	assert.equal(retry.tasks.find(row => row.session.endsWith("_pi_id")).action, "cleanup-only");
	assert.deepEqual(fs.readFileSync(path.join(dir, "status.json")), before);
	assert.equal(fs.existsSync(path.join(dir, "resume.json")), false);
	assert.equal(workflow.validateSessionState(workflow.readStatus(dir), dir).name, "shape");
});

test("backup failure prevents all mutation of that task", t => {
	const options = fixture(t);
	const dir = task(options, "backup", { "resume.json": paused() });
	const copy = fs.copyFileSync;
	fs.copyFileSync = () => { throw new Error("injected backup failure"); };
	let result;
	try { result = migrateSessions({ ...options, apply: true }); }
	finally { fs.copyFileSync = copy; }
	assert.equal(result.errors, 1);
	assert.equal(fs.existsSync(path.join(dir, "resume.json")), true);
	assert.equal(fs.existsSync(path.join(dir, "status.json")), false);
});

test("status commit failure leaves original paused data and backup intact", t => {
	const options = fixture(t);
	const dir = task(options, "commit", { "resume.json": paused() });
	const before = fs.readFileSync(path.join(dir, "resume.json"));
	const rename = fs.renameSync;
	fs.renameSync = (from, to) => {
		if (to === path.join(dir, "status.json")) throw new Error("injected status commit failure");
		return rename(from, to);
	};
	let result;
	try { result = migrateSessions({ ...options, apply: true }); }
	finally { fs.renameSync = rename; }
	assert.equal(result.errors, 1);
	assert.deepEqual(fs.readFileSync(path.join(dir, "resume.json")), before);
	assert.deepEqual(fs.readFileSync(path.join(result.tasks[0].backup, "resume.json")), before);
	assert.equal(fs.existsSync(path.join(dir, "status.json")), false);
});

test("equivalent normalized timestamps and redundant ownership metadata clean safely", t => {
	const options = fixture(t);
	const dir = task(options, "equivalent", { "status.json": canonical(),
		"resume.json": paused("shape", { stashedAt: "2026-09-29T10:00:00Z", from: "hunt", mainArtifact: "prd.md", artifactCommand: "shape" }) });
	const before = fs.readFileSync(path.join(dir, "status.json"));
	const result = migrateSessions({ ...options, apply: true });
	assert.equal(result.errors, 0);
	assert.equal(result.tasks[0].action, "cleanup-only");
	assert.deepEqual(fs.readFileSync(path.join(dir, "status.json")), before);
	assert.equal(fs.existsSync(path.join(dir, "resume.json")), false);
});

test("CLI dry-run/apply is executable on an isolated project", t => {
	const options = fixture(t);
	task(options, "cli_id", { "resume.json": paused() });
	for (const mode of ["--dry-run", "--apply", "--apply"]) {
		const run = spawnSync(process.execPath, [path.join(__dirname, "state-migration.cjs"), mode, "--project", options.projectDir], { encoding: "utf8" });
		assert.equal(run.status, 0, run.stderr);
		assert.equal(JSON.parse(run.stdout).errors, 0);
	}
	const bad = spawnSync(process.execPath, [path.join(__dirname, "state-migration.cjs"), "--apply", "--dry-run"], { encoding: "utf8" });
	assert.equal(bad.status, 1);
	assert.match(bad.stderr, /exactly one/);
});
