import type { ExtensionAPI, ExtensionContext } from "@earendil-works/pi-coding-agent";
import {
	isKeyRelease,
	isKeyRepeat,
	matchesKey,
	type Component,
	type OverlayHandle,
	type OverlayOptions,
	type TUI,
} from "@earendil-works/pi-tui";
import { terminalScrollIntent } from "./state/key-router.js";
import { loadQuestionnaireConfig, resolveCardAccent, resolveCollapseKey } from "./config.js";
import { emitUserInputEvent } from "../user-input-events.js";
import {
	ASK_USER_BLOCKED_EVENT,
	ASK_USER_PROMPT_EVENT,
	type AskUserBlockedEventPayload,
	type AskUserPromptEventPayload,
} from "./events.js";
import { displayLabel, t } from "./i18n.js";
import { hasDialogUI, runRpcQuestionnaire } from "./rpc.js";
import { sentinelsToAppend } from "./state/row-intent.js";
import { CARD_PALETTES, wrapCardTheme } from "./view/card-theme.js";
import {
	createActiveAskBridge,
	createAskEntry,
	EMMA_ASK_ENTRY_TYPE,
	type AskEntryData,
	type AskEntryHandle,
} from "./inline-entry.js";
import type {
	MinimumOptions,
	QuestionData,
	QuestionnaireError,
	QuestionnaireResult,
	QuestionParams,
} from "./tool/types.js";
import { validateQuestionnaire } from "./tool/validate-questionnaire.js";
import type { WrappingSelectItem } from "./view/components/wrapping-select.js";

const ERROR_NO_UI = "Error: UI not available (running in non-interactive mode)";
const ERROR_NO_CUSTOM_UI =
	"Error: this client cannot render the questionnaire. The user never saw the questions; ask them as plain chat text instead.";
const ERROR_SESSION_LOAD_FAILED =
	"Error: the questionnaire UI failed to load. Repair the install if needed and restart Pi; the user never saw the questions.";
const ERROR_STALE_MODULE_CACHE =
	"Error: the questionnaire UI module cache is stale. Restart Pi; the user never saw the questions.";

export const PREWARM_DELAY_MS = 2000;

type SessionModule = typeof import("./state/questionnaire-session.js");
type SessionLoad =
	| { ok: true; module: SessionModule }
	| { ok: false; error: Extract<QuestionnaireError, "session_load_failed" | "stale_module_cache">; message: string };

function failed(error: QuestionnaireError, message: string): QuestionnaireResult {
	return { answers: [], cancelled: true, error, message };
}

function emitPrompt(pi: ExtensionAPI, params: QuestionParams): void {
	const payload: AskUserPromptEventPayload = {
		questions: params.questions.map((question) => ({
			question: question.question,
			header: question.header,
			...(question.title ? { title: question.title } : {}),
			...(question.preview ? { preview: question.preview } : {}),
			multiSelect: question.multiSelect ?? false,
			options: question.options.map((option) => ({
				label: option.label,
				...(option.description ? { description: option.description } : {}),
				hasPreview: typeof option.preview === "string" && option.preview.length > 0,
			})),
		})),
	};
	pi.events.emit(ASK_USER_PROMPT_EVENT, payload);
}

function emitBlocked(pi: ExtensionAPI, active: boolean): void {
	const payload: AskUserBlockedEventPayload = { active };
	pi.events.emit(ASK_USER_BLOCKED_EVENT, payload);
}

async function waitForUserInput<T>(
	pi: ExtensionAPI,
	sessionId: string,
	requestId: string,
	message: string,
	run: () => Promise<T>,
): Promise<T> {
	emitBlocked(pi, true);
	emitUserInputEvent(pi.events, sessionId, requestId, true, message);
	try {
		return await run();
	} finally {
		try {
			emitBlocked(pi, false);
		} finally {
			emitUserInputEvent(pi.events, sessionId, requestId, false);
		}
	}
}

export async function loadQuestionnaireSession(): Promise<SessionLoad> {
	let module: SessionModule;
	try {
		module = await import("./state/questionnaire-session.js");
	} catch (error) {
		const cause = error instanceof Error ? error.message : String(error);
		return { ok: false, error: "session_load_failed", message: `${ERROR_SESSION_LOAD_FAILED} (cause: ${cause})` };
	}
	if (typeof module.QuestionnaireSession !== "function") {
		return {
			ok: false,
			error: "stale_module_cache",
			message: `${ERROR_STALE_MODULE_CACHE} (resolved namespace keys: ${JSON.stringify(Object.keys(module))})`,
		};
	}
	return { ok: true, module };
}

export function buildItemsForQuestion(question: QuestionData): WrappingSelectItem[] {
	const items: WrappingSelectItem[] = question.options.map((option) => ({
		kind: "option",
		label: option.label,
		...(option.description ? { description: option.description } : {}),
	}));
	for (const kind of sentinelsToAppend(question)) items.push({ kind, label: displayLabel(kind) });
	return items;
}

export type QuestionnaireRequest = {
	pi: ExtensionAPI;
	context: ExtensionContext;
	params: QuestionParams;
	sessionId: string;
	requestId: string;
	minimumOptions?: MinimumOptions;
	signal?: AbortSignal;
	/** Content-frame label for question-level previews; defaults to the locale's neutral summary label. */
	previewLabel?: string;
};

export async function runQuestionnaire(request: QuestionnaireRequest): Promise<QuestionnaireResult> {
	const { pi, context, params, sessionId, requestId, minimumOptions, signal } = request;
	if (signal?.aborted) return { answers: [], cancelled: true };
	if (!context.hasUI) return failed("no_ui", ERROR_NO_UI);

	const validation = validateQuestionnaire(params, minimumOptions);
	if (!validation.ok) return failed(validation.error, validation.message);
	const questionnaireConfig = loadQuestionnaireConfig();
	emitPrompt(pi, params);

	if (context.mode === "rpc") {
		if (!hasDialogUI(context.ui)) return failed("no_custom_ui", ERROR_NO_CUSTOM_UI);
		return waitForUserInput(
			pi,
			sessionId,
			requestId,
			params.questions[0].question,
			() => runRpcQuestionnaire(context.ui, params, signal),
		);
	}
	if (context.mode !== "tui" || typeof context.ui?.custom !== "function" ||
		typeof context.ui.onTerminalInput !== "function" ||
		typeof pi.registerEntryRenderer !== "function" || typeof pi.appendEntry !== "function")
		return failed("no_custom_ui", ERROR_NO_CUSTOM_UI);

	const itemsByTab = params.questions.map((question) => buildItemsForQuestion(question));
	const sessionLoad = await loadQuestionnaireSession();
	if (signal?.aborted) return { answers: [], cancelled: true };
	if (!sessionLoad.ok) return failed(sessionLoad.error, sessionLoad.message);
	const { QuestionnaireSession } = sessionLoad.module;
	const collapseKey = resolveCollapseKey(questionnaireConfig);
	const cardAccent = resolveCardAccent(questionnaireConfig);
	const sessionRef: { current: InstanceType<typeof QuestionnaireSession> | null } = { current: null };
	const askEntryRef: { current: AskEntryHandle | undefined } = { current: undefined };
	const tuiRef: { current: (TUI & { getFocusedComponent?: () => Component | null }) | undefined } = {
		current: undefined,
	};
	const hostFocusRef: { current: Component | null } = { current: null };
	const lifecycleOverlayRef: { current: OverlayHandle | undefined } = { current: undefined };
	const lifecycleComponentRef: { current: Component | undefined } = { current: undefined };
	const lifecycleOverlayOptions: OverlayOptions = { nonCapturing: true };
	let removeAbortListener: (() => void) | undefined;

	const removeInputListener = context.ui.onTerminalInput((data) => {
		const entry = askEntryRef.current;
		const session = sessionRef.current;
		if (!entry || entry.data.kind !== "active" || !session) return undefined;
		const tui = tuiRef.current;
		if (tui?.getFocusedComponent && tui.getFocusedComponent() !== hostFocusRef.current) {
			return undefined;
		}

		if (matchesKey(data, "ctrl+c")) return undefined;
		const collapseRequested =
			collapseKey !== "off" && matchesKey(data, collapseKey as Parameters<typeof matchesKey>[1]);
		if (collapseRequested) {
			if (isKeyRelease(data) || isKeyRepeat(data)) return { consume: true };
			session.toggleCollapsedExternal();
			return { consume: true };
		}

		if (isKeyRelease(data) || isKeyRepeat(data)) return undefined;
		const intent = terminalScrollIntent(data);
		if (!intent) {
			// Only keys the card actually handles are consumed; other keys continue
			// to the currently focused pi component.
			const handled = session.dispatch(data);
			return handled ? { consume: true } : undefined;
		}
		const handled = intent.kind === "page"
			? session.scrollPreviewPage(intent.direction)
			: session.scrollPreviewBy(intent.lines);
		return handled ? { consume: true } : undefined;
	});

	return waitForUserInput(
		pi,
		sessionId,
		requestId,
		params.questions[0].question,
		async () => {
			try {
				const result = await context.ui.custom<QuestionnaireResult>(
					(tui, theme, keybindings, done) => {
						const focusAwareTui = tui as (TUI & { getFocusedComponent?: () => Component | null }) | undefined;
						tuiRef.current = focusAwareTui;
						hostFocusRef.current = focusAwareTui?.getFocusedComponent?.() ?? null;
						const finish = (result: QuestionnaireResult) => {
							// `custom()` closes an overlay by popping the stack top. Remove this
							// handle specifically, then push its zero-line shell so custom() pops
							// our own entry without closing any overlay above it.
							const handle = lifecycleOverlayRef.current;
							const component = lifecycleComponentRef.current;
							if (handle && component && focusAwareTui) {
								handle.hide();
								focusAwareTui.showOverlay(component, lifecycleOverlayOptions);
							}
							done(result);
						};
						if (signal) {
							let abortDelivered = false;
							const onAbort = () => {
								if (abortDelivered) return;
								abortDelivered = true;
								finish({ answers: [], cancelled: true });
							};
							signal.addEventListener("abort", onAbort, { once: true });
							removeAbortListener = () => signal.removeEventListener("abort", onAbort);
							if (signal.aborted) onAbort();
							if (abortDelivered) {
								return {
									render: () => [],
									invalidate() {},
									handleInput() {},
								};
							}
						}
						const cardTheme =
							cardAccent === "off" ? theme : wrapCardTheme(theme, CARD_PALETTES[cardAccent]);
						const session = new QuestionnaireSession({
							tui,
							theme: cardTheme,
							params,
							itemsByTab,
							done: finish,
							keybindings,
							...(request.previewLabel ? { previewLabel: request.previewLabel } : {}),
							editInput: async (value) => {
								try {
									const [{ SettingsManager }, { editWithExternalEditor }] = await Promise.all([
										import("@earendil-works/pi-coding-agent"),
										import("./state/external-editor.js"),
									]);
									const editorCommand = SettingsManager.create(context.cwd, undefined, {
										projectTrusted: context.isProjectTrusted(),
									}).getExternalEditorCommand();
									if (!editorCommand) throw new Error("No external editor command is configured");
									return await editWithExternalEditor(tui, editorCommand, value);
								} catch (error) {
									const message = error instanceof Error ? error.message : String(error);
									context.ui.notify(`${t("editor.failed", "External editor failed")}: ${message}`, "error");
									return undefined;
								}
							},
							collapseKey,
						});
						sessionRef.current = session;

						// Render the card as an in-transcript entry. The custom UI call keeps
						// its completion/abort lifecycle through a zero-line, non-capturing shell.
						const bridge = createActiveAskBridge();
						bridge.install(session.component);
						askEntryRef.current = createAskEntry(
							pi,
							params.questions,
							() => {
								session.component.invalidate();
								tui.requestRender();
							},
							bridge,
						);
						session.setCollapseSink((collapsed) => {
							const entry = askEntryRef.current;
							if (entry && entry.data.kind === "active") {
								entry.data.collapsed = collapsed;
								session.component.invalidate();
								tui.requestRender();
							}
						});
						const shell: Component = {
							render: () => [],
							invalidate() {},
							handleInput() {},
						};
						lifecycleComponentRef.current = shell;
						return shell;
					},
					{
						overlay: true,
						overlayOptions: lifecycleOverlayOptions,
						onHandle: (handle) => { lifecycleOverlayRef.current = handle; },
					},
				);
				if (result !== undefined) {
					const entry = askEntryRef.current;
					if (entry) {
						entry.update({ kind: "superseded", questions: params.questions });
						entry.release();
						const terminalData: AskEntryData = result.cancelled
							? { kind: "cancelled", questions: params.questions, palette: cardAccent }
							: {
									kind: "answered",
									questions: params.questions,
									answers: result.answers,
									palette: cardAccent,
								};
						pi.appendEntry(EMMA_ASK_ENTRY_TYPE, terminalData);
					}
					return result;
				}
				return failed("no_custom_ui", ERROR_NO_CUSTOM_UI);
			} finally {
				removeAbortListener?.();
				removeInputListener();
			}
		},
	);
}

export async function prewarmQuestionnaire(): Promise<void> {
	const result = await loadQuestionnaireSession();
	if (!result.ok) throw new Error(result.message);
}
