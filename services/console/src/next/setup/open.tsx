import { userEvent, page } from "vitest/browser";
import { expect } from "vitest";
import type { JSX } from "solid-js";
import type { JsonConsoleProject } from "../../types/bencher";
import { reportFixture } from "../report/testing";
import Setup from "../pages/Setup";
import { keepAnswer } from "./answer";
import type { Case } from "./states";
import {
	BASE_REPORT,
	KEY,
	PROJECT,
	SETUP,
	STEPS,
	WIDGETS,
	apiOf,
	metalOf,
	setupOf,
	stepsOf,
	viewed,
} from "./fixtures";
import { mountSetup } from "./testing";

/** A key with letters that no real one would have. */
export const SECRET = `bencher_run_${"Example".repeat(4)}00`;

const RESULTS = [
	["parse/large", 1_840_000],
	["parse/small", 88_200],
	["render/page", 4_070_000],
	["render/list", 9],
] as const;

/** The report of the baseline, as the API answers its first lines. */
const BASELINE = reportFixture(
	RESULTS.flatMap(([, value], benchmark) => {
		const line = {
			benchmark,
			variant: 0,
			measure: 0,
			metric: "typical",
			value,
		};
		// A second variant, and a second measure, which the first result leaves out.
		return [
			line,
			{ ...line, variant: 1, value: 7 },
			{ ...line, measure: 1, value: 8 },
		];
	}),
	{
		uuid: BASE_REPORT,
		benchmarks: RESULTS.map(([name]) => ({ uuid: name, name, slug: name })),
		counts: {
			benchmarks: 12,
			variants: 12,
			measures: 1,
			metrics: 12,
			iterations: 1,
			alerts: { total: 0, active: 0 },
		},
	} as never,
);

export const ALLOWED =
	"/v0/organizations/00000000-0000-4000-8000-00000000000a/allowed";

/** Open the setup page of widgets in one of its states, with an API that answers what that state asks. */
export const openCase = async (
	{ facts, answer, byHand, made, manage, host, noRunner }: Case,
	{
		project = manage === false ? viewed(true) : WIDGETS,
		reads = {},
		changes = {},
		part = () => <Setup />,
	}: {
		project?: JsonConsoleProject;
		reads?: Record<string, () => unknown>;
		changes?: Record<string, (body: unknown) => unknown>;
		/** The page, and what stands around it. */
		part?: () => JSX.Element;
	} = {},
) => {
	keepAnswer("widgets", answer);
	let isMade = !made;
	const report = `${PROJECT}/reports/${BASE_REPORT}`;
	const fake = apiOf({
		reads: {
			[PROJECT]: () => project,
			[STEPS]: () =>
				stepsOf(setupOf(isMade ? facts : { ...facts, key: "not created" })),
			[report]: () => BASELINE,
			[SETUP]: () =>
				noRunner ? {} : { bare_metal: metalOf(host && new URL(host).host) },
			[`${ALLOWED}/create_role`]: () => ({ allowed: true }),
			...reads,
		},
		changes: {
			"POST /v0/projects/widgets/setup/key": () => {
				isMade = true;
				return { uuid: KEY, name: "BENCHER_API_KEY", key: SECRET };
			},
			...changes,
		},
	});
	const mounted = mountSetup(part, { api: fake.api, host });
	await expect
		.element(page.getByRole("heading", { level: 1 }))
		.toHaveTextContent("Set up Bencher");
	await expect.element(page.getByRole("list")).toBeVisible();
	const isChecked = facts.check === "done" || facts.check === "alert";
	if (
		(facts.link === "needs push" || facts.push === false || isChecked) &&
		manage !== false &&
		!facts.closed
	) {
		// The page has Invite once it knows that the reader may.
		await expect
			.poll(() => [
				fake.asked.includes(`${ALLOWED}/create_role`),
				mounted.client.isFetching({ queryKey: ["organization"] }),
			])
			.toEqual([true, 0]);
	}
	const { change, ci } = setupOf(facts);
	const asksForRunner =
		change !== undefined ||
		facts.key === "replaced" ||
		(ci.access === "granted" && facts.key !== undefined);
	if (asksForRunner && manage !== false && !facts.closed && !reads[SETUP]) {
		// What is late, and the end of the key, come once the page knows of a runner.
		await expect
			.poll(() => [fake.asked.includes(SETUP), mounted.client.isFetching()])
			.toEqual([true, 0]);
	}
	const hasResult =
		facts.base === "done" &&
		facts.pull !== "done" &&
		!isChecked &&
		facts.check !== "not compared";
	if (hasResult && manage !== false && !facts.closed && !reads[report]) {
		await expect
			.element(page.getByRole("table", { name: "First result" }))
			.toBeVisible();
	}
	if (byHand) {
		await userEvent.click(page.getByRole("tab", { name: "By hand" }));
	}
	const isByHand = document.querySelector("[aria-selected=true][id$=-hand]");
	if (isByHand && !reads[SETUP] && project.project.bmf_version !== 0) {
		await expect
			.poll(() => [
				fake.asked.includes(SETUP),
				document.querySelector("[role=tabpanel] .ui-skeleton"),
			])
			.toEqual([true, null]);
	}
	if (made) {
		await userEvent.click(page.getByRole("button", { name: "Create key" }));
		await expect.element(page.getByText(SECRET)).toBeVisible();
		await expect
			.element(page.getByText(/^Waiting \d+m$/).first())
			.toBeVisible();
	}
	return { ...fake, ...mounted };
};
