import "./dimensions.css";
import { expect, test } from "vitest";
import { page } from "vitest/browser";
import type { JsonMeasure } from "../../types/bencher";
import type { Api } from "../api";
import { mount, watchFallback } from "../settings/testing";
import Inspect from "./Inspect";

const LATENCY: JsonMeasure = {
	uuid: "measure-uuid",
	project: "p",
	name: "Latency",
	slug: "latency",
	units: "nanoseconds (ns)",
	created: "2026-09-12T10:00:00Z",
	modified: "2026-09-12T10:00:00Z",
};

const ANSWERS: Record<string, unknown> = {
	"/v0/projects/hashbrown/measures/latency": LATENCY,
	"/v0/projects/hashbrown/thresholds": [],
	"/v0/console/projects/hashbrown/measures": { measures: [] },
};

// The code loads once a page load, so this holds in the first test of a file alone.
// Kills a measure's page drawn before the code of its scale is here, which would blank it.
test("a measure's page paints once, with its scale", async () => {
	const api = {
		get: async (path: string) => ({
			data: ANSWERS[new URL(path, "http://api.test").pathname],
			headers: new Headers({ "X-Total-Count": "0" }),
		}),
	} as unknown as Api;
	const { root, dispose } = mount(
		() => <Inspect dimension="measures" entry="latency" edit />,
		{ api, path: "/hashbrown/measures/latency" },
	);
	const suspended = watchFallback(root);
	const card = page.getByRole("region", { name: "Units" });
	await expect.element(card).toBeVisible();
	expect(card.getByRole("textbox", { name: "Factor" }).elements()).toHaveLength(
		5,
	);
	expect(suspended()).toBe(false);
	dispose();
});
