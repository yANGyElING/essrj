import type { QuestionData } from "./tool/types.js";

/** True when the question-level document preview is the body rendered for this question. */
export function hasQuestionLevelPreview(question: QuestionData | undefined): boolean {
	return Boolean(question?.preview) && question?.multiSelect !== true;
}
