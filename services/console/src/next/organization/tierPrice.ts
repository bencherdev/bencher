import type { JsonPriceTier } from "../../types/bencher";

/**
 * The price in cents at the upper bound of the tier that holds `series`, or of the last bounded
 * tier for more series than that; none for a tier that is free. `dollarsAt` prices a count.
 */
export const tierCents = (
	tiers: JsonPriceTier[] | null | undefined,
	series: number,
	dollarsAt: (series: number) => number | undefined,
) => {
	const bounds = (tiers ?? []).flatMap((tier) => tier.up_to ?? []);
	const bound = bounds.find((up_to) => series <= up_to) ?? bounds.at(-1);
	const dollars = bound === undefined ? undefined : dollarsAt(bound);
	return dollars ? Math.round(dollars * 100) : undefined;
};
