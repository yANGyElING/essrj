import type { Theme } from "@earendil-works/pi-coding-agent";
import { type Component, Container, type Editor, Spacer, truncateToWidth, visibleWidth } from "@earendil-works/pi-tui";
import type { QuestionnaireState, QuestionnaireViewport } from "../state/state.js";
import type { QuestionData } from "../tool/types.js";
import { hasQuestionLevelPreview } from "../question-preview.js";
import type { PreviewPaneProps } from "./components/preview/preview-pane.js";
import type { TabBar } from "./components/tab-bar.js";
import type { StatefulView } from "./stateful-view.js";
import type { TabComponents } from "./tab-components.js";
import { QuestionTabStrategy, SubmitTabStrategy, type TabContentStrategy } from "./tab-content-strategy.js";

export const HINT_PART_ENTER = "↵ select";
export const HINT_PART_NAV = "↑↓ navigate";
// The ctrl variants are the only paging keys reachable in every host: Pi's full-screen
// renderer claims the bare keys and the wheel for the transcript viewport, and the
// main-screen renderer never sees wheel events at all. No `hint.scroll` key exists in any
// locale, so `t("hint.scroll", …)` falls back to this constant.
export const HINT_PART_SCROLL = "ctrl+pgup/pgdn scroll";
export const HINT_PART_NEW_LINE = "⇧↵ newline";
export const HINT_PART_CLEAR = "⌃u clear";
export const HINT_PART_TOGGLE = "space toggle";
export const HINT_PART_NOTES = "n notes";
export const HINT_PART_TAB = "⇥ questions";
export const HINT_PART_CANCEL = "esc cancel";
export const HINT_PART_COLLAPSE = "⌃] collapse";
export const HINT_PART_EXPAND = "⌃] expand";
/**
 * `HINT_SINGLE` / `HINT_MULTI` are the resting core hint for NON-multiSelect
 * question tabs only: `buildHintText` drops `NOTES` while the notes editor is
 * open (`state.notesVisible`) or the "Type something." row is capturing text
 * (`state.inputMode`), and on multiSelect tabs it interleaves `TOGGLE` between
 * `NAV` and `NOTES`, so neither composite is a substring there — assert on
 * `HINT_PART_*` constants in those states instead. The collapse affordance is
 * appended AFTER cancel by `buildHintText` so the resting core stays a contiguous
 * prefix substring of the rendered line. On narrow terminals the collapse tail
 * clips with `…` (`OneLineClippedText`); the core is preserved.
 */
export const HINT_SINGLE = [HINT_PART_ENTER, HINT_PART_NAV, HINT_PART_NOTES, HINT_PART_CANCEL].join(" · ");
export const HINT_MULTI = [HINT_PART_ENTER, HINT_PART_NAV, HINT_PART_NOTES, HINT_PART_TAB, HINT_PART_CANCEL].join(
	" · ",
);
/** Single-line footer shown by `QuestionnaireSession` when `state.collapsed === true`. Bypasses `buildHintText`. */
export const COLLAPSED_HINT = [HINT_PART_EXPAND, HINT_PART_CANCEL].join(" · ");
export const REVIEW_HEADING = "Review your answers";
export const READY_PROMPT = "Ready to submit your answers?";
export const INCOMPLETE_WARNING_PREFIX = "⚠ Answer remaining questions before submitting:";

const OVERFLOW_UP = "↑";
const OVERFLOW_DOWN = "↓";
const OVERFLOW_BOTH = "↕";

/**
 * Wrap interior lines in a closed, titled box (CC plan-dialog style):
 * `╭─ title ──…──╮` / `│ … │` / `╰──…──╯`. Adds no rows — replaces the
 * plain DynamicBorder top/bottom lines — so every height computation in
 * DialogView stays valid. Degrades to the raw lines below 8 columns.
 */
export function wrapClosedBox(
	lines: readonly string[],
	width: number,
	title: string | undefined,
	colorFn: (s: string) => string,
): string[] {
	if (width < 8) return [...lines];
	const inner = Math.max(1, width - 4);
	const titleText = title ? `─ ${title} ` : "";
	const topFill = Math.max(0, width - 2 - visibleWidth(titleText));
	const top = colorFn(`╭${titleText}${"─".repeat(topFill)}╮`);
	const bottom = colorFn(`╰${"─".repeat(Math.max(0, width - 2))}╯`);
	const out = [top];
	for (const line of lines) {
		const clipped = truncateToWidth(line, inner, "", true);
		const pad = " ".repeat(Math.max(0, inner - visibleWidth(clipped)));
		out.push(`${colorFn("│")} ${clipped}${pad} ${colorFn("│")}`);
	}
	out.push(bottom);
	return out;
}

export type DialogState = QuestionnaireState;

/** Per-tick projection of dialog state. Written by the adapter; read by the strategy thunk. */
export interface DialogProps {
	state: DialogState;
	activePreviewPane: StatefulView<PreviewPaneProps>;
}

/** Construction-time config for `DialogView`. Frozen after construction. */
export interface DialogConfig {
	theme: Theme;
	questions: readonly QuestionData[];
	tabBar: TabBar | undefined;
	notesInput: Editor;
	isMulti: boolean;
	tabsByIndex: ReadonlyArray<TabComponents>;
	/** Optional so single-question mode and non-submit tests can omit it; SubmitTabStrategy falls back to Spacer rows. */
	submitPicker?: Component;
	/** Worst-case body height across all tabs/options. Determines the stable overall dialog footprint. */
	getBodyHeight: (width: number) => number;
	/** Body height of the CURRENTLY active tab/option. The chrome subtracts this from `getBodyHeight` to absorb the residual OUTSIDE the bordered region. */
	getCurrentBodyHeight: (width: number) => number;
	/** Terminal height getter. Mirrors `getTerminalWidth` — reads `tui.terminal.rows` at render time. */
	getTerminalRows: () => number;
}

/**
 * The 7th renderable, promoted from a structural literal to a named class so
 * all view-layer components share one explicit `implements StatefulView<P>`
 * contract. `setProps(DialogProps)` writes the live cell read by the
 * strategy thunk during `render()`. `liveProps.activePreviewPane` is a
 * resolved pane reference threaded by the adapter per tick — the dialog
 * itself does not derive it.
 */
export class DialogView implements StatefulView<DialogProps> {
	private liveProps: DialogProps;
	private readonly config: DialogConfig;
	private readonly questionStrategy: TabContentStrategy;
	private readonly submitStrategy: TabContentStrategy | undefined;
	private readonly maxFooterRowCount: number;
	private viewport: QuestionnaireViewport = { scrollStart: 0, pageSize: 0, maxScrollStart: 0 };

	constructor(config: DialogConfig, initialProps: DialogProps) {
		this.config = config;
		this.liveProps = initialProps;
		this.questionStrategy = new QuestionTabStrategy({
			theme: config.theme,
			questions: config.questions,
			getPreviewPane: () => this.liveProps.activePreviewPane,
			tabsByIndex: config.tabsByIndex,
			notesInput: config.notesInput,
			isMulti: config.isMulti,
			getCurrentBodyHeight: config.getCurrentBodyHeight,
		});
		this.submitStrategy = config.isMulti
			? new SubmitTabStrategy({
					theme: config.theme,
					questions: config.questions,
					submitPicker: config.submitPicker,
				})
			: undefined;
		this.maxFooterRowCount = Math.max(this.questionStrategy.footerRowCount, this.submitStrategy?.footerRowCount ?? 0);
	}

	setProps(props: DialogProps): void {
		this.liveProps = props;
	}

	getViewport(): QuestionnaireViewport {
		return this.viewport;
	}

	handleInput(_data: string): void {}

	// Invalidation is driven by `QuestionnairePropsAdapter.invalidate()`, which
	// owns the full set of renderables (binding registries + extras like
	// `notesInput`). DialogView has no cached layout of its own.
	invalidate(): void {}

	render(width: number): string[] {
		const state = this.liveProps.state;
		const onSubmit = this.config.isMulti && state.currentTab === this.config.questions.length;
		const strategy = onSubmit && this.submitStrategy ? this.submitStrategy : this.questionStrategy;

		// Cache heading rows (avoid double construction in render and container build).
		const headingRowCache = strategy.headingRows(state);

		// Closed titled box: │, space, space, │ consume 4 columns; the box also supplies
		// the top/bottom border rows (2) that DynamicBorder used to render.
		const interior = Math.max(4, width - 4);
		const boxRows = 2;
		// Pinned heading rows are counted in RENDERED lines, not components: pi-tui `Text`
		// wraps on word boundaries, so a long question renders as 2+ lines while counting
		// as a single component. Undercounting left the wrapped tail in the scrollable
		// middle, where it scrolled out of view or was overwritten by the ↑ marker.
		// `Text` caches by width, so this adds no extra layout work.
		const headingCount = headingRowCache.reduce((count, component) => count + component.render(interior).length, 0);
		let natural = this.buildContainerFromStrategy(strategy, headingRowCache, false).render(interior);

		// Fixed region sizes (deterministic from structure). TabBar.render() returns
		// [tabLine, ""] — always 2 rows. The heading rows (question text) are pinned too:
		// they used to sit inside the scrollable middle and scrolled out of view once the
		// option list + previews exceeded the terminal height, hiding what was being asked.
		// Border rows live outside `natural` (in the box).
		const topFixed = (this.config.isMulti && this.config.tabBar ? 2 : 0) + 1 + headingCount;
		const bottomFixed = strategy.footerRowCount;
		const middleRows = natural.length - topFixed - bottomFixed;

		// Residual spacer: equalizes total height across tabs (only needed when no overflow).
		const spacerRows = Math.max(
			0,
			this.config.getBodyHeight(interior) +
				this.maxFooterRowCount -
				strategy.bodyHeight(interior, state) -
				strategy.footerRowCount,
		);

		const termRows = this.config.getTerminalRows();
		const availableMiddle = Math.max(0, termRows - topFixed - bottomFixed - boxRows);
		const previewScrollable =
			natural.length + spacerRows + boxRows > termRows &&
			Math.max(0, middleRows - availableMiddle) > 0;
		if (previewScrollable) {
			// Footer text is height-stable (one clipped line), so rebuilding it with the
			// current render's overflow result cannot change the viewport calculation.
			natural = this.buildContainerFromStrategy(strategy, headingRowCache, true).render(interior);
		}

		let result: string[];
		if (natural.length + spacerRows + boxRows <= termRows) {
			// No overflow — add residual spacer rows after footer.
			this.viewport = { scrollStart: 0, pageSize: middleRows, maxScrollStart: 0 };
			result = spacerRows > 0 ? [...natural, ...Array<string>(spacerRows).fill("")] : natural;
		} else {
			result = this.renderOverflowed(natural, strategy, state, topFixed, bottomFixed, middleRows, interior, termRows, boxRows);
		}
		const title =
			this.config.questions.find((question) => question.title)?.title ??
			(this.config.isMulti
				? undefined
				: this.config.questions.find((question) => question.header)?.header);
		return wrapClosedBox(result, width, title, (s) => this.config.theme.fg("accent", s));
	}

	private renderOverflowed(
		natural: string[],
		strategy: TabContentStrategy,
		state: DialogState,
		topFixed: number,
		bottomFixed: number,
		middleRows: number,
		interior: number,
		termRows: number,
		boxRows: number,
	): string[] {
		const availableMiddle = Math.max(0, termRows - topFixed - bottomFixed - boxRows);
		if (availableMiddle === 0) {
			// Terminal too small for any middle content — show just chrome.
			this.viewport = {
				scrollStart: 0,
				pageSize: 0,
				maxScrollStart: Math.max(0, middleRows),
			};
			const chromeOnly = [...natural.slice(0, topFixed), ...natural.slice(natural.length - bottomFixed)];
			return chromeOnly.length + boxRows > termRows ? chromeOnly.slice(0, Math.max(0, termRows - boxRows)) : chromeOnly;
		}

		const bodyRange = strategy.focusedItemRowRange(interior, state);
		const maxScrollStart = Math.max(0, middleRows - availableMiddle);

		// A question-level preview is a document, not an option teaser. Preserve an
		// explicit viewport for it; option navigation sets the offset back to null and
		// therefore resumes the established focus-following behavior below.
		let scrollStart: number;
		const question = this.config.questions[state.currentTab];
		if (hasQuestionLevelPreview(question) && state.previewScrollOffset !== null) {
			scrollStart = Math.max(0, Math.min(state.previewScrollOffset, maxScrollStart));
		} else if (bodyRange) {
			// Heading rows are pinned into topFixed, so the middle starts at the body —
			// the focused row's offset within the middle is its offset within the body.
			const focusedRowInMiddle = bodyRange[0];
			const focusedHeight = bodyRange[1] - bodyRange[0];
			const idealStart = focusedRowInMiddle - Math.floor(Math.max(0, availableMiddle - focusedHeight) / 2);
			scrollStart = Math.max(0, Math.min(idealStart, maxScrollStart));
		} else {
			// No interactive focus (submit tab) — top-anchor the middle.
			scrollStart = 0;
		}
		this.viewport = { scrollStart, pageSize: availableMiddle, maxScrollStart };

		const scrollableMiddle = natural.slice(topFixed + scrollStart, topFixed + scrollStart + availableMiddle);

		const hasUp = scrollStart > 0;
		const hasDown = scrollStart + availableMiddle < middleRows;
		if (hasUp && hasDown && scrollableMiddle.length === 1) {
			// Single-row middle: combined ↕ avoids the prior collision where ↓ overwrote ↑.
			scrollableMiddle[0] = this.config.theme.fg("dim", OVERFLOW_BOTH);
		} else {
			if (hasUp && scrollableMiddle.length > 0) {
				scrollableMiddle[0] = this.config.theme.fg("dim", OVERFLOW_UP);
			}
			if (hasDown && scrollableMiddle.length > 0) {
				scrollableMiddle[scrollableMiddle.length - 1] = this.config.theme.fg("dim", OVERFLOW_DOWN);
			}
		}

		const result = [
			...natural.slice(0, topFixed),
			...scrollableMiddle,
			...natural.slice(natural.length - bottomFixed),
		];
		// Safety: never exceed terminal rows (covers the availableMiddle === 0 case
		// where topFixed + bottomFixed > termRows).
		return result.length > termRows ? result.slice(0, termRows) : result;
	}

	private buildContainerFromStrategy(
		strategy: TabContentStrategy,
		headingRowCache: Component[],
		previewScrollable: boolean,
	): Container {
		const { isMulti, tabBar } = this.config;
		const state = this.liveProps.state;
		const container = new Container();
		// No DynamicBorder children: the closed titled box (wrapClosedBox) supplies the
		// top/bottom border rows and side columns around the whole rendered result.
		if (isMulti && tabBar) container.addChild(tabBar);
		container.addChild(new Spacer(1));

		for (const c of headingRowCache) container.addChild(c);
		container.addChild(strategy.bodyComponent(state));
		container.addChild(new Spacer(1));
		for (const c of strategy.midRows(state)) container.addChild(c);

		for (const c of strategy.footerRows(state, previewScrollable)) container.addChild(c);

		// BodyResidualSpacer moved out of Container — handled in render().
		return container;
	}
}
