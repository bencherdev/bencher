import { expect, test } from "vitest";
import { MeasureBetter } from "../../types/bencher";
import { plotMeasures } from "./columns";
import { throughputOf } from "./testing";

const LATENCY = "00000000-0000-4000-8000-000000000007";
const measures = [
	{
		uuid: LATENCY,
		name: "Latency",
		slug: "latency",
		units: "ns",
		better: MeasureBetter.Lower,
	},
];
const p99 = {
	expression: "t",
	variables: { t: { measure: LATENCY, metric: "p99" } },
	units: "ns",
	scale: [],
};
const { name: _name, ...unnamed } = throughputOf(LATENCY);

// Kills a column titled by its variable where it is a measure, or by its
// expression where it has a name, one that loses the units or the scale the
// API answered, and a direction on what a formula calculates.
test("a column is titled by its name, else its one measure, else its expression", () => {
	const scale = [{ factor: 1e3, units: "kilobytes / second (KB/s)" }];
	expect(
		plotMeasures({
			measures,
			formulas: [
				p99,
				{ ...p99, name: "Tail" },
				{ ...unnamed, scale },
				{ ...unnamed, name: "Throughput", scale },
			],
		}),
	).toEqual([
		{ name: "Latency", units: "ns", scale: [], better: "lower" },
		{ name: "Tail", units: "ns", scale: [], better: "lower" },
		{
			name: "1e9 * input_bytes / latency",
			units: "bytes / second (B/s)",
			scale,
			expression: true,
		},
		{ name: "Throughput", units: "bytes / second (B/s)", scale },
	]);
});
