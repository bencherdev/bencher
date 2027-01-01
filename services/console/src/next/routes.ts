import type { RouteDefinition, RoutePreloadFunc } from "@solidjs/router";
import { useQueryClient } from "@tanstack/solid-query";
import { type Component, lazy, useContext } from "solid-js";
import { type PageName, TABS, pageName } from "./paths";
import { ProjectContext } from "./project";

type Page = Component & { preload: () => Promise<unknown> };

const runsPage = () => import("./pages/Runs");
const organizationLayout = () => import("./organization/Layout");
/** An organization's page draws under its bar, which loads with it. */
const organizationPage = (page: () => Promise<{ default: Component }>) =>
	lazy(async () => (await Promise.all([organizationLayout(), page()]))[1]);
// Reading only the default export spares the bundler a namespace object.
const alertPage = () =>
	import("./pages/Alert").then(({ default: page }) => ({ default: page }));

/** Each page is its own chunk, loaded on first need or when a link to it is hovered. */
export const PAGES: Record<PageName, Page> = {
	// Reading only the default export spares the bundler a namespace object,
	// whose helper it would load from an unrelated chunk: Explore's chunk also
	// holds code its plot shares.
	Explore: lazy<Component>(() =>
		import("./pages/Explore").then(({ default: page }) => ({ default: page })),
	),
	// Every pinned plot draws, so the plot's code starts with the page's rather than a round after it.
	Plots: lazy(() => {
		import("./plot/Plot").catch(() => {});
		return import("./pages/Plots");
	}),
	Runs: lazy(runsPage),
	Setup: lazy(() => import("./pages/Setup")),
	// Reading only the default export spares the bundler a namespace object.
	Run: lazy<Component>(() =>
		import("./pages/Run").then(({ default: page }) => ({ default: page })),
	),
	// Reading only the default export spares the bundler a namespace object,
	// whose helper it would load from an unrelated chunk.
	Report: lazy<Component>(() =>
		import("./pages/Report").then(({ default: page }) => ({ default: page })),
	),
	Alerts: lazy<Component>(() =>
		import("./pages/Alerts").then(({ default: page }) => ({ default: page })),
	),
	// An alert draws its plot at once, so the plot's code starts with the page's.
	Alert: lazy<Component>(() => {
		import("./plot/Plot").catch(() => {});
		return alertPage();
	}),
	// Reading only the default export spares the bundler a namespace object.
	Changepoints: lazy<Component>(() =>
		import("./pages/Changepoints").then(({ default: page }) => ({
			default: page,
		})),
	),
	// A changepoint draws its plot at once, so the plot's code starts with the page's.
	Changepoint: lazy<Component>(() => {
		import("./plot/Plot").catch(() => {});
		return import("./pages/Changepoint").then(({ default: page }) => ({
			default: page,
		}));
	}),
	Metric: lazy(() => import("./pages/Metric")),
	Thresholds: lazy(() => import("./pages/Thresholds")),
	Threshold: lazy(() => import("./pages/Threshold")),
	// Reading only the default export spares the bundler a namespace object.
	Settings: lazy<Component>(() =>
		import("./pages/Settings").then(({ default: page }) => ({ default: page })),
	),
	Dimensions: lazy(() => import("./pages/Dimensions")),
	// Reading only the default export spares the bundler a namespace object.
	Profile: lazy<Component>(() =>
		import("./pages/Profile").then(({ default: page }) => ({ default: page })),
	),
	UserKeys: lazy(() => import("./pages/UserKeys")),
	ConnectedApps: lazy(() => import("./pages/ConnectedApps")),
	LegacyTokens: lazy(() => import("./pages/LegacyTokens")),
	OrgGeneral: organizationPage(() => import("./pages/OrgGeneral")),
	OrgMembers: organizationPage(() => import("./pages/OrgMembers")),
	OrgProjects: organizationPage(() => import("./pages/OrgProjects")),
	OrgBilling: organizationPage(() => import("./pages/OrgBilling")),
	Organizations: lazy(() => import("./pages/Organizations")),
	Users: lazy(() => import("./pages/Users")),
	NewProject: organizationPage(() => import("./pages/NewProject")),
	GitHub: lazy(() => import("./pages/GitHub")),
	NotFound: lazy(() => import("./pages/NotFound")),
};

// A link to Runs hovered, focused, or touched starts its first batch too.
const runsData: RoutePreloadFunc = ({ params, location }) => {
	const client = useQueryClient();
	const project = useContext(ProjectContext);
	const slug = params.project;
	if (!(project && slug)) {
		return;
	}
	runsPage()
		.then(({ prefetch }) =>
			prefetch(client, project.api, slug, location.search),
		)
		.catch(() => {});
};

/** Relative to the router's base, the new console's project path. */
export const ROUTES: RouteDefinition[] = [
	{ path: "/:project", component: PAGES.Runs, preload: runsData },
	{ path: "/:project/runs/:run", component: PAGES.Run },
	{ path: "/:project/reports/:report", component: PAGES.Report },
	{ path: "/:project/thresholds/:threshold", component: PAGES.Threshold },
	{ path: "/:project/alerts/changepoints", component: PAGES.Changepoints },
	{
		path: "/:project/alerts/changepoints/:changepoint",
		component: PAGES.Changepoint,
	},
	{ path: "/:project/alerts/:alert", component: PAGES.Alert },
	{ path: "/:project/metrics/:metric", component: PAGES.Metric },
	...TABS.flatMap(({ segments }) =>
		segments.map((segment) => {
			const page = pageName([segment]);
			return {
				path: `/:project/${segment}/*rest`,
				component: PAGES[page],
				...(page === "Runs" ? { preload: runsData } : {}),
			};
		}),
	),
	{ path: "/:project/*rest", component: PAGES.NotFound },
];

/** Where the project routes sit under the new console's root. */
export const PROJECTS_ROUTE = "/projects";

/** Relative to the new console's root, every path its router owns. */
export const CONSOLE_ROUTES: RouteDefinition[] = [
	{ path: PROJECTS_ROUTE, children: ROUTES },
	// Where GitHub sends the reader back from linking a repository, outside any project.
	{ path: "/github", component: PAGES.GitHub },
	{ path: "/setup", component: PAGES.Setup },
	{ path: "/users/:user/settings", component: PAGES.Profile },
	{ path: "/users/:user/keys", component: PAGES.UserKeys },
	{ path: "/users/:user?/apps", component: PAGES.ConnectedApps },
	{ path: "/users/:user/tokens", component: PAGES.LegacyTokens },
	{
		path: ["/users/:user/organizations", "/users/:user/organizations/add"],
		component: PAGES.Organizations,
	},
	{
		path: "/organizations/:organization/settings",
		component: PAGES.OrgGeneral,
	},
	{
		path: "/organizations/:organization/members",
		component: PAGES.OrgMembers,
	},
	{
		path: "/organizations/:organization/projects",
		component: PAGES.OrgProjects,
	},
	{
		path: "/organizations/:organization/billing",
		component: PAGES.OrgBilling,
	},
	{
		path: "/organizations/:organization/projects/add",
		component: PAGES.NewProject,
	},
	{ path: "/server/users", component: PAGES.Users },
];

/** An organization's bar, loaded only on its pages. */
export const OrganizationLayout = lazy(organizationLayout);
