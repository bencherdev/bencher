import { expect, test } from "vitest";
import { timeZonesWith } from "./digest";

// Kills a saved zone, or UTC, that the form cannot show because the browser
// does not list it.
test("lists UTC and the saved zone once each, sorted", () => {
	expect(Intl.supportedValuesOf("timeZone")).not.toContain("Asia/Kolkata");
	const zones = timeZonesWith("Asia/Kolkata");
	expect(zones.filter((zone) => zone === "UTC")).toEqual(["UTC"]);
	expect(zones).toContain("Asia/Kolkata");
	expect(zones).toEqual([...zones].sort());
	expect(timeZonesWith("UTC")).toEqual(timeZonesWith("UTC").toSorted());
});
