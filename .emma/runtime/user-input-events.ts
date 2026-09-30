import type { EventBus } from "@earendil-works/pi-coding-agent";

export const EMMA_USER_INPUT_EVENT = "emma:user-input";

export type EmmaUserInputEvent = {
	version: 1;
	sessionId: string;
	requestId: string;
	reason: "questionnaire";
	waiting: boolean;
	message?: string;
};

export function emitUserInputEvent(
	events: Pick<EventBus, "emit">,
	sessionId: string,
	requestId: string,
	waiting: boolean,
	message?: string,
): void {
	const payload: EmmaUserInputEvent = {
		version: 1,
		sessionId,
		requestId,
		reason: "questionnaire",
		waiting,
	};
	if (waiting && message) payload.message = message;
	try {
		events.emit(EMMA_USER_INPUT_EVENT, payload);
	} catch {
		// Observability must never alter the questionnaire result.
	}
}
