"use strict";

const fs = require("node:fs");
const path = require("node:path");
const crypto = require("node:crypto");

const TALK_MARKER = "<!-- emma-resume-talk:v1 -->";
const MAX_MESSAGES = 200;
const MAX_CHARACTERS = 6000;
const count = (text) => Array.from(text).length;
const take = (text, size) => Array.from(text).slice(0, Math.max(0, size)).join("");

function piIdFromTask(task) {
	const match = /^(\d{14})_([A-Za-z0-9](?:[A-Za-z0-9._-]*[A-Za-z0-9])?)$/.exec(task);
	if (!match || task !== path.basename(task)) throw new Error("Invalid Emma task directory");
	return match[2];
}

function assertOwnedDirectory(project, task) {
	piIdFromTask(task);
	const root = path.resolve(project);
	const directory = path.join(root, ".emma", "sessions", task);
	let ancestor = root;
	for (const segment of [".emma", "sessions", task]) {
		ancestor = path.join(ancestor, segment);
		const stat = fs.lstatSync(ancestor);
		if (stat.isSymbolicLink() || !stat.isDirectory()) throw new Error("Emma task path must contain only real directories");
	}
	return directory;
}

function readRegular(file, missing = false) {
	let stat;
	try { stat = fs.lstatSync(file); } catch (error) {
		if (missing && error.code === "ENOENT") return null;
		throw error;
	}
	if (!stat.isFile() || stat.isSymbolicLink()) throw new Error("Expected regular file: " + file);
	return fs.readFileSync(file, "utf8");
}

function handoffFile(project, directory, state) {
	const file = state.handoff ? path.resolve(project, state.handoff) : path.join(directory, "handoff.md");
	const relative = path.relative(path.resolve(project), file);
	if (!relative || relative.startsWith("..") || path.isAbsolute(relative) || path.extname(file).toLowerCase() !== ".md") throw new Error("Invalid handoff path");
	let ancestor = path.resolve(project);
	for (const segment of relative.split(path.sep)) {
		ancestor = path.join(ancestor, segment);
		try { if (fs.lstatSync(ancestor).isSymbolicLink()) throw new Error("Handoff path crosses a link"); }
		catch (error) { if (error.code === "ENOENT") break; throw error; }
	}
	return file;
}

function textContent(content) {
	if (typeof content === "string") return content;
	if (!Array.isArray(content)) return "";
	return content.flatMap((block) => {
		if (block.type === "text") return [block.text || ""];
		if (block.type === "toolCall") return [`Tool call ${block.id || ""} ${block.name}: ${JSON.stringify(block.arguments)} (completion requires a tool result)`];
		return [];
	}).join("\n");
}

function serializeMessage(message) {
	if (!message || message.role === "system") return "";
	const body = textContent(message.content || message.summary);
	if (!body.trim()) return "";
	if (message.role === "toolResult") return `Tool result ${message.toolCallId || ""} ${message.toolName || ""} [${message.isError ? "error" : "returned"}]:\n${body}`;
	if (["user", "assistant", "custom", "compactionSummary", "branchSummary"].includes(message.role)) return `${message.role}:\n${body}`;
	return "";
}

function buildTalk({ directory, piSessionId, sessionFile, leafId, messages }) {
	const header = `${TALK_MARKER}\n# Pi conversation excerpt\n\nTask: ${directory}\nPi session: ${piSessionId}\nSource: ${sessionFile}\nThrough entry: ${leafId === null ? "<empty branch>" : leafId}\nLimit: latest 200 messages / 6000 Unicode characters, including this header.\nThis is a shared-branch excerpt, not complete instructions or approval. Missing tool results do not prove completion. Earlier content may be omitted or truncated.\n\n`;
	if (count(header) >= MAX_CHARACTERS) throw new Error("Conversation provenance exceeds excerpt budget");
	const window = messages.filter(message => serializeMessage(message)).slice(-MAX_MESSAGES);
	const calls = new Map();
	for (const message of window) {
		if (message.role !== "assistant" || !Array.isArray(message.content)) continue;
		for (const block of message.content) if (block.type === "toolCall") calls.set(block.id, block);
	}
	const candidates = window.map(message => {
		const body = serializeMessage(message);
		if (message.role !== "toolResult") return body;
		const call = calls.get(message.toolCallId);
		const association = call
			? `Tool call ${call.id} ${call.name}: ${take(JSON.stringify(call.arguments), 600)} [arguments capped at 600 characters]`
			: `Tool call ${message.toolCallId || "<unknown>"}: [call not present in effective excerpt window; arguments unknown]`;
		return association + "\n" + body;
	});
	if (!candidates.length) throw new Error("No usable conversation records; task materials remain available");
	const output = [];
	let remaining = MAX_CHARACTERS - count(header);
	for (let i = candidates.length - 1; i >= 0 && remaining > 0; i--) {
		const record = candidates[i] + "\n\n";
		if (count(record) > remaining) {
			const marker = "\n[truncated]\n";
			if (remaining > count(marker)) output.unshift(take(record, remaining - count(marker)) + marker);
			break;
		}
		output.unshift(record);
		remaining -= count(record);
	}
	return header + output.join("");
}

function writeTalk(directory, text) {
	if (count(text) > MAX_CHARACTERS) throw new Error("Talk exceeds character budget");
	const target = path.join(directory, "talk.md");
	const old = readRegular(target, true);
	if (old !== null && !old.startsWith(TALK_MARKER + "\n")) throw new Error("Refusing to overwrite a user-created talk.md");
	const temporary = `${target}.${crypto.randomUUID()}.tmp`;
	try { fs.writeFileSync(temporary, text, { encoding: "utf8", flag: "wx" }); fs.renameSync(temporary, target); }
	finally { fs.rmSync(temporary, { force: true }); }
	return target;
}

function continueMessage(directory, file, kind) {
	return `任务目录：${directory}\n${kind === "handoff" ? "Handoff" : "Talk"}：${file}\n\n` + (kind === "handoff"
		? "阅读 handoff 文档，根据 handoff 文档的指示继续任务。"
		: "阅读上述 talk.md，结合任务目录内的材料和当前现场，理解任务意图与进度，仅继续此任务的未完成工作。");
}

module.exports = { TALK_MARKER, MAX_MESSAGES, MAX_CHARACTERS, piIdFromTask, assertOwnedDirectory, readRegular, handoffFile, serializeMessage, buildTalk, writeTalk, continueMessage };
