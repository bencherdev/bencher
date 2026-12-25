// A built page's HTML as Markdown, for the search index's sections and for
// the page's Markdown twin. Plain JavaScript, since the build's integrations
// load it before anything compiles.

/**
 * @typedef {{ type: string, tagName?: string, value?: string, properties?: Record<string, unknown>, children?: HastNode[] }} HastNode
 * @typedef {{
 *   twin: boolean,
 *   link: (href: string) => string,
 *   diagram: (name: string) => string,
 *   unknown: (name: string) => void,
 *   adapters?: ReadonlyMap<string, string>,
 *   cell?: boolean,
 *   marked?: (anchor: string) => unknown,
 * }} Options
 */

const SKIP = new Set([
	"button",
	"svg",
	"script",
	"style",
	"template",
	"img",
	"input",
	"select",
	"astro-island",
	"nav",
]);
const BLOCKS = new Set([
	"p",
	"pre",
	"ul",
	"ol",
	"table",
	"blockquote",
	"details",
	"hr",
	"h1",
	"h2",
	"h3",
	"h4",
	"h5",
	"h6",
]);

/** The elements that run on in a line of text. */
const INLINE = new Set([
	"a",
	"abbr",
	"b",
	"br",
	"code",
	"del",
	"em",
	"i",
	"img",
	"kbd",
	"small",
	"span",
	"strong",
	"sub",
	"sup",
]);

/** A twin's blocks: search's, and the components that a twin writes as blocks. */
const TWIN_BLOCKS = new Set([...BLOCKS, "dl", "figure", "iframe", "section"]);

/** The docs' lists that a twin writes as blocks, though each may hold inline elements alone. */
const LISTS = ["dz-fields", "dz-harnesses", "dz-hindex"];

/**
 * The docs' own classes that a twin knows. A docs component draws with a
 * `dz-` class, so one missing here has no Markdown form, and the build stops
 * on it (`build/twins.mjs`) rather than write a twin that loses it.
 */
const KNOWN = new Set([
	"dz-prose",
	"dz-title",
	"dz-byline",
	"dz-chips",
	"dz-code",
	"dz-code-head",
	"dz-code-title",
	"dz-copy",
	"dz-copy-label",
	"dz-tablist",
	"dz-tab",
	"dz-callout",
	"dz-congrats",
	"dz-kg",
	"dz-kg-next",
	"dz-kg-label",
	"dz-kg-title",
	"dz-table",
	"dz-fields",
	"dz-field",
	"dz-field-head",
	"dz-field-type",
	"dz-field-req",
	"dz-flag",
	"dz-flagname",
	"dz-facts",
	"dz-errors",
	"dz-error",
	"dz-form",
	"dz-op",
	"dz-op-cols",
	"dz-op-main",
	"dz-op-side",
	"dz-op-path",
	"dz-op-cli",
	"dz-eyebrow",
	"dz-map",
	"dz-mapcard",
	"dz-mappage",
	"dz-harnesses",
	"dz-harness",
	"dz-harness-language",
	"dz-hindex",
	"dz-hcard",
	"dz-hfirst",
	"dz-first",
	"dz-plot",
	"dz-cta",
]);

/** What a twin leaves out: the logo, an author's picture or initials, and the reader's chosen harness. */
const CHROME = ["dz-bun", "dz-avatar", "dz-chosen"];

const RABBIT = "🐰";

/** @param {HastNode} node */
const classes = (node) => {
	const value = node.properties?.className;
	return Array.isArray(value) ? value.map(String) : [];
};

/** @param {HastNode} node @param {string} name */
const has = (node, name) => classes(node).includes(name);

/** Whether search leaves a node out. @param {HastNode} node */
const skippedInSearch = (node) =>
	node.type === "element" &&
	(SKIP.has(node.tagName ?? "") ||
		node.properties?.hidden !== undefined ||
		node.properties?.dataSearchSkip !== undefined ||
		classes(node).some((name) =>
			["anchor", "dz-code-head", "dz-kg"].includes(name),
		));

/**
 * Whether a twin leaves a node out: chrome, such as a control or a call to
 * action. Hidden content stays: another tab, another harness's command, or
 * what only Windows needs.
 *
 * @param {HastNode} node
 */
const skippedInTwin = (node) =>
	node.type === "element" &&
	(["button", "script", "style", "template", "input", "select"].includes(
		node.tagName ?? "",
	) ||
		node.tagName === "svg" ||
		(node.tagName === "nav" && !has(node, "dz-kg")) ||
		// What the errors page says when its filter matches nothing.
		node.properties?.dataFilterNone !== undefined ||
		// Search leaves out the docs' map, which only links to pages it indexes.
		(node.properties?.dataSearchSkip !== undefined && !has(node, "dz-map")) ||
		classes(node).some(
			(name) =>
				name === "anchor" || name === "sr-only" || CHROME.includes(name),
		));

/** Whether a node is left out of search, or out of a twin. @param {HastNode} node @param {Options} options */
export const skipped = (node, options) => {
	if (!options.twin) {
		return skippedInSearch(node);
	}
	if (skippedInTwin(node)) {
		return true;
	}
	for (const name of classes(node)) {
		if (name.startsWith("dz-") && !KNOWN.has(name)) {
			options.unknown(name);
		}
	}
	return false;
};

/** @param {HastNode} node @param {Options} options @returns {string} */
const text = (node, options) =>
	node.type === "text"
		? (node.value ?? "")
		: (node.type === "element" && !skipped(node, options)) ||
				node.type === "root"
			? (node.children ?? []).map((child) => text(child, options)).join("")
			: "";

/** A control's label: all of its text, though a twin leaves the control out. @param {HastNode} node @returns {string} */
export const label = (node) =>
	node.type === "text"
		? (node.value ?? "")
		: (node.children ?? []).map(label).join("");

/** @param {string} value */
const squash = (value) => value.replace(/⁠/g, "").replace(/\s+/g, " ");

/** Backticks longer than any run of them in the code, and at least so many. @param {string} code @param {number} least */
const ticks = (code, least) =>
	"`".repeat(
		Math.max(
			least,
			...[...code.matchAll(/`+/g)].map(([run]) => run.length + 1),
		),
	);

/** @param {string} code */
const fence = (code) => ticks(code, 3);

/** Inline code, with a space inside where a backtick starts or ends it. @param {string} code */
const codeSpan = (code) => {
	const marks = ticks(code, 1);
	const space = /^`|`$/.test(code) ? " " : "";
	return `${marks}${space}${code}${space}${marks}`;
};

/** @param {string} value */
const quoted = (value) => JSON.stringify(value);

/** The Markdown of an element's inline content. @param {HastNode[]} nodes @param {Options} options @returns {string} */
const inline = (nodes, options) =>
	nodes
		.map((node) => {
			if (node.type === "text") {
				return squash(node.value ?? "");
			}
			if (node.type !== "element" || skipped(node, options)) {
				return "";
			}
			const inner = () => inline(node.children ?? [], options);
			switch (node.tagName) {
				case "code": {
					const code = squash(text(node, options));
					if (!options.twin) {
						return `\`${code}\``;
					}
					// Markdown holds no link inside code, so a link that is all of it holds the code.
					const link = byTag(node, "a");
					const href = link?.properties?.href;
					return link &&
						typeof href === "string" &&
						squash(text(link, options)) === code
						? `[${codeSpan(code)}](${options.link(href)})`
						: codeSpan(code);
				}
				case "del":
					return options.twin ? `~~${inner().trim()}~~` : inner();
				case "strong":
				case "b":
					return `**${inner().trim()}**`;
				case "em":
				case "i":
					return `*${inner().trim()}*`;
				case "a": {
					const href = node.properties?.href;
					const label = inner().trim();
					if (typeof href !== "string" || !label) {
						return label;
					}
					if (!options.twin) {
						return href.startsWith("#") ? label : `[${label}](${href})`;
					}
					return `[${label}](${options.link(href)})`;
				}
				case "img": {
					const src = node.properties?.src;
					const alt = String(node.properties?.alt ?? "");
					return typeof src === "string" && alt
						? `![${alt}](${options.link(src)})`
						: "";
				}
				case "br":
					// A table's row holds its line breaks as HTML.
					return options.cell ? "<br>" : "\n";
				default:
					// A method's token reads apart from the name beside it.
					return options.twin && has(node, "ui-token")
						? `\`${squash(text(node, options)).trim()}\` `
						: inner();
			}
		})
		.join("");

/** Whether a node is a callout, which reads as a quote. @param {HastNode} node */
const note = (node) => node.properties?.role === "note";

/** Whether a node, or one inside it, is a block, which inline content cannot hold. @param {HastNode} node @param {Options} options @returns {boolean} */
const block = (node, options) =>
	node.type === "element" &&
	!skipped(node, options) &&
	(note(node) ||
		(options.twin ? TWIN_BLOCKS : BLOCKS).has(node.tagName ?? "") ||
		(options.twin && LISTS.some((name) => has(node, name))) ||
		(node.children ?? []).some((child) => block(child, options)));

/** @param {HastNode} node @param {(node: HastNode) => boolean} test @returns {HastNode | undefined} */
export const find = (node, test) => {
	if (test(node)) {
		return node;
	}
	for (const child of node.children ?? []) {
		const found = find(child, test);
		if (found) {
			return found;
		}
	}
	return undefined;
};

/** @param {HastNode} node @param {string} name */
const byClass = (node, name) =>
	find(node, (each) => each.type === "element" && has(each, name));

/** @param {HastNode} node @param {string} tag */
const byTag = (node, tag) =>
	find(node, (each) => each.type === "element" && each.tagName === tag);

/** A code block's fence, with its language and the file it names. @param {HastNode} pre @param {string} title @param {Options} options */
const codeBlock = (pre, title, options) => {
	const lang = String(
		pre.properties?.dataLang ?? pre.properties?.dataLanguage ?? "",
	);
	const code = text(pre, options).replace(/\n+$/, "");
	const marks = fence(code);
	const info = `${lang}${title ? ` title=${quoted(title)}` : ""}`;
	return `${marks}${info}\n${code}\n${marks}`;
};

/** Each blockquote line marked, with a 🐰 on the first. @param {string[]} parts @param {string} [mark] */
const quote = (parts, mark = "") =>
	parts
		.join("\n\n")
		.split("\n")
		.map((line, index) =>
			`> ${index === 0 && mark ? `${mark} ` : ""}${line}`.trimEnd(),
		)
		.join("\n");

/** A twin's form of a docs component, or undefined for plain HTML. @param {HastNode} node @param {Options} options @returns {string[] | undefined} */
const twinBlock = (node, options) => {
	const children = node.children ?? [];
	if (has(node, "dz-code")) {
		const head = byClass(node, "dz-code-head");
		const title = head ? byClass(head, "dz-code-title") : undefined;
		const tabs = node.properties?.dataTabs !== undefined;
		if (!tabs) {
			const pre = byTag(node, "pre");
			return pre
				? [codeBlock(pre, title ? text(title, options).trim() : "", options)]
				: [];
		}
		const labels = new Map(
			(head
				? collect(head, (each) => each.properties?.role === "tab")
				: []
			).map((tab) => [
				String(tab.properties?.ariaControls ?? ""),
				squash(label(tab)).trim(),
			]),
		);
		return children
			.filter((child) => child.properties?.role === "tabpanel")
			.flatMap((panel) => [
				`**${labels.get(String(panel.properties?.id ?? "")) ?? ""}**`,
				...blocks(panel.children ?? [], options),
			]);
	}
	if (has(node, "dz-callout")) {
		return [quote(blocks(children, options), RABBIT)];
	}
	if (has(node, "dz-congrats")) {
		return [quote([inline(children, options).trim()], RABBIT)];
	}
	if (has(node, "dz-kg")) {
		const link = byTag(node, "a");
		const label = link && byClass(link, "dz-kg-label");
		const title = link && byClass(link, "dz-kg-title");
		const href = link?.properties?.href;
		if (!(label && title && typeof href === "string")) {
			return [];
		}
		return [
			`## [${squash(text(label, options)).trim()}: ${squash(text(title, options)).trim()} ➡](${options.link(href)})`,
		];
	}
	// A call to action is for a person, but its link to a harness's page is not.
	if (has(node, "dz-cta")) {
		return collect(node, (each) => each.tagName === "a")
			.filter((link) => !String(link.properties?.href).startsWith("/auth/"))
			.map((link) => inline([link], options));
	}
	if (has(node, "dz-byline")) {
		return [
			children
				.filter((child) => child.type === "element")
				.map((child) => inline([child], options).trim())
				.filter(Boolean)
				.join(", "),
		];
	}
	if (has(node, "dz-chips")) {
		return [
			collect(node, (each) => has(each, "ui-token"))
				.map((token) => codeSpan(plain(token, options)))
				.join(", "),
		];
	}
	// The Harnesses index: each harness's page, with its adapter and its first threshold.
	if (has(node, "dz-hindex")) {
		const cards = children.filter((child) => child.type === "element");
		return [
			cards
				.map((card) => {
					const name = byTag(card, "b");
					const adapter = byTag(card, "code");
					const first = byClass(card, "dz-hfirst");
					const href = card.properties?.href;
					if (!(name && adapter && first && typeof href === "string")) {
						options.unknown("dz-hcard");
						return "";
					}
					return `- [${plain(name, options)}](${options.link(href)}) (${inline([adapter], options)}). ${inline([first], options).trim()}`;
				})
				.join("\n"),
		];
	}
	// A kind of error's codes: each code's page, its status and who raises it, and its cause.
	if (has(node, "dz-error")) {
		const [link, facts, cause] = children.filter(
			(child) => child.type === "element",
		);
		if (!(link?.tagName === "a" && facts && cause)) {
			options.unknown("dz-error");
			return [];
		}
		return [
			`${inline([link], options)} (${plain(facts, options)}): ${inline([cause], options).trim()}`,
		];
	}
	if (has(node, "dz-harnesses")) {
		return [
			children
				.filter((child) => has(child, "dz-harness"))
				.map((harness) => {
					const language = byClass(harness, "dz-harness-language");
					const choices = collect(
						harness,
						(each) => each.properties?.dataAdapterChoice !== undefined,
					).map(
						(choice) =>
							`${squash(label(choice)).trim()} (\`--adapter ${String(choice.properties?.dataAdapterChoice)}\`)`,
					);
					if (!language || choices.length === 0) {
						options.unknown("dz-harness");
						return "";
					}
					return `- ${plain(language, options)}: ${choices.join(", ")}`;
				})
				.join("\n"),
		];
	}
	if (node.tagName === "figure" && has(node, "mermaid-diagram")) {
		const name = String(node.properties?.dataDiagram ?? "");
		const source = name ? options.diagram(name).trim() : "";
		return source
			? [`${fence(source)}mermaid\n${source}\n${fence(source)}`]
			: [];
	}
	if (node.tagName === "iframe") {
		const src = node.properties?.src;
		const title = String(node.properties?.title ?? src ?? "");
		return typeof src === "string" ? [`[${title}](${options.link(src)})`] : [];
	}
	if (node.tagName === "details") {
		const summary = children.find(
			(child) => child.type === "element" && child.tagName === "summary",
		);
		return [
			[
				"<details>",
				`<summary>${summary ? summaryHtml(summary.children ?? []) : ""}</summary>`,
				"",
				...blocks(
					children.filter((child) => child !== summary),
					options,
				).flatMap((part) => [part, ""]),
				"</details>",
			].join("\n"),
		];
	}
	if (has(node, "dz-mapcard")) {
		const heading = children.find(
			(child) =>
				child.type === "element" && /^h[1-6]$/.test(child.tagName ?? ""),
		);
		return [
			...(heading ? blocks([heading], options) : []),
			collect(node, (each) => has(each, "dz-mappage"))
				.map((page) => `- ${inline([page], options).trim()}`)
				.join("\n"),
		].filter(Boolean);
	}
	// The page draws an operation's method and path beside its parameters. A
	// twin has one column, so they come first.
	if (has(node, "dz-op-cols")) {
		const path = byClass(node, "dz-op-path");
		if (!path) {
			options.unknown("dz-op-cols");
			return [];
		}
		return [
			...blocks([path], options),
			...children.flatMap((column) =>
				blocks(
					(column.children ?? []).filter((child) => child !== path),
					options,
				),
			),
		];
	}
	if (has(node, "dz-op-path")) {
		// The method and the path, then what else marks the operation, such as Deprecated.
		const [method, path, ...marks] = children
			.filter((child) => child.type === "element")
			.map((child) => plain(child, options));
		return [
			`${codeSpan(`${method} ${path}`)}${marks.length > 0 ? ` (${marks.join(", ")})` : ""}`,
		];
	}
	if (has(node, "dz-fields") && node.tagName !== "ul") {
		const fields = collect(node, (each) => has(each, "dz-field"));
		if (fields.length === 0) {
			options.unknown("dz-fields");
		}
		return [
			fields
				.map((field) => {
					const head = byClass(field, "dz-field-head");
					const parts = (head?.children ?? []).filter(
						(child) => child.type === "element",
					);
					// The name is code, or a link to the page of a command named in code.
					const name = parts.find((part) => byTag(part, "code"));
					if (!name) {
						options.unknown("dz-field");
						return "";
					}
					const marks = parts
						.filter((part) => part !== name)
						.map((part) => plain(part, options))
						.filter(Boolean);
					const lead = `${inline([name], options)}${anchorMark(head, options)}${marks.length > 0 ? ` (${marks.join(", ")})` : ""}`;
					const about = blocks(
						(field.children ?? []).filter((child) => child !== head),
						options,
					);
					// What a field holds starts on a line of its own where nothing describes the field.
					const [first, ...rest] = about;
					return listItem(
						"- ",
						first && !first.startsWith("<details>")
							? [`${lead}: ${first}`, ...rest]
							: [lead, ...about],
					);
				})
				.join("\n"),
		];
	}
	// One form of an object that takes several: its label, then its own fields.
	if (has(node, "dz-form")) {
		const label = byClass(node, "dz-eyebrow");
		if (!label) {
			options.unknown("dz-form");
			return [];
		}
		return [
			`**${plain(label, options)}**`,
			...blocks(
				children.filter((child) => child !== label),
				options,
			),
		];
	}
	// A flag's facts: each name with its value.
	if (has(node, "dz-facts")) {
		const cells = children.filter((child) => child.type === "element");
		return [
			cells
				.flatMap((cell, at) =>
					cell.tagName === "dt"
						? [
								`- ${plain(cell, options)}: ${inline(cells[at + 1]?.children ?? [], options).trim()}`,
							]
						: [],
				)
				.join("\n"),
		];
	}
	if (node.tagName === "astro-island") {
		return blocks(children, options);
	}
	// Each harness's own content, under the harness's name, as a tab's is
	// under its label; the default comes first, with no name.
	if (node.properties?.dataAdapterGroup !== undefined) {
		return children
			.filter((child) => child.type === "element")
			.flatMap((choice) => {
				const adapter = String(choice.properties?.dataAdapter ?? "");
				const body = blocks(choice.children ?? [], options);
				return adapter && body.length > 0
					? [`**${options.adapters?.get(adapter) ?? adapter}**`, ...body]
					: body;
			});
	}
	return undefined;
};

/** A summary's inline content as HTML, which a `<summary>` holds. @param {HastNode[]} nodes @returns {string} */
const summaryHtml = (nodes) =>
	nodes
		.map((node) => {
			if (node.type === "text") {
				return escapeHtml(squash(node.value ?? ""));
			}
			if (node.type !== "element") {
				return "";
			}
			const inner = summaryHtml(node.children ?? []);
			return ["code", "strong", "em", "b", "i"].includes(node.tagName ?? "")
				? `<${node.tagName}>${inner}</${node.tagName}>`
				: inner;
		})
		.join("")
		.trim();

/** @param {string} value */
const escapeHtml = (value) =>
	value.replace(/&/g, "&amp;").replace(/</g, "&lt;").replace(/>/g, "&gt;");

/** Every element under a node that passes a test. @param {HastNode} node @param {(node: HastNode) => boolean} test @returns {HastNode[]} */
const collect = (node, test) =>
	(node.children ?? []).flatMap((child) =>
		child.type !== "element"
			? []
			: test(child)
				? [child]
				: collect(child, test),
	);

/**
 * What goes before a later block in a list item: a list or a code block
 * starts on the next line, and any other block needs a blank line, or it
 * reads as more of the block before it.
 *
 * @param {string} part
 */
const itemBreak = (part) => (/^(?:- |\d+\. |```)/.test(part) ? "\n" : "\n\n");

/**
 * A list item: its marker, then its blocks, every line of every block under
 * the marker.
 *
 * @param {string} marker
 * @param {readonly string[]} parts
 */
const listItem = (marker, parts) => {
	const pad = " ".repeat(marker.length);
	return parts
		.map((part, at) => `${at > 0 ? itemBreak(part) : ""}${part}`)
		.join("")
		.split("\n")
		.map((line, at) =>
			at === 0 ? `${marker}${line}` : line ? `${pad}${line}` : line,
		)
		.join("\n");
};

/**
 * The Markdown of a run of block content; a run of inline content is one
 * paragraph.
 *
 * @param {HastNode[]} nodes
 * @param {Options} options
 * @returns {string[]}
 */
export const blocks = (nodes, options) => {
	if (!nodes.some((node) => block(node, options))) {
		const paragraph = inline(nodes, options).trim();
		return paragraph ? [paragraph] : [];
	}
	// Inline content beside a block, such as a list item's text before the list
	// inside it, is a paragraph of its own.
	/** @type {{ flows: boolean, nodes: HastNode[] }[]} */
	const runs = [];
	for (const node of nodes) {
		const flows =
			node.type === "text" ||
			(INLINE.has(node.tagName ?? "") && !block(node, options));
		const last = runs.at(-1);
		if (flows && last?.flows) {
			last.nodes.push(node);
		} else {
			runs.push({ flows, nodes: [node] });
		}
	}
	/** The ids of the empty elements since the last block: a heading's older anchors. @type {unknown[]} */
	let above = [];
	return runs.flatMap(({ flows, nodes: run }) => {
		if (flows) {
			const paragraph = inline(run, options).trim();
			above = paragraph
				? []
				: [...above, ...run.map((node) => node.properties?.id)];
			return paragraph ? [paragraph] : [];
		}
		const [node] = run;
		if (node?.type !== "element" || skipped(node, options)) {
			return [];
		}
		const kept = above;
		above = [];
		if (options.twin) {
			const form = twinBlock(node, options);
			if (form) {
				return form;
			}
		}
		const children = node.children ?? [];
		const tag = node.tagName ?? "";
		const heading = /^h([1-6])$/.exec(tag);
		if (heading) {
			return [
				`${"#".repeat(Number(heading[1]))} ${inline(children, options).trim()}${anchorMark(node, options, kept)}`,
			];
		}
		switch (note(node) ? "blockquote" : tag) {
			case "p":
				return [inline(children, options).trim()].filter(Boolean);
			case "pre":
				return [codeBlock(node, "", options)];
			case "ul":
			case "ol":
				return [
					children
						.filter(
							(child) =>
								child.type === "element" &&
								child.tagName === "li" &&
								!skipped(child, options),
						)
						.map((item, index) =>
							listItem(
								tag === "ol" ? `${index + 1}. ` : "- ",
								(options.twin && twinBlock(item, options)) ||
									blocks(item.children ?? [], options),
							),
						)
						.join("\n"),
				];
			case "blockquote":
				return [quote(blocks(children, options))];
			case "details": {
				const summary = children.find(
					(child) => child.type === "element" && child.tagName === "summary",
				);
				return [
					...(summary
						? [`**${inline(summary.children ?? [], options).trim()}**`]
						: []),
					...blocks(
						children.filter((child) => child !== summary),
						options,
					),
				];
			}
			case "table": {
				/** @type {string[][]} */
				const rows = [];
				const walk = (/** @type {HastNode} */ part) => {
					for (const child of part.children ?? []) {
						if (child.type !== "element") {
							continue;
						}
						if (child.tagName === "tr") {
							rows.push(
								(child.children ?? [])
									.filter((cell) => cell.type === "element")
									.map((cell) =>
										inline(cell.children ?? [], { ...options, cell: true })
											.trim()
											.replace(/\|/g, "\\|"),
									),
							);
						} else {
							walk(child);
						}
					}
				};
				walk(node);
				const [head = [], ...body] = rows;
				return [
					[
						`| ${head.join(" | ")} |`,
						`| ${head.map(() => "---").join(" | ")} |`,
						...body.map((row) => `| ${row.join(" | ")} |`),
					].join("\n"),
				];
			}
			case "hr":
				return ["---"];
			default:
				return BLOCKS.has(tag) ? [] : blocks(children, options);
		}
	});
};

/**
 * The marks a twin ends a section's heading or a flag's name with, `{#anchor}`,
 * by which an agent links it and the MCP server's `read_docs` finds it
 * (`plus/api_mcp/src/docs/markdown.rs`): its own anchor, then the older ones
 * that `kept` holds.
 *
 * @param {HastNode | undefined} node
 * @param {Options} options
 * @param {readonly unknown[]} [kept]
 */
const anchorMark = (node, options, kept = []) =>
	options.twin
		? [node?.properties?.id, ...kept]
				.filter((id) => typeof id === "string")
				.map((id) => {
					options.marked?.(id);
					return ` {#${id}}`;
				})
				.join("")
		: "";

/** The plain text of a node, as search reads a heading. @param {HastNode} node @param {Options} options */
export const plain = (node, options) => squash(text(node, options)).trim();

/** Search's options: links kept as they are, and no component of its own. @type {Options} */
export const SEARCH = {
	twin: false,
	link: (href) => href,
	diagram: () => "",
	unknown: () => {},
};
