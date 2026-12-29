import "@bencherdev/ui/styles.css";
import "./page.css";
import { afterEach, expect, test, vi } from "vitest";
import { page } from "vitest/browser";
import { perf } from "../mcp/testing";
import { decodeQuery, encodeQuery } from "../query/query";
import { READER_KEY } from "../reader";
import { boot } from "./main";

const uuid = (n: number) =>
	`00000000-0000-4000-8000-${n.toString(16).padStart(12, "0")}`;
// Every box filled, so the page asks for the plot as it boots.
const DRAWABLE = `?branches=${uuid(1)}&testbeds=${uuid(3)}&benchmarks=${uuid(5)}&measures=${uuid(7)}`;
const home = `${location.pathname}${location.search}`;

afterEach(() => {
	vi.unstubAllGlobals();
	history.replaceState(null, "", home);
	localStorage.clear();
	document.body.replaceChildren();
});

/**
 * The public plot booted on a project the API refuses to anyone: the plot's
 * refusal answers first, the project's next, and the reader's own read of the
 * project never does. Returns every alert the page ever drew.
 */
const refusedInOrder = () => {
	let refuseProject = () => {};
	const projectRefused = new Promise<void>((resolve) => {
		refuseProject = resolve;
	});
	const refusal = () =>
		new Response('{"message":"Not Found"}', { status: 404 });
	vi.stubGlobal(
		"fetch",
		vi.fn(async (input: string, init?: RequestInit) => {
			const url = new URL(input, location.href);
			if (url.pathname.endsWith("/perf")) {
				setTimeout(refuseProject, 50);
				return refusal();
			}
			if (init?.credentials === "same-origin") {
				return new Promise<never>(() => {});
			}
			await projectRefused;
			return refusal();
		}),
	);
	history.replaceState(null, "", `${location.pathname}${DRAWABLE}`);
	const mount = document.createElement("div");
	mount.className = "console";
	mount.dataset.slug = "hashbrown";
	document.body.append(mount);
	const alerts: string[] = [];
	new MutationObserver(() => {
		for (const alert of mount.querySelectorAll('[role="alert"]')) {
			alerts.push(alert.textContent ?? "");
		}
	}).observe(mount, { childList: true, subtree: true, characterData: true });
	boot(mount);
	return { mount, alerts };
};

// Kills a plot refusal drawn before the project's own refusal settles what the
// page shows: the page would flash an error over a project no one may read.
test("a plot refused before its project shows no error, then locks", async () => {
	const { alerts } = refusedInOrder();

	await expect
		.element(
			page.getByRole("heading", { level: 1, name: "Private or not found" }),
		)
		.toBeVisible();
	expect(alerts).toEqual([]);
});

// Kills the same flash for a stored reader, whose own read of the project
// follows the refusal.
test("a plot refused before its project shows no error while the reader is checked", async () => {
	localStorage.setItem(
		READER_KEY,
		JSON.stringify({ uuid: "u", slug: "muriel-bagge", name: "Muriel Bagge" }),
	);
	const { mount, alerts } = refusedInOrder();

	await expect
		.poll(() => mount.querySelector('main.pu-in[aria-busy="true"]'))
		.not.toBeNull();
	await new Promise((resolve) => setTimeout(resolve, 200));
	expect(alerts).toEqual([]);
});

// Kills a member's own read of the project that the plot's refusal does not
// wait on: the member's refused query would never say so.
test("a member's refused query says so once the member's read of the project answers", async () => {
	localStorage.setItem(
		READER_KEY,
		JSON.stringify({ uuid: "u", slug: "muriel-bagge", name: "Muriel Bagge" }),
	);
	const answer = (status: number, body: unknown) =>
		new Response(JSON.stringify(body), { status });
	vi.stubGlobal(
		"fetch",
		vi.fn(async (input: string, init?: RequestInit) => {
			const member = init?.credentials === "same-origin";
			if (new URL(input, location.href).pathname.endsWith("/perf")) {
				return member
					? answer(400, { message: "Bad Request" })
					: answer(404, { message: "Not Found" });
			}
			return member
				? answer(200, {
						name: "Hashbrown",
						slug: "hashbrown",
						visibility: "private",
						bmf_version: 1,
					})
				: answer(404, { message: "Not Found" });
		}),
	);
	history.replaceState(null, "", `${location.pathname}${DRAWABLE}`);
	const mount = document.createElement("div");
	mount.className = "console";
	mount.dataset.slug = "hashbrown";
	document.body.append(mount);
	boot(mount);

	await expect
		.element(page.getByRole("alert"))
		.toHaveTextContent("The API refused this query");
	await expect
		.element(page.getByRole("heading", { level: 1, name: "Hashbrown" }))
		.toBeVisible();
});

// Kills a query past what a URL holds sent anyway, read as any other failure,
// or offered a Retry that cannot succeed.
test("a query too long for a URL is never sent, and says so with no Retry", async () => {
	const perf: string[] = [];
	vi.stubGlobal(
		"fetch",
		vi.fn(async (input: string) => {
			if (new URL(input, location.href).pathname.endsWith("/perf")) {
				perf.push(input);
				return new Response("{}");
			}
			return new Response(
				JSON.stringify({
					name: "Hashbrown",
					slug: "hashbrown",
					visibility: "public",
					bmf_version: 1,
				}),
			);
		}),
	);
	// Eight sets of eight CJK tags at the API's 64 bytes, as a link can carry.
	const sets = Array.from({ length: 8 }, (_, set) =>
		Object.fromEntries(
			Array.from({ length: 8 }, (_, tag) => [
				`${"键".repeat(19)}${set}${tag}`,
				"值".repeat(21),
			]),
		),
	);
	const query = encodeQuery({ ...decodeQuery(DRAWABLE), sets });
	history.replaceState(null, "", `${location.pathname}${query}`);
	const mount = document.createElement("div");
	mount.className = "console";
	mount.dataset.slug = "hashbrown";
	document.body.append(mount);
	boot(mount);

	await expect
		.element(page.getByRole("alert"))
		.toHaveTextContent("Query too long");
	expect(page.getByRole("button", { name: "Retry" }).query()).toBeNull();
	expect(perf).toEqual([]);
});

// Kills a public plot with no commit link on a pinned point, one that reads
// anything but the project's URL, and an ask to link GitHub.
test("the public plot opens a pinned point's commit through the project's URL", async () => {
	const hash = `9c1f2e4${"0".repeat(33)}`;
	const { project, url: _url, ...answer } = perf();
	vi.stubGlobal(
		"fetch",
		vi.fn(async (input: string) =>
			Response.json(
				new URL(input, location.href).pathname.endsWith("/perf")
					? {
							...answer,
							reports: answer.reports.map((report) => ({ ...report, hash })),
						}
					: {
							...project,
							visibility: "public",
							url: "https://github.com/pompeii-llc/hashbrown",
							github_link: "unlinked",
						},
			),
		),
	);
	history.replaceState(null, "", `${location.pathname}${DRAWABLE}`);
	const mount = document.createElement("div");
	mount.className = "console";
	mount.dataset.slug = "hashbrown";
	document.body.append(mount);
	boot(mount);

	await expect
		.element(page.getByRole("heading", { level: 1, name: "Hashbrown" }))
		.toBeVisible();
	const area = page.getByRole("group", { name: /lines?,/ });
	await expect.element(area).toBeVisible();
	const box = area.element().getBoundingClientRect();
	await area.click({ position: { x: box.width / 2, y: box.height / 2 } });
	const status = page
		.getByRole("region", { name: "Plot" })
		.getByRole("status");
	await expect
		.element(status.getByRole("link", { name: "View commit" }))
		.toHaveAttribute(
			"href",
			`https://github.com/pompeii-llc/hashbrown/commit/${hash}`,
		);
	expect(status.element().textContent).not.toContain("GitHub");
});

// Kills a hint kept for a session the API has ended, which hides Sign in on
// every project the reader cannot read, and a session asked after for a
// reader the project let in.
test("a reader refused a project asks whether their session ended, and forgets it when it has", async () => {
	// A refused session is asked for once more, before the hint goes.
	for (const [session, times, kept] of [
		[401, 2, false],
		[200, 1, true],
	] as const) {
		localStorage.setItem(
			READER_KEY,
			JSON.stringify({ uuid: uuid(9), slug: "muriel", name: "Muriel" }),
		);
		document.documentElement.setAttribute("data-reader", "");
		const asked: string[] = [];
		vi.stubGlobal(
			"fetch",
			vi.fn(async (input: string) => {
				const { pathname } = new URL(input, location.href);
				asked.push(pathname);
				return pathname.endsWith("/auth/session")
					? new Response("{}", { status: session })
					: new Response('{"message":"Not Found"}', { status: 404 });
			}),
		);
		const mount = document.createElement("div");
		mount.className = "console";
		mount.dataset.slug = "hashbrown";
		document.body.append(mount);
		boot(mount);

		await expect
			.element(
				page.getByRole("heading", { level: 1, name: "Private or not found" }),
			)
			.toBeVisible();
		await expect
			.poll(() => asked)
			.toEqual([
				"/api/v0/projects/hashbrown",
				"/api/v0/projects/hashbrown",
				...Array(times).fill("/api/v0/auth/session"),
			]);
		await expect
			.poll(() => localStorage.getItem(READER_KEY) !== null)
			.toBe(kept);
		expect(document.documentElement.hasAttribute("data-reader")).toBe(kept);
		document.documentElement.removeAttribute("data-reader");
		localStorage.clear();
		document.body.replaceChildren();
	}
});
