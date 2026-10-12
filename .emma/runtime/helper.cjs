"use strict";

const fs = require("node:fs");
const path = require("node:path");
const workflow = require("./workflow.cjs");

function commandNames(emmaRoot) {
	const root = path.join(emmaRoot, "commands");
	if (!fs.existsSync(root)) return [];
	const names = [];
	for (const entry of fs.readdirSync(root, { withFileTypes: true })) {
		if (!entry.isDirectory() || !workflow.COMMAND_PATTERN.test(entry.name)) continue;
		try {
			workflow.loadCommandContract(emmaRoot, entry.name);
			names.push(entry.name);
		} catch {
			continue;
		}
	}
	return names.sort();
}

function noSessionRouteRule() {
	return "No Emma session. Classify requests using the routing line; clear, controlled changes run normally without next() or an Emma session. METHOD files are reached only through next(), never by reading them directly.";
}

function noSessionRouteTable() {
	return "independent intents -> ask scope first; review-only -> Review skill; bug/symptom report (incl. why-questions) -> hunt; read-only current-system Q&A / run/commit/deploy -> no stage; product change or change discussion, first match: unresolved key trade-off affecting goals/behavior/scope/acceptance/risk, or external contracts/persistent structure/security controls/hard-to-reverse changes or phased implementation and verification need advance coordination -> shape; otherwise clear goal and scope, deliverable and verifiable in one controlled change -> ordinary execution, no Emma session or next() (multiple files and ordinary implementation order alone do not require Shape)";
}

const NO_SESSION_MARKER_LINE =
	"[emma · no session] Classify this request using next's stage table. Clear, controlled changes and read-only Q&A / run / commit / deploy → ordinary execution, no next() or Emma session required. Planning or independent diagnosis → next(c=shape|hunt,p=<intent>). Continue the same ordinary task in context; classify new independent intents afresh.";
const escapePattern = (value) => value.replace(/[.*+?^${}()|[\]\\]/g, "\\$&");
const VISIBLE_MARKER_PATTERN = new RegExp(
	"^(?:" + [NO_SESSION_MARKER_LINE].map(escapePattern).join("|") + ")(?=\\r?$)(?:\\r?\\n)?", "gm",
);

function stripRoutingMarkers(text) {
	return text
		.replace(VISIBLE_MARKER_PATTERN, "");
}

// Appends one routing marker to the LAST user message so it is the most
// recent instruction. Returns a new messages array, or undefined when no
// text-bearing user message exists. Existing Emma markers are removed first
// so repeated context transforms never stack.
function applyNoSessionMarker(messages) {
	if (!Array.isArray(messages) || messages.length === 0) return undefined;
	// Tool-result carriers use the user role but have no text block. Skip them
	// so the marker stays attached to the user's actual request mid tool loop.
	const hasInjectableText = (message) => {
		if (typeof message.content === "string") return message.content.length > 0;
		if (!Array.isArray(message.content)) return false;
		return message.content.some(
			(block) =>
				block &&
				typeof block === "object" &&
				block.type === "text" &&
				typeof block.text === "string",
		);
	};
	let index = -1;
	for (let i = messages.length - 1; i >= 0; i--) {
		const message = messages[i];
		if (
			!message ||
			typeof message !== "object" ||
			(message.role !== "user" && message.role !== "human")
		)
			continue;
		if (hasInjectableText(message)) {
			index = i;
			break;
		}
	}
	if (index < 0) return undefined;
	const message = messages[index];
	const marker = NO_SESSION_MARKER_LINE;
	const append = (text) => {
		const clean = stripRoutingMarkers(text);
		return `${clean}${clean && !clean.endsWith("\n") ? "\n" : ""}${marker}`;
	};
	let content;
	if (typeof message.content === "string") {
		content = append(message.content);
	} else if (Array.isArray(message.content)) {
		const stripped = message.content.map((block) =>
			block &&
			typeof block === "object" &&
			block.type === "text" &&
			typeof block.text === "string"
				? { ...block, text: stripRoutingMarkers(block.text) }
				: block,
		);
		let lastText = -1;
		let lastNonEmptyText = -1;
		for (let i = stripped.length - 1; i >= 0; i--) {
			const block = stripped[i];
			if (
				!block ||
				typeof block !== "object" ||
				block.type !== "text" ||
				typeof block.text !== "string"
			)
				continue;
			if (lastText < 0) lastText = i;
			if (block.text) {
				lastNonEmptyText = i;
				break;
			}
		}
		const markerTarget = lastNonEmptyText >= 0 ? lastNonEmptyText : lastText;
		if (markerTarget < 0) return undefined;
		content = markerTarget === stripped.length - 1
			? stripped.map((block, i) =>
				i === markerTarget ? { ...block, text: append(block.text) } : block,
			)
			: [...stripped, { type: "text", text: marker }];
	} else {
		return undefined;
	}
	return messages.map((entry, i) =>
		i === index ? { ...entry, content } : entry,
	);
}

const ROUTING_LOG_MAX_BYTES = 128 * 1024;

function appendRoutingEvent(projectDir, piSessionId, fields) {
	try {
		const emmaDir = path.join(path.resolve(projectDir), ".emma");
		if (!fs.existsSync(emmaDir)) return;
		const file = path.join(emmaDir, "routing.log");
		const entry = {
			ts: new Date().toISOString(),
			piSessionId: String(piSessionId || ""),
			...fields,
		};
		fs.appendFileSync(file, `${JSON.stringify(entry)}\n`, "utf8");
		// Enforce the bound after appending: the common path stays a single
		// atomic append while still guaranteeing the post-write size.
		const body = fs.readFileSync(file, "utf8");
		if (Buffer.byteLength(body, "utf8") > ROUTING_LOG_MAX_BYTES) {
			const keep = Buffer.from(body, "utf8")
				.subarray(-Math.floor(ROUTING_LOG_MAX_BYTES / 2))
				.toString("utf8");
			const newline = keep.indexOf("\n");
			fs.writeFileSync(file, newline >= 0 ? keep.slice(newline + 1) : "", "utf8");
		}
	} catch {
		// Observability must never break the host session.
	}
}

function appendRoutingLog(projectDir, piSessionId, info) {
	const active = Boolean(info && info.status);
	const state = active
		? String(info.command || info.status.status || "")
		: "no_session";
	appendRoutingEvent(projectDir, piSessionId, {
		event: "inject",
		state,
		line: active ? `Emma ${state}` : noSessionRouteRule(),
	});
}

function appendRoutingDeny(projectDir, piSessionId, state, tool, target) {
	appendRoutingEvent(projectDir, piSessionId, {
		event: "deny",
		state,
		tool,
		target: target || "<unknown>",
	});
}

function appendRoutingNext(projectDir, piSessionId, command, intent, state) {
	appendRoutingEvent(projectDir, piSessionId, {
		event: "next",
		...(state ? { state } : {}),
		c: command,
		...(intent ? { p: Array.from(String(intent)).slice(0, 80).join("") } : {}),
	});
}

function sessionStatus(projectDir, piSessionId, emmaRoot = path.resolve(__dirname, "..")) {
	if (!piSessionId)
		return { emmaSessionId: "", sessionDir: "", status: null, command: "" };
	try {
		const current = workflow.latestSession(projectDir, piSessionId, emmaRoot);
		if (!current) return { emmaSessionId: "", sessionDir: "", status: null, command: "" };
		if (!workflow.hasStatusFile(current.sessionDir)) {
			return { emmaSessionId: "", sessionDir: "", status: null, command: "" };
		}
		const status = workflow.readStatus(current.sessionDir, emmaRoot);
		return { emmaSessionId: current.sessionId, sessionDir: current.sessionDir, status, command: status.command };
	} catch (error) {
		return { emmaSessionId: "", sessionDir: "", status: { status: "unsupported" }, command: "", error: error.message };
	}
}

function handleSessionStart(projectDir, piSessionId, reason) {
	const normalized = String(reason || "").toLowerCase();
	if ((normalized === "new" || normalized === "fork") && piSessionId) {
		if (!sessionStatus(projectDir, piSessionId).error) workflow.invalidateLatestSession(projectDir, piSessionId);
	}
	return sessionStatus(projectDir, piSessionId);
}

function displayPath(projectDir, file) {
	const relative = path.relative(projectDir, file).replace(/\\/g, "/");
	if (relative && !relative.startsWith("../") && !path.isAbsolute(relative))
		return relative;
	return path.resolve(file).replace(/\\/g, "/");
}

function workflowPrompt(info, projectDir, emmaRoot) {
	const lines = [
		"- Answer first: lead with the answer or recommendation, hold the detail, offer to expand. No preamble, no filler.",
	];
	if (info.error) {
		lines.push("- Emma session unavailable: " + info.error + "; writes are blocked. Inspect the session state; no automatic migration is supported.");
	} else if (!info.status) {
		lines.push(`- ${noSessionRouteRule()}`);
	} else {
		lines.push("- Review-only requests use the Review skill without changing stage or authorizing edits.");
		const command = info.command || info.status.status;
		const contract = workflow.loadCommandContract(emmaRoot, command);
		const session = path.relative(projectDir, info.sessionDir).replace(/\\/g, "/");
		const reminder = contract.hookRule ? `; ${contract.hookRule}` : "";
		lines.push(
			`- Emma ${command}${reminder}; method \`${displayPath(projectDir, contract.paths.method)}\`; session \`${session}\``,
		);
	}
	return lines.join("\n");
}

function buildBeforeAgentStartResult(systemPrompt, projectDir, piSessionId, emmaRoot) {
	const current = String(systemPrompt || "").trimEnd();
	const prompt = workflowPrompt(
		sessionStatus(projectDir, piSessionId, emmaRoot),
		projectDir,
		emmaRoot,
	);
	return { systemPrompt: current ? `${current}\n${prompt}` : prompt };
}

function targetFromInput(input) {
	if (!input || typeof input !== "object") return "";
	for (const key of ["path", "file_path", "filePath", "target"])
		if (typeof input[key] === "string") return input[key];
	return "";
}

function relativeTarget(projectDir, target) {
	const raw = String(target || "");
	if (!raw) throw new Error("missing target path");
	if (raw.split(/[\\/]+/).includes("..")) throw new Error("path traversal is not allowed");
	const root = path.resolve(projectDir);
	const absolute = path.resolve(root, raw);
	const relative = path.relative(root, absolute).replace(/\\/g, "/");
	if (!relative || relative === "." || relative.startsWith("../") || path.isAbsolute(relative))
		throw new Error("target escapes the project");
	const realRoot = fs.realpathSync.native(root);
	let ancestor = absolute;
	while (!fs.existsSync(ancestor)) {
		const parent = path.dirname(ancestor);
		if (parent === ancestor) break;
		ancestor = parent;
	}
	const realAncestor = fs.realpathSync.native(ancestor);
	const realRelative = path.relative(realRoot, realAncestor);
	if (realRelative.startsWith("..") || path.isAbsolute(realRelative))
		throw new Error("target escapes through symlink or junction");
	const resolvedAbsolute = path.resolve(
		realAncestor,
		path.relative(ancestor, absolute),
	);
	return { absolute, relative, resolvedAbsolute };
}

function isEmmaOwnedTarget(projectDir, target) {
	const emmaDir = path.join(path.resolve(projectDir), ".emma");
	if (!fs.existsSync(emmaDir)) return false;
	const realEmmaDir = fs.realpathSync.native(emmaDir);
	const relative = path.relative(realEmmaDir, target.resolvedAbsolute);
	return !relative || (!relative.startsWith("..") && !path.isAbsolute(relative));
}

function isCommandMethodTarget(projectDir, target) {
	if (/^\.emma\/commands\/[^/]+\/method\.md$/i.test(target.relative))
		return true;
	const emmaDir = path.join(path.resolve(projectDir), ".emma");
	if (!fs.existsSync(emmaDir)) return false;
	const realEmmaDir = fs.realpathSync.native(emmaDir);
	const relative = path
		.relative(realEmmaDir, target.resolvedAbsolute)
		.replace(/\\/g, "/");
	return /^commands\/[^/]+\/method\.md$/i.test(relative);
}

function normalizedShellCommand(command) {
	return String(command || "").trim().replace(/\s+/g, " ");
}

function hasShellOperators(command) {
	return /(?:[;&<>|`\r\n]|\$\()/.test(String(command || ""));
}

function readOnlyShellCommand(command) {
	const value = normalizedShellCommand(command);
	if (!value || hasShellOperators(value)) return false;
	if (/^(?:rg|grep|findstr|ls|dir|pwd|type|cat|head|tail|wc|stat|tree|where|which|jq|yq)(?:\s|$)/i.test(value))
		return true;
	if (/^get-(?:content|childitem|item|command|filehash|service|process|winevent|nettcpconnection|ciminstance|itemproperty|date)(?:\s|$)/i.test(value))
		return true;
	if (/^(?:select-string|test-path|test-netconnection|resolve-dnsname)(?:\s|$)/i.test(value))
		return true;
	if (/^git\s+(?:status|diff|log|show|rev-parse|ls-files|grep|blame|describe|merge-base|rev-list|ls-tree|cat-file|shortlog|diff-tree|for-each-ref)(?:\s|$)/i.test(value))
		return true;
	// Destructive subcommands share these prefixes, so match the read-only form exactly.
	if (/^git\s+reflog(?:\s+show)?\s*$/i.test(value)) return true;
	if (/^git\s+stash\s+(?:list|show)(?:\s|$)/i.test(value)) return true;
	if (/^git\s+worktree\s+list(?:\s|$)/i.test(value)) return true;
	if (/^git\s+remote(?:\s+-v)?\s*$/i.test(value)) return true;
	return /^node(?:\.exe)?\s+--check(?:\s|$)/i.test(value);
}

const DEMO_ARTIFACT = "demo.html";

// A stage that declares demo.html may open that one file in a browser. The
// target must resolve to the active session's demo, so the allowance follows
// the stage contract instead of widening into a general shell escape.
function isSessionDemoOpen(command, contract, projectDir, sessionDir) {
	if (!contract.allowedWrites.includes(DEMO_ARTIFACT)) return false;
	const value = normalizedShellCommand(command);
	if (hasShellOperators(value)) return false;
	const match = /^(?:start|open|explorer|start-process)\s+(?:"([^"]+)"|'([^']+)'|(\S+))$/i.exec(value);
	const raw = match && (match[1] || match[2] || match[3]);
	if (!raw) return false;
	const fileUrl = /^file:\/{2,3}(.+)$/i.exec(raw);
	let decoded = raw;
	if (fileUrl) {
		try {
			decoded = decodeURIComponent(fileUrl[1]);
		} catch {
			return false;
		}
	}
	let target;
	try {
		target = relativeTarget(projectDir, decoded);
	} catch {
		return false;
	}
	const expected = path.join(fs.realpathSync.native(sessionDir), DEMO_ARTIFACT);
	return process.platform === "win32"
		? target.resolvedAbsolute.toLowerCase() === expected.toLowerCase()
		: target.resolvedAbsolute === expected;
}

function shellTargetsEmma(command) {
	return /(?:^|[\s"'=\\/])\.emma(?:[\\/\s"']|$)/i.test(
		normalizedShellCommand(command),
	);
}

function denial(status, target, rule, next, kind = "write") {
	return {
		block: true,
		reason: `Emma ${kind} guard: status=${status}; target=${target || "<unknown>"}; rule=${rule}; next=${next}`,
	};
}

function guardToolCall(event, projectDir, piSessionId, emmaRoot) {
	const info = sessionStatus(projectDir, piSessionId, emmaRoot);
	const tool = String(
		(event && (event.toolName || event.tool_name || event.name)) || "",
	).toLowerCase();
	const input = event && event.input && typeof event.input === "object" ? event.input : {};
	if (info.error) {
		const shell = ["bash", "shell", "powershell"].includes(tool);
		if (shell) {
			const command = String(input.command || input.cmd || "").trim();
			// Git/rg may execute configured helpers even without explicit flags.
			// Keep only single-path file inspection; read/continue list also work.
			if (/^(?:cat|type|Get-Content|ls|Get-ChildItem) [\w./\\:-]+$/.test(command)) return undefined;
		}
		if (tool === "continue" && input.action === "list") return undefined;
		if (shell || ["write", "edit", "next", "handoff", "continue"].includes(tool))
			return denial("unsupported", targetFromInput(input) || tool, info.error, "inspect or archive unsupported state manually; no automatic migration");
		return undefined;
	}
	if (!info.status) {
		if (tool === "read") {
			const rawTarget = targetFromInput(input);
			const lexicalTarget = path
				.relative(
					path.resolve(projectDir),
					path.resolve(path.resolve(projectDir), String(rawTarget || "")),
				)
				.replace(/\\/g, "/");
			const lexicalMethod = /^\.emma\/commands\/[^/]+\/method\.md$/i.test(
				lexicalTarget,
			);
			let target;
			try {
				target = relativeTarget(projectDir, rawTarget);
			} catch {
				if (!lexicalMethod) return undefined;
				target = { relative: lexicalTarget };
			}
			if (!lexicalMethod && !isCommandMethodTarget(projectDir, target))
				return undefined;
			const result = denial(
				"no_session",
				target.relative,
				"METHOD files are entered through next(), not read directly",
				"call next(c=<stage>,p=<intent>) — it returns the method path to follow",
				"read",
			);
			appendRoutingDeny(projectDir, piSessionId, "no_session", tool, target.relative);
			return result;
		}
		return undefined;
	}
	if (
		tool !== "bash" &&
		tool !== "shell" &&
		tool !== "powershell" &&
		tool !== "write" &&
		tool !== "edit"
	)
		return undefined;
	const deny = (target, rule, next) => {
		const result = denial(info.status.status, target, rule, next);
		appendRoutingDeny(projectDir, piSessionId, info.status.status, tool, target);
		return result;
	};
	let contract;
	try {
		contract = workflow.loadCommandContract(emmaRoot, info.command || info.status.status);
	} catch (error) {
		return deny(tool, error.message, "restore a valid active command contract");
	}
	if (tool === "bash" || tool === "shell" || tool === "powershell") {
		const command = input.command || input.cmd || "";
		if (contract.writeScope === "workspace") {
			if (!shellTargetsEmma(command) || readOnlyShellCommand(command)) return undefined;
			return deny(
				command,
				"workspace commands may not target .emma for writes",
				"use declared artifact writes or next",
			);
		}
		if (readOnlyShellCommand(command)) return undefined;
		if (isSessionDemoOpen(command, contract, projectDir, info.sessionDir)) return undefined;
		return deny(
			command,
			"only read-only inspection may run",
			"use read-only tools or the active command artifact",
		);
	}
	if (tool !== "write" && tool !== "edit") return undefined;
	let target;
	const rawTarget = targetFromInput(input);
	try {
		target = relativeTarget(projectDir, rawTarget);
	} catch (error) {
		return deny(
			rawTarget,
			error instanceof Error ? error.message : String(error),
			"choose a normalized path inside the project",
		);
	}
	const relativeToSession = path
		.relative(fs.realpathSync.native(info.sessionDir), target.resolvedAbsolute)
		.replace(/\\/g, "/");
	if (contract.allowedWrites.includes(relativeToSession)) return undefined;
	const emmaOwnedTarget = isEmmaOwnedTarget(projectDir, target);
	if (contract.writeScope === "workspace" && !emmaOwnedTarget) return undefined;
	return deny(
		target.relative,
		contract.writeScope === "workspace"
			? `workspace writes exclude .emma except ${JSON.stringify(contract.allowedWrites)}`
			: `only ${JSON.stringify(contract.allowedWrites)} may be written`,
		"write within the active command scope or use a declared transition",
	);
}

module.exports = {
	appendRoutingDeny,
	appendRoutingLog,
	appendRoutingNext,
	applyNoSessionMarker,
	buildBeforeAgentStartResult,
	commandNames,
	displayPath,
	guardToolCall,
	handleSessionStart,
	noSessionRouteRule,
	noSessionRouteTable,
	sessionStatus,
};
