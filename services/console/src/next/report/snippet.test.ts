import { execFileSync } from "node:child_process";
import { describe, expect, test } from "vitest";
import { Adapter } from "../../types/bencher";
import { type SnippetLine, cliAdapter, thresholdSnippets } from "./snippet";

const PLACE = {
	project: "hashbrown",
	branch: "main",
	testbed: "linux-x86-64",
	adapter: Adapter.Json,
};

type TestLine = SnippetLine & { benchmark: string };

const line = (
	parameters: SnippetLine["parameters"],
	more: Partial<TestLine> = {},
): TestLine => ({
	benchmark: "blake3",
	parameters,
	measure: "latency",
	metric: "value",
	...more,
});

const THIS = line({ input_bytes: 65536, threads: 1, simd: "avx2" });

/** The argv `bencher` receives when a shell runs the snippet. */
const argv = (text: string): string[] =>
	execFileSync("sh", ["-c", `bencher() { printf '%s\\0' "$@"; }\n${text}`], {
		encoding: "utf8",
	})
		.split("\0")
		.slice(0, -1);

/** The key `bencher` finds in its environment when a shell runs the snippet. */
const apiKey = (text: string): string =>
	execFileSync(
		"sh",
		["-c", `bencher() { printf '%s' "$BENCHER_API_KEY"; }\n${text}`],
		{ encoding: "utf8", env: {} },
	);

// `--adapter` values `bencher run` takes; a snippet spells `json_v0` and `json_v1` as `json`.
const CLI_ADAPTERS = new Set([
	"magic",
	"json",
	"c_sharp_dot_net",
	"cpp_catch2",
	"cpp_google",
	"cpp_nanobench",
	"dart_benchmark_harness",
	"go_bench",
	"http_autocannon",
	"http_fortio",
	"http_bombardier",
	"http_jmeter",
	"http_artillery",
	"http_gatling",
	"http_hey",
	"grpc_ghz",
	"http_k6",
	"http_wrk",
	"http_oha",
	"http_vegeta",
	"http_locust",
	"haskell_criterion",
	"java_jmh",
	"js_benchmark",
	"js_deno",
	"js_mitata",
	"js_reassure",
	"js_time",
	"js_tinybench",
	"js_vitest",
	"kotlin_kotlinx",
	"php_phpbench",
	"python_asv",
	"python_pyperf",
	"python_pytest",
	"ruby_benchmark",
	"ruby_benchmark_ips",
	"rust_bench",
	"rust_criterion",
	"rust_divan",
	"rust_iai",
	"rust_gungraun",
	"shell_hyperfine",
	"shell_time",
	"storage_fio",
	"network_iperf3",
	"swift_benchmark",
	"web_lighthouse",
]);

const COMMON = [
	"run",
	"--project",
	"hashbrown",
	"--branch",
	"main",
	"--testbed",
	"linux-x86-64",
	"--adapter",
	"json",
];

describe("thresholdSnippets", () => {
	// Kills a dropped flag, a broken line continuation, or the key left out.
	test("the exact threshold names this line's metric and parameters", () => {
		const { exact } = thresholdSnippets(PLACE, THIS, [THIS]);
		expect(apiKey(exact?.text ?? "")).toMatch(/^bencher_run_/);
		expect(argv(exact?.text ?? "")).toEqual([
			...COMMON,
			"--threshold-measure",
			"latency",
			"--threshold-metric",
			"value",
			"--threshold-parameters",
			'{"input_bytes": 65536, "simd": "avx2", "threads": 1}',
			"--threshold-test",
			"percentage",
			"--threshold-max-sample-size",
			"1",
			"--threshold-upper-boundary",
			"0.20",
			"--file",
			"results.json",
		]);
	});

	// Kills a simpler threshold without a metric, which a version 1 project refuses.
	test("the simpler threshold keeps the metric and drops the parameters", () => {
		const { simple } = thresholdSnippets(PLACE, THIS, [THIS]);
		expect(apiKey(simple.text)).toMatch(/^bencher_run_/);
		expect(argv(simple.text)).toEqual([
			...COMMON,
			"--threshold-measure",
			"latency",
			"--threshold-metric",
			"value",
			"--threshold-test",
			"percentage",
			"--threshold-max-sample-size",
			"1",
			"--threshold-upper-boundary",
			"0.20",
			"--file",
			"results.json",
		]);
	});

	// Kills a changepoint threshold with the percentage's sample size, without its
	// significance, or whose flags come in an order that parts it from its test.
	test("a changepoint threshold takes the place of the percentage in both", () => {
		const { exact, simple } = thresholdSnippets(
			{ ...PLACE, changepoint: true },
			THIS,
			[THIS],
		);
		const model = [
			"--threshold-test",
			"changepoint",
			"--threshold-max-sample-size",
			"64",
			"--threshold-upper-boundary",
			"0.05",
			"--threshold-significance",
			"0.001",
			"--file",
			"results.json",
		];
		const names = [
			"--threshold-measure",
			"latency",
			"--threshold-metric",
			"value",
		];
		expect(argv(exact?.text ?? "")).toEqual([
			...COMMON,
			...names,
			"--threshold-parameters",
			'{"input_bytes": 65536, "simd": "avx2", "threads": 1}',
			...model,
		]);
		expect(argv(simple.text)).toEqual([...COMMON, ...names, ...model]);
		for (const { code } of [exact ?? simple, simple]) {
			expect(code.filter(({ flag }) => flag).at(-1)?.text).toContain(
				"--threshold-significance 0.001",
			);
		}
	});

	// Kills a changepoint threshold with a shared runner's percentage boundary,
	// on the side the project does not guard, or that loses one of two sides.
	test.each([
		["lower", ["--threshold-lower-boundary 0.05"]],
		["upper", ["--threshold-upper-boundary 0.05"]],
		[
			"both",
			["--threshold-lower-boundary 0.05", "--threshold-upper-boundary 0.05"],
		],
	] as const)(
		"a changepoint threshold guards %s at 0.05 on any machine",
		(guard, sides) => {
			const checked = line({ threads: 4 }, { guard });
			for (const bareMetal of [false, true]) {
				const { simple } = thresholdSnippets(
					{ ...PLACE, bareMetal, changepoint: true },
					THIS,
					[THIS, checked],
				);
				expect(
					simple.text.match(/--threshold-(lower|upper)-boundary \S+/g),
				).toEqual(sides);
			}
		},
	);

	// Kills a pull request's second push compared with its own first, a name the
	// shell would split, a flag a branch with no start point does not have, and
	// a row marked as part of the threshold.
	test("a branch with a start point starts from it again on each run", () => {
		for (const startPoint of ["main", "it's my $BASE"]) {
			const { exact, simple } = thresholdSnippets(
				{ ...PLACE, startPoint },
				THIS,
				[THIS],
			);
			for (const snippet of [exact, simple]) {
				expect(argv(snippet?.text ?? "").slice(3, 9)).toEqual([
					"--branch",
					"main",
					"--start-point",
					startPoint,
					"--start-point-reset",
					"--testbed",
				]);
				expect(
					snippet?.code.filter(
						({ text, flag }) => flag && text.includes("--start-point"),
					),
				).toEqual([]);
			}
		}
		const { exact, simple } = thresholdSnippets(PLACE, THIS, [THIS]);
		expect(exact?.text).not.toContain("--start-point");
		expect(simple.text).not.toContain("--start-point");
	});

	// Kills a self-hosted run sent to Bencher Cloud.
	test("names the API on a self-hosted server", () => {
		const host = "https://bencher.example.com:6610";
		const { exact, simple } = thresholdSnippets({ ...PLACE, host }, THIS, [
			THIS,
		]);
		for (const snippet of [exact, simple]) {
			const args = argv(snippet?.text ?? "");
			expect(args.slice(1, 5)).toEqual([
				"--project",
				"hashbrown",
				"--host",
				host,
			]);
		}
	});

	// Kills highlighting the wrong rows, or copying text the sheet does not show.
	test("flags the threshold rows and copies every row", () => {
		const { exact, simple } = thresholdSnippets(PLACE, THIS, [THIS]);
		for (const snippet of [exact, simple]) {
			expect(snippet?.code.map(({ text }) => text).join("\n")).toBe(
				snippet?.text,
			);
			expect(
				snippet?.code
					.filter(({ flag }) => flag)
					.map(({ text }) => text.trim().split(" ")[0]),
			).toEqual([
				"--threshold-measure",
				"--threshold-metric",
				...(snippet === exact ? ["--threshold-parameters"] : []),
				"--threshold-test",
				"--threshold-max-sample-size",
				"--threshold-upper-boundary",
			]);
		}
	});

	// Kills matching by benchmark, by exact parameters, by loose equality, or across metrics and measures.
	test("each threshold checks the lines of its measure and metric that its parameters match", () => {
		const wider = line({
			input_bytes: 65536,
			threads: 1,
			simd: "avx2",
			unroll: true,
		});
		const otherBenchmark = line(
			{ threads: 1, simd: "avx2", input_bytes: 65536 },
			{ benchmark: "sha256" },
		);
		const otherValue = line({ input_bytes: 65536, threads: 4, simd: "avx2" });
		const missingKey = line({ input_bytes: 65536, simd: "avx2" });
		const stringly = line({ input_bytes: "65536", threads: 1, simd: "avx2" });
		const otherMetric = line(
			{ input_bytes: 65536, threads: 1, simd: "avx2" },
			{ metric: "p99" },
		);
		const otherMeasure = line(
			{ input_bytes: 65536, threads: 1, simd: "avx2" },
			{ measure: "throughput" },
		);
		const lines = [
			otherValue,
			THIS,
			wider,
			otherBenchmark,
			missingKey,
			stringly,
			otherMetric,
			otherMeasure,
		];
		const { exact, simple } = thresholdSnippets(PLACE, THIS, lines);
		expect(exact?.checks).toEqual([THIS, wider, otherBenchmark]);
		expect(simple.checks).toEqual([
			otherValue,
			THIS,
			wider,
			otherBenchmark,
			missingKey,
			stringly,
		]);
	});

	// Kills an exact threshold that is really the simpler one, or a parameters filter of `{}`.
	test("a line with no parameters has only the simpler threshold", () => {
		const bare = line({});
		const other = line({ threads: 4 });
		const { exact, simple } = thresholdSnippets(PLACE, bare, [bare, other]);
		expect(exact).toBeNull();
		expect(simple.checks).toEqual([bare, other]);
		expect(simple.text).not.toContain("--threshold-parameters");
	});

	// Kills unquoted or wrongly escaped values, which the shell would split or end early.
	test("quotes every value the shell would otherwise change", () => {
		const parameters = {
			name: 'it\'s "fine" $HOME `x` \\ 名前',
			"10": 1.5,
			"9": false,
		};
		const tricky = line(parameters, { metric: "p99 tail" });
		const { exact } = thresholdSnippets(PLACE, tricky, [tricky]);
		const args = argv(exact?.text ?? "");
		const at = (flag: string) => args[args.indexOf(flag) + 1];
		expect(at("--threshold-metric")).toBe("p99 tail");
		expect(JSON.parse(at("--threshold-parameters") ?? "")).toEqual(parameters);
	});

	describe("the guarded side", () => {
		const boundaries = (snippet: { text: string }) =>
			argv(snippet.text).filter((arg) => arg.endsWith("-boundary"));

		// Kills ignoring how the project already guards this measure.
		test("follows another threshold on the same measure", () => {
			const checked = line({ threads: 4 }, { metric: "p99", guard: "lower" });
			const { simple } = thresholdSnippets(PLACE, THIS, [THIS, checked]);
			expect(boundaries(simple)).toEqual(["--threshold-lower-boundary"]);
		});

		// Kills a two-sided threshold losing a side.
		test("keeps both sides when that threshold guards both", () => {
			const checked = line({ threads: 4 }, { guard: "both" });
			const { exact } = thresholdSnippets(PLACE, THIS, [THIS, checked]);
			expect(boundaries(exact ?? { text: "" })).toEqual([
				"--threshold-lower-boundary",
				"--threshold-upper-boundary",
			]);
		});

		// Kills taking the side from another measure.
		test("ignores thresholds on other measures", () => {
			const elsewhere = line(
				{ threads: 4 },
				{ measure: "instructions", guard: "lower" },
			);
			const { simple } = thresholdSnippets(PLACE, THIS, [THIS, elsewhere]);
			expect(boundaries(simple)).toEqual(["--threshold-upper-boundary"]);
		});

		// Kills guarding a measure where a rise is better against rising, such as
		// any one of these dropped from the list.
		test.each([
			"throughput",
			"bytes-throughput",
			"iteration-throughput",
			"check-ratio",
			"check-passes",
			"success-ratio",
			"responses-2xx",
			"grpc-status-ok",
			"bits-throughput",
			"category-score",
		])("guards %s from below", (measure) => {
			const fast = line({ threads: 1 }, { measure });
			const { simple } = thresholdSnippets(PLACE, fast, [fast]);
			expect(boundaries(simple)).toEqual(["--threshold-lower-boundary"]);
		});
	});

	// Kills a Bare Metal report whose snippet lets a regression of 20% pass, and a
	// shared or an unknown machine's held to 5%, which its noise crosses.
	test("takes the boundary from the machine and the measure", () => {
		const boundary = (
			place: Parameters<typeof thresholdSnippets>[0],
			of: TestLine,
		) => {
			const args = argv(thresholdSnippets(place, of, [of]).simple.text);
			return args[args.indexOf("--threshold-upper-boundary") + 1];
		};
		expect(boundary(PLACE, THIS)).toBe("0.20");
		expect(boundary({ ...PLACE, bareMetal: true }, THIS)).toBe("0.05");
		expect(boundary(PLACE, line({}, { measure: "file-size" }))).toBe("0.05");
		expect(
			boundary(
				{ ...PLACE, adapter: Adapter.RustGungraun },
				line({}, { measure: "instructions" }),
			),
		).toBe("0.05");
	});
});

describe("the adapter", () => {
	const adapterOf = (adapter: Adapter) => {
		const { exact, simple } = thresholdSnippets({ ...PLACE, adapter }, THIS, [
			THIS,
		]);
		return [exact, simple].map((snippet) => {
			const args = argv(snippet?.text ?? "");
			return args[args.indexOf("--adapter") + 1];
		});
	};

	// Kills a snippet that names `json` for every report, which reads a
	// harness's output as JSON and fails the run.
	test("names the report's harness, as the CLI spells it", () => {
		expect(adapterOf(Adapter.RustCriterionJson)).toEqual([
			"rust_criterion",
			"rust_criterion",
		]);
		expect(adapterOf(Adapter.RustDivan)).toEqual(["rust_divan", "rust_divan"]);
	});

	// Kills a report's adapter passed through as stored, which the CLI refuses
	// for a language, or a fixed adapter in place of the report's.
	test("names magic for a magic or a language report, and json for a json report", () => {
		expect(adapterOf(Adapter.Magic)).toEqual(["magic", "magic"]);
		expect(adapterOf(Adapter.Rust)).toEqual(["magic", "magic"]);
		expect(adapterOf(Adapter.Json)).toEqual(["json", "json"]);
		expect(adapterOf(Adapter.JsonV1)).toEqual(["json", "json"]);
	});
});

describe("cliAdapter", () => {
	// Kills a stored adapter passed through to `--adapter`, which the CLI
	// refuses, or one spelled as a different harness.
	test("every stored adapter is one the CLI takes, for the same harness", () => {
		for (const adapter of Object.values(Adapter)) {
			const cli = cliAdapter(adapter);
			expect(CLI_ADAPTERS.has(cli), adapter).toBe(true);
			if (CLI_ADAPTERS.has(adapter)) {
				expect(cli).toBe(adapter);
			}
		}
		expect(cliAdapter(Adapter.JsonV0)).toBe("json");
		expect(cliAdapter(Adapter.ShellHyperfineV2)).toBe("shell_hyperfine");
		expect(cliAdapter(Adapter.RustGungraunJson)).toBe("rust_gungraun");
		expect(cliAdapter(Adapter.Python)).toBe("magic");
		expect(cliAdapter(Adapter.HttpK6Json)).toBe("http_k6");
		expect(cliAdapter(Adapter.HttpK6JsonSummary)).toBe("http_k6");
		expect(cliAdapter(Adapter.HttpOhaJson)).toBe("http_oha");
		expect(cliAdapter(Adapter.HttpOhaText)).toBe("http_oha");
		expect(cliAdapter(Adapter.HttpVegetaJson)).toBe("http_vegeta");
		expect(cliAdapter(Adapter.HttpVegetaText)).toBe("http_vegeta");
		expect(cliAdapter(Adapter.HttpLocustCsv)).toBe("http_locust");
		expect(cliAdapter(Adapter.HttpLocustJson)).toBe("http_locust");
		expect(cliAdapter(Adapter.GrpcGhzJson)).toBe("grpc_ghz");
		expect(cliAdapter(Adapter.GrpcGhzText)).toBe("grpc_ghz");
		expect(cliAdapter(Adapter.ShellTimeGnu)).toBe("shell_time");
		expect(cliAdapter(Adapter.ShellTimePosix)).toBe("shell_time");
	});
});
