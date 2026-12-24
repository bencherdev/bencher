import "@bencherdev/ui/styles.css";
import "../styles/console.css";
import "./report.css";
import { QueryClientProvider } from "@tanstack/solid-query";
import { createSignal } from "solid-js";
import { render } from "solid-js/web";
import { afterEach, expect, test, vi } from "vitest";
import { page } from "vitest/browser";
import { Adapter } from "../../types/bencher";
import type { Api } from "../api";
import { createQueryClient } from "../cache";
import { ProjectContext } from "../project";
import { fakeApi } from "../reports/testing";
import { type ReportLine, linesOf } from "./lines";
import { REPORT, lineFixture, reportFixture } from "./testing";
import ThresholdSheet from "./ThresholdSheet";
import { expectNameStartsWithText } from "../ui/testing";

const CLOUD = "https://api.bencher.dev";
const SELF_HOSTED = "http://localhost:61016";

const [latency, throughput] = linesOf(
	reportFixture([
		lineFixture(),
		lineFixture({
			measure: 1,
			model: undefined,
			baseline: undefined,
			upper_limit: undefined,
		}),
	]),
) as [ReportLine, ReportLine];

let dispose: (() => void) | undefined;

afterEach(() => {
	vi.restoreAllMocks();
	dispose?.();
	dispose = undefined;
	document.body.replaceChildren();
});

/** The sheet for `line`, its counts answered by `answer`, as the API counts with and without the parameters filter. */
const mount = ({
	line = throughput,
	lines = [latency, throughput],
	host = CLOUD,
	bareMetal = false,
	changepoint = false,
	startPoint,
	api = countingApi().api,
	version = () => 1,
}: {
	line?: ReportLine;
	lines?: ReportLine[];
	host?: string;
	bareMetal?: boolean;
	changepoint?: boolean;
	startPoint?: string;
	api?: Api;
	version?: () => number | undefined;
} = {}) => {
	const client = createQueryClient();
	client.setDefaultOptions({
		queries: { ...client.getDefaultOptions().queries, retry: false },
	});
	const root = document.createElement("div");
	root.className = "console";
	document.body.append(root);
	dispose = render(
		() => (
			<QueryClientProvider client={client}>
				<ProjectContext.Provider value={{ api, slug: () => "hashbrown" }}>
					<ThresholdSheet
						line={line}
						lines={lines}
						report={REPORT}
						branch="main"
						startPoint={startPoint}
						testbed="ubuntu-latest"
						bareMetal={bareMetal}
						changepoint={changepoint}
						adapter={Adapter.RustCriterionJson}
						version={version()}
						host={host}
						onClose={() => {}}
					/>
				</ProjectContext.Provider>
			</QueryClientProvider>
		),
		root,
	);
};

/** Two lines carry this line's parameters; eighteen share its measure and metric. */
const countingApi = (fail = () => false) =>
	fakeApi((url) =>
		fail()
			? Promise.reject(new Error("down"))
			: {
					data: {
						...reportFixture([]),
						total: url.searchParams.has("parameters") ? 2 : 18,
					},
				},
	);

const exact = () => page.getByRole("region", { name: "Exactly this line" });
const simple = () =>
	page.getByRole("region", { name: "Every line of the measure" });

// Kills counts swapped between the two thresholds.
test("each threshold says how many of the report's lines it checks", async () => {
	mount();
	await expect.element(exact()).toHaveTextContent("2 lines in this report");
	await expect.element(simple()).toHaveTextContent("18 lines in this report");
});

// Kills a self-hosted server left out of the commands, and Bencher Cloud named in them.
test("a self-hosted API is named in both commands, and Bencher Cloud in neither", async () => {
	mount({ host: SELF_HOSTED });
	await expect.element(exact()).toHaveTextContent(`--host ${SELF_HOSTED}`);
	await expect.element(simple()).toHaveTextContent(`--host ${SELF_HOSTED}`);

	dispose?.();
	document.body.replaceChildren();
	mount();
	await expect.element(exact()).not.toHaveTextContent("--host");
	await expect.element(simple()).not.toHaveTextContent("--host");
});

// Kills a pressed Copy that shows Copied under a name that still says Copy.
test("a pressed Copy is named for what it shows", async () => {
	vi.spyOn(navigator.clipboard, "writeText").mockResolvedValue(undefined);
	mount();
	await exact()
		.getByRole("button", { name: "Copy the command for exactly this line" })
		.click();
	const pressed = exact().getByRole("button", {
		name: "Copied the command for exactly this line",
	});
	await expect.element(pressed).toHaveTextContent("Copied");
	expectNameStartsWithText(pressed.element());
});

// Kills a Copy that copies nothing, one command in place of the other, or a
// command that names `json` in place of the report's adapter.
test("each Copy puts its own command on the clipboard", async () => {
	const writeText = vi
		.spyOn(navigator.clipboard, "writeText")
		.mockResolvedValue(undefined);
	mount();
	await exact()
		.getByRole("button", { name: "Copy the command for exactly this line" })
		.click();
	await simple()
		.getByRole("button", {
			name: "Copy the command for every line of the measure",
		})
		.click();
	const [[exactText], [simpleText]] = writeText.mock.calls as [
		[string],
		[string],
	];
	expect(exactText).toBe(
		[
			"export BENCHER_API_KEY=bencher_run_...",
			"bencher run \\",
			"  --project hashbrown \\",
			"  --branch main \\",
			"  --testbed ubuntu-latest \\",
			"  --adapter rust_criterion \\",
			"  --threshold-measure throughput \\",
			"  --threshold-metric value \\",
			`  --threshold-parameters '{"input_bytes": 65536, "simd": "avx2", "threads": 1}' \\`,
			"  --threshold-test percentage \\",
			"  --threshold-max-sample-size 1 \\",
			"  --threshold-lower-boundary 0.20 \\",
			"  --file results.json",
		].join("\n"),
	);
	expect(simpleText).toBe(
		exactText.replace(/\n {2}--threshold-parameters [^\n]*/, ""),
	);
	await expect
		.element(simple().getByRole("button", { name: /^Copied / }))
		.toHaveTextContent("Copied");
});

// Kills one of the two commands left with the percentage, and a version 0
// project, which has no changepoint models, taught one.
test("both commands declare a changepoint model where one can run, and never on version 0", async () => {
	mount({ changepoint: true });
	for (const command of [exact(), simple()]) {
		await expect
			.element(command)
			.toHaveTextContent("--threshold-test changepoint");
		await expect
			.element(command)
			.toHaveTextContent("--threshold-significance 0.001");
	}

	dispose?.();
	document.body.replaceChildren();
	mount({ changepoint: true, version: () => 0 });
	await expect
		.element(simple())
		.toHaveTextContent("--threshold-test percentage");
	await expect
		.element(simple())
		.not.toHaveTextContent("--threshold-significance");
});

// Kills a start point that reaches one version's commands and not the other's.
test("the commands start the branch from its start point again, on either version", async () => {
	mount({ startPoint: "devel" });
	for (const command of [exact(), simple()]) {
		await expect
			.element(command)
			.toHaveTextContent("--start-point devel \\ --start-point-reset");
	}

	dispose?.();
	document.body.replaceChildren();
	mount({ startPoint: "devel", version: () => 0 });
	await expect
		.element(simple())
		.toHaveTextContent("--start-point devel \\ --start-point-reset");
});

// Kills a refused copy that fails without a word.
test("a copy the browser refuses says so", async () => {
	vi.spyOn(navigator.clipboard, "writeText").mockRejectedValue(
		new DOMException("Write permission denied.", "NotAllowedError"),
	);
	mount();
	await simple()
		.getByRole("button", { name: /^Copy / })
		.click();
	await expect
		.element(simple().getByRole("alert"))
		.toHaveTextContent("The browser refused to copy");
});

// Kills a count that failed and holds its placeholder for good.
test("a count that did not load offers Retry, which loads it", async () => {
	let down = true;
	const { api } = countingApi(() => down);
	mount({ api });
	await expect.element(simple()).toHaveTextContent("the count did not load");
	down = false;
	await simple().getByRole("button", { name: "Retry" }).click();
	await expect.element(simple()).toHaveTextContent("18 lines in this report");
});

// Kills a threshold that guards against the default side when the report's other lines show the project's.
test("a threshold guards the side the project already guards for that measure", async () => {
	const [falling, unguarded] = linesOf(
		reportFixture(
			[
				lineFixture({ model: 1, upper_limit: undefined, lower_limit: 19 }),
				lineFixture({
					variant: 1,
					model: undefined,
					baseline: undefined,
					upper_limit: undefined,
				}),
			],
			{
				models: [
					{
						uuid: "upper",
						threshold: "upper",
						test: "t_test",
						upper_boundary: 0.99,
					},
					{
						uuid: "lower",
						threshold: "lower",
						test: "t_test",
						lower_boundary: 0.99,
					},
				],
			} as never,
		),
	) as [ReportLine, ReportLine];
	mount({ line: unguarded, lines: [falling, unguarded] });
	await expect
		.element(exact())
		.toHaveTextContent("--threshold-lower-boundary 0.20");
	await expect.element(exact()).not.toHaveTextContent("--threshold-upper");
});

// Kills a side that only a changepoint model guards left out of the command, so
// that the threshold never finds the measure's regressions or finds half of them.
test("a threshold guards the side or sides a changepoint model guards for that measure", async () => {
	for (const [sides, flags] of [
		[{ lower_boundary: 0.05 }, ["lower"]],
		[{ lower_boundary: 0.05, upper_boundary: 0.05 }, ["lower", "upper"]],
	] as const) {
		const none = {
			model: undefined,
			baseline: undefined,
			upper_limit: undefined,
		};
		const [watched, unwatched] = linesOf(
			reportFixture(
				[
					lineFixture({ ...none, changepoint_model: 0 }),
					lineFixture({ ...none, variant: 1 }),
				],
				{
					models: [
						{
							uuid: "watcher",
							threshold: "watching",
							test: "changepoint",
							...sides,
						},
					],
				} as never,
			),
		) as [ReportLine, ReportLine];
		expect(watched.guard).toBeUndefined();
		mount({ line: unwatched, lines: [watched, unwatched], changepoint: true });
		for (const command of [exact(), simple()]) {
			await expect
				.element(command)
				.toHaveTextContent("--threshold-test changepoint");
			expect(
				command
					.element()
					.textContent.match(/--threshold-(lower|upper)-boundary 0\.05/g),
			).toEqual(flags.map((side) => `--threshold-${side}-boundary 0.05`));
		}
		dispose?.();
		document.body.replaceChildren();
	}
});

// Kills a sheet that teaches the version 1 flags before it knows the
// project's version, which a version 0 project refuses.
test("the sheet waits for the project's version, then teaches it", async () => {
	const [version, setVersion] = createSignal<number>();
	mount({ version });
	const sheet = page.getByRole("dialog", {
		name: "No threshold checks this line",
	});
	await expect.element(sheet).toBeVisible();
	await expect.element(simple()).not.toBeInTheDocument();
	expect(sheet.element().textContent).not.toContain("bencher run");
	setVersion(0);
	await expect.element(simple()).toHaveTextContent("--adapter rust_criterion");
	expect(sheet.element().textContent).not.toContain("--threshold-metric");
	await expect.element(exact()).not.toBeInTheDocument();
});

// Kills a sheet whose long benchmark or parameter scrolls its body sideways.
test("on a phone a long benchmark and parameter stay inside the sheet", async () => {
	await page.viewport(320, 700);
	const [long] = linesOf(reportFixture([lineFixture()])) as [ReportLine];
	const line = {
		...long,
		benchmark: {
			...long.benchmark,
			name: `my_crate::${"module_000::".repeat(80)}bench_fn_name_0002`,
		},
		parameters: { [`k${"k".repeat(63)}`]: "v".repeat(64) },
	} as ReportLine;
	mount({ line, lines: [line] });
	await expect.element(exact()).toBeVisible();
	const body = document.querySelector<HTMLElement>(".ui-sheet-body");
	expect(body?.scrollWidth).toBeLessThanOrEqual(body?.clientWidth ?? 0);
	await expect
		.poll(() => document.querySelector(".rp-id b button.ui-trunc"))
		.not.toBeNull();
});
