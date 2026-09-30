"use strict";

const crypto = require("node:crypto");
const fs = require("node:fs");
const path = require("node:path");

const TYPES = new Set([
	"preference",
	"decision",
	"workflow",
	"architecture",
	"bug",
]);
const SECRET_RE =
	/(?:api[_-]?key|token|secret|password|credential)\s*[:=]\s*[^\s]+|(?:sk-|xai-|ctx7sk-|tvly-)[A-Za-z0-9_-]{20,}/i;
const INJECTION_RE =
	/<(?:environment_context|system-reminder|instructions|skills_instructions|collaboration_mode)\b/i;

function hash(value) {
	return crypto.createHash("sha256").update(value, "utf8").digest("hex");
}

function parseId(id) {
	const match =
		/^(preference|decision|workflow|architecture|bug):([a-z0-9]+(?:-[a-z0-9]+)*)$/.exec(
			String(id || ""),
		);
	if (!match || !TYPES.has(match[1]))
		throw new Error(`invalid memory card id: ${id || ""}`);
	return { type: match[1], slug: match[2] };
}

function validateContent(content, summary) {
	const value = `${summary || ""}\n${content || ""}`;
	if (SECRET_RE.test(value))
		throw new Error("sensitive content is not allowed in Memory cards");
	if (INJECTION_RE.test(value))
		throw new Error("injection content is not allowed in Memory cards");
	if (!String(content || "").trim())
		throw new Error("memory card content is required");
}

function storePaths(projectDir, id) {
	const parsed = parseId(id);
	const root = path.join(projectDir, ".emma", "memory");
	return {
		root,
		cardsDir: path.join(root, "cards"),
		indexPath: path.join(root, "index.md"),
		markerPath: path.join(root, ".transaction.json"),
		cardPath: path.join(root, "cards", `${parsed.type}-${parsed.slug}.md`),
		relativeCardPath: `cards/${parsed.type}-${parsed.slug}.md`,
	};
}

function readOptional(io, filePath) {
	try {
		return io.readFileSync(filePath, "utf8");
	} catch {
		return null;
	}
}

function writeOptional(io, filePath, content) {
	if (content == null) io.rmSync(filePath, { force: true });
	else {
		io.mkdirSync(path.dirname(filePath), { recursive: true });
		io.writeFileSync(filePath, content, "utf8");
	}
}

function recoverTransaction(paths, io = fs) {
	const markerText = readOptional(io, paths.markerPath);
	if (!markerText) return false;
	let marker;
	try {
		marker = JSON.parse(markerText);
	} catch {
		io.rmSync(paths.markerPath, { force: true });
		return false;
	}
	for (const item of Array.isArray(marker.files) ? marker.files : []) {
		const absolute = path.resolve(paths.root, item.path);
		if (absolute !== paths.root && !absolute.startsWith(paths.root + path.sep))
			continue;
		writeOptional(
			io,
			absolute,
			item.content == null
				? null
				: Buffer.from(item.content, "base64").toString("utf8"),
		);
	}
	io.rmSync(paths.markerPath, { force: true });
	return true;
}

function indexLine(id, summary, relativePath) {
	return `- \`${id}\` - ${String(summary || "").trim()} -> ${relativePath}`;
}

function updateIndex(content, removals, addition) {
	const lines = String(content || "# Memory Index\n").split(/\r?\n/);
	const kept = lines.filter((line) => {
		for (const id of removals) if (line.includes(`\`${id}\``)) return false;
		return true;
	});
	while (kept.length && !kept.at(-1)) kept.pop();
	if (!kept.length) kept.push("# Memory Index");
	if (addition) kept.push(addition);
	return kept.join("\n") + "\n";
}

function currentHash(io, filePath) {
	const content = readOptional(io, filePath);
	return content == null ? "" : hash(content);
}

function conflict(pathValue, oldHash) {
	return { status: "conflict", path: pathValue, hash: oldHash };
}

function mutateProjectStore(options, io = fs) {
	const action = String(options.action || "");
	const paths = storePaths(
		path.resolve(options.projectDir || process.cwd()),
		options.id,
	);
	validateContent(
		action === "remove" ? "remove" : options.content,
		action === "remove" ? "remove" : options.summary,
	);
	recoverTransaction(paths, io);

	const oldIndex = readOptional(io, paths.indexPath) || "# Memory Index\n";
	const oldCard = readOptional(io, paths.cardPath);
	const oldHash = oldCard == null ? "" : hash(oldCard);

	if (action === "create" && oldCard != null)
		return conflict(paths.cardPath, oldHash);
	if (action !== "create" && oldCard == null)
		return conflict(paths.cardPath, "");
	if (options.expectedHash && options.expectedHash !== oldHash)
		return conflict(paths.cardPath, oldHash);

	const mergeIds =
		action === "merge" ? Array.from(new Set(options.mergeIds || [])) : [];
	const mergeRows = [];
	for (const mergeId of mergeIds) {
		if (mergeId === options.id) continue;
		const mergePaths = storePaths(
			path.resolve(options.projectDir || process.cwd()),
			mergeId,
		);
		const content = readOptional(io, mergePaths.cardPath);
		const actual = content == null ? "" : hash(content);
		const expected = options.expectedHashes && options.expectedHashes[mergeId];
		if (content == null || (expected && expected !== actual))
			return conflict(mergePaths.cardPath, actual);
		mergeRows.push({ id: mergeId, paths: mergePaths, content });
	}
	if (action === "merge") {
		const expectedTarget =
			options.expectedHashes && options.expectedHashes[options.id];
		if (expectedTarget && expectedTarget !== oldHash)
			return conflict(paths.cardPath, oldHash);
	}

	const nextCard = action === "remove" ? null : String(options.content);
	const removals = new Set([options.id, ...mergeRows.map((row) => row.id)]);
	const addition =
		nextCard == null
			? ""
			: indexLine(options.id, options.summary, paths.relativeCardPath);
	const nextIndex = updateIndex(oldIndex, removals, addition);
	if (action === "update" && nextCard === oldCard && nextIndex === oldIndex) {
		return { status: "unchanged", path: paths.cardPath, hash: oldHash };
	}

	const backups = [
		{ path: path.relative(paths.root, paths.cardPath), content: oldCard },
		{ path: path.relative(paths.root, paths.indexPath), content: oldIndex },
		...mergeRows.map((row) => ({
			path: path.relative(paths.root, row.paths.cardPath),
			content: row.content,
		})),
	];
	io.mkdirSync(paths.cardsDir, { recursive: true });
	const marker = {
		version: 1,
		files: backups.map((item) => ({
			path: item.path,
			content:
				item.content == null
					? null
					: Buffer.from(item.content, "utf8").toString("base64"),
		})),
	};
	io.writeFileSync(paths.markerPath, JSON.stringify(marker) + "\n", "utf8");
	const cardTemp = `${paths.cardPath}.tmp-${process.pid}`;
	const indexTemp = `${paths.indexPath}.tmp-${process.pid}`;

	try {
		if (nextCard != null) {
			io.writeFileSync(cardTemp, nextCard, "utf8");
			io.renameSync(cardTemp, paths.cardPath);
		}
		io.writeFileSync(indexTemp, nextIndex, "utf8");
		io.renameSync(indexTemp, paths.indexPath);
		if (nextCard == null) io.rmSync(paths.cardPath, { force: true });
		for (const row of mergeRows) io.rmSync(row.paths.cardPath, { force: true });
		io.rmSync(paths.markerPath, { force: true });
	} catch (error) {
		for (const item of backups)
			writeOptional(io, path.resolve(paths.root, item.path), item.content);
		io.rmSync(cardTemp, { force: true });
		io.rmSync(indexTemp, { force: true });
		io.rmSync(paths.markerPath, { force: true });
		throw error;
	}

	const status =
		action === "create"
			? "created"
			: action === "merge"
				? "merged"
				: action === "remove"
					? "removed"
					: "updated";
	return {
		status,
		id: options.id,
		path: paths.cardPath,
		hash: nextCard == null ? "" : hash(nextCard),
	};
}

module.exports = {
	hash,
	mutateProjectStore,
	recoverTransaction,
};
