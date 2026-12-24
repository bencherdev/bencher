import { describe, expect, test } from "vitest";
import MOVES from "./moves.json" with { type: "json" };
import { redirectOf } from "./redirects";

describe("redirectOf", () => {
	// Kills a move that only redirects the English page, or only its exact path.
	test("redirects a moved page in every locale, with or without its slash", () => {
		expect(redirectOf("/docs/explanation/thresholds/")).toBe(
			"/docs/concepts/thresholds/",
		);
		expect(redirectOf("/docs/explanation/thresholds")).toBe(
			"/docs/concepts/thresholds/",
		);
		expect(redirectOf("/ja/docs/how-to/github-actions/")).toBe(
			"/ja/docs/guides/github-actions/",
		);
		expect(redirectOf("/zh/docs/tutorial/quickstart/")).toBe(
			"/zh/docs/start/bencher-cloud/",
		);
	});

	// Kills the page of a CLI command that the CLI reference took over, left with no redirect.
	test("sends a command's old page to the CLI reference", () => {
		expect(redirectOf("/docs/reference/bencher-auth/")).toBe(
			"/docs/reference/cli/auth/",
		);
		expect(redirectOf("/ko/docs/reference/bencher-noise.md")).toBe(
			"/ko/docs/reference/cli/noise.md",
		);
	});

	// Kills a guide that became a quickstart, sent to the concept page of the same name.
	test("sends the bare metal quickstart to its own page", () => {
		expect(redirectOf("/de/docs/tutorial/bare-metal/")).toBe(
			"/de/docs/start/bare-metal/",
		);
	});

	// Kills a twin that redirects to the new page's HTML, or loses its form.
	test("redirects a moved page's Markdown twin to the new twin, in its form", () => {
		expect(redirectOf("/docs/explanation/thresholds.md")).toBe(
			"/docs/concepts/thresholds.md",
		);
		expect(redirectOf("/docs/explanation/thresholds/index.md")).toBe(
			"/docs/concepts/thresholds/index.md",
		);
		expect(redirectOf("/de/docs/how-to/mcp.md")).toBe(
			"/de/docs/agents/mcp-server.md",
		);
		expect(redirectOf("/docs/tutorial.md")).toBe("/docs/start.md");
		// A move to a section keeps it, since a twin marks each section.
		expect(redirectOf("/docs/harnesses/go.md")).toBe("/docs/harnesses.md#go");
		expect(redirectOf("/ja/docs/harnesses/go/index.md")).toBe(
			"/ja/docs/harnesses/index.md#go",
		);
	});

	// Kills an old address with its file name left unfound, which the site answered before the move.
	test("redirects a moved page asked for by its HTML file", () => {
		expect(redirectOf("/docs/tutorial/quickstart/index.html")).toBe(
			"/docs/start/bencher-cloud/",
		);
		expect(redirectOf("/fr/docs/how-to/claim.html")).toBe(
			"/fr/docs/guides/claim/",
		);
		expect(redirectOf("/docs/concepts/thresholds/index.html")).toBeUndefined();
	});

	// Kills the old pattern redirects that read any segment as a locale, such
	// as `/docs/index.md` sent to `/index.md/docs`.
	test("leaves a path that did not move alone", () => {
		expect(redirectOf("/docs/")).toBeUndefined();
		expect(redirectOf("/docs.md")).toBeUndefined();
		expect(redirectOf("/docs/index.md")).toBeUndefined();
		expect(redirectOf("/docs/concepts/thresholds/")).toBeUndefined();
		expect(redirectOf("/learn/benchmarking/rust/criterion/")).toBeUndefined();
		expect(redirectOf("/pricing/")).toBeUndefined();
		expect(redirectOf("/xx/docs/how-to/claim/")).toBeUndefined();
		// The server's own locale routing answers these with a 404.
		expect(redirectOf("/docs/en/how-to/claim/")).toBeUndefined();
	});

	// Kills the paths that the site moved before this redirect table, from the
	// docs' old locale-second form to its renamed pages.
	test("lands the older paths in one hop", () => {
		expect(redirectOf("/docs/how-to/quick-start/")).toBe(
			"/docs/start/bencher-cloud/",
		);
		expect(redirectOf("/fr/docs/explanation/branch-selection/")).toBe(
			"/fr/docs/concepts/branches/",
		);
		expect(redirectOf("/docs/de/how-to/claim/")).toBe("/de/docs/guides/claim/");
		expect(redirectOf("/docs/de/tutorial/quick-start/")).toBe(
			"/de/docs/start/bencher-cloud/",
		);
		expect(redirectOf("/docs/ko/")).toBe("/ko/docs/");
		expect(redirectOf("/learn/pt/benchmarking/rust/criterion/")).toBe(
			"/pt/learn/benchmarking/rust/criterion/",
		);
	});

	// Kills the bare metal guide left unfound at the path a reader guesses.
	test("lands a guessed how-to path on the bare metal guide", () => {
		expect(redirectOf("/docs/how-to/bare-metal/")).toBe(
			"/docs/start/bare-metal/",
		);
		expect(redirectOf("/fr/docs/how-to/bare-metal.md")).toBe(
			"/fr/docs/start/bare-metal.md",
		);
	});

	// Kills a page left unfound under the section where a reader looks for it.
	test("lands a page guessed under another section", () => {
		expect(redirectOf("/docs/reference/harnesses/")).toBe("/docs/harnesses/");
		expect(redirectOf("/ja/docs/concepts/harnesses.md")).toBe(
			"/ja/docs/harnesses.md",
		);
		expect(redirectOf("/docs/how-to/bencher-compose/")).toBe(
			"/docs/reference/bencher-compose/",
		);
		expect(redirectOf("/de/docs/reference/bencher-self-hosted/")).toBe(
			"/de/docs/concepts/bencher-self-hosted/",
		);
		expect(redirectOf("/docs/start/self-hosted/")).toBe(
			"/docs/start/bencher-self-hosted/",
		);
	});

	// Kills a task left unfound at the how-to path that a reader makes of it.
	test("lands a task asked for as a how-to page on the page that has it", () => {
		expect(redirectOf("/docs/how-to/start-bencher-self-hosted/")).toBe(
			"/docs/start/bencher-self-hosted/",
		);
		expect(redirectOf("/ko/docs/how-to/install-docker.md")).toBe(
			"/ko/docs/start/bencher-self-hosted.md",
		);
		expect(redirectOf("/docs/how-to/run-benchmarks/")).toBe(
			"/docs/concepts/bencher-run/",
		);
	});

	// Kills a page removed with nowhere to land, and Talks left in the docs.
	test("lands the removed and the relocated pages", () => {
		expect(redirectOf("/docs/reference/roadmap/")).toBe(
			"/docs/reference/changelog/",
		);
		expect(redirectOf("/es/docs/explanation/talks/")).toBe("/es/learn/talks/");
	});

	// Kills a chain: each move lands in one hop, never on another move.
	test("never lands on a path that moves again", () => {
		for (const to of Object.values(MOVES)) {
			expect(redirectOf(to), to).toBeUndefined();
		}
	});

	// Kills a table key the function can never match.
	test("keys every move by an English path with its slash", () => {
		for (const from of Object.keys(MOVES)) {
			expect(from).toMatch(/^\/(?:docs|learn)\/.*\/$/);
		}
	});
});
