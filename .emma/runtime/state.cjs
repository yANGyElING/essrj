"use strict";

const fs = require("node:fs");
const path = require("node:path");
const crypto = require("node:crypto");

const ACTIVE_STATUSES = new Set(["shape", "build", "hunt"]);
const CLOSED_STATUSES = new Set(["completed", "released"]);
const STATE_FIELDS = new Set(["status", "command", "intent", "planStatus", "updatedAt", "handoff"]);

function atomicWrite(file, content) {
	fs.mkdirSync(path.dirname(file), { recursive: true });
	const temp = `${file}.${process.pid}.${crypto.randomUUID()}.tmp`;
	try {
		fs.writeFileSync(temp, content);
		fs.renameSync(temp, file);
	} finally {
		fs.rmSync(temp, { force: true });
	}
}

function readObject(file) {
	if (!fs.lstatSync(file).isFile()) throw new Error(`Emma state must be a regular file: ${file}`);
	let value;
	try { value = JSON.parse(fs.readFileSync(file, "utf8")); }
	catch (error) { throw new Error(`Invalid Emma state: ${file}: ${error.message}`); }
	if (!value || typeof value !== "object" || Array.isArray(value))
		throw new Error(`Invalid Emma state object: ${file}`);
	return value;
}

function validateStateShape(value) {
	if (!value || typeof value !== "object" || Array.isArray(value)) throw new Error("Invalid Emma state object");
	for (const field of ["status", "command"]) {
		if (typeof value[field] !== "string" || !/^[a-z0-9]+(?:[.-][a-z0-9]+)*$/.test(value[field]))
			throw new Error(`Invalid Emma state ${field}`);
	}
	if (!CLOSED_STATUSES.has(value.status) && value.status !== "stashed" && value.status !== value.command)
		throw new Error("Emma active status must equal command");
	if (typeof value.intent !== "string") throw new Error("Invalid Emma state intent");
	if (value.planStatus !== undefined && !["draft", "approved"].includes(value.planStatus))
		throw new Error("Invalid Emma state planStatus");
	if (typeof value.updatedAt !== "string" || !Number.isFinite(Date.parse(value.updatedAt)))
		throw new Error("Invalid Emma state updatedAt");
	if (value.handoff !== undefined && (typeof value.handoff !== "string" || !value.handoff.trim()))
		throw new Error("Invalid Emma state handoff");
	return value;
}

// Read-only consumers can display retired stages. This does not grant execution permission.
function readStatus(sessionDir) {
	const value = readObject(path.join(sessionDir, "status.json"));
	return validateStateShape(value);
}

function assertMigrationComplete(sessionDir) {
	try {
		fs.lstatSync(path.join(sessionDir, "resume.json"));
		throw new Error(`Emma state migration incomplete: ${sessionDir}; run state-migration.cjs --apply before changing this task`);
	} catch (error) { if (error.code !== "ENOENT") throw error; }
}

function persistState(sessionDir, value) {
	assertMigrationComplete(sessionDir);
	validateStateShape(value);
	const unsupported = Object.keys(value).filter(field => !STATE_FIELDS.has(field));
	if (unsupported.length) throw new Error(`Unsupported Emma state fields: ${unsupported.join(", ")}`);
	atomicWrite(path.join(sessionDir, "status.json"), `${JSON.stringify(value, null, 2)}\n`);
}

function snapshotState(current, status, changes = {}) {
	return {
		status,
		command: current.command,
		intent: current.intent,
		...(current.planStatus ? { planStatus: current.planStatus } : {}),
		...(current.handoff ? { handoff: current.handoff } : {}),
		...changes,
		updatedAt: new Date().toISOString(),
	};
}

function piIdFromSessionName(name) {
	const match = /^\d{14}_(.+)$/.exec(name);
	return match ? match[1] : "";
}

module.exports = { ACTIVE_STATUSES, CLOSED_STATUSES, STATE_FIELDS, atomicWrite, readObject, readStatus,
	validateStateShape, assertMigrationComplete, persistState, snapshotState, piIdFromSessionName };
