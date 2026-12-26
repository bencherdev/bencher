import {
	BENCHER_CHAT_URL,
	BENCHER_GITHUB_URL,
	BENCHER_LINKEDIN_URL,
	BENCHER_REDDIT_URL,
} from "../../util/ext";

// What the site's footer links, on a classic page and on the design system.

export const COLUMNS = [
	{
		label: "Product",
		links: [
			{ href: "/docs/", text: "Docs" },
			{ href: "/pricing/", text: "Pricing" },
			{ href: "/download/", text: "Download" },
		],
	},
	{
		label: "Learn",
		links: [
			{ href: "/learn/", text: "Learn" },
			{ href: "/docs/api/", text: "API" },
			{ href: "/docs/start/bare-metal/", text: "Bare Metal" },
		],
	},
	{
		label: "Community",
		links: [
			{ href: "/explore/", text: "Explore" },
			{ href: "/play/", text: "Play" },
		],
	},
	{
		label: "Company",
		links: [
			{ href: "/help/", text: "Help" },
			{ href: "/brand/", text: "Brand" },
			{ href: "/legal/", text: "Legal" },
		],
	},
];

export const FINE_PRINT = [
	{ href: "/legal/terms-of-use/", text: "Terms" },
	{ href: "/legal/privacy/", text: "Privacy" },
	{ href: "/legal/license/", text: "License" },
	{ href: "/sitemap-index.xml", text: "Sitemap" },
];

export const SOCIALS = [
	{ href: BENCHER_GITHUB_URL, label: "GitHub", icon: "fa-github" },
	{ href: BENCHER_CHAT_URL, label: "Discord", icon: "fa-discord" },
	{ href: BENCHER_LINKEDIN_URL, label: "LinkedIn", icon: "fa-linkedin" },
	{ href: BENCHER_REDDIT_URL, label: "Reddit", icon: "fa-reddit-alien" },
] as const;

/** A brand's mark, by its name in Font Awesome. */
export type Mark = (typeof SOCIALS)[number]["icon"];
