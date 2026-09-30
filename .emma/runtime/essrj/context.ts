import type { ExtensionContext } from "@earendil-works/pi-coding-agent";
import { collectCacheHitRate, collectEmmaData, collectGit } from "./data.ts";
import { renderFooter } from "./render.ts";
import type { ThemeLike } from "./render.ts";
import type { EmmaData, FooterSnapshot, PiPayload } from "./types.ts";

const EMPTY_EMMA: EmmaData = { sessionId: "", workflowStatus: "", tasks: [] };

export function piPayload(context: ExtensionContext): PiPayload {
	const usage = context.getContextUsage();
	const contextWindow = usage?.contextWindow ?? context.model?.contextWindow ?? 0;
	const tokens = usage?.tokens ?? 0;
	const percent = usage?.percent ?? (contextWindow > 0 ? (tokens * 100) / contextWindow : null);
	const thinkingLevel = context.thinkingLevel ?? "off";
	const transcriptPath = context.sessionManager.getSessionFile() || "";
	const cacheHitRate = collectCacheHitRate(transcriptPath);

	return {
		model: { display_name: context.model?.name || context.model?.id || "Pi" },
		context_window: {
			used_percentage: percent,
			context_window_size: contextWindow,
			current_usage: { input_tokens: tokens },
			cache_hit_rate: cacheHitRate,
		},
		workspace: { project_dir: context.cwd },
		cwd: context.cwd,
		transcript_path: transcriptPath,
		effort: { level: thinkingLevel },
		thinking: { enabled: thinkingLevel !== "off" },
		session_id: context.sessionManager.getSessionId() || "",
		session_name: context.sessionManager.getSessionName() || "",
	};
}

export function collectSnapshot(context: ExtensionContext): FooterSnapshot {
	const stdin = piPayload(context);
	return {
		stdin,
		extra: { git: collectGit(stdin.cwd) },
		emma: collectEmmaData(stdin.cwd, stdin) ?? EMPTY_EMMA,
	};
}

export function renderSnapshot(snapshot: FooterSnapshot | null, maxWidth: number, theme: ThemeLike): string {
	return snapshot ? renderFooter(snapshot, maxWidth, theme) : "";
}
