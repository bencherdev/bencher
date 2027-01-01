import { expect, test } from "vitest";
import { ApiError } from "../api";
import { failureOf } from "./failure";

// Kills a page that says a change did not happen when nobody knows: the API can
// have made it before its answer was lost.
test("only an answer of the API says that something did not happen", () => {
	const of = (error: unknown) => failureOf(error, "Not revoked");
	const said = JSON.stringify({ message: "The API's reason" });
	expect(of(new ApiError(403, "forbidden", said))).toBe(
		"Not revoked: The API's reason",
	);
	expect(of(new ApiError(500, "server", said))).toBe(
		"Not revoked: The API's reason",
	);
	expect(of(new ApiError(429, "client", "<html>"))).toBe(
		"Not revoked: the API answered 429",
	);
	for (const error of [
		new ApiError(undefined, "network", "TypeError: Failed to fetch"),
		new ApiError(504, "server", "<html>"),
		// An answer that broke off after its head.
		new TypeError("network error"),
	]) {
		expect(of(error)).toBe("Bencher did not answer");
	}
});
