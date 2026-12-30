import "@bencherdev/ui/styles.css";
import "../styles/console.css";
import "../public/public.css";
import "../reports/reports.css";
import { MemoryRouter, Route, createMemoryHistory } from "@solidjs/router";
import { QueryClient, QueryClientProvider } from "@tanstack/solid-query";
import { type JSX, type Setter, Show, Suspense } from "solid-js";
import { render } from "solid-js/web";
import { vi } from "vitest";
import { AccountContext } from "../account/context";
import type { Api } from "../api";
import { type Entity, ProjectContext } from "../project";
import { consoleProjectQuery } from "../queries";
import { useQueryResult } from "../query";
import { READER } from "./fixtures";
import { POLL } from "./query";

/** Let `ms` of the test's clock pass over a page that asks at whole steps of `POLL`, far quicker than each timer by itself. */
export const pass = async (ms: number) => {
	const { port1, port2 } = new MessageChannel();
	const turn = () =>
		new Promise((resolve) => {
			port1.onmessage = resolve;
			port2.postMessage(undefined);
		});
	for (let at = 0; at < ms; at += POLL) {
		vi.advanceTimersByTime(POLL);
		// The answer, and then what the page makes of it.
		await turn();
		vi.advanceTimersByTime(0);
		await turn();
	}
	port1.close();
};

/** Draw `part` at a path of the console, in a project's pages or in an account's. */
export const mountSetup = (
	part: () => JSX.Element,
	{
		api,
		path = "/projects/widgets/setup",
		root: atRoot,
		host,
		entity,
		hasShell,
		client = new QueryClient({
			defaultOptions: { queries: { retry: false } },
		}),
	}: {
		api: Api;
		path?: string;
		/** What a project's root draws, which is another page unless told. */
		root?: () => JSX.Element;
		/** The API's URL. */
		host?: string | undefined;
		/** Takes what the page names in the tab's title. */
		entity?: Setter<Entity | undefined>;
		client?: QueryClient;
		/** Whether the shell stands around the page, which reads the project for it. */
		hasShell?: boolean;
	},
) => {
	const history = createMemoryHistory();
	history.set({ value: `/console${path}`, replace: true });
	const root = document.createElement("div");
	root.className = "console";
	root.id = "console";
	if (host !== undefined) {
		root.dataset.apiUrl = host;
	}
	document.body.append(root);
	const inProject =
		(draw: () => JSX.Element) =>
		({ params }: { params: { project?: string } }) => {
			const slug = () => params.project ?? "";
			const project = hasShell
				? useQueryResult(() => consoleProjectQuery(api, slug()))
				: undefined;
			return (
				<ProjectContext.Provider
					value={{
						api,
						host,
						...(entity ? { entity } : {}),
						...(project ? { bootstrap: () => project().data } : {}),
						slug,
						route: "/projects",
					}}
				>
					<Suspense fallback={<p>Suspended</p>}>{draw()}</Suspense>
				</ProjectContext.Provider>
			);
		};
	const stop = render(
		() => (
			<QueryClientProvider client={client}>
				<AccountContext.Provider
					value={{
						api,
						reader: () => READER,
						keepUser: () => {},
						signOut: () => {},
					}}
				>
					<MemoryRouter history={history} base="/console">
						<Route
							path="/projects/:project/setup"
							component={inProject(part)}
						/>
						<Show when={atRoot}>
							{(draw) => (
								<Route
									path="/projects/:project"
									component={inProject(draw())}
								/>
							)}
						</Show>
						<Route
							path="/setup"
							component={() => (
								<Suspense fallback={<p>Suspended</p>}>{part()}</Suspense>
							)}
						/>
						<Route path="*" component={() => <h1>Another page</h1>} />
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
			stop();
			root.remove();
		},
	};
};
