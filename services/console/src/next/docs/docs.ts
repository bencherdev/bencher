// A docs page's behavior: the page row's sheets, the table of contents that
// follows the reading, and the sidebar that opens at the page on screen.
import { VERSION_KEY } from "../memory";
import { READER_KEY } from "../reader";
import { copies } from "./copy";
import { ADAPTER_KEY, paintHarness } from "./harness";
import { TABS_KEY, paint, storageOf } from "./paint";
import { currentHeading } from "./reading";

const KEYS = {
	tabs: TABS_KEY,
	reader: READER_KEY,
	versions: VERSION_KEY,
};

// The browser's storage, or none where it is blocked: a choice still shows, unkept.
const storage = storageOf(window);

/** The sheets the page row opens: the sidebar and the table of contents. */
const sheets = () => {
	for (const button of document.querySelectorAll<HTMLButtonElement>(
		"[data-sheet]",
	)) {
		const sheet = document.getElementById(button.dataset.sheet ?? "");
		if (!(sheet instanceof HTMLDialogElement)) {
			continue;
		}
		button.setAttribute("aria-expanded", "false");
		button.addEventListener("click", () => {
			sheet.showModal();
			button.setAttribute("aria-expanded", "true");
		});
		sheet.addEventListener("close", () =>
			button.setAttribute("aria-expanded", "false"),
		);
		sheet.addEventListener("click", (event) => {
			const target = event.target as Element;
			// The dimmed page around it, its Done, or a link that moves within the page.
			if (
				target === sheet ||
				target.closest("[data-close]") ||
				target.closest('a[href^="#"]')
			) {
				sheet.close();
			}
		});
	}
};

/** Marks the table of contents' entry for the section on screen. */
const followReading = () => {
	const links = [
		...document.querySelectorAll<HTMLAnchorElement>('.dz-toc a[href^="#"]'),
	];
	const ids = [
		...new Set(links.map((link) => decodeURIComponent(link.hash.slice(1)))),
	];
	const headings = ids.flatMap((id) => {
		const heading = document.getElementById(id);
		return heading ? [heading] : [];
	});
	if (headings.length === 0) {
		return;
	}
	let marked: string | undefined;
	let queued = false;
	const mark = () => {
		queued = false;
		const index = currentHeading(
			headings.map((heading) => heading.getBoundingClientRect().top),
			window.innerHeight,
		);
		const id = index === undefined ? undefined : headings[index]?.id;
		if (id === marked) {
			return;
		}
		marked = id;
		for (const link of links) {
			if (decodeURIComponent(link.hash.slice(1)) === id) {
				link.setAttribute("aria-current", "true");
			} else {
				link.removeAttribute("aria-current");
			}
		}
		const side = document.querySelector(".dz-side");
		const shown = side?.querySelector<HTMLElement>('[aria-current="true"]');
		if (side && shown) {
			const top = shown.offsetTop - side.clientHeight / 2;
			side.scrollTop = Math.max(0, top);
		}
	};
	const queue = () => {
		if (!queued) {
			queued = true;
			requestAnimationFrame(mark);
		}
	};
	window.addEventListener("scroll", queue, { passive: true });
	window.addEventListener("resize", queue, { passive: true });
	mark();
};

/** Brings the sidebar's current page into its own view, without moving the page. */
const openAtPage = () => {
	const rail = document.querySelector<HTMLElement>(".dz-rail");
	const current = rail?.querySelector<HTMLElement>('[aria-current="page"]');
	if (rail && current && rail.scrollHeight > rail.clientHeight) {
		rail.scrollTop = Math.max(
			0,
			current.offsetTop - rail.clientHeight / 2 + current.offsetHeight / 2,
		);
	}
};

/**
 * A tab chooses for its group on every page: the reader's current choice when
 * the tab covers it, such as macOS under Linux, Mac, & Unix, else its first.
 */
const choose = (tab: HTMLElement) => {
	const group = tab.closest<HTMLElement>("[data-tabs]")?.dataset.tabs;
	const covers = (tab.dataset.match ?? "").split(" ");
	if (!group) {
		return;
	}
	let stored: Record<string, string> = {};
	try {
		stored = JSON.parse(storage?.getItem(TABS_KEY) ?? "{}") ?? {};
	} catch {}
	const shown = document
		.querySelector(`[data-tabs="${group}"] [role="tabpanel"]:not([hidden])`)
		?.getAttribute("data-match")
		?.split(" ");
	const current =
		stored[group] ?? shown?.find((value) => covers.includes(value));
	const value = current && covers.includes(current) ? current : covers[0];
	const chosen = { ...stored, ...(value ? { [group]: value } : {}) };
	try {
		storage?.setItem(TABS_KEY, JSON.stringify(chosen));
	} catch {}
	// The choice shows on this page even where the browser cannot keep it.
	paint(
		document,
		{
			getItem: (key) =>
				key === TABS_KEY
					? JSON.stringify(chosen)
					: (storage?.getItem(key) ?? null),
		},
		navigator.userAgent,
		KEYS,
	);
};

const tabs = () => {
	document.addEventListener("click", (event) => {
		const tab = (event.target as Element).closest<HTMLElement>(
			'[data-tabs] [role="tab"]',
		);
		if (tab) {
			choose(tab);
		}
	});
	document.addEventListener("keydown", (event) => {
		const tab = (event.target as Element).closest<HTMLElement>(
			'[data-tabs] [role="tab"]',
		);
		const list = tab?.closest('[role="tablist"]');
		const step = { ArrowRight: 1, ArrowLeft: -1 }[event.key];
		if (!(tab && list && step)) {
			return;
		}
		const all = [...list.querySelectorAll<HTMLElement>('[role="tab"]')];
		const next = all[(all.indexOf(tab) + step + all.length) % all.length];
		if (next) {
			event.preventDefault();
			choose(next);
			next.focus();
		}
	});
};

/** A harness chosen, or cleared, on the quickstart: its command follows. */
const harnesses = () => {
	document.addEventListener("click", (event) => {
		const choice = (event.target as Element).closest<HTMLElement>(
			"[data-adapter-choice]",
		);
		const adapter = choice?.dataset.adapterChoice;
		if (adapter === undefined) {
			return;
		}
		try {
			if (adapter) {
				storage?.setItem(ADAPTER_KEY, adapter);
			} else {
				storage?.removeItem(ADAPTER_KEY);
			}
		} catch {}
		const url = new URL(location.href);
		url.searchParams.delete("adapter");
		history.replaceState(history.state, "", url);
		paintHarness(
			document,
			{ getItem: (key) => (key === ADAPTER_KEY ? adapter : null) },
			ADAPTER_KEY,
		);
	});
};

sheets();
followReading();
harnesses();
openAtPage();
tabs();
copies();
