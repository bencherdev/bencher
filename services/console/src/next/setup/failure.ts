import { ApiError } from "../api";
import { messageOf } from "../apiMessage";

/**
 * What did not happen, with what the API said when it refused. With no answer
 * of the API nobody knows, and what the page reads next says it. Settings has
 * its own, in a module that would leave its chunk if this page shared it.
 */
export const failureOf = (error: unknown, failed: string) => {
	if (error instanceof ApiError && error.status !== undefined) {
		const said = messageOf(error.message);
		// A server error with no message is from what stands before the API.
		if (said || error.status < 500) {
			return `${failed}: ${said || `the API answered ${error.status}`}`;
		}
	}
	return "Bencher did not answer";
};
