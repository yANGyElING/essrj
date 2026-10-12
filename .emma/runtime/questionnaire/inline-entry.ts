/**
 * Inline (in-transcript) ask card.
 *
 * The ask card used to render as a pi overlay anchored to the terminal viewport
 * (`anchor: "bottom-center"`, `maxHeight: "100%"`). pi-tui overlays are composited
 * on top of the transcript lines (`TuiBase.compositeOverlays`), so a bottom-anchored
 * overlay always pins itself over the transcript and hides the agent output above it.
 * The overlay anchor list is only the nine viewport positions — there is no "anchor to
 * the end of the content", so no overlay option can fix the pinning.
 *
 * This module renders the card as a pi custom *session entry* instead:
 *
 *   - `registerAskEntryRenderer()` registers an `EntryRenderer` once at extension start.
 *   - `createAskEntry()` calls `pi.appendEntry(...)`, which emits `entry_appended`;
 *     pi's interactive mode then adds a `CustomEntryComponent` to the chat container —
 *     the transcript flow itself — so the card follows the agent output, scrolls with
 *     it, sizes to its own content, and never covers anything above it.
 *
 * The renderer reuses the existing `QuestionnaireSession.component` for the interactive
 * state, so the card's visuals are unchanged. Entry data carries the phase:
 *
 *   - `active`      — the user is answering; keyboard input reaches the session through
 *                     the global `onTerminalInput` listener in `execute.ts`.
 *   - `superseded`  — the runtime-only active entry is hidden after a separate terminal
 *                     entry has been appended (pi persists append-time JSON snapshots).
 *   - `answered`    — finished; rendered as a read-only summary and kept in the transcript.
 *   - `cancelled`   — the run was aborted; rendered as a one-line notice.
 *
 * The live component wrapper reads the active entry object directly, while appending a
 * terminal entry provides durable reload state without relying on an entry-update API.
 */
import type { EntryRenderer, Theme } from "@earendil-works/pi-coding-agent";
import type { Component } from "@earendil-works/pi-tui";

import { CARD_PALETTES, wrapCardTheme, type CardAccent } from "./view/card-theme.js";
import { NO_INPUT_PLACEHOLDER, formatAnswerScalar } from "./tool/format-answer.js";
import type {
	QuestionAnswer,
	QuestionData,
} from "./tool/types.js";
import { t } from "./i18n.js";

/** Custom-entry type pi keys the renderer on. Stable across sessions. */
export const EMMA_ASK_ENTRY_TYPE = "emma.ask";

/**
 * Bridge between the live `QuestionnaireSession` (created in `execute.ts`, which has
 * `tui`/`keybindings`/`done`) and the entry renderer (which only sees entry data).
 * The renderer looks the active component up by the entry identity `execute.ts`
 * registers here; the interactive component is created lazily on first render and
 * reused for the entry's lifetime.
 */
export interface ActiveAskBridge {
	/** Cache and return the interactive component for the active entry. */
	install(component: Component): void;
	/** The cached component, if any. */
	get(): Component | undefined;
	/** Drop the cached component when the entry leaves the active phase. */
	release(): void;
}

class SingletonActiveAskBridge implements ActiveAskBridge {
	private component: Component | undefined;

	install(component: Component): void {
		this.component = component;
	}

	get(): Component | undefined {
		return this.component;
	}

	release(): void {
		this.component = undefined;
	}
}

/** Create a fresh bridge for one ask card's lifetime. */
export function createActiveAskBridge(): ActiveAskBridge {
	return new SingletonActiveAskBridge();
}

export interface AskEntryActive {
	kind: "active";
	/** The questions being asked, for the active card and terminal summary. */
	questions: readonly QuestionData[];
	/** Whether the card is collapsed to a single line. */
	collapsed: boolean;
	/** Runtime-only bridge; `createAskEntry` defines it as non-enumerable so it is not persisted. */
	bridge?: ActiveAskBridge;
}

export interface AskEntryAnswered {
	kind: "answered";
	questions: readonly QuestionData[];
	answers: readonly QuestionAnswer[];
	palette: CardAccent;
}

export interface AskEntryCancelled {
	kind: "cancelled";
	questions: readonly QuestionData[];
	palette: CardAccent;
}

/** Active entry retained only for the current process after its final snapshot is appended. */
export interface AskEntrySuperseded {
	kind: "superseded";
	questions: readonly QuestionData[];
}

export type AskEntryData = AskEntryActive | AskEntryAnswered | AskEntryCancelled | AskEntrySuperseded;

/**
 * Bare pi-tui component for a static (non-interactive) entry phase. The interactive
 * phase returns the live `QuestionnaireSession.component` instead — see
 * {@link createAskEntryRenderer}.
 */
class StaticEntryComponent implements Component {
	private readonly lines: string[];

	constructor(lines: string[]) {
		this.lines = lines;
	}

	render(_width: number): string[] {
		return this.lines;
	}

	invalidate(): void {
		// Static content has no derived state to rebuild.
	}

	handleInput(_data: string): void {
		// Static entries never receive focus; input is handled globally while active.
	}
}

class LiveAskEntryComponent implements Component {
	constructor(
		private readonly data: AskEntryData,
		private readonly component: Component,
	) {}

	render(width: number): string[] {
		return this.data.kind === "active" ? this.component.render(width) : [];
	}

	invalidate(): void {
		this.component.invalidate();
	}

	handleInput(data: string): void {
		this.component.handleInput?.(data);
	}
}

function answerLine(question: QuestionData, answer: QuestionAnswer, theme: Theme): string {
	const value = formatAnswerScalar(answer);
	return `${theme.fg("muted", "  ")}${question.question} ${theme.fg("accent", value)}`;
}

function cancelledLines(questions: readonly QuestionData[], theme: Theme): string[] {
	const first = questions[0];
	const label = first?.question ?? t("entry.question_cancelled", "Question cancelled");
	return [`${theme.fg("dim", `  ${label} — ${t("entry.cancelled", "cancelled")}`)}`];
}

function answeredLines(
	questions: readonly QuestionData[],
	answers: readonly QuestionAnswer[],
	theme: Theme,
): string[] {
	const lines: string[] = [theme.fg("dim", `  ${t("entry.answered", "answered")}`)];
	let hasAnswer = false;
	for (const answer of answers) {
		const question = questions[answer.questionIndex];
		if (!question) continue;
		lines.push(answerLine(question, answer, theme));
		hasAnswer = true;
	}
	if (!hasAnswer) {
		lines.push(`${theme.fg("dim", `  ${NO_INPUT_PLACEHOLDER}`)}`);
	}
	return lines;
}

/**
 * Create the `EntryRenderer` for {@link EMMA_ASK_ENTRY_TYPE}.
 *
 * The interactive phase returns a live wrapper around `QuestionnaireSession.component`;
 * terminal phases render from serializable entry data alone. A stale active snapshot from
 * a previous process has no bridge and is intentionally omitted from the transcript.
 */
export function createAskEntryRenderer(): EntryRenderer<AskEntryData> {
	return (entry, _options, theme) => {
		const data = entry.data;
		if (!data) return undefined;
		switch (data.kind) {
			case "active": {
				const bridge = data.bridge;
				if (!bridge || typeof bridge.get !== "function") return undefined;
				const component = bridge.get();
				if (!component) return undefined;
				return new LiveAskEntryComponent(data, component);
			}
			case "answered": {
				const cardTheme = data.palette === "off" ? theme : wrapCardTheme(theme, CARD_PALETTES[data.palette]);
				return new StaticEntryComponent(answeredLines(data.questions, data.answers, cardTheme));
			}
			case "cancelled": {
				const cardTheme = data.palette === "off" ? theme : wrapCardTheme(theme, CARD_PALETTES[data.palette]);
				return new StaticEntryComponent(cancelledLines(data.questions, cardTheme));
			}
			case "superseded":
				return undefined;
		}
	};
}

/** Register the entry renderer once per extension start. Idempotent-safe by design. */
export function registerAskEntryRenderer(
	pi: { registerEntryRenderer?: <T>(type: string, renderer: EntryRenderer<T>) => void },
): void {
	pi.registerEntryRenderer?.(EMMA_ASK_ENTRY_TYPE, createAskEntryRenderer());
}

/**
 * Handle returned by {@link createAskEntry}. `update` mutates the in-memory entry object
 * and invalidates its live component; `release` clears the active bridge. The bridge is
 * excluded from append-time JSON serialization.
 */
export interface AskEntryHandle {
	/** Current phase data. Callers mutate via {@link update}. */
	data: AskEntryData;
	/** Replace the phase and re-render. */
	update(next: AskEntryData): void;
	/** Clear the active bridge and any cached interactive component. */
	release(): void;
}

/**
 * Append a fresh active ask entry to the session transcript.
 *
 * pi's `appendEntry` returns `void`, persists an append-time JSON snapshot, and offers no
 * update event. The returned handle keeps the in-memory data reference for live rendering;
 * a separate terminal entry must be appended to make the final answer durable.
 */
export function createAskEntry(
	pi: { appendEntry?: (type: string, data?: AskEntryActive) => void },
	questions: readonly QuestionData[],
	onInvalidate: (() => void) | undefined,
	bridge?: ActiveAskBridge,
): AskEntryHandle {
	const data: AskEntryActive = {
		kind: "active",
		questions,
		collapsed: false,
	};
	// Keep the live component bridge available to the renderer without putting runtime
	// objects in pi's append-time JSON snapshot. The host stores the same data reference.
	if (bridge) {
		Object.defineProperty(data, "bridge", {
			configurable: true,
			value: bridge,
			writable: true,
		});
	}
	pi.appendEntry?.(EMMA_ASK_ENTRY_TYPE, data);
	return {
		data,
		update(next: AskEntryData): void {
			// Mutate in place: the entry pi stores is this same reference. The live bridge
			// is non-enumerable and is explicitly removed from terminal data.
			Object.assign(data, next);
			if (next.kind !== "active") delete data.bridge;
			onInvalidate?.();
		},
		release(): void {
			bridge?.release();
		},
	};
}
