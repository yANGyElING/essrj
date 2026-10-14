"use strict";

const fs = require("node:fs");
const path = require("node:path");
const crypto = require("node:crypto");
const { isDeepStrictEqual } = require("node:util");
const { ACTIVE_STATUSES, CLOSED_STATUSES, STATE_FIELDS, readObject, validateStateShape, atomicWrite,
	piIdFromSessionName } = require("./state.cjs");
const { loadCommandContract, acquireBindingsLock } = require("./workflow.cjs");

const LEGACY_FIELDS = new Set([...STATE_FIELDS, "lastCommand", "mainArtifact", "artifactCommand", "from",
	"runtime", "stashedAt", "closedAt"]);

function normalizeLegacyState(raw, sessionDir, emmaRoot) {
	const unknown = Object.keys(raw).filter(field => !LEGACY_FIELDS.has(field));
	if (unknown.length) throw new Error(`Unknown state fields: ${unknown.join(", ")}`);
	if (raw.command !== undefined && raw.lastCommand !== undefined && raw.command !== raw.lastCommand)
		throw new Error("Conflicting command and lastCommand");
	const command = raw.command ?? raw.lastCommand;
	const eventTime = raw.status === "stashed" ? raw.stashedAt ?? raw.updatedAt
		: CLOSED_STATUSES.has(raw.status) ? raw.closedAt ?? raw.updatedAt : raw.updatedAt;
	const value = {
		status: raw.status,
		command,
		intent: raw.intent === undefined ? "" : raw.intent,
		...(raw.planStatus !== undefined ? { planStatus: raw.planStatus } : {}),
		...(raw.handoff !== undefined ? { handoff: raw.handoff } : {}),
		updatedAt: eventTime,
	};
	validateStateShape(value);
	value.updatedAt = new Date(eventTime).toISOString();
	// Current stages require explicit authorization; artifacts never supply missing approval.
	if (ACTIVE_STATUSES.has(command)) {
		const contract = loadCommandContract(emmaRoot, command);
		if (contract.planState && value.planStatus !== contract.planState)
			throw new Error(`Missing or invalid ${command} authorization`);
		if (!CLOSED_STATUSES.has(value.status) && contract.planState === "approved") {
			const artifact = path.join(sessionDir, contract.artifact);
			if (!fs.lstatSync(artifact).isFile()) throw new Error(`Invalid approved artifact: ${artifact}`);
		}
	}
	return value;
}

function optionalObject(file) {
	try { return readObject(file); }
	catch (error) { if (error.code === "ENOENT") return null; throw error; }
}

function planTask(sessionDir, emmaRoot) {
	const status = optionalObject(path.join(sessionDir, "status.json"));
	const resume = optionalObject(path.join(sessionDir, "resume.json"));
	if (!status && !resume) return { action: "ignored" };
	const normalizedStatus = status && normalizeLegacyState(status, sessionDir, emmaRoot);
	const normalizedResume = resume && normalizeLegacyState(resume, sessionDir, emmaRoot);
	if (resume && normalizedResume.status !== "stashed") throw new Error("resume.json is not a paused state");
	if (status && resume && !isDeepStrictEqual(normalizedStatus, normalizedResume))
		throw new Error("Conflicting status.json and resume.json semantics");
	const state = normalizedStatus || normalizedResume;
	const rewrite = !status || !isDeepStrictEqual(status, state);
	return { action: rewrite ? "convert" : resume ? "cleanup-only" : "unchanged", state,
		rewrite, cleanup: Boolean(resume) };
}

function backupTask(sessionDir, backupDir) {
	fs.mkdirSync(backupDir, { recursive: true });
	for (const name of ["status.json", "resume.json"]) {
		const file = path.join(sessionDir, name);
		try {
			if (!fs.lstatSync(file).isFile()) throw new Error(`Cannot back up non-regular state: ${file}`);
			fs.copyFileSync(file, path.join(backupDir, name), fs.constants.COPYFILE_EXCL);
		} catch (error) { if (error.code !== "ENOENT") throw error; }
	}
}

function migrateSessions(options = {}) {
	const projectDir = path.resolve(options.projectDir || process.cwd());
	const emmaDir = path.basename(projectDir).toLowerCase() === ".emma" ? projectDir : path.join(projectDir, ".emma");
	const sessionsDir = path.join(emmaDir, "sessions");
	const emmaRoot = path.resolve(options.emmaRoot || path.join(__dirname, ".."));
	const apply = options.apply === true;
	const backupRoot = path.resolve(options.backupDir || path.join(emmaDir, "state-backups", `${Date.now()}-${crypto.randomUUID()}`));
	const withinSessions = path.relative(sessionsDir, backupRoot);
	if (!withinSessions || (!withinSessions.startsWith("..") && !path.isAbsolute(withinSessions)))
		throw new Error("State backups must be outside sessions");
	if (!fs.existsSync(sessionsDir)) return { mode: apply ? "apply" : "dry-run", tasks: [], errors: 0 };
	if (!fs.lstatSync(sessionsDir).isDirectory()) throw new Error("sessions must be a regular directory");
	const release = apply ? acquireBindingsLock(emmaDir) : () => {};
	try {
		const tasks = [];
		for (const entry of fs.readdirSync(sessionsDir, { withFileTypes: true }).sort((a, b) => a.name.localeCompare(b.name))) {
			if (!piIdFromSessionName(entry.name)) continue;
			const sessionDir = path.join(sessionsDir, entry.name);
			let task = { session: entry.name };
			try {
				if (!entry.isDirectory()) throw new Error("Task directory must not be a link or file");
				const plan = planTask(sessionDir, emmaRoot);
				task.action = plan.action;
				if (apply && (plan.rewrite || plan.cleanup)) {
					const backupDir = path.join(backupRoot, entry.name);
					backupTask(sessionDir, backupDir);
					task.backup = backupDir;
					if (plan.rewrite) atomicWrite(path.join(sessionDir, "status.json"), `${JSON.stringify(plan.state, null, 2)}\n`);
					if (plan.cleanup) {
						try { fs.unlinkSync(path.join(sessionDir, "resume.json")); }
						catch (error) { task.action = "incomplete"; throw new Error(`Legacy cleanup failed; task changes blocked until retry: ${error.message}`); }
					}
				}
			} catch (error) { task.action = task.action === "incomplete" ? "incomplete" : "error"; task.error = error.message; }
			tasks.push(task);
		}
		return { mode: apply ? "apply" : "dry-run", ...(apply ? { backupRoot } : {}), tasks,
			errors: tasks.filter(task => task.error).length };
	} finally { release(); }
}

function cli(args) {
	const options = {};
	let mode;
	for (let i = 0; i < args.length; i++) {
		if (["--apply", "--dry-run"].includes(args[i])) {
			if (mode) throw new Error("Specify exactly one of --dry-run or --apply");
			mode = args[i]; options.apply = mode === "--apply";
		} else if (["--project", "--backup-dir"].includes(args[i]) && args[i + 1]) {
			options[args[i] === "--project" ? "projectDir" : "backupDir"] = args[++i];
		} else throw new Error(`Unknown or incomplete argument: ${args[i]}`);
	}
	if (!mode) throw new Error("Usage: node state-migration.cjs --dry-run|--apply [--project <directory>] [--backup-dir <directory>]");
	return migrateSessions(options);
}

if (require.main === module) {
	try {
		const result = cli(process.argv.slice(2));
		process.stdout.write(`${JSON.stringify(result, null, 2)}\n`);
		if (result.errors) process.exitCode = 1;
	} catch (error) { process.stderr.write(`${error.message}\n`); process.exitCode = 1; }
}

module.exports = { migrateSessions, normalizeLegacyState, planTask, cli };
