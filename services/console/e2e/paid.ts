import type { Route } from "@playwright/test";
import { seed } from "./fixtures";

const PERIOD = {
	start: "2026-10-01T12:00:00Z",
	end: "2026-11-01T12:00:00Z",
};

/** Answer an organization's usage as Bencher Cloud does for one on Pro, which this suite's server has none of. */
export const answerPaidUsage = async (route: Route, activeSeries = 212) => {
	const response = await route.fetch();
	const { "content-length": _, ...headers } = response.headers();
	await route.fulfill({
		response,
		headers,
		json: {
			organization: seed.organization.uuid,
			kind: "cloud_metered",
			plan: {
				organization: seed.organization.uuid,
				card: {
					brand: "visa",
					last_four: "0417",
					exp_month: 8,
					exp_year: 2028,
				},
				collection_method: "charge_automatically",
				level: "pro",
				unit_amount: 0,
				tiers: [
					{ up_to: 250, unit_amount: null, flat_amount: 10_000 },
					{ up_to: 375, unit_amount: null, flat_amount: 15_000 },
					{ up_to: 500, unit_amount: null, flat_amount: 20_000 },
					{ up_to: null, unit_amount: 40, flat_amount: null },
				],
				tiers_mode: "volume",
				runner_minute: 1.666,
				created: "2026-09-01T12:00:00Z",
				current_period_start: PERIOD.start,
				current_period_end: PERIOD.end,
				status: "active",
				cancel_at_period_end: false,
				bare_metal_alert: { kind: "amount", amount: 30_000 },
			},
			start_time: PERIOD.start,
			end_time: PERIOD.end,
			active_series: activeSeries,
			runner_minutes: 318,
		},
	});
};
