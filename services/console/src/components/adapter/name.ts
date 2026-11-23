import { type Language, defaultLang } from "../../i18n/ui";
import { Adapter } from "../../types/bencher";

export const adapterName = (adapter: Adapter): string => {
	switch (adapter) {
		case Adapter.Magic:
			return "Magic";
		case Adapter.Json:
		case Adapter.JsonV0:
		case Adapter.JsonV1:
			return "JSON";
		case Adapter.RustBench:
		case Adapter.RustBenchJson:
		case Adapter.RustBenchText:
			return "libtest bench";
		case Adapter.RustCriterion:
		case Adapter.RustCriterionJson:
		case Adapter.RustCriterionText:
			return "Criterion";
		case Adapter.RustIai:
			return "Iai";
		case Adapter.RustGungraun:
		case Adapter.RustGungraunStdout:
		case Adapter.RustGungraunJson:
			return "Gungraun";
		case Adapter.RustDivan:
			return "Divan";
		case Adapter.CppGoogle:
			return "Google Benchmark";
		case Adapter.CppCatch2:
		case Adapter.CppCatch2Xml:
		case Adapter.CppCatch2Text:
			return "Catch2";
		case Adapter.CppNanobench:
		case Adapter.CppNanobenchJson:
		case Adapter.CppNanobenchText:
			return "nanobench";
		case Adapter.DartBenchmarkHarness:
			return "benchmark_harness";
		case Adapter.GoBench:
		case Adapter.GoBenchJson:
		case Adapter.GoBenchText:
			return "go test -bench";
		case Adapter.HttpFortio:
			return "Fortio";
		case Adapter.GrpcGhz:
		case Adapter.GrpcGhzJson:
		case Adapter.GrpcGhzText:
			return "ghz";
		case Adapter.HttpK6:
		case Adapter.HttpK6Json:
		case Adapter.HttpK6JsonSummary:
			return "k6";
		case Adapter.HttpWrk:
			return "wrk";
		case Adapter.HttpOha:
		case Adapter.HttpOhaJson:
		case Adapter.HttpOhaText:
			return "oha";
		case Adapter.HttpVegeta:
		case Adapter.HttpVegetaJson:
		case Adapter.HttpVegetaText:
			return "Vegeta";
		case Adapter.HttpAutocannon:
			return "autocannon";
		case Adapter.HttpBombardier:
			return "bombardier";
		case Adapter.HttpLocust:
		case Adapter.HttpLocustCsv:
		case Adapter.HttpLocustJson:
			return "Locust";
		case Adapter.HttpJmeter:
			return "Apache JMeter";
		case Adapter.HttpArtillery:
			return "Artillery";
		case Adapter.HttpGatling:
			return "Gatling";
		case Adapter.HttpHey:
			return "hey";
		case Adapter.HaskellCriterion:
			return "criterion";
		case Adapter.JavaJmh:
			return "Java Microbenchmark Harness (JMH)";
		case Adapter.CSharpDotNet:
			return "BenchmarkDotNet";
		case Adapter.JsBenchmark:
			return "Benchmark.js";
		case Adapter.JsTime:
			return "console.time/console.timeEnd";
		case Adapter.JsVitest:
		case Adapter.JsVitestV1:
		case Adapter.JsVitestV5:
			return "Vitest";
		case Adapter.JsDeno:
			return "Deno bench";
		case Adapter.JsMitata:
			return "mitata";
		case Adapter.JsTinybench:
			return "tinybench";
		case Adapter.JsReassure:
			return "Reassure";
		case Adapter.KotlinKotlinx:
			return "kotlinx-benchmark";
		case Adapter.PhpPhpbench:
			return "PHPBench";
		case Adapter.PythonAsv:
		case Adapter.PythonAsvJson:
		case Adapter.PythonAsvText:
			return "airspeed velocity";
		case Adapter.PythonPytest:
			return "pytest-benchmark";
		case Adapter.PythonPyperf:
			return "pyperf";
		case Adapter.RubyBenchmark:
			return "Benchmark";
		case Adapter.RubyBenchmarkIps:
			return "benchmark-ips";
		case Adapter.ShellHyperfine:
		case Adapter.ShellHyperfineV1:
		case Adapter.ShellHyperfineV2:
			return "Hyperfine";
		case Adapter.ShellTime:
		case Adapter.ShellTimeGnu:
		case Adapter.ShellTimePosix:
			return "time";
		case Adapter.StorageFio:
		case Adapter.StorageFioJson:
		case Adapter.StorageFioText:
			return "fio";
		case Adapter.NetworkIperf3:
			return "iperf3";
		case Adapter.SwiftBenchmark:
		case Adapter.SwiftBenchmarkInflux:
		case Adapter.SwiftBenchmarkText:
			return "package-benchmark";
		case Adapter.WebLighthouse:
			return "Lighthouse";
	}
};

export const adapterCommand = (isConsole: boolean, adapter: null | Adapter) => {
	const host = isConsole ? "" : " --host http://localhost:6610";

	switch (adapter) {
		case Adapter.RustBench:
		case Adapter.RustBenchJson:
		case Adapter.RustBenchText:
			return `bencher run${host} "cargo +nightly bench"`;
		case Adapter.RustCriterion:
		case Adapter.RustCriterionJson:
		case Adapter.RustCriterionText:
		case Adapter.RustIai:
		case Adapter.RustGungraun:
		case Adapter.RustGungraunStdout:
		case Adapter.RustGungraunJson:
		case Adapter.RustDivan:
			return `bencher run${host} "cargo bench"`;
		case Adapter.CppGoogle:
			return `bencher run${host} "./benchmarks --benchmark_format=json"`;
		case Adapter.CppCatch2:
		case Adapter.CppCatch2Xml:
		case Adapter.CppCatch2Text:
			return `bencher run${host} "./benchmarks -r xml"`;
		case Adapter.CppNanobench:
		case Adapter.CppNanobenchJson:
		case Adapter.CppNanobenchText:
			return `bencher run${host} "./benchmarks"`;
		case Adapter.DartBenchmarkHarness:
			return `bencher run${host} --adapter dart_benchmark_harness "dart run benchmark/benchmark.dart"`;
		case Adapter.GoBench:
		case Adapter.GoBenchJson:
		case Adapter.GoBenchText:
			return `bencher run${host} "go test -bench ."`;
		case Adapter.HttpFortio:
			return `bencher run${host} "fortio load -json - -allow-initial-errors -t 30s http://localhost:8080/"`;
		case Adapter.GrpcGhz:
		case Adapter.GrpcGhzJson:
		case Adapter.GrpcGhzText:
			return `bencher run${host} "ghz --insecure --call helloworld.Greeter.SayHello -n 2000 -O json localhost:50051"`;
		case Adapter.HttpK6:
		case Adapter.HttpK6Json:
		case Adapter.HttpK6JsonSummary:
			return `bencher run${host} --file summary.json "k6 run --quiet --new-machine-readable-summary --summary-export summary.json script.js"`;
		case Adapter.HttpWrk:
			return `bencher run${host} "wrk -t2 -c10 -d30s --latency http://localhost:8080/"`;
		case Adapter.HttpOha:
		case Adapter.HttpOhaJson:
		case Adapter.HttpOhaText:
			return `bencher run${host} "oha -z 30s --output-format json http://localhost:8080/"`;
		case Adapter.HttpVegeta:
		case Adapter.HttpVegetaJson:
		case Adapter.HttpVegetaText:
			return `bencher run${host} "echo 'GET http://localhost:8080/' | vegeta attack -duration=30s | vegeta report -type=json"`;
		case Adapter.HttpAutocannon:
			return `bencher run${host} "autocannon --json http://localhost:8080/"`;
		case Adapter.HttpBombardier:
			return `bencher run${host} "bombardier -c 10 -d 30s -l -p r -o json http://localhost:8080/"`;
		case Adapter.HttpLocust:
		case Adapter.HttpLocustCsv:
		case Adapter.HttpLocustJson:
			return `bencher run${host} --file results_stats.csv "locust --headless -u 10 -r 10 -t 1m -H http://localhost:8080 --only-summary --csv results"`;
		case Adapter.HttpJmeter:
			return `bencher run${host} --file report/statistics.json "jmeter -n -f -t plan.jmx -l results.jtl -e -o report"`;
		case Adapter.HttpArtillery:
			return `bencher run${host} --file report.json "artillery run --output report.json script.yml"`;
		case Adapter.HttpGatling:
			return `bencher run${host} "mvn gatling:test -Dgatling.simulationClass=example.BasicSimulation"`;
		case Adapter.HttpHey:
			return `bencher run${host} "hey -n 200 -c 50 http://localhost:8080/"`;
		case Adapter.HaskellCriterion:
			return `bencher run${host} --file results.json "cabal bench --benchmark-options='--json results.json'"`;
		case Adapter.JavaJmh:
			return `bencher run${host} --file results.json "java -jar benchmarks.jar -rf json -rff results.json"`;
		case Adapter.CSharpDotNet:
			return `bencher run${host} --file BenchmarkDotNet.Artifacts/results/Benchmarks-report-full-compressed.json "dotnet run -c Release -- --exporters json --filter '*'"`;
		case Adapter.JsBenchmark:
		case Adapter.JsTime:
			return `bencher run${host} "node benchmark.js"`;
		case Adapter.JsVitest:
		case Adapter.JsVitestV5:
			return `bencher run${host} --file results.json "vitest bench --run --reporter=json --outputFile=results.json"`;
		case Adapter.JsVitestV1:
			return `bencher run${host} --file results.json "vitest bench --run --outputJson results.json"`;
		case Adapter.JsDeno:
			return `bencher run${host} "deno bench --json"`;
		case Adapter.JsMitata:
			return `bencher run${host} "node benchmarks.mjs"`;
		case Adapter.JsTinybench:
			return `bencher run${host} "node benchmarks.js"`;
		case Adapter.JsReassure:
			return `bencher run${host} --file .reassure/current.perf "npx reassure"`;
		case Adapter.KotlinKotlinx:
			return `bencher run${host} --file results.json "rm -rf build/reports/benchmarks && ./gradlew jsBenchmark && cp build/reports/benchmarks/main/*/js.json results.json"`;
		case Adapter.PhpPhpbench:
			return `bencher run${host} --file results.xml "vendor/bin/phpbench run --dump-file=results.xml"`;
		case Adapter.PythonAsv:
		case Adapter.PythonAsvJson:
		case Adapter.PythonAsvText:
			return `bencher run${host} "asv run"`;
		case Adapter.PythonPytest:
			return `bencher run${host} --file results.json "pytest --benchmark-max-time 0.02 --benchmark-json results.json benchmarks.py"`;
		case Adapter.PythonPyperf:
			return `bencher run${host} --file results.json "python benchmarks.py -o results.json"`;
		case Adapter.RubyBenchmark:
			return `bencher run${host} "ruby benchmarks.rb"`;
		case Adapter.RubyBenchmarkIps:
			return `bencher run${host} --file results.json "ruby benchmarks.rb"`;
		case Adapter.ShellHyperfine:
		case Adapter.ShellHyperfineV1:
		case Adapter.ShellHyperfineV2:
			return `bencher run${host} --file results.json "hyperfine --export-json results.json 'sleep 0.1'"`;
		case Adapter.ShellTime:
		case Adapter.ShellTimeGnu:
		case Adapter.ShellTimePosix:
			return `bencher run${host} --file time.txt "/usr/bin/time -v -o time.txt ./bench"`;
		case Adapter.StorageFio:
		case Adapter.StorageFioJson:
		case Adapter.StorageFioText:
			return `bencher run${host} "fio --name=randread --rw=randread --bs=4k --size=64M --output-format=json"`;
		case Adapter.NetworkIperf3:
			return `bencher run${host} "iperf3 --client localhost --json"`;
		case Adapter.SwiftBenchmark:
		case Adapter.SwiftBenchmarkInflux:
		case Adapter.SwiftBenchmarkText:
			return `bencher run${host} "swift package benchmark --format influx --path stdout"`;
		case Adapter.WebLighthouse:
			return `bencher run${host} --file report.json "lighthouse http://localhost:8080/ --output json --output-path report.json"`;
		// biome-ignore lint/complexity/noUselessSwitchCase: code as docs
		case Adapter.Json:
		// biome-ignore lint/complexity/noUselessSwitchCase: code as docs
		case Adapter.JsonV0:
		// biome-ignore lint/complexity/noUselessSwitchCase: code as docs
		case Adapter.JsonV1:
		default:
			return `bencher run${host} "bencher mock"`;
	}
};

/** The adapter's section on the adapters page, at the heading id the pull request comment links. */
export const adapterDocsUrl = (lang: Language, adapter: Adapter) => {
	const prefix = lang === defaultLang ? "" : `/${lang}`;
	return `${prefix}/docs/explanation/adapters/#${adapterFragment(adapter)}`;
};

const adapterFragment = (adapter: Adapter) => {
	switch (adapter) {
		case Adapter.Json:
		case Adapter.JsonV0:
		case Adapter.JsonV1:
			return "-json";
		case Adapter.RustBench:
		case Adapter.RustBenchJson:
		case Adapter.RustBenchText:
			return "-rust-bench";
		case Adapter.RustCriterion:
		case Adapter.RustCriterionJson:
		case Adapter.RustCriterionText:
			return "-rust-criterion";
		case Adapter.RustIai:
			return "-rust-iai";
		case Adapter.RustGungraun:
		case Adapter.RustGungraunStdout:
		case Adapter.RustGungraunJson:
			return "-rust-gungraun";
		case Adapter.RustDivan:
			return "-rust-divan";
		case Adapter.CppGoogle:
			return "-c-google";
		case Adapter.CppCatch2:
		case Adapter.CppCatch2Xml:
		case Adapter.CppCatch2Text:
			return "-c-catch2";
		case Adapter.CppNanobench:
		case Adapter.CppNanobenchJson:
		case Adapter.CppNanobenchText:
			return "-c-nanobench";
		case Adapter.GoBench:
		case Adapter.GoBenchJson:
		case Adapter.GoBenchText:
			return "-go-bench";
		case Adapter.JavaJmh:
			return "%EF%B8%8F-java-jmh";
		case Adapter.CSharpDotNet:
			return "%EF%B8%8F%E2%83%A3-c-dotnet";
		case Adapter.JsBenchmark:
			return "-javascript-benchmark";
		case Adapter.JsTime:
			return "-javascript-time";
		case Adapter.JsVitest:
		case Adapter.JsVitestV1:
		case Adapter.JsVitestV5:
			return "-javascript-vitest";
		case Adapter.JsDeno:
			return "-javascript-deno";
		case Adapter.JsMitata:
			return "-javascript-mitata";
		case Adapter.JsTinybench:
			return "-javascript-tinybench";
		case Adapter.JsReassure:
			return "-javascript-reassure";
		case Adapter.PythonAsv:
		case Adapter.PythonAsvJson:
		case Adapter.PythonAsvText:
			return "-python-asv";
		case Adapter.PythonPytest:
			return "-python-pytest";
		case Adapter.PythonPyperf:
			return "-python-pyperf";
		case Adapter.RubyBenchmark:
			return "%EF%B8%8F-ruby-benchmark";
		case Adapter.RubyBenchmarkIps:
			return "%EF%B8%8F-ruby-benchmark-ips";
		case Adapter.ShellHyperfine:
		case Adapter.ShellHyperfineV1:
		case Adapter.ShellHyperfineV2:
			return "_%EF%B8%8F-shell-hyperfine";
		case Adapter.DartBenchmarkHarness:
			return "-dart-benchmark_harness";
		case Adapter.HttpK6:
		case Adapter.HttpK6Json:
		case Adapter.HttpK6JsonSummary:
			return "-http-k6";
		case Adapter.HttpWrk:
			return "-http-wrk";
		case Adapter.HttpOha:
		case Adapter.HttpOhaJson:
		case Adapter.HttpOhaText:
			return "-http-oha";
		case Adapter.HttpVegeta:
		case Adapter.HttpVegetaJson:
		case Adapter.HttpVegetaText:
			return "-http-vegeta";
		case Adapter.HttpAutocannon:
			return "-http-autocannon";
		case Adapter.HttpFortio:
			return "-http-fortio";
		case Adapter.HttpBombardier:
			return "-http-bombardier";
		case Adapter.HttpLocust:
		case Adapter.HttpLocustCsv:
		case Adapter.HttpLocustJson:
			return "-http-locust";
		case Adapter.HttpJmeter:
			return "-http-jmeter";
		case Adapter.HttpArtillery:
			return "-http-artillery";
		case Adapter.HttpGatling:
			return "-http-gatling";
		case Adapter.HttpHey:
			return "-http-hey";
		case Adapter.GrpcGhz:
		case Adapter.GrpcGhzJson:
		case Adapter.GrpcGhzText:
			return "-grpc-ghz";
		case Adapter.StorageFio:
		case Adapter.StorageFioJson:
		case Adapter.StorageFioText:
			return "-storage-fio";
		case Adapter.NetworkIperf3:
			return "-network-iperf3";
		case Adapter.SwiftBenchmark:
		case Adapter.SwiftBenchmarkInflux:
		case Adapter.SwiftBenchmarkText:
			return "-swift-package-benchmark";
		case Adapter.KotlinKotlinx:
			return "-kotlin-kotlinx-benchmark";
		case Adapter.PhpPhpbench:
			return "-php-phpbench";
		case Adapter.HaskellCriterion:
			return "-haskell-criterion";
		case Adapter.WebLighthouse:
			return "-web-lighthouse";
		case Adapter.ShellTime:
		case Adapter.ShellTimeGnu:
		case Adapter.ShellTimePosix:
			return "_%EF%B8%8F-shell-time";
		case Adapter.Magic:
		case Adapter.Rust:
		case Adapter.Cpp:
		case Adapter.Go:
		case Adapter.Java:
		case Adapter.CSharp:
		case Adapter.Js:
		case Adapter.Python:
		case Adapter.Ruby:
		case Adapter.Shell:
		case Adapter.Dart:
			return "-magic-default";
	}
};
