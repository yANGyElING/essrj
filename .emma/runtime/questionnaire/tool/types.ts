import { LABELS_BY_KIND, ROW_INTENT_META } from "../state/row-intent.js";

export const MAX_QUESTIONS = 4;
export const MIN_OPTIONS = 2;
export type MinimumOptions = 1 | typeof MIN_OPTIONS;
export const MAX_OPTIONS = 4;
export const MAX_HEADER_LENGTH = 16;
export const MAX_LABEL_LENGTH = 60;

export const SENTINEL_LABELS = LABELS_BY_KIND;
export type SentinelKind = keyof typeof SENTINEL_LABELS;
export type SentinelLabel = (typeof SENTINEL_LABELS)[SentinelKind];

export const RESERVED_LABELS = ["Other", ROW_INTENT_META.other.label, ROW_INTENT_META.next.label] as const;
export type ReservedLabel = (typeof RESERVED_LABELS)[number];

export interface OptionData {
	label: string;
	description?: string;
	preview?: string;
}

export interface QuestionData {
	question: string;
	header: string;
	/** Border title (CC "Ready to code?" style); when present it replaces the heading rows. */
	title?: string;
	/** Question-level preview: rendered as its own inline region above the options (CC plan-dialog style); option-level previews are not shown when it is present. */
	preview?: string;
	options: OptionData[];
	multiSelect?: boolean;
}

export interface QuestionParams {
	questions: QuestionData[];
}

export interface QuestionAnswer {
	questionIndex: number;
	question: string;
	kind: "option" | "custom" | "multi";
	answer: string | null;
	selected?: string[];
	notes?: string;
	preview?: string;
}

export type QuestionnaireError =
	| "no_ui"
	| "no_custom_ui"
	| "no_questions"
	| "empty_options"
	| "too_many_questions"
	| "duplicate_question"
	| "duplicate_option_label"
	| "reserved_label"
	| "session_load_failed"
	| "stale_module_cache";

export interface QuestionnaireResult {
	answers: QuestionAnswer[];
	cancelled: boolean;
	error?: QuestionnaireError;
	message?: string;
}

export function isQuestionnaireResult(value: unknown): value is QuestionnaireResult {
	if (!value || typeof value !== "object") return false;
	const result = value as Record<string, unknown>;
	return Array.isArray(result.answers) && typeof result.cancelled === "boolean";
}
