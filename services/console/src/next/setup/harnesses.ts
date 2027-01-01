/** Each group of harnesses, as the docs list them: its path, its name, and what is in it. */
const GROUPS: readonly (readonly [
	path: string,
	name: string,
	harnesses: readonly string[],
])[] = [
	["custom", "Custom", ["BMF JSON", "Build Time", "File Size"]],
	["c-sharp", "C#", ["BenchmarkDotNet"]],
	["cpp", "C++", ["Catch2", "Google Benchmark", "nanobench"]],
	["dart", "Dart", ["benchmark_harness"]],
	["go", "Go", ["go test -bench"]],
	["haskell", "Haskell", ["criterion"]],
	["java", "Java", ["JMH"]],
	[
		"js",
		"JavaScript",
		[
			"Benchmark.js",
			"console.time",
			"Deno bench",
			"mitata",
			"Reassure",
			"tinybench",
			"Vitest",
		],
	],
	["kotlin", "Kotlin", ["kotlinx-benchmark"]],
	["php", "PHP", ["PHPBench"]],
	["python", "Python", ["asv", "pyperf", "pytest-benchmark"]],
	["ruby", "Ruby", ["Benchmark", "benchmark-ips"]],
	["rust", "Rust", ["Criterion", "Divan", "Gungraun", "Iai", "libtest bench"]],
	["shell", "Shell", ["Hyperfine", "time"]],
	["swift", "Swift", ["package-benchmark"]],
	[
		"http",
		"HTTP",
		[
			"Artillery",
			"autocannon",
			"bombardier",
			"Fortio",
			"Gatling",
			"hey",
			"JMeter",
			"k6",
			"Locust",
			"oha",
			"Vegeta",
			"wrk",
		],
	],
	["grpc", "gRPC", ["ghz"]],
	["network", "Network", ["iperf3"]],
	["storage", "Storage", ["fio"]],
	["web", "Web", ["Lighthouse"]],
];

const slugOf = (name: string) =>
	name
		.toLowerCase()
		.replace(/[^a-z0-9]+/g, "-")
		.replace(/^-|-$/g, "");

/**
 * Every harness, with its page in the docs. The registry that the docs read is
 * more than 100 KB, so this list repeats its names, and a test compares the two.
 */
export const HARNESSES: readonly { label: string; href: string }[] =
	GROUPS.flatMap(([path, group, harnesses]) =>
		harnesses.map((name) => ({
			label: `${group} · ${name}`,
			href: `/docs/harnesses/${path}/${slugOf(name)}/`,
		})),
	);

/** The one harness that By hand has the commands of. */
export const CRITERION = "/docs/harnesses/rust/criterion/";
