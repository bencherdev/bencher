import { expect, test } from "vitest";
import { messageOf } from "./apiMessage";

// Kills a console message that shows the API's docs line, or one that loses
// text that only looks like it.
test("reads an error's message without its docs line", () => {
	expect(
		messageOf(
			JSON.stringify({
				message:
					"This organization already has a plan.\nDocs: https://bencher.dev/docs/reference/errors/plan_conflict/",
			}),
		),
	).toBe("This organization already has a plan.");
	expect(messageOf(JSON.stringify({ message: "Docs: keep me" }))).toBe(
		"Docs: keep me",
	);
	expect(messageOf("not json")).toBeUndefined();
	expect(messageOf(JSON.stringify({}))).toBeUndefined();
});
