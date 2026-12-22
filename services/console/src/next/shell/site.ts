/** The public bar's site links, in the order it draws them. */
export const SITE = [
	{ site: "docs", label: "Docs", href: "/docs/" },
	{ site: "explore", label: "Explore", href: "/explore/" },
	{ site: "pricing", label: "Pricing", href: "/pricing/" },
] as const;

export type Site = (typeof SITE)[number]["site"];

export const isSite = (value: string | undefined): value is Site =>
	SITE.some(({ site }) => site === value);

/** The site link a public page sits under; a docs page in any locale is under Docs. */
export const siteOf = (path: string): Site | undefined => {
	if (/^\/(?:[a-z]{2}\/)?docs(?:\/|$)/.test(path)) {
		return "docs";
	}
	const [first] = path.split("/").filter(Boolean);
	return first === "explore" || first === "pricing" ? first : undefined;
};
