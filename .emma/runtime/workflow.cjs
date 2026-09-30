#!/usr/bin/env node
"use strict";

const crypto = require("node:crypto");
const fs = require("node:fs");
const path = require("node:path");

const COMMAND_PATTERN = /^[a-z0-9]+(?:-[a-z0-9]+)*$/;
const STATE_CONTRACTS = Object.freeze({});
const CONTROL_TARGETS = Object.freeze([...Object.keys(STATE_CONTRACTS), "stash"]);
const DECLARED_CONTRACT_FIELDS = new Set([
	"hookRule",
	"artifact",
	"template",
	"resetArtifact",
	"writeArtifacts",
	"planState",
	"writeScope",
	"allowedFrom",
	"next",
]);
const PLAN_STATES = new Set(["draft", "approved"]);
const RESUME_FILE = "resume.json";
const LOCK_TIMEOUT_MS = 2000;
const LOCK_STALE_MS = 30000;
const MAX_INTENT_LENGTH = 100000;

function defaultEmmaRoot() {
	return path.resolve(__dirname, "..");
}

function projectEmmaDir(projectDir) {
	const resolved = path.resolve(projectDir);
	return path.basename(resolved).toLowerCase() === ".emma" ||
		fs.existsSync(path.join(resolved, "sessions"))
		? resolved
		: path.join(resolved, ".emma");
}

function atomicWrite(file, content) {
	fs.mkdirSync(path.dirname(file), { recursive: true });
	const temp = `${file}.${process.pid}.${crypto.randomUUID()}.tmp`;
	try {
		fs.writeFileSync(temp, content, "utf8");
		fs.renameSync(temp, file);
	} finally {
		fs.rmSync(temp, { force: true });
	}
}

function readJsonObject(file, label, missingValue) {
	let content;
	try {
		content = fs.readFileSync(file, "utf8");
	} catch (error) {
		if (error && error.code === "ENOENT" && missingValue !== undefined)
			return missingValue;
		throw error;
	}
	let value;
	try {
		value = JSON.parse(content);
	} catch {
		throw new Error(`Invalid ${label}: ${file}`);
	}
	if (!value || typeof value !== "object" || Array.isArray(value))
		throw new Error(`Invalid ${label}: ${file}`);
	return value;
}

function assertCommandName(value, label = "command") {
	if (!COMMAND_PATTERN.test(value || ""))
		throw new Error(`Invalid Emma ${label}: ${value || "<missing>"}`);
}

function safeRelative(value, label) {
	if (typeof value !== "string" || !value.trim())
		throw new Error(`Invalid Emma command ${label}`);
	const normalized = value.trim().replace(/\\/g, "/");
	if (
		path.isAbsolute(normalized) ||
		normalized.split("/").some((part) => !part || part === "." || part === "..")
	)
		throw new Error(`Emma command ${label} must stay inside its owned root`);
	return normalized;
}

function stringList(value, label, validateCommand = false) {
	if (!Array.isArray(value) || value.some((item) => typeof item !== "string" || !item.trim()))
		throw new Error(`Invalid Emma command ${label}`);
	const normalized = value.map((item) => item.trim());
	if (new Set(normalized).size !== normalized.length)
		throw new Error(`Duplicate Emma command ${label}`);
	if (validateCommand) for (const item of normalized) assertCommandName(item, label);
	return normalized;
}

function artifactList(value, label) {
	return stringList(value, label).map((item) => safeRelative(item, label));
}

function normalizePlanState(value, label = "plan state") {
	if (value === undefined || value === null || value === "") return undefined;
	if (typeof value !== "string" || !PLAN_STATES.has(value))
		throw new Error(`Invalid Emma ${label}: ${String(value)}`);
	return value;
}

function commandPaths(emmaRoot, command, contract) {
	const commandDir = path.join(emmaRoot, "commands", command);
	return {
		commandDir,
		contract: path.join(commandDir, "command.json"),
		template: path.join(emmaRoot, "template", contract.template),
		prompt: contract.prompt ? path.join(commandDir, contract.prompt) : "",
		method: path.join(commandDir, contract.method),
	};
}

function loadCommandContract(emmaRootInput, commandInput) {
	const emmaRoot = path.resolve(emmaRootInput || defaultEmmaRoot());
	const command = String(commandInput || "").trim();
	assertCommandName(command);
	const commandDir = path.join(emmaRoot, "commands", command);
	const contractFile = path.join(commandDir, "command.json");
	const raw = readJsonObject(contractFile, `Emma ${command} command contract`);
	const unsupportedFields = Object.keys(raw).filter(
		(field) => !DECLARED_CONTRACT_FIELDS.has(field),
	);
	if (unsupportedFields.length)
		throw new Error(
			`Unsupported Emma command contract fields: ${unsupportedFields.join(", ")}`,
		);
	const hookRule = typeof raw.hookRule === "string" ? raw.hookRule.trim() : "";
	if (raw.hookRule !== undefined && (!hookRule || /[\r\n]/.test(hookRule)))
		throw new Error("Invalid Emma command hookRule");
	const artifact = raw.artifact === undefined ? "" : safeRelative(raw.artifact, "artifact");
	const template = raw.template === undefined
		? artifact
		: safeRelative(raw.template, "template");
	if (raw.resetArtifact !== undefined && typeof raw.resetArtifact !== "boolean")
		throw new Error("Invalid Emma command resetArtifact");
	const resetArtifact = raw.resetArtifact === true;
	const writeArtifacts = raw.writeArtifacts === undefined
		? artifact
			? [artifact]
			: []
		: artifactList(raw.writeArtifacts, "writeArtifacts");
	const planState = normalizePlanState(raw.planState, "command planState");
	if (planState === "approved" && !artifact)
		throw new Error(`Emma command ${command} requires an artifact for approved plan state`);
	const writeScope = raw.writeScope === undefined ? "artifact" : String(raw.writeScope).trim();
	if (!new Set(["artifact", "workspace"]).has(writeScope))
		throw new Error(`Invalid Emma command writeScope: ${writeScope || "<missing>"}`);
	const prompt = `emma-${command}.md`;
	const allowedFrom = stringList(raw.allowedFrom, "allowedFrom");
	const next = stringList(raw.next, "next", true);
	const contract = {
		name: command,
		status: command,
		hookRule,
		artifact,
		writeArtifacts,
		planState,
		writeScope,
		template,
		...(raw.resetArtifact !== undefined ? { resetArtifact } : {}),
		prompt: fs.existsSync(path.join(commandDir, prompt)) ? prompt : "",
		method: "METHOD.md",
		allowedWrites: [...new Set([...writeArtifacts, "handoff.md"])],
		allowedFrom,
		next,
	};
	const paths = commandPaths(emmaRoot, command, contract);
	const requiredFiles = { method: paths.method };
	if (contract.template) requiredFiles.template = paths.template;
	if (paths.prompt) requiredFiles.prompt = paths.prompt;
	for (const [label, file] of Object.entries(requiredFiles)) {
		if (!fs.existsSync(file) || !fs.statSync(file).isFile())
			throw new Error(`Missing Emma command ${label}: ${file}`);
	}
	return { ...contract, paths, emmaRoot };
}

function assertSessionPiId(piSessionId) {
	if (
		typeof piSessionId !== "string" ||
		!piSessionId ||
		piSessionId === "." ||
		piSessionId === ".." ||
		/[\\/\0<>:"|?*]/.test(piSessionId)
	)
		throw new Error(`Invalid Emma Pi session id: ${piSessionId || "<missing>"}`);
}

function sessionTimestamp(date = new Date()) {
	const part = (value) => String(value).padStart(2, "0");
	return `${date.getUTCFullYear()}${part(date.getUTCMonth() + 1)}${part(
		date.getUTCDate(),
	)}${part(date.getUTCHours())}${part(date.getUTCMinutes())}${part(
		date.getUTCSeconds(),
	)}`;
}

function sessionIdForPiSession(piSessionId, date = new Date()) {
	assertSessionPiId(piSessionId);
	return `${sessionTimestamp(date)}_${piSessionId}`;
}

function latestSessionDirectory(projectDir, piSessionId) {
	assertSessionPiId(piSessionId);
	const sessionsDir = path.join(projectEmmaDir(projectDir), "sessions");
	if (!fs.existsSync(sessionsDir)) return null;
	const suffix = `_${piSessionId}`;
	const matches = fs
		.readdirSync(sessionsDir, { withFileTypes: true })
		.filter(
			(entry) =>
				entry.isDirectory() &&
				/^\d{14}_/.test(entry.name) &&
				entry.name.endsWith(suffix),
		)
		.map((entry) => entry.name)
		.sort()
		.reverse();
	if (matches.length === 0) return null;
	const sessionId = matches[0];
	const sessionDir = path.join(sessionsDir, sessionId);
	return { sessionId, sessionDir };
}

function latestSession(projectDir, piSessionId) {
	const latest = latestSessionDirectory(projectDir, piSessionId);
	// A closed latest task must not keep its binding or reactivate an older task.
	if (latest && fs.existsSync(statusPath(latest.sessionDir)) && readStatus(latest.sessionDir).status === "completed")
		return null;
	return latest;
}

function invalidateLatestSession(projectDir, piSessionId) {
	const release = acquireBindingsLock(projectDir);
	try {
		const current = latestSession(projectDir, piSessionId);
		if (current && fs.existsSync(statusPath(current.sessionDir))) {
			persistResumeState(current.sessionDir, readStatus(current.sessionDir));
			fs.rmSync(statusPath(current.sessionDir), { force: true });
		}
	} finally {
		release();
	}
}
function migrateLegacyBindings(projectDir) {
	const file = path.join(projectEmmaDir(projectDir), "session-bindings.json");
	if (!fs.existsSync(file)) return [];
	const value = readJsonObject(file, "Emma session bindings", {});
	const release = acquireBindingsLock(projectDir);
	const moved = [];
	try {
		for (const [piSessionId, oldSessionId] of Object.entries(value)) {
			assertSessionPiId(piSessionId);
			if (typeof oldSessionId !== "string" || !oldSessionId)
				throw new Error(`Invalid Emma session bindings: ${file}`);
			if (latestSessionDirectory(projectDir, piSessionId)) continue;
			const source = path.join(projectEmmaDir(projectDir), "sessions", oldSessionId);
			if (!fs.existsSync(source)) continue;
			const targetId = sessionIdForPiSession(piSessionId);
			const target = path.join(projectEmmaDir(projectDir), "sessions", targetId);
			if (fs.existsSync(target))
				throw new Error(`Cannot migrate Emma session; target already exists: ${target}`);
			fs.renameSync(source, target);
			moved.push({ source, target });
		}
		fs.rmSync(file, { force: true });
		return moved.map(({ source, target }) => ({
			from: path.basename(source),
			to: path.basename(target),
		}));
	} catch (error) {
		for (const { source, target } of moved.reverse()) {
			if (fs.existsSync(target) && !fs.existsSync(source)) fs.renameSync(target, source);
		}
		throw error;
	} finally {
		release();
	}
}

function sleep(milliseconds) {
	Atomics.wait(
		new Int32Array(new SharedArrayBuffer(Int32Array.BYTES_PER_ELEMENT)),
		0,
		0,
		milliseconds,
	);
}

function acquireBindingsLock(projectDir) {
	const root = projectEmmaDir(projectDir);
	fs.mkdirSync(root, { recursive: true });
	const file = path.join(root, ".session.lock");
	const deadline = Date.now() + LOCK_TIMEOUT_MS;
	while (true) {
		try {
			const token = crypto.randomUUID();
			const descriptor = fs.openSync(file, "wx");
			fs.writeFileSync(
				descriptor,
				`${JSON.stringify({ token, pid: process.pid, createdAt: new Date().toISOString() })}\n`,
				"utf8",
			);
			return () => {
				fs.closeSync(descriptor);
				try {
					const owner = readJsonObject(file, "Emma session lock");
					if (owner.token === token) fs.rmSync(file, { force: true });
				} catch (error) {
					if (!error || error.code !== "ENOENT") throw error;
				}
			};
		} catch (error) {
			if (!error || error.code !== "EEXIST") throw error;
			try {
				if (Date.now() - fs.statSync(file).mtimeMs > LOCK_STALE_MS) {
					fs.rmSync(file, { force: true });
					continue;
				}
			} catch (statError) {
				if (statError && statError.code === "ENOENT") continue;
				throw statError;
			}
			if (Date.now() >= deadline)
				throw new Error(`Timed out waiting for Emma session lock: ${file}`);
			sleep(25);
		}
	}
}

function normalizeIntent(intent) {
	const value = String(intent || "").trim();
	if (value.length > MAX_INTENT_LENGTH)
		throw new Error(`Emma intent exceeds ${MAX_INTENT_LENGTH} characters`);
	return value;
}

function titleFromIntent(intent, command) {
	const firstLine = intent.split(/\r?\n/, 1)[0].replace(/\s+/g, " ").trim();
	return (firstLine || command).slice(0, 120);
}

function renderTemplate(contract, intent) {
	let content = fs.readFileSync(contract.paths.template, "utf8");
	if (!intent && content.includes("{{intent}}"))
		throw new Error(`Emma intent is required to initialize ${contract.artifact}`);
	content = content
		.replaceAll("{{title}}", titleFromIntent(intent, contract.name))
		.replaceAll("{{intent}}", intent);
	const unresolved = content.match(/{{[^{}]+}}/);
	if (unresolved) throw new Error(`Unresolved Emma template placeholder: ${unresolved[0]}`);
	return `${content.trimEnd()}\n`;
}

function statusPath(sessionDir) {
	return path.join(sessionDir, "status.json");
}

function resumePath(sessionDir) {
	return path.join(sessionDir, RESUME_FILE);
}

function normalizeStatusCommand(value) {
	const normalized = String(value || "").trim();
	if (normalized === "build.ready") return "build";
	if (normalized === "define" || normalized === "review") return "plan";
	return COMMAND_PATTERN.test(normalized) ? normalized : "";
}

function mainArtifactForCommand(command) {
	if (command === "plan") return "prd.md";
	if (command === "shape") return "design.md";
	if (command === "build") return "implement.md";
	if (command === "hunt") return "issue.md";
	return "";
}

function normalizeLegacyStatus(value) {
	if (value.status === "completed") return value;
	const stages = [value.status, value.command];
	// Retired planning/review stages cannot carry historical repair approval forward.
	if (stages.includes("define") || stages.includes("review"))
		return { ...value, status: "plan", command: "plan", mainArtifact: "prd.md", planStatus: "draft" };
	if (stages.includes("build.ready")) {
		const command = value.planStatus === "approved" ? "build" : "plan";
		return { ...value, status: command, command, mainArtifact: mainArtifactForCommand(command), planStatus: command === "build" ? "approved" : "draft" };
	}
	return value;
}

function readStatus(sessionDir) {
	const file = statusPath(sessionDir);
	const value = readJsonObject(file, "Emma session status");
	if (typeof value.status !== "string" || !value.status)
		throw new Error(`Invalid Emma session status: ${file}`);
	return normalizeLegacyStatus(value);
}

function readResumeState(sessionDir) {
	const file = resumePath(sessionDir);
	const value = readJsonObject(file, "Emma resume state");
	const normalized = normalizeLegacyStatus({
		status: value.lastCommand,
		mainArtifact: value.mainArtifact,
		planStatus: value.planStatus,
	});
	const lastCommand = normalizeStatusCommand(normalized.status);
	if (!lastCommand) throw new Error(`Invalid Emma resume state: ${file}`);
	const mainArtifact = normalized.mainArtifact
		? safeRelative(normalized.mainArtifact, "resume mainArtifact")
		: "";
	const planStatus = normalizePlanState(normalized.planStatus, "resume plan state");
	return { ...value, lastCommand, mainArtifact, planStatus };
}

function persistResumeState(sessionDir, status) {
	const lastCommand = normalizeStatusCommand(status.command || status.status);
	if (!lastCommand)
		throw new Error(`Cannot stash invalid Emma command: ${status.command || status.status}`);
	const mainArtifact = status.mainArtifact
		? safeRelative(status.mainArtifact, "resume mainArtifact")
		: mainArtifactForCommand(lastCommand);
	const planStatus = normalizePlanState(status.planStatus, "session plan state");
	atomicWrite(
		resumePath(sessionDir),
		`${JSON.stringify(
			{
				status: "stashed",
				lastCommand,
				mainArtifact,
				...(typeof status.artifactCommand === "string"
					? { artifactCommand: status.artifactCommand }
					: {}),
				...(typeof status.intent === "string" && status.intent
					? { intent: status.intent }
					: {}),
				...(typeof status.from === "string" && status.from
					? { from: status.from }
					: {}),
				...(planStatus ? { planStatus } : {}),
				stashedAt: new Date().toISOString(),
				runtime: "shared",
			},
			null,
			2,
		)}\n`,
	);
}

function writeStatus(sessionDir, contract, intent = "", artifactOwner, planStatus, from = "") {
	const normalizedPlanState = normalizePlanState(planStatus, "session plan state");
	atomicWrite(
		statusPath(sessionDir),
		`${JSON.stringify(
			{
				status: contract.status,
				command: contract.name,
				mainArtifact: contract.artifact,
				...(intent ? { intent } : {}),
				...(from ? { from } : {}),
				...(artifactOwner ? { artifactCommand: artifactOwner } : {}),
				...(normalizedPlanState ? { planStatus: normalizedPlanState } : {}),
				updatedAt: new Date().toISOString(),
				runtime: "shared",
			},
			null,
			2,
		)}\n`,
	);
	fs.rmSync(resumePath(sessionDir), { force: true });
}

function planStateForTransition(current, contract) {
	return contract.planState || normalizePlanState(current && current.planStatus, "session plan state");
}

function createSessionId(piSessionId, date = new Date()) {
	return sessionIdForPiSession(piSessionId, date);
}

function createUniqueSessionDir(projectDir, piSessionId) {
	const sessions = path.join(projectEmmaDir(projectDir), "sessions");
	fs.mkdirSync(sessions, { recursive: true });
	const startedAt = Date.now();
	for (let offset = 0; ; offset += 1000) {
		const sessionId = createSessionId(piSessionId, new Date(startedAt + offset));
		const sessionDir = path.join(sessions, sessionId);
		try {
			fs.mkdirSync(sessionDir);
			return { sessionId, sessionDir };
		} catch (error) {
			if (!error || error.code !== "EEXIST") throw error;
		}
	}
}

function assertPersistentPiSession(piSessionId, piSessionFile, piSessionPersisted) {
	if (!piSessionId) throw new Error("Emma requires a persistent Pi session id");
	const fileIsPersistent =
		Boolean(piSessionFile) &&
		fs.existsSync(piSessionFile) &&
		fs.statSync(piSessionFile).isFile();
	if (piSessionPersisted !== true && !fileIsPersistent)
		throw new Error("Emma requires a persistent Pi session file or PI_SESSION_PERSISTED=1");
}

function ensureArtifact(sessionDir, contract, intent, reset = false) {
	const artifact = path.join(sessionDir, contract.artifact);
	if (reset || !fs.existsSync(artifact))
		atomicWrite(artifact, renderTemplate(contract, intent));
	return artifact;
}

function ensureBuildReport(sessionDir, contract) {
	if (contract.name !== "build") return;
	const report = path.join(sessionDir, "report.md");
	try {
		if (!fs.lstatSync(report).isFile())
			throw new Error(`Emma Build report must be a regular file: ${report}`);
		return;
	} catch (error) {
		if (error.code !== "ENOENT") throw error;
	}
	fs.copyFileSync(
		path.join(contract.emmaRoot, "template", "report.md"),
		report,
		fs.constants.COPYFILE_EXCL,
	);
}

function resultFor(action, contract, piSessionId, sessionId, sessionDir, artifact) {
	return {
		ok: true,
		action,
		command: contract.name,
		status: contract.status,
		piSessionId,
		sessionId,
		sessionDir,
		artifact,
		contract: contract.paths.contract,
		method: contract.method,
		methodPath: contract.paths.method,
		next: contract.next,
	};
}

function enterCommand(options = {}) {
	const projectDir = path.resolve(options.projectDir || process.cwd());
	const emmaRoot = path.resolve(options.emmaRoot || defaultEmmaRoot());
	const command = String(options.command || "").trim();
	if (command === "stash") return stashSession(options);
	const intent = normalizeIntent(options.intent);
	const piSessionId = String(options.piSessionId || "").trim();
	const piSessionFile = String(options.piSessionFile || "").trim();
	const contract = loadCommandContract(emmaRoot, command);
	assertPersistentPiSession(piSessionId, piSessionFile, options.piSessionPersisted === true);

	const release = acquireBindingsLock(projectDir);
	try {
		const existing = latestSession(projectDir, piSessionId);
		if (existing && fs.existsSync(statusPath(existing.sessionDir))) {
			const current = readStatus(existing.sessionDir);
			const resumed = current.status === contract.status;
			if (!resumed && !contract.allowedFrom.includes(current.status))
				throw new Error(
					`Cannot enter Emma ${command} from active status ${current.status}`,
				);
			const effectiveIntent = intent || current.intent || "";
			const currentPlanState = normalizePlanState(current.planStatus, "session plan state");
			if (contract.planState === "approved") {
				const plan = path.join(existing.sessionDir, contract.artifact);
				if (!fs.existsSync(plan) || !fs.statSync(plan).isFile())
					throw new Error(`Emma ${command} requires an existing ${contract.artifact}`);
				if (resumed && currentPlanState === "draft")
					throw new Error(`Emma ${command} cannot resume with a draft ${contract.artifact}`);
			}
			const artifactOwner =
				typeof current.artifactCommand === "string" ? current.artifactCommand : undefined;
			const artifact = contract.artifact ? ensureArtifact(
				existing.sessionDir,
				contract,
				effectiveIntent,
				// Preserve artifacts owned by this command when resuming a round trip.
				// Unstamped pre-upgrade artifacts are preserved as well.
				!resumed
					&& contract.resetArtifact === true
					&& artifactOwner !== undefined
					&& artifactOwner !== contract.name,
			) : "";
			ensureBuildReport(existing.sessionDir, contract);
			const nextOwner = contract.artifact ? contract.name : artifactOwner;
			const nextPlanState = planStateForTransition(current, contract);
			const nextFrom = resumed
				? (typeof current.from === "string" && current.from ? current.from : current.status)
				: (current.command || current.status);
			if (
				!resumed
				|| current.command !== contract.name
				|| current.mainArtifact !== contract.artifact
				|| currentPlanState !== nextPlanState
				|| current.from !== nextFrom
			)
				writeStatus(
					existing.sessionDir,
					contract,
					effectiveIntent,
					nextOwner,
					nextPlanState,
					nextFrom,
				);
			return resultFor(
				resumed ? "resumed" : "transitioned",
				contract,
				piSessionId,
				existing.sessionId,
				existing.sessionDir,
				artifact,
			);
		}

		if (!contract.allowedFrom.includes("no_session"))
			throw new Error(`Emma command ${command} cannot create a session`);
		if (!intent) throw new Error("Emma intent is required to create a session");
		const { sessionId, sessionDir } = createUniqueSessionDir(projectDir, piSessionId);
		try {
			const artifact = contract.artifact ? ensureArtifact(sessionDir, contract, intent) : "";
			ensureBuildReport(sessionDir, contract);
			writeStatus(
				sessionDir,
				contract,
				intent,
				contract.artifact ? contract.name : undefined,
				contract.planState,
				"no_session",
			);
			return resultFor(
				"created",
				contract,
				piSessionId,
				sessionId,
				sessionDir,
				artifact,
			);
		} catch (error) {
			fs.rmSync(sessionDir, { recursive: true, force: true });
			throw error;
		}
	} finally {
		release();
	}
}

function stateResult(action, state, piSessionId, sessionId, sessionDir, artifact = "") {
	const result = {
		ok: true,
		action,
		status: state.status,
		piSessionId,
		sessionId,
		sessionDir,
		next: [...state.next],
	};
	if (artifact) result.artifact = artifact;
	return result;
}

function controlContext(options) {
	const projectDir = path.resolve(options.projectDir || process.cwd());
	const emmaRoot = path.resolve(options.emmaRoot || defaultEmmaRoot());
	const piSessionId = String(options.piSessionId || "").trim();
	const piSessionFile = String(options.piSessionFile || "").trim();
	assertPersistentPiSession(piSessionId, piSessionFile, options.piSessionPersisted === true);
	return { projectDir, emmaRoot, piSessionId };
}

function boundControlSession(projectDir, piSessionId) {
	const current = latestSession(projectDir, piSessionId);
	if (!current) throw new Error("Emma control target requires an active session");
	return current;
}

function stateContract(name) {
	return STATE_CONTRACTS[name] || null;
}

function transitionContract(emmaRoot, status) {
	const state = stateContract(status.status);
	if (state) return state;
	const command = typeof status.command === "string" && status.command
		? status.command
		: status.status;
	return loadCommandContract(emmaRoot, command);
}

function assertControlAllowed(contract, target) {
	if (!contract.next.includes(target))
		throw new Error(`Emma ${contract.name} cannot transition to ${target}`);
}

function enterState(options = {}, targetInput = "") {
	const target = String(targetInput || "").trim();
	const state = stateContract(target);
	if (!state) throw new Error(`Unsupported Emma workflow state: ${target || "<missing>"}`);
	const { projectDir, emmaRoot, piSessionId } = controlContext(options);
	const release = acquireBindingsLock(projectDir);
	try {
		const { sessionId, sessionDir } = boundControlSession(projectDir, piSessionId);
		const current = readStatus(sessionDir);
		if (current.status === state.status) {
			return stateResult(
				"resumed",
				state,
				piSessionId,
				sessionId,
				sessionDir,
			);
		}
		const currentContract = transitionContract(emmaRoot, current);
		assertControlAllowed(currentContract, target);
		atomicWrite(
			statusPath(sessionDir),
			`${JSON.stringify(
				{
					status: state.status,
					updatedAt: new Date().toISOString(),
					runtime: "shared",
				},
				null,
				2,
			)}\n`,
		);
		return stateResult(
			"transitioned",
			state,
			piSessionId,
			sessionId,
			sessionDir,
		);
	} finally {
		release();
	}
}

function stashSession(options = {}) {
	const { projectDir, emmaRoot, piSessionId } = controlContext(options);
	const release = acquireBindingsLock(projectDir);
	try {
		const { sessionId, sessionDir } = boundControlSession(projectDir, piSessionId);
		const current = readStatus(sessionDir);
		const contract = transitionContract(emmaRoot, current);
		assertControlAllowed(contract, "stash");
		persistResumeState(sessionDir, current);
		fs.rmSync(statusPath(sessionDir), { force: true });
		return {
			ok: true,
			action: "stashed",
			status: "no_session",
			piSessionId,
			sessionId,
			sessionDir,
			next: [],
		};
	} finally {
		release();
	}
}

const RESUMABLE_BUILD_STATUSES = new Set(["build", "build.ready"]);
const RESUMABLE_LIMIT = 10;

function sessionTimestampFromName(name) {
	const match = /^(\d{8})-?(\d{6})/.exec(name);
	return match ? `${match[1]}${match[2]}` : "";
}

function formatSessionDate(timestamp) {
	if (!/^\d{14}$/.test(timestamp || "")) return "";
	return `${timestamp.slice(0, 4)}-${timestamp.slice(4, 6)}-${timestamp.slice(6, 8)}`;
}

function readPrdSummary(sessionDir) {
	let content;
	try {
		content = fs.readFileSync(path.join(sessionDir, "prd.md"), "utf8");
	} catch (error) {
		if (error && error.code === "ENOENT") return null;
		throw error;
	}
	const title = ((content.match(/^#\s+(.+)$/m) || [])[1] || "").trim();
	const goalHeading = /^##\s+Goal\s*\r?$/m.exec(content);
	let goal = "";
	if (goalHeading) {
		const after = content.slice(goalHeading.index + goalHeading[0].length);
		for (const line of after.split(/\r?\n/)) {
			const trimmed = line.trim();
			if (trimmed.startsWith("#")) break;
			if (trimmed) {
				goal = trimmed;
				break;
			}
		}
	}
	return { title: title.slice(0, 120), goal: goal.slice(0, 160) };
}

function readSessionSummary(sessionDir) {
	const prd = readPrdSummary(sessionDir);
	if (prd) return prd;
	const state = fs.existsSync(statusPath(sessionDir))
		? readStatus(sessionDir)
		: fs.existsSync(resumePath(sessionDir)) ? readResumeState(sessionDir) : null;
	const intent = typeof state?.intent === "string" ? state.intent.trim() : "";
	const command = normalizeStatusCommand(state?.command || state?.lastCommand || state?.status);
	if (!intent || !command) return null;
	return { title: titleFromIntent(intent, command), goal: intent.slice(0, 160) };
}

function resumableCategory(statusValue) {
	if (statusValue === null) return "stashed";
	if (statusValue === "completed") return null;
	if (RESUMABLE_BUILD_STATUSES.has(statusValue)) return "interrupted";
	return "shelved";
}

function listResumableSessions(projectDir, piSessionId = "") {
	const sessionsDir = path.join(projectEmmaDir(projectDir), "sessions");
	const empty = { ok: true, sessions: [], total: 0, shown: 0 };
	if (!fs.existsSync(sessionsDir)) return empty;
	const suffix = piSessionId ? `_${piSessionId}` : "";
	const entries = [];
	for (const entry of fs.readdirSync(sessionsDir, { withFileTypes: true })) {
		if (!entry.isDirectory()) continue;
		const sessionDir = path.join(sessionsDir, entry.name);
		let statusValue = null;
		if (fs.existsSync(statusPath(sessionDir))) {
			try {
				statusValue = readStatus(sessionDir).status;
			} catch {
				continue;
			}
		}
		if (statusValue !== null && suffix && entry.name.endsWith(suffix)) continue;
		const category = resumableCategory(statusValue);
		if (!category) continue;
		let summary;
		try {
			summary = readSessionSummary(sessionDir);
		} catch {
			continue;
		}
		if (!summary) continue;
		const timestamp = sessionTimestampFromName(entry.name);
		entries.push({
			sessionId: entry.name,
			timestamp,
			date: formatSessionDate(timestamp),
			title: summary.title,
			goal: summary.goal,
			status: statusValue || "stashed",
			category,
			design: fs.existsSync(path.join(sessionDir, "design.md")),
			implement: fs.existsSync(path.join(sessionDir, "implement.md")),
			issue: fs.existsSync(path.join(sessionDir, "issue.md")),
		});
	}
	entries.sort(
		(a, b) =>
			(b.timestamp || "").localeCompare(a.timestamp || "") ||
			b.sessionId.localeCompare(a.sessionId),
	);
	const sessions = entries.slice(0, RESUMABLE_LIMIT);
	return { ok: true, sessions, total: entries.length, shown: sessions.length };
}

function loadableCommand(emmaRoot, name) {
	try {
		loadCommandContract(emmaRoot, name);
		return true;
	} catch {
		return false;
	}
}

function inferSessionCommand(sessionDir) {
	if (fs.existsSync(path.join(sessionDir, "issue.md"))) return "hunt";
	if (fs.existsSync(path.join(sessionDir, "implement.md"))) return "plan";
	if (fs.existsSync(path.join(sessionDir, "design.md"))) return "shape";
	return "plan";
}

function adoptSession(options = {}) {
	const { projectDir, emmaRoot, piSessionId } = controlContext(options);
	const requested = String(options.session || "").trim();
	if (
		!requested ||
		requested !== path.basename(requested) ||
		requested === "." ||
		requested === ".."
	)
		throw new Error(`Invalid Emma adopt session: ${requested || "<missing>"}`);
	const release = acquireBindingsLock(projectDir);
	try {
		const sessionsDir = path.join(projectEmmaDir(projectDir), "sessions");
		const sourceDir = path.join(sessionsDir, requested);
		if (!fs.existsSync(sourceDir) || !fs.lstatSync(sourceDir).isDirectory())
			throw new Error(`Emma adopt session not found: ${requested}`);
		if (!readSessionSummary(sourceDir))
			throw new Error(`Emma adopt requires a PRD or recorded session intent: ${requested}`);
		const hadStatus = fs.existsSync(statusPath(sourceDir));
		if (hadStatus && requested.endsWith(`_${piSessionId}`)) {
			const latest = latestSession(projectDir, piSessionId);
			if (latest && latest.sessionId === requested)
				throw new Error("Emma adopt target is already the active session");
		}
		let stashedPrevious = false;
		const current = latestSession(projectDir, piSessionId);
		const previousResumeContent = fs.existsSync(resumePath(sourceDir))
			? fs.readFileSync(resumePath(sourceDir), "utf8") : null;
		const previousStatusContent = hadStatus
			? fs.readFileSync(statusPath(sourceDir), "utf8")
			: null;
		const currentStatus = hadStatus ? readStatus(sourceDir) : null;
		if (currentStatus?.status === "completed")
			throw new Error("Emma adopt cannot resume a completed session");
		const resumeState = !hadStatus && fs.existsSync(resumePath(sourceDir))
			? readResumeState(sourceDir)
			: null;
		const currentCommand = normalizeStatusCommand(currentStatus?.command || currentStatus?.status);
		const command =
			currentCommand && loadableCommand(emmaRoot, currentCommand)
				? currentCommand
				: resumeState && loadableCommand(emmaRoot, resumeState.lastCommand)
					? resumeState.lastCommand
					: inferSessionCommand(sourceDir);
		const contract = loadCommandContract(emmaRoot, command);
		ensureBuildReport(sourceDir, contract);
		const originalStatus = hadStatus ? JSON.parse(previousStatusContent) : null;
		const needsWrite = !hadStatus || currentStatus.status !== contract.status ||
			originalStatus.status !== currentStatus.status ||
			originalStatus.command !== currentStatus.command;
		if (needsWrite)
			writeStatus(
				sourceDir,
				contract,
				currentStatus?.intent || resumeState?.intent || "",
				currentStatus && typeof currentStatus.artifactCommand === "string"
					? currentStatus.artifactCommand
					: resumeState && typeof resumeState.artifactCommand === "string"
						? resumeState.artifactCommand
						: undefined,
				currentStatus?.planStatus || resumeState?.planStatus,
				currentStatus?.from || resumeState?.from || command,
			);
		const startedAt = Date.now();
		let sessionId = "";
		let sessionDir = "";
		for (let offset = 0; ; offset += 1000) {
			sessionId = sessionIdForPiSession(piSessionId, new Date(startedAt + offset));
			sessionDir = path.join(sessionsDir, sessionId);
			if (!fs.existsSync(sessionDir)) break;
		}
		try {
			fs.renameSync(sourceDir, sessionDir);
			if (current && fs.existsSync(statusPath(current.sessionDir))) {
				persistResumeState(current.sessionDir, readStatus(current.sessionDir));
				fs.rmSync(statusPath(current.sessionDir));
				stashedPrevious = true;
			}
		} catch (error) {
			if (!fs.existsSync(sourceDir) && fs.existsSync(sessionDir))
				fs.renameSync(sessionDir, sourceDir);
			if (needsWrite) {
				if (previousStatusContent === null)
					fs.rmSync(statusPath(sourceDir), { force: true });
				else atomicWrite(statusPath(sourceDir), previousStatusContent);
				if (previousResumeContent !== null)
					atomicWrite(resumePath(sourceDir), previousResumeContent);
			}
			throw error;
		}
		return {
			ok: true,
			action: "adopted",
			sessionId,
			sessionDir,
			previousSessionId: requested,
			stashedPrevious,
			status: contract.status,
			command: contract.name,
			next: [...contract.next],
		};
	} finally {
		release();
	}
}

function parseCli(argv, env) {
	if (argv.length === 0 || argv.includes("--help")) return { help: true };
	if (argv[0] !== "enter") throw new Error(`Unsupported Emma workflow action: ${argv[0]}`);
	const command = argv[1] || "";
	let intent = "";
	let piSessionId = env.PI_SESSION_ID || "";
	let piSessionFile = env.PI_SESSION_FILE || "";
	for (let index = 2; index < argv.length; index += 1) {
		const name = argv[index];
		if (!["--intent", "--pi-session", "--pi-session-file"].includes(name))
			throw new Error(`Unknown Emma workflow option: ${name}`);
		const value = argv[index + 1];
		if (value === undefined) throw new Error(`Missing value for ${name}`);
		index += 1;
		if (name === "--intent") intent = value;
		else if (name === "--pi-session") piSessionId = value;
		else piSessionFile = value;
	}
	return {
		help: false,
		projectDir: process.cwd(),
		emmaRoot: defaultEmmaRoot(),
		command,
		intent,
		piSessionId,
		piSessionFile,
		piSessionPersisted: env.PI_SESSION_PERSISTED === "1",
	};
}

function usage() {
	return {
		ok: true,
		usage:
			"node .emma/runtime/workflow.cjs enter <command> --intent <text> [--pi-session <id>] [--pi-session-file <path>]",
	};
}

function main(argv = process.argv.slice(2), env = process.env) {
	try {
		const options = parseCli(argv, env);
		const result = options.help ? usage() : enterCommand(options);
		process.stdout.write(`${JSON.stringify(result)}\n`);
	} catch (error) {
		const message = error instanceof Error ? error.message : String(error);
		process.stderr.write(`${JSON.stringify({ ok: false, error: message })}\n`);
		process.exitCode = 1;
	}
}

if (require.main === module) main();

module.exports = {
	COMMAND_PATTERN,
	CONTROL_TARGETS,
	STATE_CONTRACTS,
	adoptSession,
	enterCommand,
	enterState,
	invalidateLatestSession,
	latestSession,
	listResumableSessions,
	loadCommandContract,
	migrateLegacyBindings,
	parseCli,
	readStatus,
	sessionIdForPiSession,
	stashSession,
};
