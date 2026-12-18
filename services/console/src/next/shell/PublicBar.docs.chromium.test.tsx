// A docs page's one sheet.
import "../docs/docs.css";
import { describe, test } from "vitest";
import { scanFeedback, scanMenu } from "./open";

// Kills a phone menu or a Feedback dialog of the bar that axe finds a fault in
// under the sheet of a docs page, which draws neither as a classic page's does.
describe("on a docs page, axe finds no fault", () => {
	test("in the phone's menu", () =>
		scanMenu({ current: "docs", search: "Search" }));

	test("in the Feedback dialog", () =>
		scanFeedback({ current: "docs", search: "Search" }));
});
