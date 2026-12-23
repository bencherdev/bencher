import { Adapter } from "../../types/bencher";

/** The quickstart's harnesses, by language, in the order it lists them. */
export const HARNESSES: readonly { language: string; adapters: Adapter[] }[] = [
	{ language: "C#", adapters: [Adapter.CSharpDotNet] },
	{ language: "C++", adapters: [Adapter.CppGoogle, Adapter.CppCatch2] },
	{ language: "Dart", adapters: [Adapter.DartBenchmarkHarness] },
	{ language: "Go", adapters: [Adapter.GoBench] },
	{ language: "Java", adapters: [Adapter.JavaJmh] },
	{
		language: "JavaScript",
		adapters: [
			Adapter.JsBenchmark,
			Adapter.JsTime,
			Adapter.JsVitest,
			Adapter.JsDeno,
			Adapter.JsMitata,
			Adapter.JsTinybench,
		],
	},
	{ language: "Python", adapters: [Adapter.PythonAsv, Adapter.PythonPytest] },
	{
		language: "Ruby",
		adapters: [Adapter.RubyBenchmark, Adapter.RubyBenchmarkIps],
	},
	{
		language: "Rust",
		adapters: [
			Adapter.RustBench,
			Adapter.RustDivan,
			Adapter.RustCriterion,
			Adapter.RustGungraun,
			Adapter.RustIai,
		],
	},
	{ language: "Shell", adapters: [Adapter.ShellHyperfine] },
	{ language: "JSON", adapters: [Adapter.Json] },
];

/** Every harness the quickstart offers. */
export const HARNESS_ADAPTERS = HARNESSES.flatMap(({ adapters }) => adapters);
