import { createProject, send } from "./api";
import { consolePath, expect, seed, signedIn, test } from "./fixtures";
import type { JsonAlert, JsonReport } from "../src/types/bencher";

test.use({ storageState: signedIn(seed.member) });

const BITS = "bits / second (b/s)";

// Kills a page that prints a measure in the default of its units, `1.20 Gb/s`,
// or in none, once its owner has given it steps of its own.
test("a measure's changed scale prints on its report, its alert, and its plot", async ({
	page,
	request,
}) => {
	const { slug } = await createProject(request);
	const post = <T>(path: string, body: unknown) =>
		send<T>(
			request,
			"POST",
			`/v0/projects/${slug}/${path}`,
			seed.member.key,
			body,
		);
	await post("measures", { name: "Bandwidth", slug: "bandwidth", units: BITS });
	const run = (minutes: number, value: number) => {
		const start = Date.parse(seed.now) - minutes * 60 * 1_000;
		return post<JsonReport>("reports", {
			branch: "main",
			testbed: "ubuntu-latest",
			start_time: new Date(start).toISOString(),
			end_time: new Date(start + 60_000).toISOString(),
			results: [
				JSON.stringify({
					iperf: [{ parameters: {}, measures: { bandwidth: { value } } }],
				}),
			],
			settings: { adapter: "json" },
			thresholds: {
				models: [
					{
						measure: "bandwidth",
						metric: "value",
						model: { test: "static", upper_boundary: 1e9 },
					},
				],
			},
		});
	};
	await run(120, 8e8);
	const report = await run(60, 1.2e9);
	await send(
		request,
		"PATCH",
		`/v0/projects/${slug}/measures/bandwidth`,
		seed.member.key,
		{
			scale: [
				{ factor: 8, units: "bytes / second (B/s)" },
				{ factor: 8e6, units: "megabytes / second (MB/s)" },
			],
		},
	);
	const text = (words: string) => page.getByText(words, { exact: true });

	await page.goto(consolePath(slug, `reports/${report.uuid}`));
	await expect(text("150.00 MB/s")).toBeVisible();
	await expect(text("125.00 MB/s")).toBeVisible();

	const alerts = await request.get(
		`${seed.api_url}/v0/projects/${slug}/alerts`,
		{ headers: { Authorization: `Bearer ${seed.member.key}` } },
	);
	const [alert] = (await alerts.json()) as JsonAlert[];
	await page.goto(consolePath(slug, `alerts/${alert?.uuid}`));
	// The plot's readout prints the value too, once it draws.
	const facts = page.getByRole("region", { name: "The alert" });
	await expect(facts.getByText("150.00 MB/s", { exact: true })).toBeVisible();
	await expect(facts.getByText("125.00 MB/s", { exact: true })).toBeVisible();
	await expect(text("Bandwidth, MB/s")).toBeVisible();

	await page.getByRole("link", { name: /^Open in Explore: / }).click();
	await expect(page).toHaveURL(/\/explore\?/);
	await expect(text("Bandwidth, MB/s")).toBeVisible();
});
