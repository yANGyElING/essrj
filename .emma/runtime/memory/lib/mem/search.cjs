"use strict";

function queryTokens(query) {
	return String(query || "")
		.toLowerCase()
		.split(/\s+/)
		.filter(Boolean);
}

function occurrenceCount(haystack, token) {
	let count = 0;
	let from = 0;
	while (token) {
		const at = haystack.indexOf(token, from);
		if (at < 0) break;
		count += 1;
		from = at + token.length;
	}
	return count;
}

function relevanceScore(hit) {
	if (!hit || !hit.totalTurns) return 0;
	return (3 * hit.userCount + hit.asstCount) / hit.totalTurns;
}

function chunkAround(text, hitIndex, maxChars) {
	const value = String(text || "");
	const before = value.lastIndexOf("\n\n", hitIndex);
	const after = value.indexOf("\n\n", hitIndex);
	let start = before < 0 ? 0 : before + 2;
	let end = after < 0 ? value.length : after;
	let truncated = false;
	if (end - start > maxChars) {
		start = Math.max(0, hitIndex - Math.floor(maxChars / 2));
		end = Math.min(value.length, hitIndex + Math.ceil(maxChars / 2));
		truncated = true;
	}
	return { start, end, truncated };
}

function candidateChunks(turn, tokens, chunkChars) {
	const text = String(turn.text || "");
	const lower = text.toLowerCase();
	const positions = [];
	const freq = new Map();
	for (const token of tokens) {
		let from = 0;
		let n = 0;
		while (true) {
			const at = lower.indexOf(token, from);
			if (at < 0) break;
			positions.push({ at, token });
			n += 1;
			from = at + token.length;
		}
		freq.set(token, n);
	}
	positions.sort((a, b) => a.at - b.at);
	const seen = new Set();
	const chunks = [];
	for (const pos of positions) {
		const span = chunkAround(text, pos.at, chunkChars);
		if (seen.has(span.start)) continue;
		seen.add(span.start);
		const slice = lower.slice(span.start, span.end);
		chunks.push({
			...span,
			coverage: tokens.filter((token) => slice.includes(token)).length,
			rarity: 1 / Math.max(1, freq.get(pos.token) || 1),
		});
	}
	chunks.sort(
		(a, b) =>
			b.coverage - a.coverage || b.rarity - a.rarity || a.start - b.start,
	);
	return chunks;
}

function searchInDialogue(turns, query, maxExcerpts = 3, chunkChars = 400) {
	const tokens = queryTokens(query);
	const empty = {
		count: 0,
		userCount: 0,
		asstCount: 0,
		totalTurns: turns.length,
		excerpts: [],
	};
	if (!tokens.length) return empty;

	let userCount = 0;
	let asstCount = 0;
	const userExcerpts = [];
	const asstExcerpts = [];

	for (const [turnIndex, turn] of turns.entries()) {
		if (!turn || !turn.text) continue;
		const lower = String(turn.text).toLowerCase();
		if (!tokens.every((token) => lower.includes(token))) continue;
		let hits = 0;
		for (const token of tokens) hits += occurrenceCount(lower, token);
		if (turn.role === "user") userCount += hits;
		else asstCount += hits;

		for (const chunk of candidateChunks(turn, tokens, chunkChars)) {
			let snippet = String(turn.text).slice(chunk.start, chunk.end).trim();
			if (chunk.truncated) {
				if (chunk.start > 0) snippet = `…${snippet}`;
				if (chunk.end < String(turn.text).length) snippet = `${snippet}…`;
			}
			(turn.role === "user" ? userExcerpts : asstExcerpts).push({
				role: turn.role,
				turn_index: turnIndex,
				snippet,
			});
		}
	}

	const excerpts = userExcerpts.concat(asstExcerpts).slice(0, maxExcerpts);
	return {
		count: userCount + asstCount,
		userCount,
		asstCount,
		totalTurns: turns.length,
		excerpts,
	};
}

module.exports = {
	queryTokens,
	relevanceScore,
	chunkAround,
	searchInDialogue,
	occurrenceCount,
};
