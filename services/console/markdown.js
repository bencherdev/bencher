// Markdown pipeline helpers for `astro.config.mjs`.
// This file is plain ESM so the config can import it directly, with no build step.
import { fileURLToPath } from "node:url";
import { defineHastPlugin } from "satteri";

/** The component that draws a label in the page's locale, which each MDX file imports. */
const LABEL = "__DocsLabel";
const LABEL_SOURCE = fileURLToPath(
	new URL("./src/next/docs/DocsLabel.astro", import.meta.url),
);

// A Markdown file cannot import it, so its labels are English.
const ENGLISH = {
	anchor: () => ({ type: "text", value: "Link to this section" }),
	copy: () =>
		element("span", { className: ["dz-copy-label"], dataCopied: "Copied" }, [
			{ type: "text", value: "Copy" },
		]),
};

/** A label in the page's locale in MDX, or in English in plain Markdown, as `DocsLabel.astro` draws it. */
export const docsLabel = (ctx, name) =>
	ctx.sourceFormat === "mdx"
		? {
				type: "mdxJsxTextElement",
				name: LABEL,
				attributes: [{ type: "mdxJsxAttribute", name: "name", value: name }],
				children: [],
			}
		: ENGLISH[name]();

/** Import the label component into an MDX file, once for every plugin that draws a label. */
const importLabel = (root, ctx) => {
	if (
		ctx.sourceFormat === "mdx" &&
		!root.children.some(
			(child) => child.type === "mdxjsEsm" && child.value.includes(LABEL),
		)
	) {
		ctx.prependChild(root, {
			type: "mdxjsEsm",
			value: `import ${LABEL} from ${JSON.stringify(LABEL_SOURCE)};`,
		});
	}
};

const HEADINGS = ["h1", "h2", "h3", "h4", "h5", "h6"];

/** The link glyph, as `src/next/docs/Glyph.astro` draws it. */
const LINK_GLYPH = () => ({
	type: "element",
	tagName: "svg",
	properties: {
		className: ["ui-icon"],
		viewBox: "0 0 24 24",
		width: "1em",
		height: "1em",
		fill: "none",
		stroke: "currentColor",
		strokeWidth: "2",
		strokeLinecap: "round",
		strokeLinejoin: "round",
		ariaHidden: "true",
	},
	children: [
		{
			type: "element",
			tagName: "path",
			properties: {
				d: "M10 14a4 4 0 0 0 5.7 0l3-3a4 4 0 0 0-5.7-5.7l-1 1M14 10a4 4 0 0 0-5.7 0l-3 3a4 4 0 0 0 5.7 5.7l1-1",
			},
			children: [],
		},
	],
});

/**
 * A changelog release's heading keeps its version alone as its `id`, such as
 * `v0621` for `v0.6.21 (2026-12-18)`, so its date is not part of its link.
 * It goes before `satteriHeadingIdsPlugin()`, which keeps an `id` it finds.
 */
export const releaseIds = () =>
	defineHastPlugin({
		name: "release-ids",
		element: {
			filter: ["h2"],
			visit(node, ctx) {
				const [, version] =
					/^(v?\d+\.\d+\.\d+) \(\d{4}-\d{2}-\d{2}\)$/.exec(
						ctx.textContent(node).trim(),
					) ?? [];
				if (version) {
					ctx.setProperty(node, "id", version.replaceAll(".", ""));
				}
			},
		},
	});

// Append a self link to every heading, keyed off the `id` that
// `satteriHeadingIdsPlugin()` has already assigned: the docs' link glyph,
// drawn on the text's color.
export const headingAutolink = () =>
	defineHastPlugin({
		name: "heading-autolink",
		before: importLabel,
		element: {
			filter: HEADINGS,
			visit(node, ctx) {
				const id = node.properties?.id;
				if (typeof id !== "string" || id.length === 0) {
					return;
				}
				ctx.appendChild(node, {
					type: "element",
					tagName: "a",
					properties: {
						className: ["anchor"],
						href: `#${id}`,
					},
					children: [
						LINK_GLYPH(),
						{
							type: "element",
							tagName: "span",
							properties: { className: ["sr-only"] },
							children: [docsLabel(ctx, "anchor")],
						},
					],
				});
			},
		},
	});

const LOCALES = ["de", "en", "es", "fr", "ja", "ko", "pt", "ru", "zh"];

/** A page's locale, from the directory its source is in; a chunk shared by every locale reads as English. */
export const localeOfFile = (fileURL) =>
	LOCALES.find((lang) => fileURL?.pathname?.includes(`/${lang}/`)) ?? "en";

/** The Keep Going closer's label where its link has none of its own. */
const KEEP_GOING = {
	de: "Weiter",
	en: "Keep Going",
	es: "Continúa",
	fr: "Continuez",
	ja: "続ける",
	ko: "계속하기",
	pt: "Continue",
	ru: "Продолжайте",
	zh: "继续",
};

const RABBIT = "🐰";
const CONGRATS_END = "🎉";
const NEXT = "➡";
// A callout that warns opens with a word in capitals and a colon, such as
// `IMPORTANT:` or `DEPRECATED:`, or their translations.
const WARNING =
	/^\s*(?:[\p{Lu}][\p{Lu} -]{2,}|重要|非推奨|已弃用|弃用|중요|사용 중단)\s*[:：]/u;

const element = (tagName, properties, children = []) => ({
	type: "element",
	tagName,
	properties,
	children,
});

/** The Bencher logo, which a callout and Congrats carry in place of the 🐰. */
const logo = () =>
	element("img", {
		className: ["dz-bun"],
		src: "/favicon.svg",
		alt: "",
		width: "22",
		height: "22",
	});

/** The children with the leading 🐰 and the space after it dropped from the first text. */
const withoutRabbit = (children) => {
	let dropped = false;
	const drop = (node) => {
		if (dropped) {
			return node;
		}
		if (node.type === "text") {
			const at = node.value.indexOf(RABBIT);
			if (at === -1) {
				return node;
			}
			dropped = true;
			return {
				...node,
				value: node.value.slice(at + RABBIT.length).replace(/^\s+/, ""),
			};
		}
		return "children" in node
			? { ...node, children: node.children.map(drop) }
			: node;
	};
	return children.map(drop);
};

const textOf = (node) =>
	node.type === "text"
		? node.value
		: "children" in node
			? node.children.map(textOf).join("")
			: "";

/** Each text in `children` split where the sample project's slug is, the slug marked to be filled in. */
const markSamples = (children, sample) =>
	children.flatMap((child) => {
		if (child.type !== "text" || !child.value.includes(sample)) {
			return [child];
		}
		return child.value
			.split(sample)
			.flatMap((part, index) => [
				...(index === 0
					? []
					: [
							element("span", { dataSample: "project" }, [
								{ type: "text", value: sample },
							]),
						]),
				...(part ? [{ type: "text", value: part }] : []),
			]);
	});

/** A quote that opens with 🐰, as Markdown or as JSX: a callout with the logo, or Congrats. */
const callout = (node, ctx) => {
	const text = textOf(node).trim();
	if (!text.startsWith(RABBIT)) {
		return;
	}
	const paragraphs = node.children.filter((child) => child.type === "element");
	if (text.endsWith(CONGRATS_END) && paragraphs.length === 1) {
		ctx.replaceNode(
			node,
			element("p", { className: ["dz-congrats"] }, [
				logo(),
				element("span", {}, withoutRabbit(paragraphs[0].children)),
			]),
		);
		return;
	}
	const body = withoutRabbit(node.children);
	const warning = WARNING.test(text.slice(RABBIT.length));
	ctx.replaceNode(
		node,
		element(
			"div",
			{
				role: "note",
				className: ["dz-callout"],
				dataForm: warning ? "warning" : "tip",
			},
			[logo(), element("div", {}, body)],
		),
	);
};

/**
 * The docs' blocks from their Markdown: a code block in its frame with a copy
 * control, the 🐰 callouts as tips and warnings with the logo, Congrats, the
 * Keep Going card, and each table as a field table that scrolls on a phone.
 * The sample project's slug in inline code is marked to be filled in, as it
 * is in each code block.
 *
 * @param {{ sample: string }} options
 */
export const docsBlocks = ({ sample }) =>
	defineHastPlugin({
		name: "docs-blocks",
		before: importLabel,
		element: [
			{
				filter: ["pre"],
				visit(node, ctx) {
					const lang =
						node.properties?.dataLang ?? node.properties?.["data-lang"];
					if (lang === undefined) {
						return;
					}
					const title =
						node.properties?.dataTitle ?? node.properties?.["data-title"];
					ctx.replaceNode(
						node,
						element("div", { className: ["dz-code"] }, [
							element("div", { className: ["dz-code-head"] }, [
								...(title
									? [
											element("span", { className: ["dz-code-title"] }, [
												{ type: "text", value: title },
											]),
										]
									: []),
								element(
									"button",
									{ type: "button", className: ["dz-copy"], dataCopy: "" },
									[docsLabel(ctx, "copy")],
								),
							]),
							node,
						]),
					);
				},
			},
			{
				filter: ["code"],
				visit(node, ctx) {
					if (ctx.parent(node)?.tagName === "pre") {
						return;
					}
					if (textOf(node).includes(sample)) {
						ctx.setField(node, "children", markSamples(node.children, sample));
					}
				},
			},
			{
				filter: ["blockquote"],
				visit: (node, ctx) => callout(node, ctx),
			},
			{
				filter: ["table"],
				visit(node, ctx) {
					ctx.replaceNode(
						node,
						// Focusable, so a keyboard can scroll a table wider than its column.
						element(
							"div",
							{ className: ["ui-table-scroll", "dz-table"], tabIndex: "0" },
							[
								{
									...node,
									properties: { ...node.properties, className: ["ui-table"] },
								},
							],
						),
					);
				},
			},
		],
		mdxJsxFlowElement: [
			{
				filter: ["blockquote"],
				visit: (node, ctx) => callout(node, ctx),
			},
			{
				filter: ["h2"],
				visit(node, ctx) {
					const [link, ...rest] = node.children.filter(
						(child) => child.type !== "text" || child.value.trim(),
					);
					const href = link?.attributes?.find(
						(attribute) => attribute.name === "href",
					)?.value;
					const text = ctx.textContent(node).trim();
					if (
						rest.length > 0 ||
						link?.name !== "a" ||
						typeof href !== "string" ||
						!text.includes(NEXT)
					) {
						return;
					}
					const before = text.split(NEXT)[0].replace(/\s+/g, " ").trim();
					const colon = before.search(/[:：]/);
					const label =
						colon === -1
							? KEEP_GOING[localeOfFile(ctx.fileURL)]
							: before.slice(0, colon).trim();
					const title = colon === -1 ? before : before.slice(colon + 1).trim();
					// A page can end with 2 of them, so each names where it leads.
					ctx.replaceNode(
						node,
						element(
							"nav",
							{ className: ["dz-kg"], ariaLabel: `${label}: ${title}` },
							[
								element("a", { className: ["dz-kg-next"], href }, [
									element("span", { className: ["dz-kg-label"] }, [
										{ type: "text", value: label },
									]),
									element("span", { className: ["dz-kg-title"] }, [
										{ type: "text", value: title },
									]),
									element(
										"svg",
										{
											className: ["ui-icon"],
											viewBox: "0 0 24 24",
											fill: "none",
											stroke: "currentColor",
											strokeWidth: "2",
											strokeLinecap: "round",
											strokeLinejoin: "round",
											ariaHidden: "true",
										},
										[element("path", { d: "M9 6l6 6-6 6" })],
									),
								]),
							],
						),
					);
				},
			},
		],
	});
