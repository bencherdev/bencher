import { experimental_AstroContainer as AstroContainer } from "astro/container";
import { Window } from "happy-dom";
import { beforeEach, describe, expect, test } from "vitest";
import { SAMPLE_PROJECT } from "./build/code.mjs";
import CodeTabs from "./CodeTabs.astro";
import { paintHarness } from "./harness";
import { paint, storageOf } from "./paint";

const KEYS = {
	tabs: "TABS",
	reader: "READER",
	versions: "VERSIONS",
	shell: "SHELL",
};
const MAC = "Mozilla/5.0 (Macintosh; Intel Mac OS X 10_15_7)";
const WINDOWS = "Mozilla/5.0 (Windows NT 10.0; Win64; x64)";

const storage = (entries: Record<string, string> = {}) => ({
	getItem: (key: string) => entries[key] ?? null,
});

const container = await AstroContainer.create();
const page = new Window();
const document = page.document as unknown as Document;

const render = async () => {
	const os = await container.renderToString(CodeTabs, {
		props: {
			group: "os",
			label: "Operating system",
			variants: [
				{
					label: "Linux, Mac, & Unix",
					match: "linux macos other",
					code: "ls",
					lang: "sh",
				},
				{ label: "Windows", match: "windows", code: "dir", lang: "powershell" },
			],
		},
	});
	// The CI tabs are drawn over any content, with a tab list and a panel for each.
	const ci = [
		'<div data-tabs="ci"><div role="tablist" aria-label="CI provider">',
		'<button role="tab" id="ci-tab-0" aria-controls="ci-panel-0" aria-selected="true">GitHub Actions</button>',
		'<button role="tab" id="ci-tab-1" aria-controls="ci-panel-1" aria-selected="false">GitLab CI/CD</button>',
		'</div><div role="tabpanel" id="ci-panel-0" aria-labelledby="ci-tab-0" data-match="github-actions"><p>on: push</p></div>',
		'<div role="tabpanel" id="ci-panel-1" aria-labelledby="ci-tab-1" data-match="gitlab-ci-cd" hidden><p>stages:</p></div></div>',
	].join("");
	document.body.innerHTML = `${os}${ci}<code>--project <span data-sample="project">${SAMPLE_PROJECT}</span></code><div data-os-only="windows" hidden>Windows only</div>`;
};

const shown = (group: string) =>
	[
		...document.querySelectorAll<HTMLElement>(
			`[data-tabs="${group}"] [role="tabpanel"]`,
		),
	]
		.filter((panel) => !panel.hidden)
		.map((panel) => panel.dataset.match);

const selected = (group: string) =>
	[
		...document.querySelectorAll<HTMLElement>(
			`[data-tabs="${group}"] [role="tab"][aria-selected="true"]`,
		),
	].map((tab) => tab.textContent?.trim());

beforeEach(render);

describe("the tabs", () => {
	// Kills a page that shows the wrong OS's command, or two at once, before the reader chooses.
	test("open at the reader's operating system, and the CI tabs at their first", () => {
		paint(document, storage(), WINDOWS, KEYS);
		expect(shown("os")).toEqual(["windows"]);
		expect(selected("os")).toEqual(["Windows"]);
		expect(shown("ci")).toEqual(["github-actions"]);
		expect(selected("ci")).toEqual(["GitHub Actions"]);
		paint(document, storage(), MAC, KEYS);
		expect(shown("os")).toEqual(["linux macos other"]);
	});

	// Kills a choice the next page forgets.
	test("open at the reader's stored choice for each group", () => {
		paint(
			document,
			storage({ TABS: JSON.stringify({ os: "windows", ci: "gitlab-ci-cd" }) }),
			MAC,
			KEYS,
		);
		expect(shown("os")).toEqual(["windows"]);
		expect(shown("ci")).toEqual(["gitlab-ci-cd"]);
		expect(selected("ci")).toEqual(["GitLab CI/CD"]);
	});

	// Kills a tab and its panel that assistive technology cannot pair.
	test("pair each tab with its panel", () => {
		paint(document, storage(), MAC, KEYS);
		for (const tab of document.querySelectorAll('[role="tab"]')) {
			const panel = document.getElementById(
				tab.getAttribute("aria-controls") ?? "",
			);
			expect(panel?.getAttribute("aria-labelledby")).toBe(tab.id);
		}
	});

	// Kills ids that change from build to build, which churn every page's diff.
	test("draw the same ids on every build", async () => {
		const ids = () =>
			[...document.querySelectorAll('[data-tabs="os"] [id]')].map(
				(node) => node.id,
			);
		const first = ids();
		await render();
		expect(ids()).toEqual(first);
	});

	// Kills a page whose tabs break when the browser refuses its storage.
	test("open at the reader's operating system when storage throws", () => {
		const refusing = {
			getItem: () => {
				throw new DOMException("denied", "SecurityError");
			},
		};
		paint(document, refusing, WINDOWS, KEYS);
		expect(shown("os")).toEqual(["windows"]);
		paint(document, undefined, WINDOWS, KEYS);
		expect(shown("os")).toEqual(["windows"]);
		const blocked = {} as Window;
		Object.defineProperty(blocked, "localStorage", {
			get: () => {
				throw new DOMException("denied", "SecurityError");
			},
		});
		expect(storageOf(blocked)).toBeUndefined();
	});

	// Kills what only Windows needs shown on another system.
	test("show what only Windows needs on Windows alone", () => {
		paint(document, storage(), MAC, KEYS);
		expect(
			document.querySelector("[data-os-only]")?.hasAttribute("hidden"),
		).toBe(true);
		paint(document, storage(), WINDOWS, KEYS);
		expect(
			document.querySelector("[data-os-only]")?.hasAttribute("hidden"),
		).toBe(false);
	});
});

describe("the samples", () => {
	const sample = () =>
		document.querySelector('[data-sample="project"]')?.textContent;

	const versions = JSON.stringify({ older: 1, "the-main-one": 0, public: 1 });
	const member = { member: true };
	const projects = { older: member, "the-main-one": member };
	const shell = (reader: string, seen: Record<string, object>) =>
		JSON.stringify({ reader, projects: seen });

	// Kills a signed in reader who sees the placeholder, or another project than
	// their main one, and a signed out reader who sees anything but the placeholder.
	test("show a signed in reader's main project, and the placeholder to anyone else", () => {
		const seen = { VERSIONS: versions, SHELL: shell("u", projects) };
		paint(document, storage(seen), MAC, KEYS);
		expect(sample()).toBe(SAMPLE_PROJECT);
		paint(
			document,
			storage({ ...seen, READER: JSON.stringify({ uuid: "u" }) }),
			MAC,
			KEYS,
		);
		expect(sample()).toBe("the-main-one");
	});

	// Kills a sample that names a project the reader only opened: from a public
	// plot, which only the versions remember, in the Console as no member of it,
	// or before another reader signed in on this browser.
	test.each([
		["a public plot", { VERSIONS: versions }],
		[
			"a project the reader is no member of",
			{ VERSIONS: versions, SHELL: shell("u", { public: { member: false } }) },
		],
		[
			"a project remembered before the Console kept who is a member",
			{ VERSIONS: versions, SHELL: shell("u", { public: {} }) },
		],
		[
			"another reader's project",
			{ VERSIONS: versions, SHELL: shell("v", projects) },
		],
	])("never show %s", (_, seen) => {
		paint(
			document,
			storage({ ...seen, READER: JSON.stringify({ uuid: "u" }) }),
			MAC,
			KEYS,
		);
		expect(sample()).toBe(SAMPLE_PROJECT);
	});

	// Kills a page broken by a memory it cannot read.
	test("survive a memory that is not JSON", () => {
		paint(
			document,
			storage({ TABS: "{", READER: "nope", VERSIONS: "[", SHELL: "{" }),
			MAC,
			KEYS,
		);
		expect(sample()).toBe(SAMPLE_PROJECT);
		expect(shown("os")).toEqual(["linux macos other"]);
	});
});

describe("the harnesses", () => {
	beforeEach(() => {
		document.body.innerHTML = [
			'<div data-adapter-group><div data-adapter="">mock</div><div data-adapter="rust_criterion" hidden>criterion</div></div>',
			'<div data-adapter-group><p data-adapter="rust_criterion" hidden>Criterion</p></div>',
			'<button data-adapter-choice="rust_criterion" aria-pressed="false">Criterion</button>',
		].join("");
	});

	const visible = () =>
		[...document.querySelectorAll<HTMLElement>("[data-adapter]")]
			.filter((option) => !option.hidden)
			.map((option) => option.textContent);

	// Kills a quickstart whose command ignores the harness chosen, or shows none before one is.
	test("show the chosen harness's command, else the mock's", () => {
		paintHarness(document, storage(), "ADAPTER");
		expect(visible()).toEqual(["mock"]);
		paintHarness(document, storage({ ADAPTER: "rust_criterion" }), "ADAPTER");
		expect(visible()).toEqual(["criterion", "Criterion"]);
		expect(
			document
				.querySelector("[data-adapter-choice]")
				?.getAttribute("aria-pressed"),
		).toBe("true");
	});

	// Kills a quickstart that breaks when the browser refuses its storage.
	test("show the mock's command when storage throws", () => {
		paintHarness(
			document,
			{
				getItem: () => {
					throw new DOMException("denied", "SecurityError");
				},
			},
			"ADAPTER",
		);
		expect(visible()).toEqual(["mock"]);
	});
});
