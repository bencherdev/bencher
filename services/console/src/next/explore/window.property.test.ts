import * as hegel from "@hegeldev/hegel";
import { expect, test } from "vitest";
import { DATE_RANGES, dateRanges } from "../generators";
import { customRange, dateValue } from "./window";

// Kills a date of a custom window that its date input shows as another date,
// as a year under 100 was.
test("property_a_custom_window_shows_the_dates_picked", () => {
	const range = new hegel.Hegel((tc) => {
		const [from, to] = tc.draw(dateRanges, "range");
		const window = customRange(from, to);
		expect(
			window &&
				"start" in window && [
					dateValue(window.start),
					dateValue(window.end ?? 0),
				],
		).toEqual([from, to]);
	});
	DATE_RANGES.reduce((each, dates) => each.example(dates), range).runSync();
});
