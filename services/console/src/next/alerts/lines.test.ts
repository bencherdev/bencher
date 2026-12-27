import { describe, expect, test } from "vitest";
import { plotOf } from "../report/lines";
import { alertLinesOf } from "./lines";
import { alertsFixture } from "./testing";

describe("alertLinesOf", () => {
	// Kills a run's or the list's row plot that drops its line's changepoints.
	test("marks the line's changepoints on its row plot", () => {
		const batch = alertsFixture([{ report: 0, alerts: [{ alert: 1 }] }]);
		const entry = batch.groups[0]?.alerts[0];
		if (entry) {
			entry.line.changepoints = [
				{
					uuid: "c1",
					version: 23,
					mean_before: 19.4,
					mean_after: 20.6,
					status: "active",
				},
			] as never;
		}
		const [line] = alertLinesOf(batch);
		expect(
			line && plotOf(line, "main", "ubuntu-latest").lines[0]?.changepoints,
		).toEqual([
			{ uuid: "c1", version: 23, before: 19.4, after: 20.6, status: "active" },
		]);
	});

	// Kills a report's points that were cut drawn as if they were whole, a note on
	// another report's, and a batch read again that keeps the note it had.
	test("says what a report's points leave out of its window", () => {
		const batch = alertsFixture([
			{ report: 0, alerts: [{ alert: 1 }] },
			{ report: 1, alerts: [{ alert: 2 }] },
		]);
		const notes = () =>
			alertLinesOf(batch).map(
				(line) => plotOf(line, "main", "ubuntu-latest").note,
			);
		expect(notes()).toEqual(["", ""]);
		Object.assign(batch.groups[0]?.window ?? {}, { cut: true });
		expect(notes()).toEqual(["Newest points", ""]);
	});
});
