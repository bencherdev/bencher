// A docs page's behavior: the page row's sheets, the table of contents that
// follows the reading, and the sidebar that opens at the page on screen.
import { VERSION_KEY } from "../memory";
import { askHref } from "./ask";
import { READER_KEY } from "../reader";
import { copies } from "./copy";
import { ADAPTER_KEY, paintHarness } from "./harness";
import { TABS_KEY, centerSection, paint, storageOf } from "./paint";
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
			openAtPage(sheet.querySelector<HTMLElement>(".ui-sheet-body"));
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

/**
 * Marks the link for the section on screen: in the table of contents, or, on
 * an API group's page, which has none, its operation in the sidebar.
 */
const followReading = () => {
	const toc = [
		...document.querySelectorAll<HTMLAnchorElement>('.dz-toc a[href^="#"]'),
	];
	const links =
		toc.length > 0
			? toc
			: [
					...document.querySelectorAll<HTMLAnchorElement>(
						".dz-nav a[href*='#']",
					),
				].filter((link) => link.pathname === location.pathname);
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
		const side = document.querySelector<HTMLElement>(
			toc.length > 0 ? ".dz-side" : ".dz-rail",
		);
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

/** Brings a sidebar's current page into its own view, without moving the page. */
const openAtPage = (sidebar: HTMLElement | null) => {
	const current = sidebar?.querySelector<HTMLElement>("[aria-current]");
	if (sidebar && current) {
		const row = current.getBoundingClientRect();
		sidebar.scrollTop +=
			row.top -
			sidebar.getBoundingClientRect().top -
			(sidebar.clientHeight - row.height) / 2;
	}
};

/** Paper is light: a page prints in the light theme, then takes the reader's back. */
const printing = () => {
	const root = document.documentElement;
	let theme: string | undefined;
	window.addEventListener("beforeprint", () => {
		theme = root.dataset.theme;
		root.dataset.theme = "light";
	});
	window.addEventListener("afterprint", () => {
		if (theme === undefined) {
			delete root.dataset.theme;
		} else {
			root.dataset.theme = theme;
		}
	});
};

/** A field that narrows a page's list to the entries that hold what it says. */
const filters = () => {
	for (const field of document.querySelectorAll<HTMLInputElement>(
		"[data-filter]",
	)) {
		const list = document.getElementById(field.dataset.filter ?? "");
		const none = list?.querySelector<HTMLElement>("[data-filter-none]");
		field.addEventListener("input", () => {
			const wanted = field.value.trim().toLowerCase();
			let found = false;
			for (const group of list?.querySelectorAll("section") ?? []) {
				let any = false;
				for (const entry of group.querySelectorAll("li")) {
					entry.hidden = !entry.textContent.toLowerCase().includes(wanted);
					any ||= !entry.hidden;
				}
				group.hidden = !any;
				found ||= any;
			}
			if (none) {
				none.hidden = found;
			}
		});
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

/** Says Copied on a control for a moment, in place of its label. */
const sayCopied = (control: HTMLElement) => {
	const label =
		control.querySelector<HTMLElement>(".dz-grow") ??
		(control.matches(".ui-menu-item") ? control : undefined);
	const was = label?.textContent;
	const name = control.getAttribute("aria-label");
	const copied = control.dataset.copiedLabel ?? "";
	control.dataset.copied = "";
	if (label) {
		label.textContent = copied;
	} else {
		control.setAttribute("aria-label", copied);
	}
	setTimeout(() => {
		delete control.dataset.copied;
		if (label && was !== undefined && was !== null) {
			label.textContent = was;
		} else if (name) {
			control.setAttribute("aria-label", name);
		}
	}, 2_000);
};

const write = async (control: HTMLElement, text: string) => {
	try {
		await navigator.clipboard.writeText(text);
	} catch {
		return;
	}
	sayCopied(control);
};

/** A prompt's sentence, in the page's language, with the twin's address at the reader's origin. */
const filled = (sentence: string, twin: string) =>
	sentence.replace("{url}", () => `${location.origin}${twin}`);

/**
 * The page's Markdown twin, copied. Safari copies only within the click, so
 * the clipboard is handed the fetch itself, where the browser can take one.
 */
const copyTwin = async (control: HTMLElement, twin: string) => {
	const text = fetch(twin).then((response) => {
		if (!response.ok) {
			throw new Error(`${twin}: ${response.status}`);
		}
		return response.text();
	});
	try {
		if (typeof ClipboardItem === "function") {
			await navigator.clipboard.write([
				new ClipboardItem({
					"text/plain": text.then(
						(markdown) => new Blob([markdown], { type: "text/plain" }),
					),
				}),
			]);
		} else {
			await navigator.clipboard.writeText(await text);
		}
	} catch {
		return;
	}
	sayCopied(control);
};

/**
 * The page's actions: a guide's Copy prompt, which names the page's twin and
 * the guide's task, Copy as Markdown, the chats that open with a prompt about
 * the page, the MCP command to copy, and the menus that open under their
 * controls.
 */
const actions = () => {
	for (const link of document.querySelectorAll<HTMLAnchorElement>(
		"a[data-ask]",
	)) {
		link.href = askHref(
			link.href,
			filled(link.dataset.ask ?? "", link.dataset.twin ?? ""),
		);
	}
	document.addEventListener("click", (event) => {
		const target = event.target as Element;
		const prompt = target.closest<HTMLElement>("[data-prompt]");
		if (prompt?.dataset.prompt) {
			write(prompt, filled(prompt.dataset.prompt, prompt.dataset.twin ?? ""));
			return;
		}
		const twin = target.closest<HTMLElement>("[data-copy-twin]");
		if (twin?.dataset.copyTwin) {
			copyTwin(twin, twin.dataset.copyTwin);
			return;
		}
		const command = target.closest<HTMLElement>("[data-copy-text]");
		if (command?.dataset.copyText) {
			write(command, command.dataset.copyText);
		}
	});
	for (const menu of document.querySelectorAll<HTMLElement>(
		".dz-menu[popover]",
	)) {
		const opener = document.querySelector<HTMLElement>(
			`[popovertarget="${menu.id}"]`,
		);
		opener?.setAttribute("aria-expanded", "false");
		menu.addEventListener("toggle", (event) => {
			const open = (event as ToggleEvent).newState === "open";
			opener?.setAttribute("aria-expanded", String(open));
			if (!(open && opener)) {
				return;
			}
			const anchor = (
				opener.closest(".dz-split") ?? opener
			).getBoundingClientRect();
			const { offsetWidth: width, offsetHeight: height } = menu;
			menu.style.left = `${Math.max(8, Math.min(anchor.right - width, innerWidth - width - 8))}px`;
			menu.style.top = `${
				anchor.bottom + 6 + height > innerHeight
					? Math.max(8, anchor.top - 6 - height)
					: anchor.bottom + 6
			}px`;
			menu
				.querySelector<HTMLElement>(
					'.ui-menu-item[aria-checked="true"], .ui-menu-item',
				)
				?.focus();
		});
		menu.addEventListener("keydown", (event) => {
			const items = [...menu.querySelectorAll<HTMLElement>(".ui-menu-item")];
			const at = items.indexOf(document.activeElement as HTMLElement);
			const next = {
				ArrowDown: at + 1,
				ArrowUp: at - 1,
				Home: 0,
				End: items.length - 1,
			}[event.key];
			if (next !== undefined && items.length > 0) {
				event.preventDefault();
				items[(next + items.length) % items.length]?.focus();
			}
		});
	}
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
// The web font can widen the tabs after the first paint, which moves the current one.
void document.fonts.ready.then(() => centerSection(document));
followReading();
harnesses();
actions();
openAtPage(document.querySelector<HTMLElement>(".dz-rail"));
filters();
printing();
tabs();
copies();
