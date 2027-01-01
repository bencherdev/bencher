import "@bencherdev/ui/styles.css";
import "../styles/console.css";
import {
	MemoryRouter,
	Route,
	createMemoryHistory,
	useLocation,
} from "@solidjs/router";
import { QueryClient, QueryClientProvider } from "@tanstack/solid-query";
import { type JSX, Suspense } from "solid-js";
import { render } from "solid-js/web";
import {
	type GitHubLinkStatus,
	type JsonConsoleProject,
	type JsonProject,
	Visibility,
} from "../../types/bencher";
import { AccountContext } from "../account/context";
import type { Api, Method } from "../api";
import { parseConsolePath } from "../paths";
import { ProjectContext } from "../project";

/** The signed in reader every Settings part reads. */
export const READER = { uuid: "u", slug: "muriel-bagge", name: "Muriel Bagge" };

export const PROJECT: JsonProject = {
	uuid: "p",
	organization: "org-uuid",
	name: "Hashbrown",
	slug: "hashbrown",
	url: "https://github.com/pompeii-llc/hashbrown",
	visibility: Visibility.Public,
	bmf_version: 1,
	created: "2026-09-01T00:00:00Z",
	modified: "2026-09-01T00:00:00Z",
};

export const bootstrapOf = (
	permissions: Partial<JsonConsoleProject["permissions"]> = {},
): JsonConsoleProject => ({
	project: PROJECT,
	organization: { uuid: "org-uuid", name: "Pompeii LLC", slug: "pompeii-llc" },
	permissions: {
		view: true,
		create: true,
		edit: true,
		delete: true,
		manage: true,
		...permissions,
	},
	member: true,
	active_alerts: 1,
	active_changepoints: 0,
	plots: 0,
});

/** The bootstrap of a project at `url`, linked as `link`, read by a reader who may or may not manage it. */
export const linkedBootstrap = ({
	url,
	link,
	manage = true,
}: {
	url?: string;
	link?: GitHubLinkStatus;
	manage?: boolean;
}): JsonConsoleProject => {
	const bootstrap = bootstrapOf({ manage });
	const { url: _url, ...project } = bootstrap.project;
	return {
		...bootstrap,
		project: {
			...project,
			...(url === undefined ? {} : { url }),
			...(link === undefined ? {} : { github_link: link }),
		},
	};
};

export interface Sent {
	method: Method;
	path: string;
	body: unknown;
	keepalive?: boolean;
}

/** An API that answers each change with `answer`, recording what it was sent, and each read with `read`, by default never. */
export const fakeApi = (
	answer: (sent: Sent) => Promise<unknown> = async () => undefined,
	read: (path: string) => Promise<never> = () => new Promise(() => {}),
) => {
	const sent: Sent[] = [];
	const api: Api = {
		get: read,
		send: async <T,>(
			method: Method,
			path: string,
			body?: unknown,
			options?: { keepalive: boolean },
		) => {
			const change = { method, path, body, ...options };
			sent.push(change);
			return { data: (await answer(change)) as T, headers: new Headers() };
		},
	};
	return { api, sent };
};

/** Render a Settings part for `hashbrown`, with the shell's answer already cached. */
export const mount = (
	part: () => JSX.Element,
	{
		api,
		bootstrap = bootstrapOf(),
		cached = [],
		path = "/hashbrown/settings",
		staleTime = Number.POSITIVE_INFINITY,
	}: {
		api: Api;
		bootstrap?: JsonConsoleProject;
		/** More answers the cache already holds, by query key. */
		cached?: [unknown[], unknown][];
		/** Where the router starts: a path under the project, or the console's own. */
		path?: string;
		/** How long the cache calls an answer new, by default for good. */
		staleTime?: number;
	},
) => {
	const client = new QueryClient({
		defaultOptions: {
			queries: { retry: false, staleTime },
		},
	});
	client.setQueryData(["console", "project", "hashbrown"], bootstrap);
	for (const [key, data] of cached) {
		client.setQueryData(key, data);
	}
	const history = createMemoryHistory();
	history.set({ value: path, replace: true });
	const root = document.createElement("div");
	root.className = "console";
	document.body.append(root);
	const dispose = render(
		() => (
			<QueryClientProvider client={client}>
				{/* As the console's app holds every page, with the signed in reader. */}
				<AccountContext.Provider
					value={{
						api,
						reader: () => READER,
						keepUser: () => {},
						signOut: () => {},
					}}
				>
					<MemoryRouter history={history}>
						<Route
							path="*"
							component={() => {
								// The slug follows the path, as the console's layout reads it.
								const location = useLocation();
								const slug = () =>
									parseConsolePath(location.pathname)?.slug ??
									location.pathname.split("/")[1] ??
									"";
								return (
									<ProjectContext.Provider value={{ api, slug }}>
										{/* As the console's layout holds every page. */}
										<Suspense fallback={<p>Suspended</p>}>{part()}</Suspense>
									</ProjectContext.Provider>
								);
							}}
						/>
					</MemoryRouter>
				</AccountContext.Provider>
			</QueryClientProvider>
		),
		root,
	);
	return {
		client,
		history,
		root,
		dispose: () => {
			dispose();
			root.remove();
		},
	};
};

/** Watch `root` for the Suspense fallback; the returned call stops and says whether it showed. */
export const watchFallback = (root: HTMLElement) => {
	let shown = false;
	const observer = new MutationObserver((records) => {
		for (const record of records) {
			for (const node of record.addedNodes) {
				shown ||= node.textContent === "Suspended";
			}
		}
	});
	observer.observe(root, { childList: true, subtree: true });
	return () => {
		observer.disconnect();
		return shown;
	};
};
