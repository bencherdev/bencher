// Where a page's Markdown twin is. Plain JavaScript, shared by the build's
// integration and the page actions that link to the twin.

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
