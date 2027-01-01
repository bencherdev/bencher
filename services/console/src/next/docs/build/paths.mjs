// Where a page's Markdown twin is. Plain JavaScript, shared by the build's
// integration and the page actions that link to the twin.

/**
 * Whether a page has a twin and translations: a docs or learn page, in any
 * locale.
 *
 * @param {string} path
 */
export const hasTwin = (path) =>
	/^\/(?:[a-z]{2}\/)?(?:docs|learn)(?:\/|$)/.test(path);

/** A page's twin, beside it: `/docs/x/` is `/docs/x.md`. @param {string} path */
export const twinPath = (path) => `${path.replace(/\/$/, "")}.md`;

/**
 * The files a page's twin is written to, under the client build: beside the
 * page, and as its folder's `index.md`.
 *
 * @param {string} path
 */
export const twinFiles = (path) => [
	twinPath(path).slice(1),
	`${path.slice(1)}index.md`,
];

/**
 * The canonical link of a twin, from either path it is served at: its page on
 * the site, which a search engine ranks in the twin's place. Undefined for
 * any other path, such as a skill's file under `/.well-known/`.
 *
 * @param {string} path
 * @param {string} site
 */
export const canonicalLink = (path, site) => {
	const [, page] = /^(\/[^.].*?)(?:\/index)?\.md$/.exec(path) ?? [];
	return page ? `<${site}${page}/>; rel="canonical"` : undefined;
};
