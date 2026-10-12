"use strict";

const crypto = require("node:crypto");
const fs = require("node:fs");
const path = require("node:path");

const COMMAND_PATTERN = /^[a-z0-9]+(?:-[a-z0-9]+)*$/;
const CLOSED_STATUSES = new Set(["completed", "released"]);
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
	if (command === "none") throw new Error("Unsupported Emma opt-out; ordinary execution needs no workflow");
	if (command === "direct") throw new Error("Emma Direct is retired; use ordinary execution without a workflow");
	if (command === "stash") throw new Error("Emma Stash is retired; use the handoff skill to pause work");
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

function latestSession(projectDir, piSessionId, emmaRoot = defaultEmmaRoot()) {
	const latest = latestSessionDirectory(projectDir, piSessionId);
	// A closed latest task must not keep its binding or reactivate an older task.
	if (latest) {
		if (hasStatusFile(latest.sessionDir)) {
			const state = readStatus(latest.sessionDir, emmaRoot);
			if (CLOSED_STATUSES.has(state.status)) return null;
			loadCommandContract(emmaRoot, state.command);
		} else loadCommandContract(emmaRoot, readResumeState(latest.sessionDir, emmaRoot).lastCommand);
	}
	return latest;
}

function invalidateLatestSession(projectDir, piSessionId, emmaRoot = defaultEmmaRoot()) {
	const release = acquireBindingsLock(projectDir);
	try {
		const current = latestSession(projectDir, piSessionId, emmaRoot);
		if (current && hasStatusFile(current.sessionDir)) {
			persistResumeState(current.sessionDir, readStatus(current.sessionDir, emmaRoot));
			fs.rmSync(statusPath(current.sessionDir), { force: true });
		}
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

function validateSessionState(value, sessionDir, resumed = false, emmaRoot = defaultEmmaRoot()) {
	if (!resumed && CLOSED_STATUSES.has(value.status)) return value;
	const command = resumed ? value.lastCommand : value.command;
	if (typeof command !== "string" || !COMMAND_PATTERN.test(command) || ["direct", "stash", "plan", "define", "review"].includes(command) || value.status !== (resumed ? "stashed" : command))
		throw new Error("Unsupported Emma session state: " + sessionDir + "; status=" + value.status + "; command=" + command);
	const planStatus = normalizePlanState(value.planStatus, "session plan state");
	const contract = loadCommandContract(emmaRoot, command);
	if (contract.planState && planStatus !== contract.planState)
		throw new Error("Invalid Emma " + command + " plan state: " + sessionDir);
	if (contract.planState === "approved") requireApprovedArtifact(sessionDir, contract);
	return value;
}

function hasStatusFile(sessionDir) {
	try {
		if (!fs.lstatSync(statusPath(sessionDir)).isFile())
			throw new Error("Emma status must be a regular file: " + sessionDir);
		return true;
	} catch (error) {
		if (error.code === "ENOENT") return false;
		throw error;
	}
}

function readStatus(sessionDir, emmaRoot = defaultEmmaRoot()) {
	if (!hasStatusFile(sessionDir)) throw new Error("Missing Emma status: " + sessionDir);
	return validateSessionState(readJsonObject(statusPath(sessionDir), "Emma session status"), sessionDir, false, emmaRoot);
}

function readResumeState(sessionDir, emmaRoot = defaultEmmaRoot()) {
	if (!fs.lstatSync(resumePath(sessionDir)).isFile())
		throw new Error("Emma resume must be a regular file: " + sessionDir);
	return validateSessionState(readJsonObject(resumePath(sessionDir), "Emma resume state"), sessionDir, true, emmaRoot);
}

function persistResumeState(sessionDir, status) {
	const lastCommand = status.command;
	const mainArtifact = status.mainArtifact;
	const planStatus = status.planStatus;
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
				...(status.handoff ? { handoff: status.handoff } : {}),
				stashedAt: new Date().toISOString(),
				runtime: "shared",
			},
			null,
			2,
		)}\n`,
	);
}

function writeStatus(sessionDir, contract, intent = "", artifactOwner, planStatus, from = "", handoff) {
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
				...(handoff ? { handoff } : {}),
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

function createUniqueSessionDir(projectDir, piSessionId) {
	const sessions = path.join(projectEmmaDir(projectDir), "sessions");
	fs.mkdirSync(sessions, { recursive: true });
	const startedAt = Date.now();
	for (let offset = 0; ; offset += 1000) {
		const sessionId = sessionIdForPiSession(piSessionId, new Date(startedAt + offset));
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

function requireApprovedArtifact(sessionDir, contract) {
	const artifact = path.join(sessionDir, contract.artifact);
	if (!fs.existsSync(artifact) || !fs.lstatSync(artifact).isFile())
		throw new Error(`Emma ${contract.name} requires an existing ${contract.artifact}`);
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
	if (["complete", "leave"].includes(command)) return closeSession(options, command);
	if (command === "stash") throw new Error("Emma Stash is retired; use the handoff skill to pause work");
	const intent = normalizeIntent(options.intent);
	const piSessionId = String(options.piSessionId || "").trim();
	const piSessionFile = String(options.piSessionFile || "").trim();
	const contract = loadCommandContract(emmaRoot, command);
	assertPersistentPiSession(piSessionId, piSessionFile, options.piSessionPersisted === true);

	const release = acquireBindingsLock(projectDir);
	try {
		const existing = latestSession(projectDir, piSessionId, emmaRoot);
		if (existing && hasStatusFile(existing.sessionDir)) {
			const current = readStatus(existing.sessionDir, emmaRoot);
			const resumed = current.status === contract.status;
			if (!resumed && !contract.allowedFrom.includes(current.status))
				throw new Error(
					`Cannot enter Emma ${command} from active status ${current.status}`,
				);
			const effectiveIntent = intent || current.intent || "";
			const currentPlanState = normalizePlanState(current.planStatus, "session plan state");
			if (contract.planState === "approved") {
				requireApprovedArtifact(existing.sessionDir, contract);
				if (resumed && currentPlanState === "draft")
					throw new Error(`Emma ${command} cannot resume with a draft ${contract.artifact}`);
			}
			const artifactOwner =
				typeof current.artifactCommand === "string" ? current.artifactCommand : undefined;
			const artifact = contract.artifact ? ensureArtifact(
				existing.sessionDir,
				contract,
				effectiveIntent,
				// Reset only artifacts explicitly owned by a different command.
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
					current.handoff,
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

function controlContext(options) {
	const projectDir = path.resolve(options.projectDir || process.cwd());
	const emmaRoot = path.resolve(options.emmaRoot || defaultEmmaRoot());
	const piSessionId = String(options.piSessionId || "").trim();
	const piSessionFile = String(options.piSessionFile || "").trim();
	assertPersistentPiSession(piSessionId, piSessionFile, options.piSessionPersisted === true);
	return { projectDir, emmaRoot, piSessionId };
}

function boundControlSession(projectDir, piSessionId, emmaRoot) {
	const current = latestSession(projectDir, piSessionId, emmaRoot);
	if (!current) throw new Error("Emma control target requires an active session");
	return current;
}

function transitionContract(emmaRoot, status) {
	return loadCommandContract(emmaRoot, status.command);
}

function assertControlAllowed(contract, target) {
	if (!contract.next.includes(target))
		throw new Error(`Emma ${contract.name} cannot transition to ${target}`);
}

// Lifecycle operations are not workflow stages and never return a METHOD.
function closeSession(options = {}, action = "complete") {
	if (!["complete", "leave"].includes(action)) throw new Error("Invalid Emma closing action");
	const { projectDir, emmaRoot, piSessionId } = controlContext(options);
	const release = acquireBindingsLock(projectDir);
	try {
		const { sessionId, sessionDir } = boundControlSession(projectDir, piSessionId, emmaRoot);
		const current = readStatus(sessionDir, emmaRoot);
		assertControlAllowed(transitionContract(emmaRoot, current), action);
		atomicWrite(statusPath(sessionDir), JSON.stringify({ ...current,
			status: action === "complete" ? "completed" : "released",
			closedAt: new Date().toISOString(),
		}, null, 2) + "\n");
		return { ok: true, action, status: "no_session", piSessionId, sessionId, sessionDir, next: [] };
	} finally { release(); }
}

function handoffTarget(projectDir, sessionDir, requested) {
	const root = fs.realpathSync(projectDir);
	const file = path.resolve(projectDir, requested || (sessionDir ? path.join(sessionDir, "handoff.md") : "handoff.md"));
	const relative = path.relative(projectDir, file);
	if (!relative || relative.startsWith("..") || path.isAbsolute(relative) || path.extname(file).toLowerCase() !== ".md")
		throw new Error("Emma handoff path must be a Markdown file inside the project");
	let current = projectDir;
	for (const segment of relative.split(path.sep)) {
		current = path.join(current, segment);
		try {
			if (fs.lstatSync(current).isSymbolicLink()) throw new Error("Emma handoff path crosses a symbolic link or junction");
		} catch (error) { if (error.code === "ENOENT") break; throw error; }
	}
	const resolved = path.join(root, relative);
	const owned = path.relative(path.join(root, ".emma"), resolved);
	if ((!owned || (!owned.startsWith("..") && !path.isAbsolute(owned))) &&
		(!sessionDir || resolved !== path.join(fs.realpathSync(sessionDir), "handoff.md")))
		throw new Error("Emma handoff may write only the active task's handoff.md inside .emma");
	try {
		if (!fs.lstatSync(file).isFile()) throw new Error("Emma handoff target must be a regular file");
	} catch (error) { if (error.code !== "ENOENT") throw error; }
	return file;
}

function handoffSession(options = {}) {
	const projectDir = path.resolve(options.projectDir || process.cwd());
	const piSessionId = String(options.piSessionId || "");
	const content = normalizeIntent(options.content);
	if (!content) throw new Error("Emma handoff requires non-empty content");
	// Do not create .emma or even a lock for an ordinary, non-workflow task.
	const emmaRoot = path.resolve(options.emmaRoot || defaultEmmaRoot());
	const active = piSessionId ? latestSession(projectDir, piSessionId, emmaRoot) : null;
	const hasActive = active && hasStatusFile(active.sessionDir);
	const release = hasActive ? acquireBindingsLock(projectDir) : () => {};
	try {
		const current = piSessionId ? latestSession(projectDir, piSessionId, emmaRoot) : null;
		const task = current && hasStatusFile(current.sessionDir) ? current : null;
		if ((task?.sessionId || "") !== String(options.session || ""))
			throw new Error("Emma handoff session must match the active task; refresh the task before saving");
		if (task) controlContext(options);
		const file = handoffTarget(projectDir, task?.sessionDir, options.path);
		atomicWrite(file, content + "\n");
		if (task) {
			const status = readStatus(task.sessionDir, emmaRoot);
			// Write and read-back precede the state change. A write failure never pauses work.
			if (fs.readFileSync(file, "utf8") !== content + "\n") throw new Error("Emma handoff verification failed");
			persistResumeState(task.sessionDir, { ...status, handoff: file === path.join(task.sessionDir, "handoff.md") ? undefined : file });
			fs.rmSync(statusPath(task.sessionDir));
		}
		return { ok: true, paused: Boolean(task), handoff: file, ...(task ? { session: task.sessionId } : {}) };
	} finally { release(); }
}

const RESUMABLE_LIMIT = 10;

function sessionTimestampFromName(name) {
	const match = /^(\d{8})(\d{6})_/.exec(name);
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

function readSessionSummary(sessionDir, emmaRoot) {
	const prd = readPrdSummary(sessionDir);
	if (prd) return prd;
	const state = hasStatusFile(sessionDir)
		? readStatus(sessionDir, emmaRoot)
		: fs.existsSync(resumePath(sessionDir)) ? readResumeState(sessionDir, emmaRoot) : null;
	const intent = typeof state?.intent === "string" ? state.intent.trim() : "";
	const command = state?.command || state?.lastCommand;
	if (!intent || !command) return null;
	return { title: titleFromIntent(intent, command), goal: intent.slice(0, 160) };
}

function stateHandoff(sessionDir, emmaRoot) {
	const state = hasStatusFile(sessionDir) ? readStatus(sessionDir, emmaRoot) : readResumeState(sessionDir, emmaRoot);
	return state.handoff || (fs.existsSync(path.join(sessionDir, "handoff.md")) ? path.join(sessionDir, "handoff.md") : "");
}

function listResumableSessions(projectDir, piSessionId = "", emmaRoot = defaultEmmaRoot()) {
	const sessionsDir = path.join(projectEmmaDir(projectDir), "sessions");
	const entries = [];
	let unsupported = 0;
	if (fs.existsSync(sessionsDir)) for (const entry of fs.readdirSync(sessionsDir, { withFileTypes: true })) {
		if (!entry.isDirectory()) continue;
		const sessionDir = path.join(sessionsDir, entry.name);
		try {
			if (!/^\d{14}_/.test(entry.name)) throw new Error("Unsupported session directory");
			const active = hasStatusFile(sessionDir);
			const state = active ? readStatus(sessionDir, emmaRoot) : readResumeState(sessionDir, emmaRoot);
			if (CLOSED_STATUSES.has(state.status)) continue;
			loadCommandContract(emmaRoot, active ? state.command : state.lastCommand);
			if (active && piSessionId && entry.name.endsWith("_" + piSessionId)) continue;
			const summary = readSessionSummary(sessionDir, emmaRoot);
			if (!summary) continue;
			const timestamp = sessionTimestampFromName(entry.name);
			entries.push({ sessionId: entry.name, timestamp, date: formatSessionDate(timestamp), ...summary,
				status: state.status, category: active ? (state.command === "build" ? "interrupted" : "shelved") : "stashed",
				design: fs.existsSync(path.join(sessionDir, "design.md")), implement: fs.existsSync(path.join(sessionDir, "implement.md")),
				issue: fs.existsSync(path.join(sessionDir, "issue.md")), handoff: stateHandoff(sessionDir, emmaRoot) });
		} catch { unsupported++; }
	}
	entries.sort((a, b) => b.timestamp.localeCompare(a.timestamp) || b.sessionId.localeCompare(a.sessionId));
	const sessions = entries.slice(0, RESUMABLE_LIMIT);
	return { ok: true, sessions, total: entries.length, shown: sessions.length, ...(unsupported ? { unsupported } : {}) };
}

function adoptSession(options = {}) {
	const { projectDir, emmaRoot, piSessionId } = controlContext(options);
	const requested = String(options.session || "").trim();
	if (!/^\d{14}_[^\\/]+$/.test(requested) || requested !== path.basename(requested)) throw new Error("Invalid Emma adopt session: " + requested);
	const release = acquireBindingsLock(projectDir);
	try {
		const sessionsDir = path.join(projectEmmaDir(projectDir), "sessions");
		const sourceDir = path.join(sessionsDir, requested);
		if (!fs.existsSync(sourceDir) || !fs.lstatSync(sourceDir).isDirectory()) throw new Error("Emma adopt session not found: " + requested);
		const hadStatus = hasStatusFile(sourceDir);
		const state = hadStatus ? readStatus(sourceDir, emmaRoot) : readResumeState(sourceDir, emmaRoot);
		if (CLOSED_STATUSES.has(state.status)) throw new Error("Emma adopt cannot resume a completed or released session");
		if (!readSessionSummary(sourceDir, emmaRoot)) throw new Error("Emma adopt requires a PRD or recorded session intent: " + requested);
		const contract = loadCommandContract(emmaRoot, hadStatus ? state.command : state.lastCommand);
		const current = latestSession(projectDir, piSessionId, emmaRoot);
		if (current?.sessionId === requested && hadStatus) throw new Error("Emma adopt target is already the active session");
		const currentStatus = current && hasStatusFile(current.sessionDir) ? readStatus(current.sessionDir, emmaRoot) : null;
		// Only nodes this transaction may write belong in rollback. Reject links
		// before any write, including dangling links (existsSync would miss them).
		const files = [...(!hadStatus ? [statusPath(sourceDir), resumePath(sourceDir)] : []),
			...(contract.name === "build" ? [path.join(sourceDir, "report.md")] : []),
			...(currentStatus ? [statusPath(current.sessionDir), resumePath(current.sessionDir)] : [])];
		const snapshots = files.map(file => {
			try {
				if (!fs.lstatSync(file).isFile()) throw new Error("Emma adopt requires a regular file: " + file);
				return { file, content: fs.readFileSync(file) };
			} catch (error) {
				if (error.code !== "ENOENT") throw error;
				return { file, content: null };
			}
		});
		const startedAt = Date.now();
		let sessionId, sessionDir;
		for (let offset = 0; ; offset += 1000) {
			sessionId = sessionIdForPiSession(piSessionId, new Date(startedAt + offset));
			sessionDir = path.join(sessionsDir, sessionId);
			if (!fs.existsSync(sessionDir)) break;
		}
		try {
			ensureBuildReport(sourceDir, contract);
			if (!hadStatus) writeStatus(sourceDir, contract, state.intent || "", state.artifactCommand, state.planStatus, state.from || contract.name, state.handoff);
			fs.renameSync(sourceDir, sessionDir);
			if (currentStatus) {
				persistResumeState(current.sessionDir, currentStatus);
				fs.rmSync(statusPath(current.sessionDir));
			}
		} catch (error) {
			if (!fs.existsSync(sourceDir) && fs.existsSync(sessionDir)) fs.renameSync(sessionDir, sourceDir);
			for (const { file, content } of snapshots) {
				if (content === null) fs.rmSync(file, { force: true }); else atomicWrite(file, content);
			}
			throw error;
		}
		return {
			ok: true, action: "adopted", sessionId, sessionDir, previousSessionId: requested,
			stashedPrevious: Boolean(currentStatus), handoff: stateHandoff(sessionDir, emmaRoot),
			status: contract.status, command: contract.name, next: [...contract.next],
		};
	} finally { release(); }
}

if (require.main === module) {
	process.stderr.write("Unsupported Emma workflow CLI; use next, handoff or continue.\n");
	process.exitCode = 1;
}

module.exports = {
	COMMAND_PATTERN,
	adoptSession,
	enterCommand,
	invalidateLatestSession,
	latestSession,
	listResumableSessions,
	loadCommandContract,
	hasStatusFile,
	readStatus,
	readResumeState,
	sessionIdForPiSession,
	closeSession,
	handoffSession,
};
