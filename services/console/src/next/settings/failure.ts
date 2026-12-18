import { ApiError } from "../api";
import { messageOf } from "../apiMessage";

/** What did not happen, with what the API said when it refused. */
export const failureOf = (error: unknown, failed: string) =>
	error instanceof ApiError && error.status !== undefined
		? `${failed}: ${apiMessage(error)}`
		: failed;

/** What the API said, or its status when the body is not the API's JSON. */
export const apiMessage = (error: ApiError) =>
	messageOf(error.message) || `the API answered ${error.status}`;
