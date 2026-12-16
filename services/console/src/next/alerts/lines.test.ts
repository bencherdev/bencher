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
});
