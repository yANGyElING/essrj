"use strict";

const fs = require("node:fs");
const path = require("node:path");
const { piSessionsRoot, walkFiles } = require("../internal/paths.cjs");
const { sameProject, inRangeOverlap } = require("../filter.cjs");
const { buildCleanTurn, textFromContent } = require("../dialogue.cjs");
const { searchInDialogue } = require("../search.cjs");

const TEXT_PARTS = new Set(["text"]);

function parseSessionFile(filePath) {
	let content = "";
	try {
		content = fs.readFileSync(filePath, "utf8");
	} catch {
		return null;
	}
	let header = null;
	const entries = [];
	const warnings = [];
	for (const [index, line] of content.split(/\r?\n/).entries()) {
		if (!line.trim()) continue;
		let value;
		try {
			value = JSON.parse(line);
		} catch {
			warnings.push({
				code: "malformed-jsonl",
				line: index + 1,
				message: `Malformed JSONL line ${index + 1}`,
			});
			continue;
		}
		if (!header && value && value.type === "session") {
			header = value;
			continue;
		}
		if (value && typeof value.id === "string" && value.id) entries.push(value);
	}
	if (!header || header.type !== "session") return null;

	const byId = new Map(entries.map((entry) => [entry.id, entry]));
	const branch = [];
	const seen = new Set();
	let current = entries.at(-1) || null;
	while (current && !seen.has(current.id)) {
		branch.push(current);
		seen.add(current.id);
		if (current.parentId == null) break;
		const parent = byId.get(current.parentId);
		if (!parent) {
			warnings.push({
				code: "missing-parent",
				entryId: current.id,
				parentId: current.parentId,
				message: `Missing parent ${current.parentId} for ${current.id}`,
			});
			break;
		}
		current = parent;
	}
	branch.reverse();
	return { header, branch, warnings };
}

function messageTurn(entry) {
	if (!entry || entry.type !== "message" || !entry.message) return null;
	const role = entry.message.role;
	if (role !== "user" && role !== "assistant") return null;
	const text = textFromContent(entry.message.content, TEXT_PARTS);
	return buildCleanTurn(role, text);
}

function dialogueFromParsed(parsed) {
	const turns = [];
	for (const entry of parsed.branch) {
		const turn = messageTurn(entry);
		if (turn) turns.push(turn);
	}
	return turns;
}

function statMtimeIso(filePath) {
	try {
		return fs.statSync(filePath).mtime.toISOString();
	} catch {
		return "";
	}
}

function readSession(filePath) {
	const parsed = parseSessionFile(filePath);
	if (!parsed) return null;
	const turns = dialogueFromParsed(parsed);
	const created =
		typeof parsed.header.timestamp === "string"
			? parsed.header.timestamp
			: statMtimeIso(filePath);
	const branchLast = parsed.branch.at(-1);
	const last =
		branchLast && typeof branchLast.timestamp === "string"
			? branchLast.timestamp
			: created;
	const id =
		typeof parsed.header.id === "string" && parsed.header.id
			? parsed.header.id
			: path.basename(filePath, ".jsonl");
	const cwd = typeof parsed.header.cwd === "string" ? parsed.header.cwd : "";
	return {
		platform: "pi",
		id,
		session_id: id,
		cwd,
		project: cwd,
		file: filePath,
		created,
		started_at: created,
		last,
		last_at: last,
		turns: turns.length,
		warnings: parsed.warnings,
	};
}

function piListSessions(filter = {}) {
	const root = piSessionsRoot();
	const rows = [];
	for (const filePath of walkFiles(root, (file) => file.endsWith(".jsonl"))) {
		const session = readSession(filePath);
		if (!session) continue;
		if (
			(filter.cwd || filter.project) &&
			!sameProject(session.cwd, filter.cwd || filter.project)
		)
			continue;
		if (!inRangeOverlap(session.created, session.last, filter)) continue;
		rows.push(session);
	}
	return rows.sort(
		(a, b) =>
			String(b.last).localeCompare(String(a.last)) || a.id.localeCompare(b.id),
	);
}

function piExtractDialogue(session) {
	if (!session || session.platform !== "pi" || !session.file) return [];
	const parsed = parseSessionFile(session.file);
	return parsed ? dialogueFromParsed(parsed) : [];
}

function piSearch(session, keyword) {
	return searchInDialogue(piExtractDialogue(session), keyword);
}

module.exports = {
	parseSessionFile,
	piListSessions,
	piExtractDialogue,
	piSearch,
};
