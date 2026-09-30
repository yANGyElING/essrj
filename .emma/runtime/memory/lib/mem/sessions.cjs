"use strict";

const {
	piListSessions,
	piExtractDialogue,
	piSearch,
} = require("./adapters/pi.cjs");
const { relevanceScore, queryTokens } = require("./search.cjs");

class MemSessionNotFoundError extends Error {
	constructor(sessionId) {
		super(`memory session not found: ${sessionId || ""}`);
		this.name = "MemSessionNotFoundError";
		this.sessionId = sessionId;
	}
}

function parsePositive(value, fallback) {
	const n = Number(value);
	return Number.isFinite(n) && n > 0 ? n : fallback;
}

function parseDate(value, isUntil) {
	if (!value) return undefined;
	if (value instanceof Date) return Number.isNaN(+value) ? undefined : value;
	const raw = String(value);
	const dateOnly = /^\d{4}-\d{2}-\d{2}$/.test(raw);
	const date = new Date(dateOnly && isUntil ? `${raw}T23:59:59.999Z` : raw);
	return Number.isNaN(+date) ? undefined : date;
}

function resolveFilter(filter = {}) {
	const platform = filter.platform || filter.provider || "all";
	const cwd = filter.cwd || filter.project || undefined;
	return {
		...filter,
		platform,
		cwd,
		project: cwd,
		limit: parsePositive(filter.limit, undefined),
		since: parseDate(filter.since, false),
		until: parseDate(filter.until, true),
	};
}

function supportsPi(filter = {}) {
	const raw = filter.platform || filter.provider || "all";
	if (raw === "all" || raw === true || raw === "pi") return true;
	return String(raw)
		.split(",")
		.map((value) => value.trim())
		.includes("pi");
}

function normalizeSession(session) {
	const id = session.id || session.session_id;
	const cwd = session.cwd || session.project || "";
	const created = session.created || session.started_at || "";
	const last = session.last || session.last_at || created;
	return {
		...session,
		platform: "pi",
		id,
		session_id: id,
		cwd,
		project: cwd,
		created,
		started_at: created,
		last,
		last_at: last,
	};
}

function listMemSessions(options = {}) {
	const filter = resolveFilter(options.filter || options);
	if (!supportsPi(filter)) return [];
	const rows = piListSessions(filter).map(normalizeSession);
	rows.sort(
		(a, b) =>
			String(b.last || b.created).localeCompare(String(a.last || a.created)) ||
			a.id.localeCompare(b.id),
	);
	return filter.limit ? rows.slice(0, filter.limit) : rows;
}

function extractDialogue(session) {
	return session && session.platform === "pi" ? piExtractDialogue(session) : [];
}

function searchSession(session, keyword) {
	return session && session.platform === "pi"
		? piSearch(session, keyword)
		: { count: 0, userCount: 0, asstCount: 0, totalTurns: 0, excerpts: [] };
}

function searchMemSessions(options = {}) {
	const keyword = options.keyword || options.query || options.grep || "";
	const filter = resolveFilter(options.filter || {});
	const matches = [];
	for (const session of listMemSessions({
		filter: { ...filter, limit: undefined },
	})) {
		const hit = searchSession(session, keyword);
		if (!hit || hit.count <= 0) continue;
		matches.push({ session, hit, score: relevanceScore(hit) });
	}
	matches.sort(
		(a, b) =>
			b.score - a.score ||
			String(b.session.last).localeCompare(String(a.session.last)) ||
			a.session.id.localeCompare(b.session.id),
	);
	const limited = filter.limit ? matches.slice(0, filter.limit) : matches;
	return {
		keyword,
		matches: limited,
		totalMatches: matches.length,
		warnings: [],
	};
}

function sessionMatches(session, needle, prefix) {
	if (!session || !needle) return false;
	const id = session.id || session.session_id;
	const full = `pi:${id}`;
	return prefix
		? id.startsWith(needle) || full.startsWith(needle)
		: id === needle || full === needle;
}

function findSessionById(sessionId, filter = {}) {
	const resolved = resolveFilter(filter);
	const rows = listMemSessions({ filter: { ...resolved, limit: undefined } });
	const needle = String(sessionId || "").trim();
	if (!needle) return null;
	const exact = rows.find((session) => sessionMatches(session, needle, false));
	if (exact) return exact;
	const prefix = rows.filter((session) =>
		sessionMatches(session, needle, true),
	);
	return prefix.length === 1 ? prefix[0] : prefix[0] || null;
}

function grepTurns(turns, grep) {
	const tokens = queryTokens(grep);
	if (!tokens.length) return turns;
	return turns.filter((turn) => {
		const lower = String(turn.text || "").toLowerCase();
		return tokens.every((token) => lower.includes(token));
	});
}

function extractMemDialogue(options = {}) {
	const filter = resolveFilter(options.filter || {});
	const requested = options.sessionId || options.session_id || options.session;
	const session = findSessionById(requested, filter);
	if (!session) throw new MemSessionNotFoundError(requested);
	const phase = options.phase || "all";
	const warnings =
		phase !== "all"
			? [
					{
						code: "unsupported-phase",
						message: `phase ${phase} is not supported by Pi Memory`,
					},
				]
			: [];
	const allTurns = extractDialogue(session).map((turn, idx) => ({
		idx,
		...turn,
	}));
	const turns = grepTurns(allTurns, options.grep || options.query);
	return { session, phase, turns, windows: [], warnings };
}

module.exports = {
	MemSessionNotFoundError,
	resolveFilter,
	listMemSessions,
	searchMemSessions,
	findSessionById,
	extractDialogue,
	extractMemDialogue,
};
