import { ApiError } from "../api";
import { messageOf } from "../apiMessage";

export const NO_ANSWER = "Bencher did not answer";

/** Whether the API answered. A server error with no message is from what stands before it. */
export const isAnswered = (error: unknown): error is ApiError =>
	error instanceof ApiError &&
	error.status !== undefined &&
	(error.status < 500 || Boolean(messageOf(error.message)));

/**
 * What did not happen, with what the API said when it refused. With no answer
 * of the API nobody knows, and what the page reads next says it. Settings has
 * its own, in a module that would leave its chunk if this page shared it.
 */
export const failureOf = (error: unknown, failed: string) =>
	isAnswered(error)
		? `${failed}: ${messageOf(error.message) || `the API answered ${error.status}`}`
		: NO_ANSWER;
