import "@bencherdev/ui/styles.css";
import "../styles/console.css";
import "../explore/explore.css";
import { MemoryRouter, Route, createMemoryHistory } from "@solidjs/router";
import { QueryClientProvider } from "@tanstack/solid-query";
import { Suspense } from "solid-js";
import { render } from "solid-js/web";
import { afterEach, beforeEach, expect, test } from "vitest";
import { page } from "vitest/browser";
import type { Api } from "../api";
import { createQueryClient } from "../cache";
import { PROJECTS_PATH } from "../paths";
import { testTile } from "../plots/testing";
import { ProjectContext } from "../project";
import { blankQuery, encodeQuery } from "../query/query";
import { fakeApi } from "../reports/testing";
import Explore from "./Explore";

const uuid = (index: number) => `00000000-0000-4000-8000-00000000000${index}`;
const PATH = `${PROJECTS_PATH}/hashbrown/explore${encodeQuery({
	...blankQuery(),
	branches: [{ uuid: uuid(1) }],
	testbeds: [{ uuid: uuid(2) }],
	benchmarks: [uuid(3)],
	measures: [uuid(4)],
})}`;

let dispose: (() => void) | undefined;

const mount = (api: Api) => {
	const history = createMemoryHistory();
	history.set({ value: PATH });
	const root = document.createElement("div");
	root.className = "console";
	document.body.append(root);
	dispose = render(
		() => (
			<QueryClientProvider client={createQueryClient()}>
				<MemoryRouter
					history={history}
					base={PROJECTS_PATH}
					root={(props) => (
						<ProjectContext.Provider value={{ api, slug: () => "hashbrown" }}>
							<Suspense>{props.children}</Suspense>
						</ProjectContext.Provider>
					)}
				>
					<Route path="/:project/explore" component={Explore} />
				</MemoryRouter>
			</QueryClientProvider>
		),
		root,
	);
};

beforeEach(async () => {
	await page.viewport(1280, 720);
});

afterEach(() => {
	dispose?.();
	document.body.replaceChildren();
});

// Kills an answer that counted only what one request reads shown as if it had
// counted every line the query names.
test("a query that may name more lines than the API counted says so", async () => {
	const { perf } = testTile({ lines: 2 });
	const { api } = fakeApi((url) =>
		url.pathname.endsWith("/hashbrown/perf")
			? { data: { ...perf, more: true } }
			: new Promise<never>(() => {}),
	);
	mount(api);
	await expect.element(page.getByText("2 of 2+ lines")).toBeVisible();
});
