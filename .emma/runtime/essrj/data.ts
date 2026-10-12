import { execFileSync } from "node:child_process";
import { createRequire } from "node:module";
import { fileURLToPath } from "node:url";
import * as fs from "node:fs";
import * as path from "node:path";
import type { EmmaData, GitData, PiPayload } from "./types.ts";

const ownDir = path.dirname(fileURLToPath(import.meta.url));
const workflowFile = fs.existsSync(path.join(ownDir, "../workflow.cjs"))
	? path.resolve(ownDir, "../workflow.cjs")
	: path.resolve(ownDir, "../../emma/runtime/workflow.cjs");
const workflow = createRequire(import.meta.url)(workflowFile) as {
	hasStatusFile(dir: string): boolean;
	readStatus(dir: string, root: string): { status: string; command: string };
	readResumeState(dir: string, root: string): { status: string; lastCommand: string };
};
const commandRoot = path.resolve(path.dirname(workflowFile), "..");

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
			const cacheRead = tokenValue(usage.cacheRead);
			const cacheWrite = tokenValue(usage.cacheWrite);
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

export function collectEmmaData(projectDir: string, stdin: PiPayload, emmaRoot = commandRoot): EmmaData | null {
	const projectEmmaRoot = path.join(projectDir, ".emma");
	if (!projectDir || !fs.existsSync(projectEmmaRoot)) return null;
	const noSession: EmmaData = { sessionId: "", workflowStatus: "no_session" };
	const sessionsDir = path.join(projectEmmaRoot, "sessions");
	if (!stdin.session_id || !fs.existsSync(sessionsDir)) return noSession;
	let sessionId = "";
	try {
		sessionId = latestPiSessionDirectory(sessionsDir, stdin.session_id);
		if (!sessionId) return noSession;
		const sessionDir = path.join(sessionsDir, sessionId);
		const active = workflow.hasStatusFile(sessionDir);
		const state = active ? workflow.readStatus(sessionDir, emmaRoot) : workflow.readResumeState(sessionDir, emmaRoot);
		return { sessionId, workflowStatus: state.status };
	} catch { return { sessionId, workflowStatus: "unsupported" }; }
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


function isRecord(value: unknown): value is Record<string, unknown> {
	return Boolean(value) && typeof value === "object" && !Array.isArray(value);
}
