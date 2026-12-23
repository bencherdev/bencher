// A public plot's one sheet.
import "../public/page.css";
import { describe, test } from "vitest";
import { scanFeedback, scanMenu } from "./open";

// Kills a phone menu or a Feedback dialog of the bar that axe finds a fault in
// under the sheet of a public plot, which draws neither as a classic page's does.
describe("on a public plot, axe finds no fault", () => {
	test("in the phone's menu", () => scanMenu({ current: "explore" }));

	test("in the Feedback dialog", () => scanFeedback({ current: "explore" }));
});
