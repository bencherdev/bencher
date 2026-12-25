/** Where the browser keeps the reader's tab choices, by group: `{ "os": "windows" }`. */
export const TABS_KEY = "BENCHER_DOCS_TABS";

export interface PaintKeys {
	tabs: string;
	reader: string;
	versions: string;
	shell: string;
}

/** The browser's storage, or none where reading it throws, as a blocked one does. */
export const storageOf = (win: Pick<Window, "localStorage">) => {
	try {
		return win.localStorage;
	} catch {
		return undefined;
	}
};

/**
 * Brings the tab row's current section into view on a phone, before the first
 * paint, so nothing moves. The page inlines its source, so it reads nothing
 * outside itself.
 */
export const centerSection = (doc: Document): void => {
	const current = doc.querySelector<HTMLElement>(
		'.tabs > [aria-current="page"]',
	);
	const row = current?.parentElement;
	if (current && row) {
		const tab = current.getBoundingClientRect();
		row.scrollLeft +=
			tab.left -
			row.getBoundingClientRect().left -
			(row.clientWidth - tab.width) / 2;
	}
};

/**
 * What a docs page shows before its first paint: each tab group at the
 * reader's choice (else the reader's operating system, else its first tab),
 * and, for a signed in reader, their main project's slug in every sample: the
 * most recently loaded project the browser remembers, of those the reader is a
 * member of, never one they only opened, as by its public plot. The page
 * inlines its source after its markup, so it reads nothing outside itself; the
 * docs' script runs it again after a choice.
 */
export const paint = (
	doc: Document,
	storage: Pick<Storage, "getItem"> | undefined,
	agent: string,
	keys: PaintKeys,
): void => {
	const read = (key: string): unknown => {
		try {
			return JSON.parse(storage?.getItem(key) ?? "null");
		} catch {
			return null;
		}
	};
	const stored = read(keys.tabs);
	const choices: Record<string, unknown> = {
		os: /Win/.test(agent)
			? "windows"
			: /Mac|iPhone|iPad/.test(agent)
				? "macos"
				: /Linux|X11|Android|CrOS/.test(agent)
					? "linux"
					: "other",
		...(stored && typeof stored === "object" ? stored : {}),
	};
	for (const group of doc.querySelectorAll<HTMLElement>("[data-tabs]")) {
		const value = choices[group.dataset.tabs ?? ""];
		const tabs = [...group.querySelectorAll<HTMLElement>('[role="tab"]')];
		const panels = [
			...group.querySelectorAll<HTMLElement>('[role="tabpanel"]'),
		];
		const shown = Math.max(
			0,
			panels.findIndex((panel) =>
				(panel.dataset.match ?? "").split(" ").includes(String(value)),
			),
		);
		for (const [index, panel] of panels.entries()) {
			panel.hidden = index !== shown;
			const tab = tabs[index];
			if (tab) {
				tab.setAttribute("aria-selected", String(index === shown));
				tab.tabIndex = index === shown ? 0 : -1;
			}
		}
	}
	for (const only of doc.querySelectorAll<HTMLElement>("[data-os-only]")) {
		only.hidden = only.dataset.osOnly !== choices.os;
	}
	const reader = read(keys.reader) as { uuid?: string } | null;
	const shell = read(keys.shell) as {
		reader?: string;
		projects?: Record<string, { member?: boolean }>;
	} | null;
	const main =
		reader?.uuid &&
		reader.uuid === shell?.reader &&
		Object.keys(read(keys.versions) ?? {}).findLast(
			(slug) => shell.projects?.[slug]?.member,
		);
	if (main) {
		for (const sample of doc.querySelectorAll('[data-sample="project"]')) {
			sample.textContent = main;
		}
	}
};
