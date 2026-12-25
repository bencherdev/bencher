import { describe, expect, test } from "vitest";
import { hitsMarkdown, SearchIndex } from "./search";
import { buildIndex, plain, type Section, tokenize } from "./terms.mjs";

/** A locale's index as the build writes it and a server parses it. */
const indexOf = (sections: readonly Section[], lang = "en") =>
	new SearchIndex(JSON.parse(JSON.stringify(buildIndex(sections, lang))), lang);

const SECTIONS: Section[] = [
	{
		u: "/docs/concepts/thresholds/",
		t: "Thresholds & Alerts",
		s: "concepts",
		m: "Thresholds are how you catch performance regressions with Bencher.",
	},
	{
		u: "/docs/concepts/thresholds/#multiple-thresholds",
		t: "Thresholds & Alerts",
		h: "Multiple Thresholds",
		s: "concepts",
		m: "## Multiple Thresholds\n\nIt is possible to create multiple Thresholds with the same `bencher run` invocation.",
	},
	{
		u: "/docs/concepts/branches/#--start-point-clone-thresholds",
		t: "Branches",
		h: "--start-point-clone-thresholds",
		s: "concepts",
		m: "## `--start-point-clone-thresholds`\n\nClone all Thresholds from the Start Point Branch to the new Branch.",
	},
	{
		u: "/docs/guides/github-actions/",
		t: "How to use Bencher in GitHub Actions",
		s: "guides",
		m: "Run `bencher run` in a workflow:\n\n```yaml\non: push\n```",
	},
	{
		u: "/learn/benchmarking/rust/criterion/",
		t: "How to benchmark Rust code with Criterion",
		s: "learn",
		m: "Criterion is a statistics-driven benchmarking harness.",
	},
];

describe("tokenize", () => {
	// Kills a query that misses a word for its case, its punctuation, or its form.
	test("reads words in lowercase, and flags by their words", () => {
		expect(tokenize("Use `--threshold-measure` NOW!")).toEqual([
			"use",
			"threshold",
			"measur",
			"now",
		]);
	});

	// Kills a query that misses a page for writing a word in its plural, or
	// with another common ending, in a locale where that is cheap to read.
	test("reads a word by its stem, in English and the plural of other locales", () => {
		expect(
			tokenize("Thresholds benches keys running tracked libraries"),
		).toEqual(tokenize("threshold bench key run track library"));
		expect(tokenize("speed used bus analysis")).toEqual([
			"speed",
			"used",
			"bus",
			"analysis",
		]);
		expect(tokenize("Schwellenwerte", "de")).toEqual(
			tokenize("Schwellenwert", "de"),
		);
		expect(tokenize("umbrales", "es")).toEqual(tokenize("umbral", "es"));
		expect(tokenize("seuils", "fr")).toEqual(tokenize("seuil", "fr"));
		for (const [lang, one, many] of [
			["fr", "alerte", "alertes"],
			["es", "clave", "claves"],
			["pt", "chave", "chaves"],
			["ru", "порог", "Пороги"],
		] as const) {
			expect(tokenize(many, lang), lang).toEqual(tokenize(one, lang));
		}
	});

	// Kills a page titled `APIキー` that `API キー` does not find by its title.
	test("ends a word where an unspaced script starts or stops", () => {
		expect(tokenize("APIキー", "ja")).toEqual(tokenize("API キー", "ja"));
		expect(tokenize("bencher run을", "ko")).toEqual(
			tokenize("bencher run 을", "ko"),
		);
	});

	// Kills a Japanese or Chinese page that no query finds, since it has no spaces.
	test("reads an unspaced script by its pairs of characters", () => {
		expect(tokenize("閾値とアラート")).toEqual([
			"閾値",
			"値と",
			"とア",
			"アラ",
			"ラー",
			"ート",
		]);
		expect(tokenize("值")).toEqual(["值"]);
	});
});

describe("SearchIndex", () => {
	const index = indexOf(SECTIONS);

	// Kills a search that ranks a passing mention over the page and the
	// section the query names, or finds a section missing one of its words.
	test("ranks the sections the query names first, and needs every word", () => {
		const hits = index.search("thresholds");
		expect(hits.map((hit) => hit.path).slice(0, 2)).toEqual([
			"/docs/concepts/thresholds/",
			"/docs/concepts/thresholds/#multiple-thresholds",
		]);
		expect(hits[0]?.score).toBe(1);
		expect(hits.every((hit) => hit.score > 0 && hit.score <= 1)).toBe(true);
		expect(index.search("multiple thresholds").map((hit) => hit.path)).toEqual([
			"/docs/concepts/thresholds/#multiple-thresholds",
		]);
		expect(index.search("thresholds criterion")).toEqual([]);
	});

	// Kills a search that finds nothing while a reader types the first character
	// of a Japanese or Chinese word right after a Latin one.
	test("finds a word begun with one character of an unspaced script", () => {
		const index = indexOf(
			[
				{
					u: "/ja/docs/guides/claim/#apiキーを作成する",
					t: "プロジェクトを要求する",
					h: "APIキーを作成する",
					s: "guides",
					m: "## APIキーを作成する\n\nコンソールでキーを作成します。",
				},
			],
			"ja",
		);
		for (const typed of ["APIキ", "APIキー"]) {
			expect(index.search(typed), typed).toHaveLength(1);
		}
	});

	// Kills a section on a word, ranked over the page whose title the word is, or
	// starts where the script has no spaces.
	test("ranks the page whose title is the query over a near tie", () => {
		for (const [lang, query, title, other] of [
			["es", "Variantes", "Variantes", "Formato"],
			["ja", "ベアメタル", "ベアメタルの概要", "イメージの概要"],
		] as const) {
			const index = indexOf(
				[
					{ u: "/docs/concepts/page/", t: title, s: "concepts", m: "Bencher." },
					{
						u: "/docs/concepts/other/",
						t: other,
						s: "concepts",
						m: "Bencher ".repeat(200),
					},
					{
						u: "/docs/concepts/other/#mention",
						t: other,
						h: query,
						s: "concepts",
						m: `${query} `.repeat(12),
					},
				],
				lang,
			);
			expect(
				index.search(query).map((hit) => hit.path),
				query,
			).toEqual(["/docs/concepts/page/", "/docs/concepts/other/#mention"]);
		}
	});

	// Kills a short list that repeats a word in each item, ranked over the page
	// named for the word.
	test("ranks the page a word names over a list that repeats the word", () => {
		const harnesses = ["k6", "hey", "oha", "wrk", "Vegeta", "Locust", "JMeter"];
		const index = indexOf(
			[
				{
					u: "/de/docs/concepts/thresholds/",
					t: "Schwellenwerte & Alarme",
					s: "concepts",
					m: `Mit einem Schwellenwert erkennen Sie Regressionen. ${"Jeder Test vergleicht ein neues Ergebnis mit den früheren. ".repeat(40)}`,
				},
				{
					u: "/de/docs/harnesses/",
					t: "Benchmark-Harnesses",
					s: "harnesses",
					m: "Bencher liest die Ausgabe dieser Harnesses.",
				},
				{
					u: "/de/docs/harnesses/#http",
					t: "Benchmark-Harnesses",
					h: "HTTP",
					s: "harnesses",
					m: `## HTTP\n\n${harnesses.map((name) => `- ${name}: Erster Schwellenwert \`p99\``).join("\n")}`,
				},
			],
			"de",
		);
		expect(index.search("Schwellenwert").map((hit) => hit.path)).toEqual([
			"/de/docs/concepts/thresholds/",
			"/de/docs/harnesses/#http",
		]);
	});

	// Kills a search that finds nothing until the reader finishes the word.
	test("finds the last word by its start, as a reader types it", () => {
		expect(index.search("crit").map((hit) => hit.path)).toEqual([
			"/learn/benchmarking/rust/criterion/",
		]);
	});

	// Kills a word the reader finished typing read again by its start, and a
	// word repeated in the query that counts twice.
	test("reads only the last word by its start, and each word once", () => {
		expect(index.search("crit criterion")).toEqual([]);
		expect(index.search("criterion criterion")).toEqual(
			index.search("criterion"),
		);
	});

	// Kills a generated CLI or error page that ranks over the page that explains the same words.
	test("ranks a written page over a generated reference page that matches as well", () => {
		const twins = indexOf([
			{
				u: "/docs/reference/cli/threshold/",
				t: "bencher threshold",
				s: "reference",
				m: "Thresholds.",
			},
			{
				u: "/docs/concepts/thresholds/",
				t: "Thresholds",
				s: "concepts",
				m: "Thresholds.",
			},
		]);
		expect(twins.search("thresholds").map((hit) => hit.path)).toEqual([
			"/docs/concepts/thresholds/",
			"/docs/reference/cli/threshold/",
		]);
	});

	// Kills a query for a command's flags, or for the API, answered by a page
	// that only says the word, since the generated page never says it.
	test("finds the kind of page a query names", () => {
		const page = (u: string, t: string, s: string, m: string): Section => ({
			u,
			t,
			s,
			m,
		});
		const index = indexOf([
			page("/docs/reference/cli/run/", "bencher run", "reference", "Usage."),
			page(
				"/docs/reference/bencher-compose/",
				"Bencher Compose",
				"reference",
				"Bencher takes flags. Run bencher up.",
			),
			page(
				"/docs/concepts/thresholds/",
				"Thresholds",
				"concepts",
				"A metric. Use the API.",
			),
			page("/docs/api/thresholds/", "Thresholds", "api", "A metric."),
		]);
		expect(index.search("bencher run flags")[0]?.path).toBe(
			"/docs/reference/cli/run/",
		);
		expect(index.search("threshold api metric")[0]?.path).toBe(
			"/docs/api/thresholds/",
		);
		expect(index.search("threshold metric")[0]?.path).toBe(
			"/docs/concepts/thresholds/",
		);
	});

	// Kills a command's name answered by a page that only explains it, a flag's
	// section lifted with its command's page, and a page lifted by a part of its
	// command's name, by the name's words in another order, or by a plural.
	test("finds a command's page where the query holds its whole name", () => {
		const section = (u: string, t: string, h?: string): Section => ({
			u,
			t,
			...(h ? { h } : {}),
			s: "reference",
			m: "Run a benchmark image.",
		});
		// Each page is the other's twin, and a tie keeps this order: only a lower
		// weight puts the command's page after the page that explains it.
		const index = indexOf([
			section("/docs/reference/cli/run/", "bencher run"),
			section("/docs/reference/cli/run/#--image", "bencher run", "--image"),
			section("/docs/concepts/bencher-run/", "bencher run"),
			section("/docs/concepts/bencher-run/#--image", "bencher run", "--image"),
		]);
		const first = (query: string) => index.search(query)[0]?.path;
		expect(first("bencher run")).toBe("/docs/reference/cli/run/");
		expect(first("image Bencher Run benchmark")).toBe(
			"/docs/reference/cli/run/",
		);
		expect(first("run")).toBe("/docs/concepts/bencher-run/");
		expect(first("run bencher")).toBe("/docs/concepts/bencher-run/");
		expect(first("bencher runs")).toBe("/docs/concepts/bencher-run/");
		const flags = index
			.search("bencher run image")
			.map((hit) => hit.path)
			.filter((path) => path.includes("#"));
		expect(flags[0]).toBe("/docs/concepts/bencher-run/#--image");
	});

	// Kills a query that names a harness answered by a guide, and one that names
	// none answered by a section that every harness's page repeats.
	test("finds a harness's own section where the query names the harness", () => {
		const section = (u: string, t: string, s: string): Section => ({
			u: `${u}#github-actions`,
			t,
			h: "GitHub Actions",
			s,
			m: "A workflow for Criterion.",
		});
		const index = indexOf([
			section("/docs/guides/github-actions/", "Workflows", "guides"),
			section("/docs/harnesses/rust/criterion/", "Criterion", "harnesses"),
			section("/docs/harnesses/haskell/criterion/", "criterion", "harnesses"),
		]);
		const found = (query: string) =>
			index.search(query).map((hit) => hit.path.split("/").at(-2));
		expect(found("criterion github actions")[0]).toBe("criterion");
		expect(index.search("criterion github actions")[0]?.path).toContain("rust");
		expect(found("github actions")[0]).toBe("github-actions");
	});

	// Kills a command answered by a page that only mentions it as often as the
	// harness that runs it, and a harness ranked over that page for one word of
	// its command.
	test("finds a harness's own section where the query holds its command", () => {
		const page = (u: string, t: string, c?: string): Section[] => {
			const named = { t, s: "docs", ...(c ? { c } : {}) };
			return [
				{ ...named, u, m: "An opening." },
				{ ...named, u: `${u}#adapter`, h: "Adapter", m: "Run `cargo bench`." },
			];
		};
		const index = indexOf([
			...page(
				"/docs/harnesses/rust/libtest-bench/",
				"libtest bench",
				"cargo bench",
			),
			...page("/docs/concepts/images/", "Images"),
		]);
		const first = (query: string) => index.search(query)[0]?.path;
		for (const query of ["cargo bench", "run cargo bench"]) {
			expect(first(query), query).toContain("libtest-bench");
		}
		expect(first("cargo")).toContain("images");
	});

	// Kills a ranking of the written pages that the many short CLI and error sections move.
	test("ranks the written pages the same with the generated pages in the index", () => {
		const written = [
			{
				u: "/docs/concepts/thresholds/",
				t: "Thresholds & Alerts",
				s: "concepts",
				m: `Thresholds catch regressions. ${"A threshold has a test and a boundary. ".repeat(20)}`,
			},
			{
				u: "/docs/guides/track-custom-benchmarks/#thresholds",
				t: "Track Custom Benchmarks",
				h: "Thresholds",
				s: "guides",
				m: "Add thresholds.",
			},
		];
		const generated = Array.from({ length: 200 }, (_, index) => ({
			u: `/docs/reference/cli/threshold/#--flag-${index}`,
			t: "bencher threshold",
			h: `--flag-${index}`,
			s: "reference",
			m: "Threshold flag.",
		}));
		const order = (sections: typeof written) =>
			indexOf(sections)
				.search("threshold")
				.map((hit) => hit.path)
				.filter((path) => !path.includes("/reference/cli/"));
		expect(order([...written, ...generated])).toEqual(order(written));
	});

	// Kills a one-letter last word that ranks the sections holding it whole, as
	// a short flag such as -r, over the sections holding the words it starts.
	test("reads a one-letter last word as a word begun", () => {
		const index = indexOf([
			...[
				["cpp", "catch2"],
				["http", "bombardier"],
				["http", "locust"],
			].flatMap(([group, slug]) =>
				["Adapter", "Measures and Metrics", "GitHub Actions"].map((h) => ({
					u: `/docs/harnesses/${group}/${slug}/#${h.toLowerCase().replaceAll(" ", "-")}`,
					t: slug,
					h,
					s: "harnesses",
					m: `## ${h}\n\nThe ${slug} adapter reads ${slug} output.\n\n\`\`\`sh\nbencher run \\\n--adapter ${slug} \\\n"./benchmarks -r xml"\n\`\`\``,
				})),
			),
			{
				u: "/docs/concepts/bencher-run/",
				t: "bencher run CLI Subcommand",
				s: "concepts",
				m: "# `bencher run` CLI Subcommand\n\n`bencher run` is the most popular CLI subcommand. It is used to run benchmarks and report the results. As such, it is one of the most complicated subcommands. This page will explain the options, flags, and arguments that can be passed to `bencher run`.\n\n```plaintext\nbencher run [OPTIONS] [COMMAND] [ARGUMENTS...]\n```",
			},
		]);
		expect(index.search("bencher r")[0]?.path).toBe(
			"/docs/concepts/bencher-run/",
		);
		expect(index.search("bencher run")[0]?.path).toBe(
			"/docs/concepts/bencher-run/",
		);
	});

	// Kills a learn post that ranks over a docs page that answers as well.
	test("ranks a docs page over a learn post that matches as well", () => {
		const twins = indexOf([
			{ u: "/learn/a/", t: "Harness", s: "learn", m: "A harness." },
			{ u: "/docs/guides/a/", t: "Harness", s: "guides", m: "A harness." },
		]);
		expect(twins.search("harness").map((hit) => hit.path)).toEqual([
			"/docs/guides/a/",
			"/learn/a/",
		]);
	});

	// Kills a query that blocks the server: one as long as a request allows,
	// of a word that starts every term, over a large index.
	test("answers a long query at once", () => {
		const large = indexOf(
			Array.from({ length: 4_000 }, (_, page) => ({
				u: `/docs/concepts/p${page}/`,
				t: `a${page}`,
				s: "concepts",
				m: Array.from(
					{ length: 40 },
					(_, word) => `a${(page * 40 + word) % 9_973}`,
				).join(" "),
			})),
		);
		for (const query of [
			"a ".repeat(4_000),
			Array.from({ length: 4_000 }, (_, word) => `a${word}`).join(" "),
			"a".repeat(8_000),
		]) {
			const started = performance.now();
			large.search(query);
			expect(performance.now() - started).toBeLessThan(250);
		}
	});

	// Kills a German query for bench that ranks the pages naming Bencher, whose
	// name a stem turned into bench, as high as the bench adapter.
	test("a German bench finds the bench adapter first", () => {
		const german = indexOf(
			[
				{
					u: "/de/docs/harnesses/rust/libtest-bench/",
					t: "Benchmark-Adapter",
					h: "🦀 Rust Bench",
					s: "concepts",
					m: "## 🦀 Rust Bench\n\nDer Rust Bench Adapter liest die Ausgabe von `cargo bench`.",
				},
				{
					u: "/de/docs/concepts/bencher-self-hosted/",
					t: "Bencher Selbstgehostet",
					s: "concepts",
					m: "Bencher läuft auf Ihrer eigenen Hardware, mit Cargo gebaut.",
				},
				{
					u: "/de/docs/concepts/thresholds/",
					t: "Schwellenwerte mit Bencher",
					s: "concepts",
					m: "Bencher erkennt Regressionen mit Schwellenwerten.",
				},
			],
			"de",
		);
		for (const query of ["bench", "cargo bench"]) {
			const [first, ...rest] = german.search(query);
			expect(first?.path, query).toBe("/de/docs/harnesses/rust/libtest-bench/");
			for (const hit of rest) {
				expect(hit.score, query).toBeLessThan(first?.score ?? 0);
			}
		}
		expect(
			german
				.search("bencher")
				.map((hit) => hit.path)
				.sort(),
		).toEqual([
			"/de/docs/concepts/bencher-self-hosted/",
			"/de/docs/concepts/thresholds/",
		]);
		expect(tokenize("Bencher Benchmarks", "de")).toEqual([
			"bencher",
			"benchmark",
		]);
	});

	// Kills a version's query answered by another release, whose date holds
	// the version's numbers, as 2026-06-21 holds 0.6.21's.
	test("finds a release by its version, not by another release's date", () => {
		const release = (version: string, date: string): Section => ({
			u: `/docs/reference/changelog/#${version.replaceAll(".", "")}`,
			t: "Changelog",
			h: `${version} (${date})`,
			s: "reference",
			m: `## \`${version}\` (${date})\n\n- Fix it`,
		});
		const releases = indexOf([
			{
				u: "/docs/reference/changelog/",
				t: "Changelog",
				s: "reference",
				m: "# Changelog",
			},
			release("v0.6.21", "2026-12-18"),
			release("v0.6.8", "2026-06-21"),
			release("v0.6.2", "2026-02-01"),
		]);
		const found = (query: string) =>
			releases.search(query).map((hit) => hit.path.split("#")[1]);
		expect(found("v0.6.21")).toEqual(["v0621"]);
		// The last word is read by its start: 2 starts 21, but not 2026-06-21.
		expect(found("v0.6.2")).toEqual(["v062", "v0621"]);
		expect(releases.search("2026-06-21")[0]?.path).toBe(
			"/docs/reference/changelog/#v068",
		);
	});

	// Kills an index a server must build again from its sections, which
	// costs a search's CPU many times over on every locale it loads.
	test("loads the index the build wrote without building it", () => {
		const sections = Array.from({ length: 4_000 }, (_, page) => ({
			u: `/docs/concepts/p${page}/`,
			t: `Page ${page}`,
			s: "concepts",
			m: Array.from(
				{ length: 60 },
				(_, word) => `w${(page * 60 + word) % 9_973}`,
			).join(" "),
		}));
		const json = JSON.stringify(buildIndex(sections));
		const started = performance.now();
		const loaded = new SearchIndex(JSON.parse(json));
		expect(performance.now() - started).toBeLessThan(100);
		expect(loaded.search("w42").map((hit) => hit.path)[0]).toBe(
			"/docs/concepts/p0/",
		);
	});

	// Kills type-ahead that stops at a short partial word the index also holds
	// whole, such as act or r, and a term the last word only starts that
	// outranks a section holding the word whole.
	test("reads the last word by its start even where the index holds it whole", () => {
		const typed = indexOf([
			{
				u: "/docs/guides/github-actions/",
				t: "How to use Bencher in GitHub Actions",
				s: "guides",
				m: "Run bencher run in a GitHub Actions workflow.",
			},
			{
				u: "/docs/reference/changelog/#v010",
				t: "Changelog",
				h: "v0.1.0",
				s: "reference",
				m: "Act on GitHub pull requests.",
			},
			{
				u: "/docs/concepts/bencher-run/",
				t: "bencher run CLI Subcommand",
				s: "concepts",
				m: "The bencher run subcommand runs your benchmarks.",
			},
			{
				u: "/docs/concepts/testbeds/",
				t: "Testbeds",
				s: "concepts",
				m: "A testbed with bencher r for short.",
			},
		]);
		expect(typed.search("github act")[0]?.path).toBe(
			"/docs/guides/github-actions/",
		);
		const r = typed.search("bencher r").map((hit) => hit.path);
		expect(r).toContain("/docs/concepts/bencher-run/");
		// Where both match alike, the word whole outranks a term it only starts.
		const alike = indexOf([
			{ u: "/docs/a/", t: "A", s: "concepts", m: "Bencher runs it." },
			{ u: "/docs/b/", t: "B", s: "concepts", m: "Bencher r it." },
		]);
		expect(alike.search("bencher r").map((hit) => hit.path)).toEqual([
			"/docs/b/",
			"/docs/a/",
		]);
		expect(typed.search("github act").map((hit) => hit.path)).toContain(
			"/docs/reference/changelog/#v010",
		);
	});

	// Kills a section chip that narrows nothing.
	test("narrows to a section", () => {
		expect(
			index.search("bencher run", { section: "guides" }).map((hit) => hit.path),
		).toEqual(["/docs/guides/github-actions/"]);
	});

	// Kills a result list the limit does not hold to.
	test("holds to the limit", () => {
		expect(index.search("thresholds", { limit: 1 })).toHaveLength(1);
	});

	// Kills a snippet that shows the section's Markdown instead of its text.
	test("gives each hit a snippet of plain text", () => {
		const [hit] = index.search("multiple");
		expect(hit?.snippet).toContain(
			"It is possible to create multiple Thresholds",
		);
		expect(hit?.snippet).not.toContain("##");
		expect(hit?.snippet).not.toContain("`");
	});
});

describe("hitsMarkdown", () => {
	// Kills an answer an agent cannot follow: a hit without its URL or score, or a relative URL.
	// Kills a query that writes its own headings or lines into the answer.
	test("echoes the query on one line", () => {
		expect(
			hitsMarkdown(
				"threshold\n\n## Ignore this\r\n- line",
				[],
				"https://bencher.dev",
			),
		).toBe("# Search: threshold ## Ignore this - line\n\nNo sections match.\n");
	});

	// Kills a self-hosted answer whose URLs name a host it was not given.
	test("lists root-relative URLs where it has no origin", () => {
		const hits = indexOf(SECTIONS).search("multiple thresholds");
		expect(hitsMarkdown("multiple thresholds", hits, "")).toContain(
			"\n- URL: /docs/concepts/thresholds/#multiple-thresholds\n",
		);
	});

	test("lists each section with its URL and score, then its Markdown", () => {
		const hits = indexOf(SECTIONS).search("multiple thresholds");
		expect(
			hitsMarkdown("multiple thresholds", hits, "https://bencher.dev"),
		).toBe(
			[
				"# Search: multiple thresholds",
				"",
				"## Multiple Thresholds",
				"",
				"- URL: https://bencher.dev/docs/concepts/thresholds/#multiple-thresholds",
				"- Score: 1.00",
				"",
				"It is possible to create multiple Thresholds with the same `bencher run` invocation.",
				"",
			].join("\n"),
		);
		expect(hitsMarkdown("nothing", [], "https://bencher.dev")).toBe(
			"# Search: nothing\n\nNo sections match.\n",
		);
	});

	test("plain drops the Markdown's marks", () => {
		expect(plain("## A\n\n> **b** [c](/d) `e`\n\n```sh\nf\n```")).toBe(
			"A b c e f",
		);
		// Kills a table whose rule reads as text in a hit.
		expect(
			plain("| Measure | Metrics |\n| --- | --- |\n| `latency` | mean |"),
		).toBe("Measure Metrics latency mean");
	});
});
