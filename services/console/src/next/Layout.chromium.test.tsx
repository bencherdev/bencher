import "@bencherdev/ui/styles.css";
import "./styles/console.css";
import { MemoryRouter, createMemoryHistory } from "@solidjs/router";
import { QueryClient, QueryClientProvider } from "@tanstack/solid-query";
import { render } from "solid-js/web";
import { afterEach, describe, expect, test } from "vitest";
import { page } from "vitest/browser";
import type { JsonConsoleProject } from "../types/bencher";
import type { Reader } from "./reader";
import { type Api, ApiError } from "./api";
import Layout from "./Layout";
import { VERSION_KEY, readShell } from "./memory";
import { PROJECTS_PATH } from "./paths";
import { consoleProjectQuery } from "./queries";
import { fakeApi } from "./reports/testing";
import { PAGES, ROUTES } from "./routes";
import { runFixture } from "./runs/testing";

const reader: Reader = {
	uuid: "reader-uuid",
	slug: "muriel-bagge",
	name: "Muriel Bagge",
};

const bootstrap = (alerts: number, changepoints = 0) =>
	({
		project: { uuid: "project-uuid", name: "Hashbrown", slug: "hashbrown" },
		organization: { uuid: "org-uuid", name: "Pompeii LLC", slug: "pompeii" },
		permissions: {
			view: true,
			create: true,
			edit: true,
			delete: true,
			manage: true,
		},
		member: true,
		active_alerts: alerts,
		active_changepoints: changepoints,
	}) as JsonConsoleProject;

/** An API whose every answer waits until the test gives it. */
const heldApi = () => {
	const answers: ((data: unknown) => void)[] = [];
	const api: Api = {
		get: <T,>() =>
			new Promise<{ data: T; headers: Headers }>((resolve) => {
				answers.push((data) =>
					resolve({ data: data as T, headers: new Headers() }),
				);
			}),
		send: async () => {
			throw new Error("The layout sends no changes");
		},
	};
	return { api, answers };
};

let dispose: (() => void) | undefined;

// A path no page draws, so the page reads nothing but the shell's answer.
const mount = (
	client: QueryClient,
	api: Api,
	path = `${PROJECTS_PATH}/hashbrown/nowhere`,
) => {
	const history = createMemoryHistory();
	history.set({ value: path });
	const root = document.createElement("div");
	root.className = "console";
	document.body.append(root);
	dispose = render(
		() => (
			<QueryClientProvider client={client}>
				<MemoryRouter
					history={history}
					base={PROJECTS_PATH}
					root={(section) => <Layout {...section} api={api} reader={reader} />}
				>
					{ROUTES}
				</MemoryRouter>
			</QueryClientProvider>
		),
		root,
	);
	return Object.assign(root, { history });
};

const heading = () =>
	page.getByRole("heading", { level: 1, name: "Page not found" });
const busy = (root: Element) => root.querySelector('[aria-busy="true"]');

afterEach(() => {
	dispose?.();
	document.body.replaceChildren();
	localStorage.clear();
});

describe("the layout", () => {
	// Kills a project root drawn by Explore or by no page, Explore lost from
	// its own path, and a tab or title that names another tab than the page.
	test("the project root draws Runs, and Explore draws at its own path", async () => {
		await Promise.all([PAGES.Runs.preload(), PAGES.Explore.preload()]);
		const api: Api = {
			get: () => new Promise(() => {}),
			send: async () => {
				throw new Error("The layout sends no changes");
			},
		};
		const seeded = () => {
			const client = new QueryClient({
				defaultOptions: { queries: { staleTime: Number.POSITIVE_INFINITY } },
			});
			client.setQueryData(
				consoleProjectQuery(api, "hashbrown").queryKey,
				bootstrap(1),
			);
			return client;
		};
		const current = () =>
			document.querySelector('nav[aria-label="Project"] [aria-current="page"]')
				?.textContent;

		mount(seeded(), api, `${PROJECTS_PATH}/hashbrown`);
		await expect
			.element(page.getByRole("heading", { level: 1, name: "Runs" }))
			.toBeVisible();
		await expect.poll(current).toBe("Runs");
		expect(
			page.getByRole("heading", { name: "Start from" }).query(),
		).toBeNull();
		await expect.poll(() => document.title).toBe("Runs | Hashbrown | Bencher");
		dispose?.();
		document.body.replaceChildren();

		mount(seeded(), api, `${PROJECTS_PATH}/hashbrown/explore`);
		await expect
			.element(page.getByRole("heading", { name: "Start from" }))
			.toBeVisible();
		await expect.poll(current).toBe("Explore");
		expect(
			page.getByRole("heading", { level: 1, name: "Runs" }).query(),
		).toBeNull();
	});

	// Kills a tab that keeps the name of the setup page on the pages of the next
	// project, whose answers the browser has already, so that 1 move leaves the
	// setup page and draws the list.
	test("a project that never ran takes its title along when the reader leaves it", async () => {
		await Promise.all([PAGES.Runs.preload(), PAGES.Thresholds.preload()]);
		const { api } = fakeApi((url) => {
			const slug = url.pathname
				.split("/")
				.at(url.pathname.startsWith("/v0/console") ? 4 : 3);
			const runs = slug === "hashbrown" ? [runFixture(0)] : [];
			return url.pathname.endsWith("/runs")
				? { data: { runs, total: runs.length } }
				: url.pathname.endsWith("/steps")
					? { data: {} }
					: url.pathname === `/v0/console/projects/${slug}`
						? {
								data: {
									...bootstrap(0),
									project: { ...bootstrap(0).project, slug, name: slug },
									setup_open: true,
								},
							}
						: new Promise<never>(() => {});
		});
		const root = mount(new QueryClient(), api, `${PROJECTS_PATH}/hashbrown`);
		const said = () => root.querySelector('p[role="status"]')?.textContent;
		await expect
			.element(page.getByRole("heading", { name: "1 run" }))
			.toBeVisible();
		for (let visit = 0; visit < 3; visit++) {
			root.history.set({ value: `${PROJECTS_PATH}/empty` });
			await expect
				.element(page.getByRole("heading", { name: "Set up Bencher" }))
				.toBeVisible();
			expect(document.title).toBe("Set up Bencher | Runs | empty | Bencher");
			root.history.set({ value: `${PROJECTS_PATH}/hashbrown` });
			await expect
				.element(page.getByRole("heading", { name: "1 run" }))
				.toBeVisible();
			expect(document.title).toBe("Runs | hashbrown | Bencher");
			expect(said()).toBe("Runs | hashbrown | Bencher");
			root.history.set({ value: `${PROJECTS_PATH}/hashbrown/thresholds` });
			await expect
				.poll(() => document.title)
				.toBe("Thresholds | hashbrown | Bencher");
			root.history.set({ value: `${PROJECTS_PATH}/hashbrown` });
			await expect
				.poll(() => document.title)
				.toBe("Runs | hashbrown | Bencher");
		}
	});

	// Kills a page that paints before the shell's answer says what the reader may do.
	test("a project never seen shows the skeleton until the shell answers", async () => {
		await PAGES.NotFound.preload();
		const { api, answers } = heldApi();
		const root = mount(new QueryClient(), api);

		await expect.poll(() => answers.length).toBe(1);
		expect(busy(root)).not.toBeNull();
		expect(heading().query()).toBeNull();

		answers[0]?.(bootstrap(1));
		await expect.element(heading()).toBeVisible();
		expect(busy(root)).toBeNull();
	});

	// Kills a read of the shell's query that suspends the page: every refetch
	// then swaps the page for its skeleton, dropping focus and an open dialog's modality.
	test("a refetch of the shell's query keeps the page in place", async () => {
		const { api, answers } = heldApi();
		const client = new QueryClient({
			defaultOptions: { queries: { staleTime: Number.POSITIVE_INFINITY } },
		});
		client.setQueryData(
			consoleProjectQuery(api, "hashbrown").queryKey,
			bootstrap(1),
		);
		const root = mount(client, api);
		await expect.element(heading()).toBeVisible();
		const shown = heading().element();

		const skeletons: Node[] = [];
		const watcher = new MutationObserver((records) => {
			for (const record of records) {
				for (const node of record.addedNodes) {
					if (
						node instanceof Element &&
						(node.matches('[aria-busy="true"]') || busy(node))
					) {
						skeletons.push(node);
					}
				}
			}
		});
		watcher.observe(root, { childList: true, subtree: true });

		client.invalidateQueries();
		await expect.poll(() => answers.length).toBe(1);
		await new Promise(requestAnimationFrame);
		answers[0]?.(bootstrap(2));
		await expect
			.element(page.getByRole("link", { name: "Alerts 2 active" }))
			.toBeVisible();
		watcher.disconnect();

		expect(skeletons).toEqual([]);
		expect(heading().element()).toBe(shown);
	});

	// Kills a remembered project that no longer answers staying in the version
	// memory, which would land the reader on it from bencher.dev's root every
	// time, and a forget that drops the other projects too.
	test.each([
		[404, "not_found"],
		[403, "forbidden"],
	] as const)(
		"a project that answers %i leaves the version memory",
		async (status, kind) => {
			localStorage.setItem(
				VERSION_KEY,
				JSON.stringify({ crinkle: 1, hashbrown: 1 }),
			);
			const api: Api = {
				get: async () => {
					throw new ApiError(status, kind, "gone");
				},
				send: async () => {
					throw new Error("The layout sends no changes");
				},
			};
			mount(
				new QueryClient({ defaultOptions: { queries: { retry: false } } }),
				api,
			);

			await expect
				.element(
					page.getByRole("heading", { level: 1, name: "Project not found" }),
				)
				.toBeVisible();
			expect(JSON.parse(localStorage.getItem(VERSION_KEY) ?? "null")).toEqual({
				crinkle: 1,
			});
		},
	);

	// Kills a project the reader opened left out of the memory, so bencher.dev's
	// root would not land on it, and one remembered at another version than its
	// own or behind a project opened before it.
	test.each([0, 1])(
		"a version %i project that loads is the most recent remembered",
		async (version) => {
			localStorage.setItem(
				VERSION_KEY,
				JSON.stringify({ hashbrown: 1 - version, crinkle: 1 }),
			);
			const { api, answers } = heldApi();
			mount(new QueryClient(), api);
			await expect.poll(() => answers.length).toBe(1);
			answers[0]?.({
				...bootstrap(0),
				project: { ...bootstrap(0).project, bmf_version: version },
			});

			await expect
				.poll(() => localStorage.getItem(VERSION_KEY))
				.toBe(JSON.stringify({ crinkle: 1, hashbrown: version }));
		},
	);

	// Kills a memory that takes every project the reader opens for their own,
	// which the docs' samples would then name.
	test.each([true, false])(
		"a project is remembered with whether the reader is its member: %s",
		async (member) => {
			const { api, answers } = heldApi();
			mount(new QueryClient(), api);
			await expect.poll(() => answers.length).toBe(1);
			answers[0]?.({ ...bootstrap(0), member });

			await expect
				.poll(() => readShell(localStorage, reader.uuid, "hashbrown")?.member)
				.toBe(member);
		},
	);

	// Kills a badge that counts the active alerts or the active changepoints
	// alone, a count past 99 shown as itself, and a remembered count that is
	// not the badge's, which a returning reader's first paint then draws and
	// the answer moves.
	test.each([
		[2, 3, "5"],
		[60, 50, "99+"],
	])(
		"the Alerts badge counts %i active alerts and %i active changepoints as %s",
		async (alerts, changepoints, shown) => {
			const { api, answers } = heldApi();
			mount(new QueryClient(), api);
			await expect.poll(() => answers.length).toBe(1);
			answers[0]?.(bootstrap(alerts, changepoints));

			await expect
				.element(page.getByRole("link", { name: `Alerts ${shown} active` }))
				.toBeVisible();
			// The bell draws only on a phone, but names its count on every screen.
			expect(
				document
					.querySelector('[data-shell="bell"]')
					?.getAttribute("aria-label"),
			).toBe(`${shown} active alerts`);
			await expect
				.poll(() => readShell(localStorage, reader.uuid, "hashbrown")?.alerts)
				.toBe(alerts + changepoints);
		},
	);
});
