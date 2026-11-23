import { Adapter } from "../../types/bencher";
import { useSearchParams } from "../../util/url";

const ADAPTER_PARAM = "adapter";
export const BENCHER_ADAPTER_KEY = "BENCHER_ADAPTER";
const CLEAR_ADAPTER = "";

const JSON_ICON = "devicon-json-plain";
const C_SHARP_ICON = "devicon-csharp-line";
const CPP_ICON = "devicon-cplusplus-plain";
const DART_ICON = "devicon-dart-plain";
const GO_ICON = "devicon-go-original-wordmark";
const K6_ICON = "devicon-k6-plain";
const HASKELL_ICON = "devicon-haskell-plain";
const JAVA_ICON = "devicon-java-plain";
const JS_ICON = "devicon-javascript-plain";
const KOTLIN_ICON = "devicon-kotlin-plain";
const PHP_ICON = "devicon-php-plain";
const PYTHON_ICON = "devicon-python-plain";
const RUBY_ICON = "devicon-ruby-plain";
const RUST_ICON = "devicon-rust-plain";
const SHELL_ICON = "devicon-bash-plain";
const STORAGE_ICON = "devicon-linux-plain";
const NETWORK_ICON = "devicon-linux-plain";
const SWIFT_ICON = "devicon-swift-plain";
const LIGHTHOUSE_ICON = "devicon-chrome-plain";

export const adapterIcon = (adapter: Adapter) => {
	switch (adapter) {
		case Adapter.Json:
		case Adapter.JsonV0:
		case Adapter.JsonV1:
			return JSON_ICON;
		case Adapter.RustBench:
		case Adapter.RustBenchJson:
		case Adapter.RustBenchText:
		case Adapter.RustCriterion:
		case Adapter.RustCriterionJson:
		case Adapter.RustCriterionText:
		case Adapter.RustIai:
		case Adapter.RustGungraun:
		case Adapter.RustGungraunStdout:
		case Adapter.RustGungraunJson:
		case Adapter.RustDivan:
			return RUST_ICON;
		case Adapter.CppGoogle:
		case Adapter.CppCatch2:
		case Adapter.CppCatch2Xml:
		case Adapter.CppCatch2Text:
		case Adapter.CppNanobench:
		case Adapter.CppNanobenchJson:
		case Adapter.CppNanobenchText:
			return CPP_ICON;
		case Adapter.DartBenchmarkHarness:
			return DART_ICON;
		case Adapter.GoBench:
		case Adapter.GoBenchJson:
		case Adapter.GoBenchText:
			return GO_ICON;
		case Adapter.HttpFortio:
			return SHELL_ICON;
		case Adapter.GrpcGhz:
		case Adapter.GrpcGhzJson:
		case Adapter.GrpcGhzText:
			return SHELL_ICON;
		case Adapter.HttpK6:
		case Adapter.HttpK6Json:
		case Adapter.HttpK6JsonSummary:
			return K6_ICON;
		case Adapter.HttpWrk:
			return SHELL_ICON;
		case Adapter.HttpOha:
		case Adapter.HttpOhaJson:
		case Adapter.HttpOhaText:
			return SHELL_ICON;
		case Adapter.HttpVegeta:
		case Adapter.HttpVegetaJson:
		case Adapter.HttpVegetaText:
			return SHELL_ICON;
		case Adapter.HttpAutocannon:
			return JS_ICON;
		case Adapter.HttpBombardier:
			return SHELL_ICON;
		case Adapter.HttpLocust:
		case Adapter.HttpLocustCsv:
		case Adapter.HttpLocustJson:
			return PYTHON_ICON;
		case Adapter.HttpJmeter:
			return JAVA_ICON;
		case Adapter.HttpArtillery:
			return JS_ICON;
		case Adapter.HttpGatling:
			return JAVA_ICON;
		case Adapter.HttpHey:
			return SHELL_ICON;
		case Adapter.HaskellCriterion:
			return HASKELL_ICON;
		case Adapter.JavaJmh:
			return JAVA_ICON;
		case Adapter.CSharpDotNet:
			return C_SHARP_ICON;
		case Adapter.JsBenchmark:
		case Adapter.JsTime:
		case Adapter.JsVitest:
		case Adapter.JsVitestV1:
		case Adapter.JsVitestV5:
		case Adapter.JsDeno:
		case Adapter.JsMitata:
		case Adapter.JsTinybench:
		case Adapter.JsReassure:
			return JS_ICON;
		case Adapter.KotlinKotlinx:
			return KOTLIN_ICON;
		case Adapter.PhpPhpbench:
			return PHP_ICON;
		case Adapter.PythonAsv:
		case Adapter.PythonAsvJson:
		case Adapter.PythonAsvText:
		case Adapter.PythonPytest:
		case Adapter.PythonPyperf:
			return PYTHON_ICON;
		case Adapter.RubyBenchmark:
		case Adapter.RubyBenchmarkIps:
			return RUBY_ICON;
		case Adapter.ShellHyperfine:
		case Adapter.ShellHyperfineV1:
		case Adapter.ShellHyperfineV2:
		case Adapter.ShellTime:
		case Adapter.ShellTimeGnu:
		case Adapter.ShellTimePosix:
			return SHELL_ICON;
		case Adapter.StorageFio:
		case Adapter.StorageFioJson:
		case Adapter.StorageFioText:
			return STORAGE_ICON;
		case Adapter.NetworkIperf3:
			return NETWORK_ICON;
		case Adapter.SwiftBenchmark:
		case Adapter.SwiftBenchmarkInflux:
		case Adapter.SwiftBenchmarkText:
			return SWIFT_ICON;
		case Adapter.WebLighthouse:
			return LIGHTHOUSE_ICON;
		default:
			console.log(`Unsupported adapter: ${adapter}`);
			return;
	}
};

export const getAdapter = () => {
	const [searchParams, setSearchParams] = useSearchParams();

	const adapter = getAdapterInner();
	if (adapter === CLEAR_ADAPTER) {
		setSearchParams({
			[ADAPTER_PARAM]: null,
		});
		return null;
	}

	const adapterParam = searchParams[ADAPTER_PARAM];
	if (validAdapter(adapterParam)) {
		storeAdapterInner(adapterParam as Adapter);
		return adapterParam as Adapter;
	}

	if (validAdapter(adapter)) {
		setSearchParams({
			[ADAPTER_PARAM]: adapter,
		});
		return adapter as Adapter;
	}

	setSearchParams({
		[ADAPTER_PARAM]: null,
	});
	removeAdapterInner();
	return null;
};

export const setAdapter = (adapter: null | Adapter) => {
	const [_searchParams, setSearchParams] = useSearchParams();
	if (validAdapter(adapter)) {
		setSearchParams({
			[ADAPTER_PARAM]: adapter,
		});
		storeAdapterInner(adapter as Adapter);
	} else {
		clearAdapter();
	}
};

export const clearAdapter = () => {
	const [_searchParams, setSearchParams] = useSearchParams();
	setSearchParams({
		[ADAPTER_PARAM]: null,
	});
	storeAdapterInner(CLEAR_ADAPTER);
	setTimeout(removeAdapterInner, 1000);
};

const validAdapter = (adapter: undefined | null | string | Adapter) => {
	switch (adapter) {
		case Adapter.Json:
		case Adapter.RustBench:
		case Adapter.RustDivan:
		case Adapter.RustCriterion:
		case Adapter.RustIai:
		case Adapter.RustGungraun:
		case Adapter.CppGoogle:
		case Adapter.CppCatch2:
		case Adapter.DartBenchmarkHarness:
		case Adapter.GoBench:
		case Adapter.JavaJmh:
		case Adapter.CSharpDotNet:
		case Adapter.JsBenchmark:
		case Adapter.JsTime:
		case Adapter.JsVitest:
		case Adapter.JsDeno:
		case Adapter.JsMitata:
		case Adapter.JsTinybench:
		case Adapter.PythonAsv:
		case Adapter.PythonPytest:
		case Adapter.RubyBenchmark:
		case Adapter.RubyBenchmarkIps:
		case Adapter.ShellHyperfine:
			return true;
		default:
			return false;
	}
};

const getAdapterInner = () => localStorage.getItem(BENCHER_ADAPTER_KEY);

const storeAdapterInner = (adapter: Adapter | "") =>
	localStorage.setItem(BENCHER_ADAPTER_KEY, adapter);

const removeAdapterInner = () => localStorage.removeItem(BENCHER_ADAPTER_KEY);
