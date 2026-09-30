"use strict";

const { listMemSessions, resolveFilter } = require("./sessions.cjs");

function listMemProjects(options = {}) {
	const filter = resolveFilter(options.filter || options);
	const sessions = listMemSessions({
		filter: { ...filter, cwd: undefined, project: undefined, limit: undefined },
	});
	const map = new Map();
	for (const session of sessions) {
		const cwd = session.cwd || session.project;
		if (!cwd) continue;
		const row = map.get(cwd) || {
			cwd,
			project: cwd,
			sessions: 0,
			last_at: "",
			by_platform: { pi: 0 },
		};
		row.sessions += 1;
		row.by_platform.pi += 1;
		const last = session.last || session.last_at || session.created || "";
		if (last && (!row.last_at || last > row.last_at)) row.last_at = last;
		map.set(cwd, row);
	}
	const rows = Array.from(map.values()).sort(
		(a, b) =>
			String(b.last_at).localeCompare(String(a.last_at)) ||
			a.cwd.localeCompare(b.cwd),
	);
	return filter.limit ? rows.slice(0, filter.limit) : rows;
}

module.exports = { listMemProjects };
