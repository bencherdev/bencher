use bencher_client::types::Adapter;

use crate::parser::project::report::CliReportAdapter;

impl From<CliReportAdapter> for Adapter {
    fn from(adapter: CliReportAdapter) -> Self {
        match adapter {
            CliReportAdapter::Magic => Self::Magic,
            CliReportAdapter::Json => Self::Json,
            CliReportAdapter::JsonV0 => Self::JsonV0,
            CliReportAdapter::JsonV1 => Self::JsonV1,
            CliReportAdapter::CSharpDotNet => Self::CSharpDotNet,
            CliReportAdapter::CppCatch2 => Self::CppCatch2,
            CliReportAdapter::CppGoogle => Self::CppGoogle,
            CliReportAdapter::CppNanobench => Self::CppNanobench,
            CliReportAdapter::DartBenchmarkHarness => Self::DartBenchmarkHarness,
            CliReportAdapter::GoBench => Self::GoBench,
            CliReportAdapter::HttpAutocannon => Self::HttpAutocannon,
            CliReportAdapter::HttpFortio => Self::HttpFortio,
            CliReportAdapter::HttpBombardier => Self::HttpBombardier,
            CliReportAdapter::HttpJmeter => Self::HttpJmeter,
            CliReportAdapter::HttpArtillery => Self::HttpArtillery,
            CliReportAdapter::HttpGatling => Self::HttpGatling,
            CliReportAdapter::HttpHey => Self::HttpHey,
            CliReportAdapter::GrpcGhz => Self::GrpcGhz,
            CliReportAdapter::HttpK6 => Self::HttpK6,
            CliReportAdapter::HttpWrk => Self::HttpWrk,
            CliReportAdapter::HttpOha => Self::HttpOha,
            CliReportAdapter::HttpVegeta => Self::HttpVegeta,
            CliReportAdapter::HttpLocust => Self::HttpLocust,
            CliReportAdapter::JavaJmh => Self::JavaJmh,
            CliReportAdapter::JsBenchmark => Self::JsBenchmark,
            CliReportAdapter::JsDeno => Self::JsDeno,
            CliReportAdapter::JsMitata => Self::JsMitata,
            CliReportAdapter::JsTime => Self::JsTime,
            CliReportAdapter::JsTinybench => Self::JsTinybench,
            CliReportAdapter::JsReassure => Self::JsReassure,
            CliReportAdapter::JsVitest => Self::JsVitest,
            CliReportAdapter::PythonAsv => Self::PythonAsv,
            CliReportAdapter::PythonPytest => Self::PythonPytest,
            CliReportAdapter::PythonPyperf => Self::PythonPyperf,
            CliReportAdapter::RubyBenchmark => Self::RubyBenchmark,
            CliReportAdapter::RubyBenchmarkIps => Self::RubyBenchmarkIps,
            CliReportAdapter::RustBench => Self::RustBench,
            CliReportAdapter::RustCriterion => Self::RustCriterion,
            CliReportAdapter::RustDivan => Self::RustDivan,
            CliReportAdapter::RustIai => Self::RustIai,
            CliReportAdapter::RustGungraun => Self::RustGungraun,
            CliReportAdapter::ShellHyperfine => Self::ShellHyperfine,
            CliReportAdapter::StorageFio => Self::StorageFio,
            CliReportAdapter::NetworkIperf3 => Self::NetworkIperf3,
        }
    }
}
