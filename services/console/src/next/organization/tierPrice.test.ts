import { describe, expect, test } from "vitest";
import type { JsonPriceTier } from "../../types/bencher";
import { estimate } from "./billing";
import { tierCents } from "./tierPrice";

const tier = (
	up_to: number | null,
	flat_amount: number | null,
	unit_amount: number | null = null,
) => ({ up_to, flat_amount, unit_amount }) as unknown as JsonPriceTier;

// Pro's own bands, and a graduated price that comes to the same at each bound.
const VOLUME = [
	tier(250, 10_000),
	tier(375, 15_000),
	tier(500, 20_000),
	tier(null, null, 40),
];
const GRADUATED = [
	tier(250, 10_000),
	tier(375, 5_000),
	tier(500, 5_000),
	tier(null, null, 40),
];
// Bands that charge for each series, with and without a fee of their own.
const PER_SERIES = [
	tier(100, null, 10),
	tier(200, 100, 8),
	tier(null, null, 1),
];

/** The tier price of a plan with `tiers`, as Billing prices a count. */
const priceOf = (
	tiers: JsonPriceTier[] | null,
	tiers_mode: string,
	series: number,
) =>
	tierCents(tiers, series, (at) =>
		estimate({ status: "active", tiers, tiers_mode }, at, 0),
	);

describe("tierCents", () => {
	// Kills a price at the count rather than at the tier's bound, a bound that belongs to the next
	// tier, a price that follows the count above the last bound, and a volume price added up as a
	// graduated one or the other way round.
	test.each([
		["volume", VOLUME, 0, 10_000],
		["volume", VOLUME, 249, 10_000],
		["volume", VOLUME, 250, 10_000],
		["volume", VOLUME, 251, 15_000],
		["volume", VOLUME, 375, 15_000],
		["volume", VOLUME, 376, 20_000],
		["volume", VOLUME, 500, 20_000],
		["volume", VOLUME, 501, 20_000],
		["volume", VOLUME, 5_000, 20_000],
		["graduated", GRADUATED, 0, 10_000],
		["graduated", GRADUATED, 250, 10_000],
		["graduated", GRADUATED, 251, 15_000],
		["graduated", GRADUATED, 500, 20_000],
		["graduated", GRADUATED, 501, 20_000],
		["volume", PER_SERIES, 50, 1_000],
		["volume", PER_SERIES, 101, 1_700],
		["volume", PER_SERIES, 201, 1_700],
		["graduated", PER_SERIES, 50, 1_000],
		["graduated", PER_SERIES, 101, 1_900],
		["graduated", PER_SERIES, 201, 1_900],
		// A deal whose every tier has a bound, past the last of them.
		["volume", [tier(100, 5_000)], 101, 5_000],
	])(
		"a %s price (%o) at %i series is %i cents",
		(mode, tiers, series, cents) => {
			expect(priceOf(tiers, mode, series)).toBe(cents);
		},
	);

	// Kills an amount shown for a price that has no tier price to stand for.
	test.each([
		["no tiers", null],
		["an empty list", []],
		["only an open tier", [tier(null, null, 40)]],
		["a tier that is free", [tier(250, 0), tier(null, null, 40)]],
	])("%s gives no amount", (_, tiers) => {
		for (const mode of ["volume", "graduated"]) {
			expect(priceOf(tiers, mode, 100)).toBeUndefined();
		}
	});
});
