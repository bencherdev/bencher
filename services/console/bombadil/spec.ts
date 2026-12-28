/**
 * What every console page keeps to, whatever a reader does: Bombadil checks
 * each property on every state it reaches while it explores a seeded console.
 * `cargo test-console bombadil` seeds the API, writes `run.json` and
 * `axe.txt` beside this file, and runs it twice for each reader: once to
 * cover its routes, which ends when it has, and once to wander.
 */
import {
	Always,
	always,
	extract as record,
	type Formula,
	next,
} from "@antithesishq/bombadil";
import {
	type ActionTemplate,
	actions,
	extract,
	getFingerprint,
	registerCustomAction,
	type State,
	weighted,
} from "@antithesishq/bombadil/browser";
import * as defaults from "@antithesishq/bombadil/browser/defaults";
import {
	clicks,
	inputs,
	scroll,
} from "@antithesishq/bombadil/browser/defaults/actions";
// axe-core, as text: the harness copies it here, since Bombadil bundles a `.js` file as code.
import AXE from "./axe.txt" with { type: "text" };
import type { Result as AxeResult } from "axe-core";
import { AXE_OPTIONS, misnamed } from "../src/next/axe/checks.ts";
import run from "./run.json" with { type: "json" };

/** What the harness writes for a run: what it is for, when the seed's clock stands, who reads, and where to go. */
interface Run {
	pass: "cover" | "wander";
	/** For a run that wanders, the key of each state the one that covered the routes scanned. */
	scanned?: string[];
	now: string;
	/** The reader hint the console keeps for the signed in reader, whose session the harness sets as a cookie. */
	reader: { key: string; value: string } | null;
	routes: Route[];
}

/**
 * A page to visit on purpose: `path`, with `{uuid}` taken from the first item
 * of the first `lookup` that lists one, then each control named in `follow`
 * pressed in turn, for a page or a state no path holds. The run that covers the
 * routes reloads one with `reload` once it is scanned, at each width, and
 * counts it once the page that came back is compared.
 */
interface Route {
	path: string;
	lookup?: string[];
	follow?: string[];
	marker: Marker;
	reload?: boolean;
}

/** What only the state a route is for draws: an element `selector` matches, reading exactly `text` when it names one. */
type Marker = {
	selector: string;
	text?: string;
};

const { pass, now, reader, routes, scanned } = run as Run;
const SCANNED_BEFORE = new Set(scanned);
/** The reader's own Profile, where its switches would lock it out of its session. */
const OWN_PROFILE = reader
	? `/console/users/${(JSON.parse(reader.value) as { slug: string }).slug}/settings`
	: null;

/** The widths each route is visited at, in turn: a desktop, a phone, and a tablet. */
const LAYOUTS = {
	desktop: { width: 1280, height: 720 },
	phone: { width: 390, height: 844 },
	tablet: { width: 768, height: 1024 },
} as const;
type Layout = keyof typeof LAYOUTS;

/** Widths whose states axe scans, in both themes: the tablet is checked for sideways scroll only. */
const SCANNED: Layout[] = ["desktop", "phone"];
/** Widths a run visits every route at before anything else: the ones it must cover, or the one that only a run with time to wander gets to. */
const VISITED_FIRST: Layout[] = pass === "cover" ? SCANNED : ["tablet"];

/** The pages of the console and its public plots drawn on the design system: not the classic onboarding or help. */
const DESIGNED =
	/^\/(console\/(projects|organizations|server|github)(\/|$)|console\/users\/[^/]+\/(settings|keys|tokens|apps|organizations(\/add)?)$|perf\/|auth\/)/;
/** The docs pages and learn posts a route names, the only ones the harness lets Bombadil reach. */
const DOCS = new Set(
	routes
		.map(({ path }) => path)
		.filter((path) => /^\/(docs|learn)\//.test(path)),
);
/** Whether `path` is a page drawn on the design system that this reader explores, which axe scans. */
const designed = (path: string) => DESIGNED.test(path) || DOCS.has(path);

/** The pages of plots and filters, whose location must bring them back on a reload. */
const RELOADED = /^\/(console\/projects\/|perf\/)/;
/** The pages whose plots are what their query asks for. */
const PLOTTED =
	/^\/(console\/projects\/[^/]+\/(explore|plots)$|perf\/[^/]+\/?$)/;

/**
 * What axe has found in exploration that the console has yet to fix: a rule,
 * and an element the finding sits in.
 */
const KNOWN: [rule: string, within: string][] = [
	// An Explore search menu left with no option keeps its menu role around a paragraph.
	[
		"aria-required-children",
		'.ui-menu:has(input[type="search"]) .ui-menu-list',
	],
	// A threshold row at 390 px showed every part of its name and was named as at desktop.
	["label-content-name-mismatch", ".th-link"],
	// The links in Explore's saved confirmation fall short of contrast on its green.
	["color-contrast", ".ex-confirm"],
	// Two pins saved with one title name two landmarks alike.
	["landmark-unique", ".plots-tile"],
	// An alerting line's link on a report shows fewer parts than its name has.
	["label-content-name-mismatch", ".al-link"],
];

/** The same findings, as the console's own check of a control's name words them. */
const KNOWN_NAMES = [
	// The same threshold row, as this check words it.
	/^name-starts-with-text: "[^"]* every variant · [^"]*" is named "[^"]*, threshold on /,
	// The same alerting line's link, as this check words it.
	/^name-starts-with-text: "[^"]*" is named "[^"]*, open the alert"$/,
];

/** What opens over a page: a dialog, a menu, a list, or a popover. A tooltip goes where its control is, on screen or off it. */
const OPENED =
	'dialog[open], [role="dialog"], [role="alertdialog"], .ui-menu:not([popover]), .ui-popover-menu, [role="listbox"], [popover]:popover-open:not([role="tooltip"])';

/** A value printed as code writes it, also with a unit right behind it, as in `NaNw ago`, or the `v` of a version before it. No name in the seed holds one, and the text Bombadil types is random. */
const RAW =
	/\bv?(?:undefined|NaN|Infinity|Invalid Date)|\bv?null\b|\[object \w+\]/;
/** A label whose template was not filled in, such as `Open in {tool}`: only the docs have templates. */
const UNFILLED = /\{[a-z]+\}/;
/** Where the docs show a template as it is: code, and a search result, which quotes a page with its code. */
const QUOTED = "code, pre, .dz-hit";

/** How many scans a location gets before its states stop asking for one, for a page that never settles. */
const SCANS_PER_LOCATION = 4;

/** How long a check waits for a page to come back as it was, or to settle. */
const SETTLE_MS = 5_000;
/** How long a page goes unchanged before a scan reads it as settled. */
const QUIET_MS = 300;

/** Where the custom actions keep what they found, which outlives every page load in the tab. */
const AUDITS = "bombadil:audits";
const SCANS = "bombadil:scans";
const TITLES = "bombadil:titles";
const VISITED = "bombadil:visited";
const ARRIVING = "bombadil:arriving";
const COUNTING = "bombadil:counting";
const HISTORY = "bombadil:history";
const RELOAD = "bombadil:reload";
const RELOAD_DUE = "bombadil:reload-due";

/** The page's requests still in flight, which the specification counts in every page. */
const IN_FLIGHT = Symbol.for("bombadil:in-flight");
/** How many presses and wheel turns the page got, and what the last press was on. */
const RECEIVED = Symbol.for("bombadil:received");
type Received = { count: number; pressed: string | null };
type Counted = typeof globalThis & {
	[IN_FLIGHT]?: number;
	[RECEIVED]?: Received;
};

// The specification runs in every new document before the page's own scripts,
// and also outside any page, where there is no document to change.
if (typeof document !== "undefined") {
	// Every request the page sends is counted until it ends, so a scan waits
	// for what the page asked for.
	const counted = globalThis as Counted;
	counted[IN_FLIGHT] = 0;
	const begin = () => {
		counted[IN_FLIGHT] = (counted[IN_FLIGHT] ?? 0) + 1;
	};
	const end = () => {
		counted[IN_FLIGHT] = (counted[IN_FLIGHT] ?? 1) - 1;
	};
	const realFetch = globalThis.fetch;
	globalThis.fetch = (...args) => {
		begin();
		return realFetch(...args).finally(end);
	};
	const realSend = XMLHttpRequest.prototype.send;
	XMLHttpRequest.prototype.send = function (...args) {
		begin();
		this.addEventListener("loadend", end, { once: true });
		return realSend.apply(this, args);
	};

	// A press or a wheel turn is counted as it reaches the page, so the harness
	// can tell a click on nothing from one the browser kept from the page.
	const got: Received = { count: 0, pressed: null };
	counted[RECEIVED] = got;
	addEventListener("wheel", () => void got.count++, {
		capture: true,
		passive: true,
	});
	addEventListener(
		"pointerdown",
		({ target }) => {
			got.count++;
			const pressed = target instanceof Element ? target : null;
			got.pressed =
				(pressed?.closest("a, button") ?? pressed)?.textContent
					?.replace(/\s+/g, " ")
					.trim()
					.slice(0, 60) || null;
		},
		{ capture: true },
	);

	// For a link to another app, such as an editor, Chrome asks the reader first,
	// in a dialog no page can close: every click and scroll after it is lost, on
	// every later page too. The link stays on the page for each check, and a
	// press on it leads nowhere.
	addEventListener(
		"click",
		(event) => {
			const link =
				event.target instanceof Element ? event.target.closest("a") : null;
			if (link?.href && !/^https?:$/.test(link.protocol)) {
				event.preventDefault();
			}
		},
		{ capture: true },
	);

	// The seed's reports carry fixed dates, so each page's clock stands at the
	// seed's, as in the end-to-end suite.
	const frozen = Date.parse(now);
	const RealDate = Date;
	globalThis.Date = new Proxy(RealDate, {
		construct: (target, args, newTarget) =>
			Reflect.construct(target, args.length > 0 ? args : [frozen], newTarget),
		apply: () => new RealDate(frozen).toString(),
		get: (target, property, receiver) =>
			property === "now"
				? () => frozen
				: Reflect.get(target, property, receiver),
	});
}

const layoutOf = (width: number): Layout =>
	width <= LAYOUTS.phone.width
		? "phone"
		: width <= LAYOUTS.tablet.width
			? "tablet"
			: "desktop";

/** What `storage` keeps at `key`, or `empty`: a document of an opaque origin refuses its storage. */
const read = <T>(storage: () => Storage, key: string, empty: T): T => {
	try {
		return JSON.parse(storage().getItem(key) ?? "null") ?? empty;
	} catch {
		return empty;
	}
};

/** The page's structure without its text: roles and states, not the data they show. */
const shape = (document: Document) => {
	let hash = 0x811c9dc5;
	const add = (text: string) => {
		for (let index = 0; index < text.length; index++) {
			hash = Math.imul(hash ^ text.charCodeAt(index), 0x01000193);
		}
	};
	for (const element of document.querySelectorAll("body *")) {
		add(element.tagName);
		for (const name of [
			"role",
			"aria-expanded",
			"aria-selected",
			"aria-pressed",
			"aria-current",
			"aria-checked",
			"open",
			"hidden",
			"disabled",
		]) {
			const value = element.getAttribute(name);
			if (value !== null) {
				add(`${name}=${value}`);
			}
		}
	}
	return (hash >>> 0).toString(16);
};

const locationOf = (window: Window) =>
	`${layoutOf(window.innerWidth)} ${window.location.pathname}${window.location.search}`;

/** One axe scan serves every state at this width, location, and structure. */
const keyOf = (document: Document, window: Window) =>
	`${locationOf(window)} ${shape(document)}`;

/** The part of a control's name that counts what its page drew before it, so each load has its own. */
const GENERATED = /^cl-\d+-/;

/**
 * What a reload must bring back: the location and the title, and with a
 * query, every filter shown outside a dialog, since the query is where they
 * live, and on a page of plots, every plot. A page with no query keeps
 * nothing a reload must restore, and a row opened elsewhere draws a plot no
 * query holds. A formula that is open in Explore closes on a reload, and with
 * it goes a control of the layout that only held its place, hidden by its
 * `visibility`. A filter that a phone does not display counts all the same: a
 * menu shows the same choice there.
 */
const signatureOf = (document: Document, window: Window) => {
	const { pathname, search } = window.location;
	const plotted = PLOTTED.test(pathname);
	const shown =
		search === ""
			? {}
			: {
					figures: [
						...(plotted
							? document.querySelectorAll("figure, [role=figure]")
							: []),
					].map(
						(figure) =>
							figure.getAttribute("aria-label") ??
							figure.querySelector("figcaption")?.textContent ??
							"",
					),
					radios: [
						...document.querySelectorAll<HTMLInputElement>(
							"input[type=radio]:not(dialog *, [role=dialog] *)",
						),
					]
						.filter(
							(radio) =>
								radio.checked &&
								window.getComputedStyle(radio).visibility !== "hidden",
						)
						.map(
							(radio) => `${radio.name.replace(GENERATED, "")}=${radio.value}`,
						),
					selects: [
						...document.querySelectorAll<HTMLSelectElement>(
							"select:not(dialog *, [role=dialog] *)",
						),
					].map((select) => `${select.name}=${select.value}`),
				};
	return JSON.stringify({
		location: `${pathname}${search}`,
		title: document.title,
		...shown,
	});
};

/** A visit under way: the route at a layout, and the path it leads to. */
type Arriving = {
	at: string;
	path: string;
	follow: string[];
	marker: Marker;
	reload: boolean;
};

type Audit = {
	/** The state scanned, which the harness reads from the trace. */
	key: string;
	location: string;
	width: number;
	/** What the page showed when scanned: its named regions, tables, and figures, and how many things it had open. */
	shown: { named: string[]; open: number };
	/** For the scan of a visit's arrival, the route's marker and whether the page drew it. */
	marker?: Marker & { drawn: boolean };
	violations: string[];
};

type HistoryCheck = {
	action: "Back" | "Forward";
	url: string;
	expected: string;
	shown: string | null;
	ok: boolean | null;
};

type ReloadCheck = {
	/** How far down the page was, so the same plots are on screen to draw. */
	scroll: number;
	before: string;
	after: string | null;
	ok: boolean | null;
};

// Extractors

const layout = extract((state) => layoutOf(state.window.innerWidth));

/** For the first rows of each table, or its top before it draws rows, how far to scroll to bring it under a pointer in the middle of the screen. */
const rows = extract((state) => {
	const { innerWidth, innerHeight } = state.window;
	const origin = {
		x: Math.round(innerWidth / 2),
		y: Math.round(innerHeight / 2),
	};
	return [...state.document.querySelectorAll("main table")].flatMap((table) => {
		const drawn = [...table.querySelectorAll("tbody tr")]
			.slice(0, 4)
			.map((row) => row.getBoundingClientRect())
			.filter((box) => box.height > 0);
		// A table drawn only once on screen has no row to aim for: aim for its top.
		const aims = drawn.length > 0 ? drawn : [table.getBoundingClientRect()];
		return aims.map((box) => ({
			origin,
			distance: Math.round(box.top + Math.min(box.height, 80) / 2 - origin.y),
		}));
	});
});

/** Each control on screen that opens something folded, with the point to press it at. */
const folded = extract((state) => {
	const { innerWidth, innerHeight } = state.window;
	return [
		...state.document.querySelectorAll<HTMLElement>(
			'main [aria-expanded="false"]:not(:disabled)',
		),
	].flatMap((element) => {
		const box = element.getBoundingClientRect();
		return box.width > 0 &&
			box.height > 0 &&
			box.top >= 0 &&
			box.bottom <= innerHeight &&
			box.right <= innerWidth
			? [
					{
						fingerprint: getFingerprint(element),
						point: {
							x: Math.round(box.left + box.width / 2),
							y: Math.round(box.top + box.height / 2),
						},
					},
				]
			: [];
	});
});

/** Where Sign out is drawn, in whatever control or menu shows it. */
const signOut = extract((state) =>
	[...state.document.querySelectorAll("a, button, [role^=menuitem]")]
		.filter((element) => /sign out/i.test(element.textContent ?? ""))
		.map((element) => {
			const { left, top, right, bottom } = element.getBoundingClientRect();
			return { left, top, right, bottom };
		}),
);

/** Whether this is the reader's own Profile. */
const ownProfile = extract(
	(state) => state.window.location.pathname === OWN_PROFILE,
);

// What the page got of the presses and wheel turns, for the harness alone: each document counts its own.
record(({ window }: State) => ({
	document: window.performance.timeOrigin,
	...((window as unknown as Counted)[RECEIVED] ?? { count: 0, pressed: null }),
})).named("received");

/** Whether a click left the pages drawn on the design system, which the harness keeps Bombadil to. */
const outside = extract((state) => !designed(state.window.location.pathname));

/** Whether this page's plots and filters live in its location. */
const reloadable = extract((state) =>
	RELOADED.test(state.window.location.pathname),
);

/** Whether axe scans the page shown: a designed one, at a scanned width. */
const scannable = (window: Window) =>
	SCANNED.includes(layoutOf(window.innerWidth)) &&
	designed(window.location.pathname);

/** Whether this state asks for a scan: a scannable page, just visited to cover a route, or not yet scanned at a location with scans to spare. */
const unscanned = extract((state) => {
	const { document, window } = state;
	if (!scannable(window)) {
		return false;
	}
	// A route visited on purpose is scanned on arrival, however often its state was, and counts once it is.
	if (read<Arriving | null>(() => window.sessionStorage, COUNTING, null)) {
		return true;
	}
	const scans = read<Record<string, number>>(
		() => window.sessionStorage,
		SCANS,
		{},
	);
	const key = keyOf(document, window);
	return (
		(scans[locationOf(window)] ?? 0) < SCANS_PER_LOCATION &&
		!SCANNED_BEFORE.has(key) &&
		read<Record<string, Audit>>(() => window.sessionStorage, AUDITS, {})[
			key
		] === undefined
	);
});

/** A history entry and the address it holds now, since a redirect or a filter gives an entry another, and with it another title. */
const pageOf = (entry: NavigationHistoryEntry | null | undefined) =>
	entry?.url ? `${entry.key} ${entry.url}` : undefined;

/** The page Back or Forward last led to, and the title drawn each time one was pressed since the last new history entry. */
const RETURNED = Symbol.for("bombadil:returned");
type Returned = typeof globalThis & {
	[RETURNED]?: { page: string | undefined; left: string[] };
};

if (typeof document !== "undefined") {
	const scope = globalThis as Returned;
	window.navigation?.addEventListener(
		"currententrychange",
		({ navigationType }) => {
			if (navigationType === "traverse") {
				scope[RETURNED] = {
					page: pageOf(window.navigation?.currentEntry),
					left: [...(scope[RETURNED]?.left ?? []), document.title],
				};
			} else if (navigationType === "push") {
				delete scope[RETURNED];
			}
		},
	);
}

/** The title each page settled on, by `pageOf`. */
const titlesOf = (window: Window) =>
	read<Record<string, string>>(() => window.sessionStorage, TITLES, {});

/**
 * Whether the page drawn is not the address's, by a fault of the router: once
 * Back or Forward overtook a press, the next press on a link to the page the
 * overtaken one was on draws that page and leaves the address behind for good.
 * So this holds only on the page Back or Forward led to, when its title is one
 * that Back or Forward left and not its own. Any other address that does not
 * follow a press is a finding. This goes once `@solidjs/router` forgets the
 * `referrers` of a press that Back or Forward overtook.
 */
const elsewhere = (document: Document, window: Window) => {
	const returned = (window as unknown as Returned)[RETURNED];
	const page = pageOf(window.navigation?.currentEntry);
	if (!returned || !page || returned.page !== page) {
		return false;
	}
	const own = titlesOf(window)[page];
	return (
		own !== undefined &&
		own !== document.title &&
		returned.left.includes(document.title)
	);
};

/** Whether this state's title is not noted and the page not reloaded, for the trace to show: beside the router's fault, a page that Back or Forward has yet to draw is in it for a moment. */
const astray = extract(({ document, window }) => elsewhere(document, window));

/** Whether this state asks for its title alone: the run that covered the routes scanned it, so no scan here notes what Back and Forward must bring back. */
const untitled = extract(({ document, window }) => {
	if (SCANNED_BEFORE.size === 0 || !scannable(window)) {
		return false;
	}
	const page = pageOf(window.navigation?.currentEntry);
	return (
		page !== undefined &&
		titlesOf(window)[page] === undefined &&
		SCANNED_BEFORE.has(keyOf(document, window))
	);
});

/** The axe scan of this state, once one ran. */
const audit = extract(
	(state) =>
		read<Record<string, Audit>>(() => state.window.sessionStorage, AUDITS, {})[
			keyOf(state.document, state.window)
		] ?? null,
);

/** How far a page drawn on the design system reaches past the viewport's right edge, when it does. */
const sideways = extract((state) => {
	const { scrollWidth, clientWidth } = state.document.documentElement;
	return scrollWidth > clientWidth && designed(state.window.location.pathname)
		? { width: state.window.innerWidth, scrollWidth, clientWidth }
		: null;
});

type Box = Pick<DOMRect, "left" | "top" | "right" | "bottom">;

/** Whether some of `box`, drawn in `parent`, is where no scroll down or within a box brings it on screen. */
const outOfReach = (box: Box, parent: Element, window: Window) => {
	const { body, documentElement } = window.document;
	let { left, top, right, bottom } = box;
	let position = "static";
	for (
		let at: Element | null = parent;
		at && at !== body && at !== documentElement && position !== "fixed";
		at = at.parentElement
	) {
		const style = window.getComputedStyle(at);
		// What is placed against an element further out scrolls with that one.
		if (position === "absolute" && style.position === "static") {
			continue;
		}
		position = style.position;
		const edge = at.getBoundingClientRect();
		const cut = (overflow: string) =>
			(overflow === "hidden" || overflow === "clip") &&
			style.textOverflow !== "ellipsis";
		if (
			(cut(style.overflowX) &&
				(left < edge.left - 1 || right > edge.right + 1)) ||
			(cut(style.overflowY) && (top < edge.top - 1 || bottom > edge.bottom + 1))
		) {
			return true;
		}
		// A box that scrolls shows all it holds within its own edges.
		if (style.overflowX !== "visible") {
			left = Math.max(left, edge.left);
			right = Math.min(right, edge.right);
		}
		if (style.overflowY !== "visible") {
			top = Math.max(top, edge.top);
			bottom = Math.min(bottom, edge.bottom);
		}
	}
	const [above, below] =
		position === "fixed"
			? [0, window.innerHeight]
			: [-window.scrollY, documentElement.scrollHeight - window.scrollY];
	// A menu that opens past the right edge scrolls the page sideways as it
	// takes the focus, so what moves with the page is measured where it was.
	const aside = position === "fixed" ? 0 : window.scrollX;
	return (
		left + aside < -1 ||
		right + aside > window.innerWidth + 1 ||
		top < above - 1 ||
		bottom > below + 1
	);
};

/** The first text, picture, or field of something open over the page that a reader cannot bring on screen. */
const offScreen = extract(({ document, window }) => {
	for (const opened of document.querySelectorAll(OPENED)) {
		if (
			opened.parentElement?.closest(OPENED) ||
			!opened.checkVisibility() ||
			opened
				.getAnimations({ subtree: true })
				.some(
					(animation) =>
						animation.playState === "running" &&
						animation.effect?.getTiming().iterations !==
							Number.POSITIVE_INFINITY,
				)
		) {
			continue;
		}
		const nodes = document.createTreeWalker(opened);
		for (let node = nodes.nextNode(); node; node = nodes.nextNode()) {
			const parent = node.parentElement;
			const drawn =
				node instanceof Element
					? node.matches("svg, img, input, select, textarea")
					: node.nodeValue?.trim();
			if (
				!(parent && drawn) ||
				parent.closest(".sr-only") ||
				!parent.checkVisibility({
					opacityProperty: true,
					visibilityProperty: true,
				})
			) {
				continue;
			}
			const range = document.createRange();
			range.selectNode(node);
			const { left, top, right, bottom } = range.getBoundingClientRect();
			if (
				right - left > 1 &&
				bottom - top > 1 &&
				outOfReach({ left, top, right, bottom }, parent, window)
			) {
				return {
					opened: opened.getAttribute("aria-label") ?? opened.className,
					part: (node.nodeValue ?? parent.textContent ?? "")
						.trim()
						.slice(0, 60),
					left,
					top,
					right,
					bottom,
				};
			}
		}
	}
	return null;
});

/** The first text or name on the page that holds a raw value, or in the docs a template. */
const broken = extract(({ document, window }) => {
	const { pathname } = window.location;
	if (!designed(pathname)) {
		return null;
	}
	const docs = DOCS.has(pathname);
	const wrong = docs ? UNFILLED : RAW;
	const found = (text: string | null, at: Element | null) =>
		text !== null &&
		wrong.test(text) &&
		!at?.closest(`script, style${docs ? `, ${QUOTED}` : ""}`);
	if (found(document.title, null)) {
		return document.title;
	}
	const texts = document.createTreeWalker(document, NodeFilter.SHOW_TEXT);
	for (let node = texts.nextNode(); node; node = texts.nextNode()) {
		if (found(node.nodeValue, node.parentElement)) {
			return node.nodeValue;
		}
	}
	const named = ["aria-label", "title", "placeholder", "alt"];
	for (const element of document.querySelectorAll(
		named.map((name) => `[${name}]`).join(),
	)) {
		for (const name of named) {
			const value = element.getAttribute(name);
			if (found(value, element)) {
				return `${name}: ${value}`;
			}
		}
	}
	return null;
});

/** A visit whose arrival is not yet counted. */
const arriving = extract((state) =>
	read<Arriving | null>(() => state.window.sessionStorage, ARRIVING, null),
);

/** Each route visited at each layout, as `<layout> <route index>`: at a scanned width, once its arrival was scanned, and reloaded if the route asks for it. */
const visited = extract((state) =>
	read<string[]>(() => state.window.sessionStorage, VISITED, []),
);

/** Where Back and Forward lead within this document, each with the title its page settled on, once noted. */
const neighbours = extract((state) => {
	const { navigation } = state.window;
	let entries: NavigationHistoryEntry[] = [];
	let index = -1;
	try {
		entries = navigation?.entries() ?? [];
		index = navigation?.currentEntry?.index ?? -1;
	} catch {
		// A document of an opaque origin keeps no history it shows.
	}
	const titles = titlesOf(state.window);
	const neighbour = (offset: number) => {
		const entry = entries[index + offset];
		const title = titles[pageOf(entry) ?? ""];
		return entry?.sameDocument && entry.url && title !== undefined
			? { url: entry.url, title }
			: null;
	};
	return { back: neighbour(-1), forward: neighbour(1) };
});

/** The latest return through history, and whether the page came back. */
const historyCheck = extract((state) =>
	read<HistoryCheck | null>(() => state.window.sessionStorage, HISTORY, null),
);

/** The latest reload, and whether the page came back as it was. */
const reloadCheck = extract((state) =>
	read<ReloadCheck | null>(() => state.window.sessionStorage, RELOAD, null),
);

/** The visit just scanned that counts once its page is reloaded, as `visited` names it. */
const reloadDue = extract((state) =>
	read<string | null>(() => state.window.sessionStorage, RELOAD_DUE, null),
);

/** The routes not yet visited at `at`. */
const unvisited = (at: Layout) =>
	routes.flatMap((_route, index) =>
		visited.current.includes(`${at} ${index}`) ? [] : [index],
	);

// Properties

/**
 * `property`, checked on every state until a run that covers the routes has
 * covered them all and has no scan left to make: a page that drew something
 * while axe read it is scanned again, and only that scan is checked. Bombadil
 * ends a run once every property is settled, and one that must always hold
 * never settles.
 */
const checked = (property: Formula): Formula => {
	if (!(property instanceof Always)) {
		throw new Error(`Not a property that always holds: ${property}`);
	}
	const { subformula } = property;
	const held = (): Formula =>
		subformula.and(
			() =>
				(pass === "cover" &&
					!unscanned.current &&
					VISITED_FIRST.every((at) => unvisited(at).length === 0)) ||
				next(held),
		);
	return held();
};

export const noConsoleErrors = checked(defaults.noConsoleErrors);
export const noHttpErrorCodes = checked(defaults.noHttpErrorCodes);
export const noUncaughtExceptions = checked(defaults.noUncaughtExceptions);
export const noUnhandledPromiseRejections = checked(
	defaults.noUnhandledPromiseRejections,
);

/** Kills a page or a state of one that axe, or a control named apart from its text, fails in either theme. */
export const axeFindsNothing = checked(
	always(() => (audit.current?.violations.length ?? 0) === 0),
);

/** Kills a page drawn on the design system that scrolls sideways at any width. */
export const noSidewaysScroll = checked(
	always(() => sideways.current === null),
);

/** Kills a dialog, a menu, or a popover with a part past the edge of the screen that no scroll brings back, or only one sideways. */
export const whatOpensFits = checked(always(() => offScreen.current === null));

/** Kills `undefined`, `NaN`, and the like where a value belongs, and in the docs a template left as it is. */
export const noBrokenValues = checked(always(() => broken.current === null));

/** Kills Back or Forward that changes the location but leaves the page another entry drew. */
export const historyRestoresPages = checked(
	always(() => historyCheck.current?.ok ?? true),
);

/** Kills a plot or filter the location does not keep, so a reload shows something else. */
export const reloadKeepsState = checked(
	always(() => reloadCheck.current?.ok ?? true),
);

// Custom actions

const scan = registerCustomAction("scan", async (document, window) => {
	await drawTiles(document, window);
	await quiet(document);
	noteTitle(document, window);
	const key = keyOf(document, window);
	const scope = window as Window & { axe?: typeof import("axe-core") };
	if (!scope.axe) {
		const script = document.createElement("script");
		script.textContent = AXE;
		document.head.append(script);
		script.remove();
	}
	const axe = scope.axe;
	if (!axe) {
		throw new Error("axe did not load");
	}
	const html = document.documentElement;
	const theme = html.getAttribute("data-theme");
	const violations: string[] = [];
	// A pulse that never ends is off while axe reads, as it is with motion reduced.
	const endless = document
		.getAnimations()
		.filter(
			(animation) =>
				animation.playState === "running" &&
				animation.effect?.getTiming().iterations === Number.POSITIVE_INFINITY,
		);
	for (const animation of endless) {
		animation.cancel();
	}
	// The pointer rests where the last click left it, and no script can move
	// it: the contrast of the control it hovers is the hover's, which this scan
	// leaves out, as the end-to-end suite moves the pointer away before a scan.
	const hovered = [...document.querySelectorAll(":hover")]
		.at(-1)
		?.closest("a, button, [role=button], [role=link]");
	const reported = (violation: AxeResult) => ({
		...violation,
		nodes: violation.nodes.filter((node) => {
			const target = String(node.target[0]);
			const known = KNOWN.some(
				([rule, within]) =>
					rule === violation.id &&
					document.querySelector(target)?.closest(within) != null,
			);
			const underPointer =
				violation.id === "color-contrast" &&
				hovered?.contains(document.querySelector(target)) === true;
			return !(known || underPointer);
		}),
	});
	try {
		for (const shown of ["dark", "light"]) {
			html.setAttribute("data-theme", shown);
			await stillAnimations(document);
			const result = await axe.run(document, AXE_OPTIONS);
			violations.push(
				...[
					...result.violations
						.map(reported)
						.filter((violation) => violation.nodes.length > 0)
						.map(
							(violation) =>
								`${violation.id}: ${violation.nodes.map((node) => node.target.join(" ")).join(", ")}`,
						),
					...misnamed().filter(
						(found) => !KNOWN_NAMES.some((name) => name.test(found)),
					),
				].map((found) => `${window.innerWidth} ${shown} ${found}`),
			);
		}
	} finally {
		if (theme === null) {
			html.removeAttribute("data-theme");
		} else {
			html.setAttribute("data-theme", theme);
		}
		for (const animation of endless) {
			animation.play();
		}
	}
	const scans = read<Record<string, number>>(
		() => window.sessionStorage,
		SCANS,
		{},
	);
	const location = locationOf(window);
	scans[location] = (scans[location] ?? 0) + 1;
	window.sessionStorage.setItem(SCANS, JSON.stringify(scans));
	const counting = read<Arriving | null>(
		() => window.sessionStorage,
		COUNTING,
		null,
	);
	window.sessionStorage.removeItem(COUNTING);
	const drawn = counting ? marked(document, counting.marker) : false;
	const audits = read<Record<string, Audit>>(
		() => window.sessionStorage,
		AUDITS,
		{},
	);
	audits[key] = {
		key,
		location: `${window.location.pathname}${window.location.search}`,
		width: window.innerWidth,
		shown: {
			named: [
				...new Set(
					[
						...document.querySelectorAll(
							"main [role=region][aria-label], main table[aria-label], main figure[aria-label], main [role=figure][aria-label]",
						),
					].map((element) => element.getAttribute("aria-label") ?? ""),
				),
			].slice(0, 24),
			open: document.querySelectorAll('main [aria-expanded="true"]').length,
		},
		...(counting ? { marker: { ...counting.marker, drawn } } : {}),
		violations,
	};
	window.sessionStorage.setItem(AUDITS, JSON.stringify(audits));
	// The visit counts where its state shows: at the route's own path, unless
	// its presses lead on, and with its marker drawn.
	if (
		counting?.at.startsWith(`${layoutOf(window.innerWidth)} `) &&
		(counting.follow.length > 0 ||
			samePath(window.location.pathname, counting.path)) &&
		drawn
	) {
		if (counting.reload) {
			window.sessionStorage.setItem(RELOAD_DUE, JSON.stringify(counting.at));
		} else {
			count(window, counting.at);
		}
	}
});

/** Notes the title of a settled page, which a return to its history entry must bring back. */
const noteTitle = (document: Document, window: Window) => {
	const page = pageOf(window.navigation?.currentEntry);
	if (page && !elsewhere(document, window)) {
		window.sessionStorage.setItem(
			TITLES,
			JSON.stringify({ ...titlesOf(window), [page]: document.title }),
		);
	}
};

/** What a scan does for history, on a page that needs no scan. */
const settle = registerCustomAction("settle", async (document, window) => {
	await quiet(document);
	noteTitle(document, window);
});

/** Whether `document` draws `marker`. */
const marked = (document: Document, { selector, text }: Marker) =>
	[...document.querySelectorAll(selector)].some(
		(element) =>
			text === undefined ||
			(element.textContent ?? "").replace(/\s+/g, " ").trim() === text,
	);

/** Whether two paths are the same, a trailing slash aside. */
const samePath = (path: string, other: string) =>
	path.replace(/\/$/, "") === other.replace(/\/$/, "");

/**
 * Resolves once no request is in flight, nothing says it is busy, and the
 * page has not changed for a moment: a page that has drawn what it read.
 */
const quiet = async (document: Document) => {
	const deadline = performance.now() + SETTLE_MS;
	while (
		(((globalThis as Counted)[IN_FLIGHT] ?? 0) > 0 ||
			document.querySelector(
				'main[aria-busy="true"], main [aria-busy="true"]',
			) !== null) &&
		performance.now() < deadline
	) {
		await new Promise((resolve) => setTimeout(resolve, 50));
	}
	await unchanged(document);
};

/** Resolves once the page has not changed for a moment. */
const unchanged = (document: Document) =>
	new Promise<void>((resolve) => {
		let timer = setTimeout(done, QUIET_MS);
		const observer = new MutationObserver(() => {
			clearTimeout(timer);
			timer = setTimeout(done, QUIET_MS);
		});
		const deadline = setTimeout(done, SETTLE_MS);
		function done() {
			observer.disconnect();
			clearTimeout(timer);
			clearTimeout(deadline);
			resolve();
		}
		observer.observe(document, {
			subtree: true,
			childList: true,
			attributes: true,
			characterData: true,
		});
	});

/** Brings each plot tile on screen in turn, as a plot draws only once it is seen, then scrolls back. */
const drawTiles = async (document: Document, window: Window) => {
	const tiles = [...document.querySelectorAll(".plots-tile")];
	if (tiles.length === 0) {
		return;
	}
	const { scrollX, scrollY } = window;
	for (const tile of tiles) {
		tile.scrollIntoView({ block: "center" });
		await quiet(document);
	}
	window.scrollTo(scrollX, scrollY);
};

/** Resolves once no animation with an end runs, as a control easing between two states shows a contrast it never has at rest. */
const stillAnimations = async (document: Document) => {
	const deadline = performance.now() + SETTLE_MS;
	while (
		performance.now() < deadline &&
		document
			.getAnimations()
			.some(
				(animation) =>
					animation.playState === "running" &&
					animation.timeline instanceof DocumentTimeline,
			)
	) {
		await new Promise((resolve) => setTimeout(resolve, 50));
	}
};

const visit = registerCustomAction(
	"visit",
	async (_document, window, index: number) => {
		const route = routes[index];
		if (!route) {
			throw new Error(`No route ${index}`);
		}
		if (reader && window.localStorage.getItem(reader.key) === null) {
			window.localStorage.setItem(reader.key, reader.value);
		}
		let path = route.path;
		if (route.lookup) {
			let uuid: string | undefined;
			for (const lookup of route.lookup) {
				const response = await window.fetch(lookup);
				const [first] = (await response.json()) as { uuid: string }[];
				uuid = first?.uuid;
				if (uuid) {
					break;
				}
			}
			if (!uuid) {
				throw new Error(`${route.lookup.join(", ")} list nothing`);
			}
			path = path.replace("{uuid}", uuid);
		}
		window.sessionStorage.removeItem(COUNTING);
		const arriving: Arriving = {
			at: `${layoutOf(window.innerWidth)} ${index}`,
			path: new URL(path, window.location.href).pathname,
			follow: route.follow ?? [],
			marker: route.marker,
			reload: route.reload ?? false,
		};
		window.sessionStorage.setItem(ARRIVING, JSON.stringify(arriving));
		window.location.assign(path);
	},
);

/**
 * Counts a visit once its page is the one shown and what the route names is
 * pressed, and at a scanned width once the scan that follows ran: a click that
 * lands first takes the visit's place, and the route waits for another.
 */
const arrive = registerCustomAction("arrive", async (document, window) => {
	const arriving = read<Arriving | null>(
		() => window.sessionStorage,
		ARRIVING,
		null,
	);
	window.sessionStorage.removeItem(ARRIVING);
	if (!arriving || !samePath(window.location.pathname, arriving.path)) {
		return;
	}
	for (const name of arriving.follow) {
		const control = await named(document, name);
		if (!control) {
			return;
		}
		control.click();
	}
	if (pass === "cover") {
		window.sessionStorage.setItem(COUNTING, JSON.stringify(arriving));
	} else {
		count(window, arriving.at);
	}
});

/** Counts the route at the layout `at` names as visited. */
const count = (window: Window, at: string) => {
	const seen = read<string[]>(() => window.sessionStorage, VISITED, []);
	if (!seen.includes(at)) {
		window.sessionStorage.setItem(VISITED, JSON.stringify([...seen, at]));
	}
};

/** The link or button on screen named `name`, else the one whose name has it, once the page draws one: in the page, or among a docs page's actions beside it. */
const named = async (document: Document, name: string) => {
	const deadline = performance.now() + SETTLE_MS;
	while (performance.now() < deadline) {
		const controls = [
			...document.querySelectorAll<HTMLElement>(
				"main a, main button, .dz-acts button",
			),
		]
			.filter((element) => element.checkVisibility())
			.map((element) => ({
				element,
				name: (element.getAttribute("aria-label") ?? element.textContent ?? "")
					.replace(/\s+/g, " ")
					.trim(),
			}));
		// A control of exactly that name, else the one control whose name holds it.
		const holding = controls.filter((control) => control.name.includes(name));
		const control =
			controls.find((control) => control.name === name) ??
			(holding.length === 1 ? holding[0] : undefined);
		if (control) {
			return control.element;
		}
		await new Promise((resolve) => setTimeout(resolve, 50));
	}
	return undefined;
};

/**
 * Notes the page a return through history must bring back, then goes back
 * or forward. Bombadil moves on once the location changes, so the check
 * itself waits for `compareHistory`.
 */
const travel = registerCustomAction(
	"travel",
	async (
		_document,
		window,
		action: "Back" | "Forward",
		url: string,
		title: string,
	) => {
		const check: HistoryCheck = {
			action,
			url,
			expected: title,
			shown: null,
			ok: null,
		};
		window.sessionStorage.setItem(HISTORY, JSON.stringify(check));
		if (action === "Back") {
			window.history.back();
		} else {
			window.history.forward();
		}
	},
);

/**
 * What a title says of the page drawn, without the site it ends with, and
 * without the project before that: a rename of the project in Settings changes
 * every page's title. The pages of an account and the docs name no project.
 */
const drawn = (title: string) => {
	const parts = title.split(" | ");
	return parts.slice(0, parts.length > 2 ? -2 : -1).join(" | ");
};

/** After a return through history, records whether the page settled on the title it settled on before. */
const compareHistory = registerCustomAction(
	"compareHistory",
	async (document, window) => {
		const check = read<HistoryCheck | null>(
			() => window.sessionStorage,
			HISTORY,
			null,
		);
		if (!check) {
			return;
		}
		const deadline = performance.now() + SETTLE_MS;
		while (window.location.href !== check.url && performance.now() < deadline) {
			await new Promise((resolve) => setTimeout(resolve, 50));
		}
		// A click that landed first took the entry away, so the browser went nowhere to check.
		if (window.location.href !== check.url) {
			window.sessionStorage.removeItem(HISTORY);
			return;
		}
		await quiet(document);
		window.sessionStorage.setItem(
			HISTORY,
			JSON.stringify({
				...check,
				shown: document.title,
				ok: drawn(document.title) === drawn(check.expected),
			}),
		);
	},
);

/** Brings the page's profile on screen, and says whether it has one. */
const showProfile = (document: Document) => {
	const profile = document.querySelector("#profile");
	profile?.scrollIntoView({ behavior: "instant" });
	return profile !== null;
};

/** Notes what the page shows once settled, then reloads it, unless it is not the address's page. */
const reloadPage = registerCustomAction(
	"reloadPage",
	async (document, window) => {
		await quiet(document);
		// A profile draws once its reader comes near it, and stays drawn after they
		// leave, so only a place near it brings its view back.
		if (showProfile(document)) {
			await quiet(document);
		}
		if (elsewhere(document, window)) {
			return;
		}
		const check: ReloadCheck = {
			scroll: window.scrollY,
			before: signatureOf(document, window),
			after: null,
			ok: null,
		};
		window.sessionStorage.setItem(RELOAD, JSON.stringify(check));
		window.location.reload();
	},
);

/** After a reload, records whether the page came back as it was. */
const compareReload = registerCustomAction(
	"compareReload",
	async (document, window) => {
		const check = read<ReloadCheck | null>(
			() => window.sessionStorage,
			RELOAD,
			null,
		);
		if (!check) {
			return;
		}
		// A plot draws once it is on screen, a reload may start at the top, and the
		// page may still be too short for the place it was at. More lines that load
		// push a report's profile down, so a page goes back to the profile itself.
		const goBack = () => {
			if (!showProfile(document)) {
				window.scrollTo({ top: check.scroll, behavior: "instant" });
			}
		};
		goBack();
		const deadline = performance.now() + SETTLE_MS;
		let after = signatureOf(document, window);
		while (after !== check.before && performance.now() < deadline) {
			await new Promise((resolve) => setTimeout(resolve, 50));
			goBack();
			after = signatureOf(document, window);
		}
		window.sessionStorage.setItem(
			RELOAD,
			JSON.stringify({ ...check, after, ok: after === check.before }),
		);
		const due = read<string | null>(
			() => window.sessionStorage,
			RELOAD_DUE,
			null,
		);
		if (due) {
			window.sessionStorage.removeItem(RELOAD_DUE);
			count(window, due);
		}
	},
);

// Actions

/**
 * Moves the pointer onto a row of a table, as a reader heading for it does,
 * which brings out the row's links: no action moves the pointer alone, so a
 * scroll from the middle of the screen brings the row under it there.
 */
const approach = actions(() =>
	rows.current.map(({ origin, distance }) =>
		distance < 0
			? { ScrollUp: { origin, distance: -distance } }
			: { ScrollDown: { origin, distance: Math.max(distance, 1) } },
	),
);

/** Opens what a row or a card folds away, as a reader does for its detail. */
const unfold = actions(() =>
	folded.current.map((target) => ({ Click: target })),
);

/**
 * Clicks anywhere but on Sign out, which would end the reader's session for
 * the rest of the run, or on the Locked and Admin switches of the reader's own
 * Profile: a click lands on whatever is drawn at its point, so no click lands
 * where Sign out is.
 */
const staySignedIn = clicks.filter((action) => {
	if (typeof action !== "object" || !("Click" in action)) {
		return true;
	}
	const { accessibleName, textContent } = action.Click.fingerprint;
	const { x, y } = action.Click.point;
	const name = `${accessibleName ?? ""} ${textContent ?? ""}`;
	return (
		!/sign out/i.test(name) &&
		!(ownProfile.current && /\b(locked|admin)\b/i.test(name)) &&
		!signOut.current.some(
			(box) =>
				typeof x === "number" &&
				typeof y === "number" &&
				x >= box.left &&
				x <= box.right &&
				y >= box.top &&
				y <= box.bottom,
		)
	);
});

const history = actions(() => {
	const { back, forward } = neighbours.current;
	return [
		...(back ? [travel("Back", back.url, back.title)] : []),
		...(forward ? [travel("Forward", forward.url, forward.title)] : []),
	];
});

const wander = weighted([
	[100, staySignedIn],
	[100, inputs],
	[50, scroll],
	[30, approach],
	[30, unfold],
	[30, history],
	[
		10,
		actions(() =>
			reloadable.current && !astray.current ? [reloadPage()] : [],
		),
	],
]);

const resize = (at: Layout): ActionTemplate => ({ SetViewport: LAYOUTS[at] });

/**
 * A page outside the console is left at once; a visit's arrival, a return
 * through history, or a reload is checked before anything else happens; and
 * every state is scanned once, by this run or the one before it, and a route
 * that asks for it reloaded after its scan, again if Bombadil gave up on the
 * reload before it began. While a route is not yet visited at each width the run
 * visits first, only visits come next, so a slow machine spends its time on
 * those and not on wandering.
 */
export const exploration = actions(() => {
	if (outside.current) {
		return ["Back"];
	}
	if (arriving.current) {
		return [arrive()];
	}
	if (historyCheck.current?.ok === null) {
		return [compareHistory()];
	}
	if (reloadCheck.current?.ok === null) {
		return [compareReload()];
	}
	if (unscanned.current) {
		return [scan()];
	}
	if (reloadDue.current) {
		return [reloadPage()];
	}
	if (untitled.current) {
		return [settle()];
	}
	const left = VISITED_FIRST.filter((at) => unvisited(at).length > 0);
	if (left.includes(layout.current)) {
		return unvisited(layout.current).map((index) => visit(index));
	}
	if (left.length > 0) {
		return left.map(resize);
	}
	return weighted([
		[20, wander],
		[1, actions(() => routes.map((_route, index) => visit(index)))],
		[1, actions(() => (Object.keys(LAYOUTS) as Layout[]).map(resize))],
	]).generate();
});
