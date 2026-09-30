import * as path from "node:path";
import type { EmmaData, FooterSnapshot, GitData, PiPayload } from "./types.ts";

function fg(r: number, g: number, b: number): string {
	return `\x1b[38;2;${r};${g};${b}m`;
}
function dim(): string { return "\x1b[2m"; }
function reset(): string { return "\x1b[0m"; }
function stripAnsi(value: string): string { return value.replace(/\x1b\[[0-9;]*m/g, ""); }

export type SemanticColor =
	| "text"
	| "muted"
	| "dim"
	| "accent"
	| "success"
	| "warning"
	| "error";

export interface ThemeLike {
	getFgAnsi(color: SemanticColor): string;
}

export interface Palette {
	white: string;
	whiteDim: string;
	contextInfo: string;
	cyan: string;
	green: string;
	yellow: string;
	red: string;
	magenta: string;
	pink: string;
	pinkDim: string;
	barGreen: string;
	barGreenDim: string;
}

const SIGNATURE = {
	dark: {
		magenta: fg(200, 175, 225),
		pink: fg(240, 160, 180),
		pinkDim: fg(156, 104, 117),
		barGreen: fg(170, 230, 170),
		barGreenDim: fg(85, 120, 85),
	},
	light: {
		magenta: fg(142, 36, 170),
		pink: fg(194, 24, 91),
		pinkDim: fg(224, 178, 197),
		barGreen: fg(46, 125, 50),
		barGreenDim: fg(181, 212, 184),
	},
} as const;

function paletteFromTheme(theme: ThemeLike, isLight: boolean): Palette {
	const semantic = (color: SemanticColor): string => theme.getFgAnsi(color);
	const signature = isLight ? SIGNATURE.light : SIGNATURE.dark;
	return {
		white: semantic("text"),
		whiteDim: semantic("muted"),
		contextInfo: semantic("dim"),
		cyan: semantic("accent"),
		green: semantic("success"),
		yellow: semantic("warning"),
		red: semantic("error"),
		magenta: signature.magenta,
		pink: signature.pink,
		pinkDim: signature.pinkDim,
		barGreen: signature.barGreen,
		barGreenDim: signature.barGreenDim,
	};
}

function ansi256ToRgb(n: number): [number, number, number] {
	if (n < 16) {
		const base: Array<[number, number, number]> = [
			[0, 0, 0], [205, 0, 0], [0, 205, 0], [205, 205, 0],
			[0, 0, 238], [205, 0, 205], [0, 205, 205], [229, 229, 229],
			[127, 127, 127], [255, 0, 0], [0, 255, 0], [255, 255, 0],
			[92, 92, 255], [255, 0, 255], [0, 255, 255], [255, 255, 255],
		];
		return base[n];
	}
	if (n < 232) {
		const i = n - 16;
		const steps = [0, 95, 135, 175, 215, 255];
		return [steps[Math.floor(i / 36)], steps[Math.floor(i / 6) % 6], steps[i % 6]];
	}
	const gray = 8 + (n - 232) * 10;
	return [gray, gray, gray];
}

function luminance(rgb: [number, number, number]): number {
	const linear = (channel: number): number => {
		const value = channel / 255;
		return value <= 0.03928 ? value / 12.92 : ((value + 0.055) / 1.055) ** 2.4;
	};
	return 0.2126 * linear(rgb[0]) + 0.7152 * linear(rgb[1]) + 0.0722 * linear(rgb[2]);
}

export function isLightTheme(theme: ThemeLike): boolean {
	const code = theme.getFgAnsi("text");
	const truecolor = code.match(/38;2;(\d+);(\d+);(\d+)/);
	if (truecolor) {
		return luminance([Number(truecolor[1]), Number(truecolor[2]), Number(truecolor[3])]) < 0.5;
	}
	const indexed = code.match(/38;5;(\d+)/);
	if (indexed) return luminance(ansi256ToRgb(Number(indexed[1]))) < 0.5;
	return false;
}

const SEPARATOR = ` ${dim()}│${reset()} `;
const ICON = {
	branch: "",
	session: "",
};

export function renderFooter(snapshot: FooterSnapshot, maxWidth: number, theme: ThemeLike): string {
	const C = paletteFromTheme(theme, isLightTheme(theme));
	const line1 = truncateAnsi(buildLine1(snapshot.stdin, snapshot.extra.git, snapshot.emma, C), maxWidth);
	const line2 = buildLine2(snapshot.emma, C);
	return line1 && line2 ? `${line1}\n${line2}` : line1;
}

export function buildLine1(stdin: PiPayload, git: GitData, emma: EmmaData, C: Palette): string {
	const parts: string[] = [];

	const projectDir = stdin.workspace.project_dir || stdin.cwd;
	let projectGit = projectDir ? `${C.white}${path.basename(projectDir)}${reset()}` : "";
	if (git.branch) {
		projectGit += `${projectGit ? " " : ""}${C.cyan}${ICON.branch} ${git.branch}${reset()}`;
		const stats: string[] = [];
		if (git.ahead > 0) stats.push(`${C.cyan}⇡${git.ahead}${reset()}`);
		if (git.behind > 0) stats.push(`${C.cyan}⇣${git.behind}${reset()}`);
		if (git.staged > 0) stats.push(`${C.green}+${git.staged}${reset()}`);
		if (git.unstaged > 0) stats.push(`${C.yellow}!${git.unstaged}${reset()}`);
		if (git.untracked > 0) stats.push(`${C.whiteDim}?${git.untracked}${reset()}`);
		if (stats.length > 0) {
			projectGit += `${C.whiteDim} (${reset()}${stats.join(" ")}${C.whiteDim})${reset()}`;
		}
	}
	if (projectGit) parts.push(projectGit);

	const usage = calculateContextUsage(stdin.context_window);
	if (usage) {
		const percentColor = usage.percent >= 60 ? C.red : usage.percent >= 40 ? C.yellow : C.green;
		parts.push(
			` ${formatCacheHitRate(stdin.context_window.cache_hit_rate)} ${buildContextBar(usage.percent, C)} ${C.whiteDim}${formatUsageTokens(usage.current)}/${formatTokens(usage.total)}`
			+ ` ${percentColor}${usage.percent}%${reset()}`,
		);
	}

	if (emma.workflowStatus) parts.push(`${C.magenta}${emma.workflowStatus}${reset()}`);
	return parts.join(SEPARATOR);
}

export function buildLine2(emma: EmmaData, C: Palette): string {
	if (!emma.sessionId) return "";
	const separator = `${C.contextInfo} · ${reset()}`;
	let line = `${C.contextInfo}${ICON.session} ${C.cyan}${emma.sessionId}${reset()}`;
	const shown = emma.tasks.slice(0, 3);
	for (const task of shown) {
		const state = task.status === "done"
			? `${C.green} ✔`
			: task.status === "doing"
				? `${C.yellow} ▶`
				: `${C.contextInfo} ○`;
		line += `${separator}${C.magenta}${task.id}${reset()}${state}${reset()}`;
	}
	if (emma.tasks.length > shown.length) line += `${separator}${C.contextInfo}..${reset()}`;
	return line;
}

function buildContextBar(percent: number, C: Palette, width = 8): string {
	const clamped = Math.min(100, Math.max(0, Math.round(percent)));
	const filled = Math.round((clamped * width) / 100);
	const color = clamped >= 20 ? C.pink : C.barGreen;
	const emptyColor = clamped >= 20 ? C.pinkDim : C.barGreenDim;
	return color + "█".repeat(filled) + dim() + emptyColor + "░".repeat(width - filled) + reset();
}

function calculateContextUsage(contextWindow: PiPayload["context_window"]): {
	current: number;
	total: number;
	percent: number;
} | null {
	const usage = contextWindow.current_usage;
	const current = usage.input_tokens
		+ (usage.cache_creation_input_tokens ?? 0)
		+ (usage.cache_read_input_tokens ?? 0);
	const total = contextWindow.context_window_size || 200000;
	if (current > 0 && total > 0) {
		return { current, total, percent: Math.round((current * 100) / total) };
	}
	if (contextWindow.used_percentage !== null) {
		const percent = Math.round(contextWindow.used_percentage);
		return { current: Math.round((total * percent) / 100), total, percent };
	}
	return { current: 0, total, percent: 0 };
}

function formatCacheHitRate(rate: number | null): string {
	return rate === null ? "CH -" : `CH ${rate.toFixed(1)}%`;
}

function formatUsageTokens(value: number): string {
	if (value >= 1000) return (value / 1000).toFixed(value >= 10_000 ? 0 : 1).replace(/\.0$/, "");
	return String(value);
}

function formatTokens(value: number): string {
	if (value >= 1_000_000) return `${(value / 1_000_000).toFixed(1).replace(/\.0$/, "")}M`;
	if (value >= 1000) return `${(value / 1000).toFixed(value >= 10_000 ? 0 : 1).replace(/\.0$/, "")}k`;
	return String(value);
}

function truncateAnsi(value: string, maxWidth: number): string {
	if (stripAnsi(value).length <= maxWidth) return value;
	let visible = 0;
	let index = 0;
	while (index < value.length && visible < maxWidth) {
		if (value[index] === "\x1b") {
			while (index < value.length && value[index] !== "m") index++;
			index++;
		} else {
			visible++;
			index++;
		}
	}
	return value.slice(0, index) + reset();
}
