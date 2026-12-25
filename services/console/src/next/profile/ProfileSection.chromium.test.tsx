import { createSignal } from "solid-js";
import { render } from "solid-js/web";
import { afterEach, beforeEach, expect, test, vi } from "vitest";
import { page } from "vitest/browser";
import {
	type JsonArtifact,
	type JsonBaseProfile,
	MissingBaseReason,
} from "../../types/bencher";
import { type Api, ApiError, type ApiErrorKind } from "../api";
import { axeInBothThemes, PHONE } from "../axe/testing";
import { ProjectContext } from "../project";
import ReportProfile from "../report/ReportProfile";
import type { View } from "./changes";
import go from "./fixtures/go.pprof?url";
import { LIMITS } from "./limits";
import { endedWith, withoutSamples } from "./testing";

const OWN = "00000000-0000-4000-8000-0000000000b1";
const BASE = "00000000-0000-4000-8000-0000000000b2";

const artifact = (
	uuid: string,
	fields: Partial<JsonArtifact> = {},
): JsonArtifact => ({
	uuid,
	iteration: 1,
	path: "profile.pprof",
	kind: "pprof",
	size: 861,
	digest: `sha256:${"a".repeat(64)}`,
	profile: true,
	created: "2026-09-13T21:18:00Z",
	...fields,
});

const base = (
	fields: Partial<JsonArtifact> = {},
	name = "main",
): JsonBaseProfile =>
	({
		artifact: artifact(BASE, fields),
		report: "base-report",
		branch: {
			name,
			head: { version: { number: 12, hash: `9c1f2e4${"0".repeat(33)}` } },
		},
	}) as unknown as JsonBaseProfile;

let dispose: (() => void) | undefined;

beforeEach(() => page.viewport(1280, 900));

afterEach(() => {
	dispose?.();
	dispose = undefined;
	document.body.replaceChildren();
	vi.restoreAllMocks();
});

type Answer = Blob | ApiErrorKind | number | "never";

const open = (
	answers: Record<string, Answer | (() => Answer | Promise<never>)>,
	given: {
		own?: Partial<JsonArtifact> | null;
		iterations?: boolean;
		base?: JsonBaseProfile;
		missingBase?: MissingBaseReason;
		above?: number;
	} = {},
) => {
	const asked: string[] = [];
	const api = {
		get: async (path: string) => {
			asked.push(path);
			const uuid = path.split("/").at(-1) ?? "";
			const answer = answers[uuid] ?? "not_found";
			const now = typeof answer === "function" ? await answer() : answer;
			if (now === "never") {
				return new Promise(() => {});
			}
			if (now instanceof Blob) {
				return { data: now, headers: new Headers() };
			}
			throw typeof now === "number"
				? new ApiError(now, "client", "")
				: new ApiError(undefined, now, "");
		},
	} as unknown as Api;
	const [zoom, setZoom] = createSignal<string>();
	const [view, setView] = createSignal<View>("time");
	const [own, setOwn] = createSignal(artifact(OWN, given.own ?? {}));
	const root = document.createElement("main");
	document.body.append(root);
	dispose = render(
		() => (
			<ProjectContext.Provider value={{ api, slug: () => "hashbrown" }}>
				<div style={{ height: `${given.above ?? 0}px` }} />
				<ReportProfile
					profile={
						given.own === null
							? undefined
							: { report: "own-report", artifact: own() }
					}
					iterations={given.iterations}
					base={given.base}
					missingBase={given.missingBase}
					zoom={zoom()}
					onZoomChange={setZoom}
					view={view()}
					onViewChange={setView}
				/>
			</ProjectContext.Provider>
		),
		root,
	);
	return { asked, setOwn };
};

const goFile = async () => (await fetch(go)).blob();
const graph = () => page.getByRole("application", { name: "Flame graph" });
const heading = () => page.getByRole("heading", { level: 2 });

// Kills a base that is not named, or not linked to its report, and bytes asked of another report.
test("draws a profile against the base it names", async () => {
	const file = await goFile();
	const { asked } = open({ [OWN]: file, [BASE]: file }, { base: base() });
	await expect.element(heading()).toHaveTextContent("Profile of the whole run");
	const link = page.getByRole("link", { name: "main v12 9c1f2e4" });
	expect(link.element().getAttribute("href")).toBe(
		"/console/projects/hashbrown/reports/base-report",
	);
	await expect.element(graph()).toBeInTheDocument();
	await expect
		.element(page.getByRole("radiogroup", { name: "Compare by" }))
		.toBeInTheDocument();
	const sizeOf = (element: Element) => getComputedStyle(element).fontSize;
	expect(sizeOf(page.getByText("Against").element())).toBe(
		sizeOf(link.element()),
	);
	expect(asked.sort()).toEqual([
		`/v0/projects/hashbrown/reports/base-report/artifacts/${BASE}`,
		`/v0/projects/hashbrown/reports/own-report/artifacts/${OWN}`,
	]);
});

test.each([
	[
		MissingBaseReason.NoneAtStartPoint,
		"No profile at or before the start point",
	],
	[MissingBaseReason.NoneBefore, "No earlier profile on this branch"],
	[MissingBaseReason.Evicted, "The base was evicted"],
	[MissingBaseReason.Other, "No base"],
])("draws the profile alone and says why for %s", async (missingBase, text) => {
	open({ [OWN]: await goFile() }, { missingBase });
	await expect.element(graph()).toBeInTheDocument();
	expect(document.querySelector(".dm-section-head")?.textContent).toBe(
		`Profile of the whole run${text}`,
	);
});

// Kills 2 files of one path whose headings do not tell which is drawn.
test("heads a file with its iteration, where the job ran more than one", async () => {
	open(
		{ [OWN]: await goFile() },
		{ own: { path: "out/parser.pprof", profile: false }, iterations: true },
	);
	await expect
		.element(heading())
		.toHaveTextContent(/^out\/parser\.pprof · iteration 2$/);
});

test("says that a file nothing holds is gone, and asks for no bytes", async () => {
	const { asked } = open({}, { own: null });
	await expect
		.element(page.getByRole("status"))
		.toHaveTextContent("This profile is gone");
	expect(heading().element().textContent).toBe("Profile");
	expect(asked).toEqual([]);
});

// Kills a job's own file that reads as the whole run's.
test("heads a file of the job with its path, and gives no reason", async () => {
	open(
		{ [OWN]: await goFile() },
		{ own: { path: "out/Parser.pprof", profile: false } },
	);
	await expect.element(graph()).toBeInTheDocument();
	expect(document.querySelector(".dm-section-head")?.textContent).toBe(
		"out/Parser.pprof",
	);
	expect(getComputedStyle(heading().element()).textTransform).toBe("none");
});

test.each<[string, Answer, string]>([
	[
		"a login with no permission",
		"forbidden",
		"You do not have permission to read this profile",
	],
	["a deleted report", "not_found", "This profile is gone"],
	["a profile evicted since", 410, "This profile was evicted"],
])("says why it cannot read the profile for %s", async (_, answer, text) => {
	open({ [OWN]: answer });
	await expect.element(page.getByRole("status")).toHaveTextContent(text);
	expect(document.querySelector("figure")).toBeNull();
});

test("says that the profile was evicted, and asks for no bytes", async () => {
	const { asked } = open(
		{},
		{
			own: { evicted: "2026-10-01T00:00:00Z" },
			missingBase: MissingBaseReason.NoneBefore,
		},
	);
	await expect
		.element(page.getByRole("status"))
		.toHaveTextContent("This profile was evicted");
	expect(document.querySelector(".dm-section-head")?.textContent).toBe(
		"Profile of the whole run",
	);
	expect(asked).toEqual([]);
});

test("offers Retry where the API did not answer, which loads it", async () => {
	const file = await goFile();
	const answers: Answer[] = ["network", file];
	open(
		{ [OWN]: () => answers.shift() ?? "network", [BASE]: file },
		{ base: base() },
	);
	await expect
		.element(page.getByRole("alert"))
		.toHaveTextContent("This profile did not load");
	await expect
		.element(page.getByRole("link", { name: "main v12 9c1f2e4" }))
		.toBeInTheDocument();
	await page.getByRole("button", { name: "Retry" }).click();
	await expect.element(graph()).toBeInTheDocument();
});

// Kills a download of a file the reader would refuse for its size, and a base
// named beside a profile that is not drawn.
test.each([
	["a base", { base: base() }],
	["no base", { missingBase: MissingBaseReason.NoneBefore }],
])("asks for no file past the limit, with %s", async (_, given) => {
	const { asked } = open(
		{},
		{ own: { size: LIMITS.compressed + 1 }, ...given },
	);
	await expect
		.element(page.getByText("This profile is too large to draw"))
		.toBeInTheDocument();
	expect(document.querySelector(".dm-section-head")?.textContent).toBe(
		"Profile of the whole run",
	);
	expect(asked).toEqual([]);
});

test.each<[string, JsonBaseProfile, Answer, string]>([
	["evicted since", base(), 410, "The base was evicted"],
	["deleted since", base(), "not_found", "The base is gone"],
	["not to be read", base(), "forbidden", "The base did not load"],
	["cut off", base(), "network", "The base did not load"],
	[
		"too large",
		base({ size: LIMITS.compressed + 1 }),
		"never",
		"The base is too large to draw",
	],
])(
	"draws the profile alone when its base is %s",
	async (_, other, answer, text) => {
		open({ [OWN]: await goFile(), [BASE]: answer }, { base: other });
		await expect.element(graph()).toBeInTheDocument();
		await expect.element(page.getByText(text)).toBeInTheDocument();
	},
);

// Kills a failed command that goes unsaid, one said of the wrong side, a graph that
// it hides, and one said of a file that the job wrote itself or that says nothing.
test.each<
	[string, number | undefined, number | undefined, boolean, string | undefined]
>([
	[
		"the profile",
		3,
		undefined,
		true,
		"The command failed while it was profiled: exit code 3",
	],
	[
		"its base",
		0,
		137,
		true,
		"The command of the base failed while it was profiled: exit code 137 (signal 9)",
	],
	[
		"both",
		3,
		3,
		true,
		"Both commands failed while they were profiled: exit code 3",
	],
	["a file of the job", 3, undefined, false, undefined],
	["a profile that does not say", undefined, undefined, true, undefined],
])(
	"draws and says of %s that its command failed",
	async (_, own, other, isBenchers, text) => {
		const file = await goFile();
		const ended = async (exitCode: number | undefined) =>
			exitCode === undefined ? file : endedWith(file, exitCode);
		open(
			{ [OWN]: await ended(own), [BASE]: await ended(other) },
			isBenchers
				? { base: base() }
				: { own: { path: "out/parser.pprof", profile: false } },
		);
		await expect.element(graph()).toBeInTheDocument();
		const said = page.getByText(/failed while/).elements();
		expect(said.map((element) => element.textContent)).toEqual(
			text ? [text] : [],
		);
		// A warning, above the graph that it is about.
		for (const line of said) {
			const banner = line.closest<HTMLElement>("[data-status]");
			expect(banner?.dataset.status).toBe("warning");
			expect(banner?.role).toBe("status");
			expect(line.compareDocumentPosition(graph().element())).toBe(
				Node.DOCUMENT_POSITION_FOLLOWING,
			);
		}
	},
);

// Kills a command that failed before its first sample, where only the missing
// samples are said, one said of the wrong side, and one read from a job's own file.
test.each<[string, boolean, boolean, boolean, string, string | undefined]>([
	[
		"the profile",
		true,
		false,
		true,
		"This profile has no samples",
		"The command failed while it was profiled: exit code 3",
	],
	[
		"its base",
		false,
		true,
		true,
		"The base has no samples",
		"The command of the base failed while it was profiled: exit code 3",
	],
	[
		"both",
		true,
		true,
		true,
		"This profile has no samples",
		"Both commands failed while they were profiled: exit code 3",
	],
	[
		"a file of the job",
		true,
		false,
		false,
		"This profile has no samples",
		undefined,
	],
])(
	"says of %s without samples that its command failed",
	async (_, own, other, isBenchers, empty, text) => {
		const file = await goFile();
		const failed = await endedWith(await withoutSamples(file), 3);
		open(
			{ [OWN]: own ? failed : file, [BASE]: other ? failed : file },
			isBenchers
				? { base: base() }
				: { own: { path: "out/parser.pprof", profile: false } },
		);
		await expect.element(page.getByText(empty)).toBeInTheDocument();
		expect(graph().elements()).toHaveLength(own ? 0 : 1);
		const said = page.getByText(/failed while/).elements();
		expect(said.map((element) => element.textContent)).toEqual(
			text ? [text] : [],
		);
	},
);

// Kills a failed command that goes unsaid once the base is not there to compare with.
test.each<[string, Answer, string]>([
	["evicted since", 410, "The base was evicted"],
	["deleted since", "not_found", "The base is gone"],
	["not answered", 500, "The base did not load"],
])(
	"says that the command failed when the base is %s",
	async (_, answer, text) => {
		open(
			{ [OWN]: await endedWith(await goFile(), 3), [BASE]: answer },
			{ base: base() },
		);
		await expect.element(graph()).toBeInTheDocument();
		await expect.element(page.getByText(text)).toBeInTheDocument();
		await expect
			.element(
				page.getByText("The command failed while it was profiled: exit code 3"),
			)
			.toBeInTheDocument();
	},
);

// Kills the graph of the last file, and how its command ended, that stand for the
// next one while it loads.
test("another file takes down the graph and the failed command at once", async () => {
	const { setOwn } = open({
		[OWN]: await endedWith(await goFile(), 3),
		[BASE]: "never",
	});
	const said = page.getByText(/failed while/);
	await expect.element(said).toBeInTheDocument();
	setOwn(artifact(BASE));
	await expect
		.element(page.getByRole("img", { name: "Loading the profile" }))
		.toBeInTheDocument();
	expect(said.elements()).toEqual([]);
	expect(graph().elements()).toEqual([]);
});

// Kills files that load for a reader who never comes near them.
test("asks for the files once the reader comes near", async () => {
	const { asked, setOwn } = open({ [OWN]: await goFile() }, { above: 5_000 });
	await expect
		.element(page.getByRole("img", { name: "Loading the profile" }))
		.toBeInTheDocument();
	await new Promise((resolve) => setTimeout(resolve, 200));
	expect(asked).toEqual([]);
	document.getElementById("profile")?.scrollIntoView({ behavior: "instant" });
	await expect.element(graph()).toBeInTheDocument();
	// And the next file waits for the reader again.
	window.scrollTo({ top: 0, behavior: "instant" });
	setOwn(artifact(BASE, { path: "b.pprof", profile: false }));
	await expect.element(heading()).toHaveTextContent("b.pprof");
	await new Promise((resolve) => setTimeout(resolve, 200));
	expect(asked).toHaveLength(1);
	document.getElementById("profile")?.scrollIntoView({ behavior: "instant" });
	await expect.poll(() => asked).toHaveLength(2);
	window.scrollTo({ top: 0, behavior: "instant" });
});

// Kills a failure of the last file that is shown for the next one, and files
// read again at each poll of the page.
test("another file takes the place of one still loading, and a poll of the same one reads nothing again", async () => {
	const file = await goFile();
	let fail = () => {};
	const failing = new Promise<never>((_, reject) => {
		fail = () => reject(new ApiError(undefined, "network", ""));
	});
	const { asked, setOwn } = open({ [OWN]: () => failing, [BASE]: file });
	await expect.poll(() => asked).toHaveLength(1);
	const other = () => artifact(BASE, { path: "b.pprof", profile: false });
	setOwn(other());
	fail();
	await expect.element(graph()).toBeInTheDocument();
	expect(page.getByRole("alert").elements()).toEqual([]);
	setOwn(other());
	await new Promise((resolve) => setTimeout(resolve, 100));
	expect(asked).toHaveLength(2);
	await expect.element(graph()).toBeInTheDocument();
});

test("a long branch name never pushes a phone sideways", async () => {
	await page.viewport(PHONE, 844);
	const file = await goFile();
	open(
		{ [OWN]: file, [BASE]: file },
		{ base: base({}, `renovate/${"very-long-".repeat(12)}name`) },
	);
	await expect.element(graph()).toBeInTheDocument();
	expect(document.documentElement.scrollWidth).toBe(PHONE);
	const link = page.getByRole("link").element().getBoundingClientRect();
	expect(link.height).toBeGreaterThanOrEqual(44);
	expect(link.right).toBeLessThanOrEqual(PHONE);
});

test("axe finds nothing in a comparison, a missing base, a failed command, a failure, or a file that is gone", async () => {
	const file = await goFile();
	const cases: [
		Parameters<typeof open>[0],
		Parameters<typeof open>[1],
		() => Promise<unknown>,
	][] = [
		[
			{ [OWN]: file, [BASE]: file },
			{ base: base() },
			() => expect.element(graph()).toBeInTheDocument(),
		],
		[
			{ [OWN]: file },
			{ missingBase: MissingBaseReason.NoneBefore },
			() => expect.element(graph()).toBeInTheDocument(),
		],
		[
			{ [OWN]: await endedWith(file, 3) },
			{},
			() => expect.element(page.getByText(/failed while/)).toBeInTheDocument(),
		],
		[
			{ [OWN]: "network" },
			{},
			() => expect.element(page.getByRole("alert")).toBeInTheDocument(),
		],
		[
			{},
			{},
			() => expect.element(page.getByRole("status")).toBeInTheDocument(),
		],
	];
	for (const [answers, given, ready] of cases) {
		await axeInBothThemes(async () => {
			open(answers, given);
			await ready();
			return () => {
				dispose?.();
				dispose = undefined;
				document.body.replaceChildren();
			};
		});
	}
});
