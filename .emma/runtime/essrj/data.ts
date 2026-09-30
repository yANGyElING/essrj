import { execFileSync } from "node:child_process";
import * as fs from "node:fs";
import * as path from "node:path";
import type { EmmaData, EmmaTask, GitData, PiPayload, TaskStatus } from "./types.ts";

const EMPTY_GIT: GitData = {
	branch: "",
	staged: 0,
	unstaged: 0,
	untracked: 0,
	ahead: 0,
	behind: 0,
};

type CacheRateCacheEntry = {
	mtimeMs: number;
	size: number;
	rate: number | null;
};

const cacheRateCache = new Map<string, CacheRateCacheEntry>();

export function collectCacheHitRate(transcriptPath: string): number | null {
	if (!transcriptPath) return null;

	let stat;
	try {
		stat = fs.statSync(transcriptPath);
		if (!stat.isFile()) return null;
	} catch {
		return null;
	}

	const cached = cacheRateCache.get(transcriptPath);
	if (cached && cached.mtimeMs === stat.mtimeMs && cached.size === stat.size) {
		return cached.rate;
	}

	let content: string;
	try {
		content = fs.readFileSync(transcriptPath, "utf8");
	} catch {
		return null;
	}

	let latestRate: number | null = null;
	let hasCacheActivity = false;
	for (const line of content.split(/\r?\n/)) {
		if (!line.trim()) continue;
		try {
			const entry: unknown = JSON.parse(line);
			if (!isRecord(entry) || entry.type !== "message" || !isRecord(entry.message)) continue;
			if (entry.message.role !== "assistant" || !isRecord(entry.message.usage)) continue;

			const usage = entry.message.usage;
			const input = tokenValue(usage.input);
			const cacheRead = firstTokenValue(usage, ["cacheRead", "cache_read", "cache_read_input_tokens"]) ?? 0;
			const cacheWrite = firstTokenValue(usage, ["cacheWrite", "cache_write", "cache_creation_input_tokens"]) ?? 0;
			if (cacheRead > 0 || cacheWrite > 0) hasCacheActivity = true;

			const total = input + cacheRead + cacheWrite;
			latestRate = total > 0 ? (cacheRead * 100) / total : null;
		} catch {
			// A partial or damaged transcript line must not break the footer.
		}
	}

	const rate = hasCacheActivity ? latestRate : null;
	cacheRateCache.set(transcriptPath, { mtimeMs: stat.mtimeMs, size: stat.size, rate });
	return rate;
}

function firstTokenValue(record: Record<string, unknown>, keys: string[]): number | null {
	for (const key of keys) {
		const value = record[key];
		if (typeof value === "number" && Number.isFinite(value) && value >= 0) return value;
	}
	return null;
}

function tokenValue(value: unknown): number {
	return typeof value === "number" && Number.isFinite(value) && value >= 0 ? value : 0;
}

export function collectGit(projectDir: string): GitData {
	if (!projectDir) return { ...EMPTY_GIT };
	try {
		const branch = git(projectDir, ["branch", "--show-current"]);
		let porcelain = "";
		try {
			porcelain = git(projectDir, ["status", "--porcelain"]);
		} catch {
			// A branch is still useful when worktree status is unavailable.
		}

		let ahead = 0;
		let behind = 0;
		try {
			const [aheadText, behindText] = git(projectDir, [
				"rev-list",
				"--left-right",
				"--count",
				"HEAD...@{upstream}",
			]).split(/\s+/);
			ahead = Number.parseInt(aheadText ?? "", 10) || 0;
			behind = Number.parseInt(behindText ?? "", 10) || 0;
		} catch {
			// Repositories without an upstream have no ahead/behind data.
		}

		return { branch, ...parsePorcelain(porcelain), ahead, behind };
	} catch {
		return { ...EMPTY_GIT };
	}
}

function git(projectDir: string, args: string[]): string {
	return execFileSync("git", args, {
		cwd: projectDir,
		timeout: 500,
		encoding: "utf8",
		stdio: ["ignore", "pipe", "ignore"],
	}).trim();
}

function parsePorcelain(porcelain: string): Pick<GitData, "staged" | "unstaged" | "untracked"> {
	let staged = 0;
	let unstaged = 0;
	let untracked = 0;
	for (const line of porcelain.split("\n")) {
		if (line.length < 2) continue;
		const index = line[0];
		const worktree = line[1];
		if (index === "?" && worktree === "?") {
			untracked++;
			continue;
		}
		if (index !== " " && index !== "?") staged++;
		if (worktree !== " " && worktree !== "?") unstaged++;
	}
	return { staged, unstaged, untracked };
}

export function collectEmmaData(projectDir: string, stdin: PiPayload): EmmaData | null {
	if (!projectDir) return null;
	const emmaRoot = path.join(projectDir, ".emma");
	if (!fs.existsSync(emmaRoot)) return null;

	const noSession: EmmaData = { sessionId: "", workflowStatus: "no_session", tasks: [] };
	const sessionsDir = path.join(emmaRoot, "sessions");
	if (!fs.existsSync(sessionsDir)) return noSession;

	const directIds = [stdin.session_id, stdin.session_name].filter(Boolean);
	let matchedSession = "";
	try {
		const direct = new Set(directIds);
		matchedSession = fs
			.readdirSync(sessionsDir, { withFileTypes: true })
			.filter((entry) => entry.isDirectory() && direct.has(entry.name))
			.map((entry) => entry.name)
			.sort()
			.at(-1) ?? "";
		if (!matchedSession && stdin.session_id)
			matchedSession = latestPiSessionDirectory(sessionsDir, stdin.session_id);
	} catch {
		return noSession;
	}
	if (!matchedSession) return noSession;

	const sessionDir = path.join(sessionsDir, matchedSession);
	const status = readJsonObject(path.join(sessionDir, "status.json"));
	if (!status) return noSession;
	return {
		sessionId: matchedSession,
		workflowStatus: typeof status?.status === "string" ? status.status : "",
		tasks: collectCurrentTasks(sessionDir, status),
	};
}

function latestPiSessionDirectory(sessionsDir: string, piSessionId: string): string {
	const suffix = `_${piSessionId}`;
	return fs
		.readdirSync(sessionsDir, { withFileTypes: true })
		.filter(
			(entry) =>
				entry.isDirectory() &&
				/^\d{14}_/.test(entry.name) &&
				entry.name.endsWith(suffix),
		)
		.map((entry) => entry.name)
		.sort()
		.reverse()[0] ?? "";
}

function collectCurrentTasks(
	sessionDir: string,
	status: Record<string, unknown> | null,
): EmmaTask[] {
	if (typeof status?.build_run_id === "string" && status.build_run_id) {
		const progress = readJsonObject(
			path.join(sessionDir, "build-runs", status.build_run_id, "progress.json"),
		);
		if (isRecord(progress?.tasks)) {
			return Object.entries(progress.tasks)
				.filter(([id, task]) => Boolean(id) && isRecord(task))
				.map(([id, task]) => ({ id, status: renderTaskStatus(task.status) }));
		}
	}
	return collectLegacyTasks(path.join(sessionDir, "tasks"));
}

function collectLegacyTasks(tasksDir: string): EmmaTask[] {
	if (!fs.existsSync(tasksDir)) return [];
	const tasks: EmmaTask[] = [];
	try {
		for (const entry of fs.readdirSync(tasksDir, { withFileTypes: true })) {
			if (!entry.isDirectory()) continue;
			let status = "pending";
			try {
				status = fs.readFileSync(path.join(tasksDir, entry.name, "status"), "utf8").trim() || status;
			} catch {
				// Missing legacy status files are pending.
			}
			tasks.push({ id: entry.name, status: renderTaskStatus(status) });
		}
	} catch {
		return tasks;
	}
	return tasks;
}

function renderTaskStatus(status: unknown): TaskStatus {
	if (status === "completed" || status === "done") return "done";
	if (status === "in_progress" || status === "doing") return "doing";
	return "pending";
}

function readJsonObject(filePath: string): Record<string, unknown> | null {
	try {
		const value: unknown = JSON.parse(fs.readFileSync(filePath, "utf8"));
		return isRecord(value) ? value : null;
	} catch {
		return null;
	}
}

function isRecord(value: unknown): value is Record<string, unknown> {
	return Boolean(value) && typeof value === "object" && !Array.isArray(value);
}
