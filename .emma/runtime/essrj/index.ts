import type { ExtensionAPI, ExtensionContext } from "@earendil-works/pi-coding-agent";
import { shouldYieldToProject } from "../project-local-owner.ts";
import { collectSnapshot, renderSnapshot } from "./context.ts";
import type { FooterSnapshot } from "./types.ts";

function reportError(stage: string, error: unknown): void {
	const message = error instanceof Error ? error.message : String(error);
	console.error(`vibe-emma ESSRJ ${stage} failed: ${message}`);
}

export default function essrjExtension(pi: ExtensionAPI): void {
	if (shouldYieldToProject(import.meta.url, "./runtime/essrj/index.ts")) return;
	let snapshot: FooterSnapshot | null = null;
	let footerInstalled = false;
	let startupTimer: ReturnType<typeof setTimeout> | undefined;
	let requestRender = () => {};

	const refresh = (context: ExtensionContext): void => {
		try {
			snapshot = collectSnapshot(context);
			requestRender();
		} catch (error) {
			reportError("refresh", error);
		}
	};

	const installFooter = (context: ExtensionContext): void => {
		if (context.mode !== "tui") return;
		snapshot = collectSnapshot(context);
		context.ui.setFooter((tui, theme, footerData) => {
			requestRender = () => tui.requestRender();
			const unsubscribe = footerData.onBranchChange(() => refresh(context));
			return {
				dispose() {
					try {
						unsubscribe();
					} catch (error) {
						reportError("dispose", error);
					}
					requestRender = () => {};
				},
				invalidate() {},
				render(width: number): string[] {
					try {
						const output = renderSnapshot(snapshot, width, theme);
						return output
							? output.split("\n")
							: [];
					} catch (error) {
						reportError("render", error);
						return [];
					}
				},
			};
		});
		footerInstalled = true;
	};

	pi.on("session_start", () => {
		if (startupTimer) clearTimeout(startupTimer);
		startupTimer = undefined;
	});

	pi.on("resources_discover", (_event, context) => {
		if (startupTimer) clearTimeout(startupTimer);
		startupTimer = setTimeout(() => {
			startupTimer = undefined;
			try {
				installFooter(context);
			} catch (error) {
				reportError("install", error);
			}
		}, 0);
		startupTimer.unref?.();
	});

	pi.on("before_agent_start", (_event, context) => refresh(context));
	pi.on("turn_end", (_event, context) => refresh(context));
	pi.on("tool_execution_end", (_event, context) => refresh(context));
	pi.on("model_select", (_event, context) => refresh(context));
	pi.on("thinking_level_select", (_event, context) => refresh(context));
	pi.on("session_info_changed", (_event, context) => refresh(context));
	pi.on("session_compact", (_event, context) => refresh(context));

	pi.on("session_shutdown", (_event, context) => {
		if (startupTimer) clearTimeout(startupTimer);
		startupTimer = undefined;
		if (context.mode === "tui" && footerInstalled) context.ui.setFooter(undefined);
		snapshot = null;
		footerInstalled = false;
		requestRender = () => {};
	});
}
