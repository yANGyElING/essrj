"use strict";

const fs = require("node:fs");
const path = require("node:path");
const mem = require("./lib/mem/index.cjs");
const cards = require("./lib/mem/cards.cjs");
const { piSessionsRoot } = require("./lib/mem/internal/paths.cjs");

function filterFor(projectDir, options = {}) {
	const cwd = options.project || projectDir;
	return {
		platform: "pi",
		cwd,
		project: cwd,
		limit: options.limit,
	};
}

function countCards(projectDir) {
	const cardsDir = path.join(projectDir, ".emma", "memory", "cards");
	try {
		return fs
			.readdirSync(cardsDir)
			.filter((entry) => entry.endsWith(".md")).length;
	} catch {
		return 0;
	}
}

function statusAction(params, projectDir) {
	const storage = path.join(projectDir, ".emma", "memory");
	const indexPresent = fs.existsSync(path.join(storage, "index.md"));
	const cardsPresent = fs.existsSync(path.join(storage, "cards"));
	const readerRoot = piSessionsRoot();
	const readerAvailable = fs.existsSync(readerRoot);
	const cardCount = countCards(projectDir);
	const notes = [];
	if (!indexPresent || !cardsPresent)
		notes.push("memory store missing; create cards via memory card action");
	if (!readerAvailable) notes.push(`Pi session root is unavailable: ${readerRoot}`);
	return {
		ok: true,
		storage,
		cardCount,
		reader: { root: readerRoot, available: readerAvailable },
		healthy: indexPresent && cardsPresent && readerAvailable,
		notes,
	};
}

function sessionOutput(session) {
	return {
		session_id: session.id || session.session_id,
		id: session.id || session.session_id,
		project: session.cwd || session.project || "",
		cwd: session.cwd || session.project || "",
		file: session.file,
		created: session.created || session.started_at || "",
		last: session.last || session.last_at || "",
		turns: session.turns || 0,
		warnings: session.warnings || [],
	};
}

function searchOutput(match) {
	const session = match.session;
	const excerpt = match.hit.excerpts[0] || {};
	return {
		session_id: session.id,
		id: session.id,
		project: session.cwd || "",
		cwd: session.cwd || "",
		file: session.file,
		timestamp: session.last || session.created || "",
		role: excerpt.role || "",
		turn_index: excerpt.turn_index || 0,
		score: Number(match.score.toFixed(3)),
		snippet: excerpt.snippet || "",
	};
}

function searchAction(params, projectDir) {
	const query = String(params.query || "").trim();
	if (!query) throw new Error("memory search query is required");
	const result = mem.searchMemSessions({
		keyword: query,
		filter: filterFor(projectDir, { ...params, limit: params.limit || 10 }),
	});
	return {
		query,
		results: result.matches.map(searchOutput),
		totalMatches: result.totalMatches,
	};
}

function contextWindow(ctx) {
	const anchor =
		ctx.turns.find((turn) => turn.isHit) || ctx.turns[0] || { idx: 0 };
	return {
		session_id: ctx.session.id,
		project: ctx.session.cwd || "",
		cwd: ctx.session.cwd || "",
		file: ctx.session.file,
		anchor_turn_index: anchor.idx,
		turns: ctx.turns.map((turn) => ({
			session_id: ctx.session.id,
			project: ctx.session.cwd || "",
			file: ctx.session.file,
			turn_index: turn.idx,
			role: turn.role,
			text: turn.text,
			isHit: !!turn.isHit,
		})),
	};
}

function contextAction(params, projectDir) {
	const filter = filterFor(projectDir, params);
	const around = params.window == null ? 2 : params.window;
	const maxChars = params.maxChars || 6000;
	if (params.session) {
		const ctx = mem.readMemContext({
			sessionId: params.session,
			filter,
			grep: params.query,
			turns: params.limit || 5,
			around,
			maxChars,
		});
		return { query: params.query, windows: [contextWindow(ctx)] };
	}
	const query = String(params.query || "");
	if (!query) throw new Error("memory context query is required");
	const search = mem.searchMemSessions({
		keyword: query,
		filter: { ...filter, limit: params.limit || 5 },
	});
	const windows = search.matches.map((match) =>
		contextWindow(
			mem.readMemContext({
				sessionId: `pi:${match.session.id}`,
				filter,
				grep: query,
				turns: 1,
				around,
				maxChars,
			}),
		),
	);
	return { query, windows };
}

function extractAction(params, projectDir) {
	const filter = filterFor(projectDir, params);
	if (params.session) {
		return mem.extractMemDialogue({
			sessionId: params.session,
			filter,
			grep: params.query,
			phase: params.phase,
		});
	}
	const query = String(params.query || "");
	if (!query) throw new Error("memory extract query is required");
	const limit = params.limit || 5;
	const result = mem.searchMemSessions({
		keyword: query,
		filter: { ...filter, limit },
	});
	const evidence = [];
	for (const match of result.matches) {
		for (const excerpt of match.hit.excerpts) {
			if (evidence.length >= limit) break;
			evidence.push({
				source: `pi:${match.session.id}:${excerpt.turn_index || 0}`,
				file: match.session.file,
				timestamp: match.session.last || match.session.created || "",
				role: excerpt.role || "",
				evidence: excerpt.snippet || "",
			});
		}
	}
	return { query, evidence };
}

function cardAction(params, projectDir) {
	const action = String(params.cardAction || "");
	if (!["create", "update", "merge", "remove"].includes(action))
		throw new Error("memory cardAction must be create, update, merge, or remove");
	return cards.mutateProjectStore({
		action,
		id: params.id,
		summary: params.summary,
		content: params.content,
		expectedHash: params.expectedHash,
		mergeIds: params.mergeIds,
		expectedHashes: params.expectedHashes,
		projectDir,
	});
}

const handlers = {
	status: statusAction,
	search: searchAction,
	context: contextAction,
	extract: extractAction,
	card: cardAction,
};

function executeMemoryTool(action, params, projectDir) {
	const handler = handlers[String(action || "")];
	if (!handler) throw new Error(`memory action not supported: ${action || ""}`);
	return handler(params, projectDir);
}

module.exports = {
	executeMemoryTool,
	handlers,
};
