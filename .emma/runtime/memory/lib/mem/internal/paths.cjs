"use strict";

const fs = require("node:fs");
const os = require("node:os");
const path = require("node:path");

function piAgentDir() {
	return (
		process.env.PI_CODING_AGENT_DIR || path.join(os.homedir(), ".pi", "agent")
	);
}

function piSessionsRoot() {
	return process.env.MEMORY_PI_ROOT || path.join(piAgentDir(), "sessions");
}

function walkFiles(root, predicate = () => true) {
	const out = [];
	if (!fs.existsSync(root)) return out;
	const stack = [root];
	while (stack.length) {
		const current = stack.pop();
		let entries = [];
		try {
			entries = fs.readdirSync(current, { withFileTypes: true });
		} catch {
			continue;
		}
		for (const entry of entries) {
			const full = path.join(current, entry.name);
			if (entry.isDirectory()) stack.push(full);
			else if (entry.isFile() && predicate(full)) out.push(full);
		}
	}
	return out.sort();
}

module.exports = { piAgentDir, piSessionsRoot, walkFiles };
