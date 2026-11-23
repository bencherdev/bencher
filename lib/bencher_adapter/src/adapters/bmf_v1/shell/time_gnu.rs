use std::collections::HashSet;

use bencher_json::{
    BenchmarkName, MeasureNameId, ParameterSet,
    project::{
        measure::built_in::{
            BuiltInMeasure as _,
            default::{Latency, PeakMemory, SystemTime, UserTime},
            systems::{
                BlockIo, ContextSwitches, CpuUtilization, InvoluntaryContextSwitches,
                MajorPageFaults, MinorPageFaults, VoluntaryContextSwitches,
            },
        },
        report::Adapter,
    },
};

use crate::{
    Adaptable, Settings,
    adapters::bmf_v1::{
        leaf::{LeafResults, parameter_set},
        shell::time::{Precision, busybox, clock, count, failed, nanos, whole},
    },
    results::adapter_results::AdapterResults,
};

/// The block GNU `time -v` prints (`longstats`, `time.c:156-181` at 1.9, `:123-147` at 1.7) and
/// busybox `time -v` copies (`miscutils/time.c:62-85` at 1.36.1), one per timed command.
///
/// A block starts at its `Command being timed` line and holds every one of GNU's lines in their
/// fixed order, and its command names its benchmark. A block that a status line comes before,
/// or whose exit status is not 0, timed a command that failed; it is skipped and counted, as is
/// a block with any line GNU does not print there, one whose command is not a valid name, and
/// one that repeats a command already read. Lines outside a block are the timed program's own,
/// and are ignored.
pub struct AdapterShellTimeGnu;

impl Adaptable for AdapterShellTimeGnu {
    fn parse(input: &str, _settings: Settings) -> Option<AdapterResults> {
        let lines = input.lines().collect::<Vec<_>>();
        let mut results = LeafResults::default();
        let mut read = HashSet::new();
        let mut index = 0;
        while let Some(line) = lines.get(index) {
            let previous = index
                .checked_sub(1)
                .and_then(|previous| lines.get(previous));
            index += 1;
            let Some(command) = line.strip_prefix(COMMAND) else {
                continue;
            };
            let mut cursor = Cursor {
                lines: &lines,
                index,
            };
            let block = Block::read(&mut cursor);
            index = cursor.index;
            let Some(block) = block else {
                results.skip_benchmark();
                continue;
            };
            if let Some(name) = command
                .strip_suffix('"')
                .and_then(|command| command.parse::<BenchmarkName>().ok())
                && block.exit_status == 0
                && !previous.is_some_and(|previous| failed(previous))
                && read.insert(name.clone())
            {
                block.insert(&name, &mut results);
            } else {
                results.skip_benchmark();
            }
        }
        results.finish_with_skips(Adapter::ShellTimeGnu)
    }
}

const COMMAND: &str = "\tCommand being timed: \"";
const VALUE: &str = "value";

/// The lines of the input, read in order.
struct Cursor<'a> {
    lines: &'a [&'a str],
    index: usize,
}

impl Cursor<'_> {
    /// The value of the next line, read with `read`, if that line is `label`'s; the line is
    /// left for the next read if it is not.
    fn value<T, F: FnOnce(&str) -> Option<T>>(&mut self, label: &str, read: F) -> Option<T> {
        let value = self
            .lines
            .get(self.index)?
            .strip_prefix('\t')?
            .strip_prefix(label)?
            .strip_prefix(": ")
            .and_then(read)?;
        self.index += 1;
        Some(value)
    }

    /// The counts of the next lines, one for each label in turn.
    fn counts<const N: usize>(&mut self, labels: [&str; N]) -> Option<[f64; N]> {
        let mut counts = [0.0; N];
        for (value, label) in counts.iter_mut().zip(labels) {
            *value = self.value(label, count)?;
        }
        Some(counts)
    }
}

/// What one block reports, every time in nanoseconds.
struct Block {
    user: f64,
    system: f64,
    cpu: Percent,
    elapsed: f64,
    max_resident_kib: f64,
    major_faults: f64,
    minor_faults: f64,
    voluntary_switches: f64,
    involuntary_switches: f64,
    inputs: f64,
    outputs: f64,
    exit_status: u32,
}

impl Block {
    /// The lines after a `Command being timed` line, or `None` at the first line that is not
    /// the next of GNU's, which is left for the next read.
    fn read(cursor: &mut Cursor<'_>) -> Option<Self> {
        let user = cursor.value("User time (seconds)", seconds)?;
        let system = cursor.value("System time (seconds)", seconds)?;
        let cpu = cursor.value("Percent of CPU this job got", percent)?;
        let elapsed = cursor.value("Elapsed (wall clock) time (h:mm:ss or m:ss)", |text| {
            gnu_elapsed(text).or_else(|| busybox(text))
        })?;
        let [_, _, _, _, max_resident_kib, _] = cursor.counts([
            "Average shared text size (kbytes)",
            "Average unshared data size (kbytes)",
            "Average stack size (kbytes)",
            "Average total size (kbytes)",
            "Maximum resident set size (kbytes)",
            "Average resident set size (kbytes)",
        ])?;
        let [
            major_faults,
            minor_faults,
            voluntary_switches,
            involuntary_switches,
            _,
            inputs,
            outputs,
            _,
            _,
            _,
            _,
        ] = cursor.counts([
            "Major (requiring I/O) page faults",
            "Minor (reclaiming a frame) page faults",
            "Voluntary context switches",
            "Involuntary context switches",
            "Swaps",
            "File system inputs",
            "File system outputs",
            "Socket messages sent",
            "Socket messages received",
            "Signals delivered",
            "Page size (bytes)",
        ])?;
        let exit_status = cursor.value("Exit status", whole)?;
        Some(Self {
            user,
            system,
            cpu,
            elapsed,
            max_resident_kib,
            major_faults,
            minor_faults,
            voluntary_switches,
            involuntary_switches,
            inputs,
            outputs,
            exit_status,
        })
    }

    fn insert(self, name: &BenchmarkName, results: &mut LeafResults) {
        let mut variant = results.variant(name.clone(), ParameterSet::default());
        for (measure, value) in [
            (Latency::name_id(), self.elapsed),
            (UserTime::name_id(), self.user),
            (SystemTime::name_id(), self.system),
            (PeakMemory::name_id(), self.max_resident_kib * 1024.0),
            (MajorPageFaults::name_id(), self.major_faults),
            (MinorPageFaults::name_id(), self.minor_faults),
            (VoluntaryContextSwitches::name_id(), self.voluntary_switches),
            (
                InvoluntaryContextSwitches::name_id(),
                self.involuntary_switches,
            ),
            (
                ContextSwitches::name_id(),
                self.voluntary_switches + self.involuntary_switches,
            ),
        ] {
            variant.insert(measure, VALUE, value);
        }
        if let Percent::Printed(cpu) = self.cpu {
            insert(
                results,
                name,
                ("@cpu", "total"),
                CpuUtilization::name_id(),
                cpu,
            );
        }
        for (direction, value) in [("read", self.inputs), ("write", self.outputs)] {
            insert(
                results,
                name,
                ("@direction", direction),
                BlockIo::name_id(),
                value,
            );
        }
    }
}

/// `value` as the one metric of `name`'s variant with the one parameter given.
fn insert(
    results: &mut LeafResults,
    name: &BenchmarkName,
    (key, parameter): (&str, &str),
    measure: MeasureNameId,
    value: f64,
) {
    let mut parameters = serde_json::Map::new();
    parameters.insert(key.to_owned(), parameter.into());
    if let Some(parameters) = parameter_set(parameters) {
        results
            .variant(name.clone(), parameters)
            .insert(measure, VALUE, value);
    } else {
        results.skip_variant();
    }
}

/// `%U` and `%S` in nanoseconds: `<s>.<cc>` (`time.c:526-535` at 1.9).
fn seconds(text: &str) -> Option<f64> {
    let (seconds, fraction) = text.split_once('.')?;
    Some(nanos(
        count(seconds)?,
        Precision::Hundredths.nanos(fraction)?,
    ))
}

/// `%P` (`time.c:514-521` at 1.9).
fn percent(text: &str) -> Option<Percent> {
    let percent = text.strip_suffix('%')?;
    if percent == "?" {
        Some(Percent::Unknown)
    } else {
        count(percent).map(Percent::Printed)
    }
}

/// The CPU percent GNU prints: `<n>%`, or `?%` when the elapsed time is 0.
enum Percent {
    Printed(f64),
    Unknown,
}

/// GNU's `%E` in nanoseconds (`time.c:480-490` at 1.9): `<m>:<ss>.<cc>`, or `<h>:<mm>:<ss>`
/// from an hour on.
fn gnu_elapsed(text: &str) -> Option<f64> {
    let (first, rest) = text.split_once(':')?;
    if let Some((minutes, seconds)) = rest.split_once(':') {
        if minutes.len() != 2 || seconds.len() != 2 {
            return None;
        }
        let seconds = clock(whole(first)?, whole(minutes)?, whole(seconds)?)?;
        return Some(nanos(seconds, 0.0));
    }
    let (seconds, fraction) = rest.split_once('.')?;
    if seconds.len() != 2 {
        return None;
    }
    Some(nanos(
        clock(0, whole(first)?, whole(seconds)?)?,
        Precision::Hundredths.nanos(fraction)?,
    ))
}

#[cfg(test)]
mod test_shell_time_gnu {
    use bencher_json::{
        BmfVersion,
        project::{
            measure::built_in::{
                BuiltInMeasure as _,
                default::{Latency, PeakMemory, SystemTime, UserTime},
                systems::{
                    BlockIo, ContextSwitches, CpuUtilization, InvoluntaryContextSwitches,
                    MajorPageFaults, MinorPageFaults, VoluntaryContextSwitches,
                },
            },
            report::Adapter,
        },
    };
    use pretty_assertions::assert_eq;

    use crate::{
        Adaptable as _, Settings,
        adapters::bmf_v1::{
            shell::time_gnu::AdapterShellTimeGnu,
            test_util::{Expected, assert_variant, convert_v1, value, variants},
        },
        results::adapter_results::{AdapterResults, Skipped},
    };

    const LEAF: Adapter = Adapter::ShellTimeGnu;
    const CPU: &str = r#"{"@cpu":"total"}"#;
    const READ: &str = r#"{"@direction":"read"}"#;
    const WRITE: &str = r#"{"@direction":"write"}"#;

    fn fixture(suffix: &str) -> String {
        std::fs::read_to_string(format!("./tool_output/shell/time/{suffix}"))
            .expect("Failed to read a fixture")
    }

    fn parsed(input: &str) -> Option<AdapterResults> {
        AdapterShellTimeGnu::parse(input, Settings::new(None, BmfVersion::V1))
    }

    /// `input` with `from` replaced by `to`, which it must hold once.
    fn edited(input: &str, from: &str, to: &str) -> String {
        assert_eq!(input.matches(from).count(), 1, "{from}");
        input.replace(from, to)
    }

    fn skipped(benchmarks: usize) -> Skipped {
        Skipped {
            benchmarks,
            ..Skipped::default()
        }
    }

    /// The input is claimed with only `count` skipped benchmarks.
    fn assert_skipped(input: &str, count: usize, case: &str) {
        let results = parsed(input).unwrap_or_else(|| panic!("{case} is not claimed"));
        assert!(results.inner.is_empty(), "{case}");
        assert_eq!(results.skipped, skipped(count), "{case}");
    }

    fn values(measures: &[(&'static str, f64)]) -> Vec<Expected> {
        measures
            .iter()
            .map(|(measure, value)| (*measure, vec![("value", *value)]))
            .collect()
    }

    /// A block's measures, in the order GNU prints them: user, system, CPU percent, elapsed,
    /// max RSS in KiB, major and minor faults, voluntary and involuntary switches, inputs, and
    /// outputs.
    struct Block {
        user: f64,
        system: f64,
        cpu: f64,
        elapsed: f64,
        max_resident_kib: f64,
        faults: [f64; 2],
        switches: [f64; 2],
        io: [f64; 2],
    }

    fn assert_block(results: &AdapterResults, name: &str, block: &Block) {
        let [major, minor] = block.faults;
        let [voluntary, involuntary] = block.switches;
        let [inputs, outputs] = block.io;
        assert_variant(
            results,
            name,
            "{}",
            &values(&[
                (Latency::SLUG_STR, block.elapsed),
                (UserTime::SLUG_STR, block.user),
                (SystemTime::SLUG_STR, block.system),
                (PeakMemory::SLUG_STR, block.max_resident_kib * 1024.0),
                (MajorPageFaults::SLUG_STR, major),
                (MinorPageFaults::SLUG_STR, minor),
                (VoluntaryContextSwitches::SLUG_STR, voluntary),
                (InvoluntaryContextSwitches::SLUG_STR, involuntary),
                (ContextSwitches::SLUG_STR, voluntary + involuntary),
            ]),
        );
        assert_variant(
            results,
            name,
            CPU,
            &values(&[(CpuUtilization::SLUG_STR, block.cpu)]),
        );
        assert_variant(results, name, READ, &values(&[(BlockIo::SLUG_STR, inputs)]));
        assert_variant(
            results,
            name,
            WRITE,
            &values(&[(BlockIo::SLUG_STR, outputs)]),
        );
    }

    /// Kills a measure read from a neighbor's line (user and system, the 2 page faults, the 2
    /// context switches, or the inputs and outputs swapped), the switches' sum left out, max
    /// RSS left in KiB or corrected for busybox's or GNU 1.7's page size defect, the CPU percent
    /// or a direction without its parameter, busybox's elapsed time refused, and a block of
    /// GNU 1.7 or 1.8 read apart from 1.9's.
    #[test]
    fn adapter_shell_time_gnu_measures() {
        for (suffix, block) in [
            (
                "gnu_v.txt",
                Block {
                    user: 10_000_000.0,
                    system: 20_000_000.0,
                    cpu: 100.0,
                    elapsed: 30_000_000.0,
                    max_resident_kib: 112_640.0,
                    faults: [0.0, 26_711.0],
                    switches: [1.0, 0.0],
                    io: [0.0, 8.0],
                },
            ),
            (
                "gnu18_v.txt",
                Block {
                    user: 10_000_000.0,
                    system: 20_000_000.0,
                    cpu: 97.0,
                    elapsed: 30_000_000.0,
                    max_resident_kib: 112_512.0,
                    faults: [0.0, 26_707.0],
                    switches: [1.0, 0.0],
                    io: [0.0, 0.0],
                },
            ),
            (
                "gnu17_v.txt",
                Block {
                    user: 0.0,
                    system: 20_000_000.0,
                    cpu: 88.0,
                    elapsed: 40_000_000.0,
                    max_resident_kib: 450_048.0,
                    faults: [0.0, 26_707.0],
                    switches: [2.0, 0.0],
                    io: [8.0, 0.0],
                },
            ),
            (
                "busybox_time_v.txt",
                Block {
                    user: 10_000_000.0,
                    system: 30_000_000.0,
                    cpu: 91.0,
                    elapsed: 40_000_000.0,
                    max_resident_kib: 450_560.0,
                    faults: [0.0, 26_695.0],
                    switches: [1.0, 1.0],
                    io: [0.0, 8.0],
                },
            ),
        ] {
            let results = convert_v1(LEAF, &format!("shell/time/{suffix}"));
            assert_eq!(results.resolved_adapter, Some(LEAF), "{suffix}");
            assert_eq!(results.nameless, None, "{suffix}");
            assert_eq!(results.skipped, Skipped::default(), "{suffix}");
            assert_eq!(variants(&results), 4, "{suffix}");
            assert_block(&results, "python3 mem.py", &block);
        }
    }

    /// Kills GNU's minutes or hours dropped or read as another place, `h:mm:ss` read as
    /// `m:ss.cc`, and busybox's hour form refused.
    ///
    /// busybox's hour form (`miscutils/time.c:257-263` at 1.36.1) has no capture: busybox is
    /// static, so no preloaded clock can make it print one, and the test puts it in place of a
    /// real capture's elapsed time.
    #[test]
    fn adapter_shell_time_gnu_elapsed_forms() {
        let busybox = fixture("busybox_time_v.txt");
        for (case, input, name, expected) in [
            (
                "gnu_v_long.txt",
                fixture("gnu_v_long.txt"),
                "sleep 61.5",
                61_500_000_000.0,
            ),
            (
                "gnu_v_hour.txt",
                fixture("gnu_v_hour.txt"),
                "sleep 4000",
                4_001_000_000_000.0,
            ),
            (
                "busybox hour",
                edited(&busybox, ": 0m 0.04s\n", ": 1h 6m 41s\n"),
                "python3 mem.py",
                4_001_000_000_000.0,
            ),
            (
                "busybox minutes",
                edited(&busybox, ": 0m 0.04s\n", ": 1m 10.50s\n"),
                "python3 mem.py",
                70_500_000_000.0,
            ),
        ] {
            let results = parsed(&input).unwrap_or_else(|| panic!("{case} is not claimed"));
            assert_eq!(
                value(&results, name, "{}", Latency::SLUG_STR, "value"),
                Some(expected),
                "{case}"
            );
        }
    }

    /// Kills a failed block stored, refused with the whole input, or dropped uncounted, a block
    /// after a signal's status line read because its exit status is 0, and a block whose
    /// status line `-q` dropped read because no status line comes before it.
    #[test]
    fn adapter_shell_time_gnu_failed_blocks_are_skipped_and_counted() {
        for suffix in [
            "gnu_v_fail.txt",
            "gnu_v_signal.txt",
            "gnu_v_notfound.txt",
            "gnu_v_q_fail.txt",
            "gnu17_v_fail.txt",
            "busybox_v_fail.txt",
        ] {
            assert_skipped(&fixture(suffix), 1, suffix);
        }
    }

    /// Kills a repeated command's last block kept or its blocks merged, a repeat dropped
    /// uncounted, and a failed block that claims its command, so the good blocks after it are
    /// skipped.
    #[test]
    fn adapter_shell_time_gnu_repeats_keep_the_first_good_block() {
        let results = convert_v1(LEAF, "shell/time/gnu_v_a3.txt");
        assert_eq!(results.skipped, skipped(2));
        assert_eq!(variants(&results), 4);
        assert_block(
            &results,
            "python3 cpu.py",
            &Block {
                user: 100_000_000.0,
                system: 0.0,
                cpu: 99.0,
                elapsed: 100_000_000.0,
                max_resident_kib: 10_496.0,
                faults: [0.0, 1_110.0],
                switches: [1.0, 2.0],
                io: [0.0, 0.0],
            },
        );
        let results = convert_v1(LEAF, "shell/time/gnu_v_a_fail.txt");
        assert_eq!(results.skipped, skipped(2));
        assert_eq!(
            value(
                &results,
                "sh -c test -e flag",
                CPU,
                CpuUtilization::SLUG_STR,
                "value"
            ),
            Some(88.0)
        );
    }

    /// Kills every quote trimmed from the command, its closing quote kept, and a command too
    /// long for a name refused with the whole input or cut to fit.
    #[test]
    fn adapter_shell_time_gnu_names() {
        for (suffix, name) in [
            ("gnu_v_quoted.txt", r#"sh -c echo "a b""#),
            (
                "gnu_v_prints.txt",
                r#"bash -c for i in 1 2 3; do echo "line $i"; sleep 0.05; done"#,
            ),
        ] {
            let results = convert_v1(LEAF, &format!("shell/time/{suffix}"));
            assert!(
                value(&results, name, "{}", Latency::SLUG_STR, "value").is_some(),
                "{suffix}"
            );
        }
        assert_skipped(&fixture("gnu_v_long_name.txt"), 1, "gnu_v_long_name.txt");
    }

    /// Kills the timed program's own lines outside a block counted as skips, and a program's
    /// line just before the block that starts as a status line does read as one.
    #[test]
    fn adapter_shell_time_gnu_ignores_program_output() {
        for suffix in [
            "gnu_v_prints.txt",
            "gnu_v_merged.txt",
            "gnu_v_command_line.txt",
        ] {
            let results = convert_v1(LEAF, &format!("shell/time/{suffix}"));
            assert_eq!(results.skipped, Skipped::default(), "{suffix}");
            assert_eq!(results.inner.len(), 1, "{suffix}");
        }
    }

    /// Kills GNU's `?%` for no elapsed time counted as a skip or taken to refuse the block.
    ///
    /// Every real `?%` (GNU 1.7's and busybox's) is on a failed block, so the test puts it in
    /// place of a good block's percent, as GNU prints it when the elapsed time is 0
    /// (`time.c:514-521` at 1.9).
    #[test]
    fn adapter_shell_time_gnu_unknown_cpu_percent() {
        let input = edited(&fixture("gnu_v.txt"), ": 100%\n", ": ?%\n");
        let results = parsed(&input).expect("Failed to parse the block");
        assert_eq!(results.skipped, Skipped::default());
        assert_eq!(variants(&results), 3);
        assert_eq!(
            value(
                &results,
                "python3 mem.py",
                CPU,
                CpuUtilization::SLUG_STR,
                "value"
            ),
            None
        );
    }

    /// Kills a reader that reads a cut block on into the next block's lines, or passes over the
    /// next block's start, and a foreign line inside a block read past.
    ///
    /// The inputs are real captures with lines cut or put in, as a stream cut short or a
    /// program's line merged into the block would give.
    #[test]
    fn adapter_shell_time_gnu_cut_block_reads_nothing_of_the_next() {
        let a3 = fixture("gnu_v_a3.txt");
        let cut_at = a3
            .find("\tVoluntary context switches: 1\n")
            .expect("Failed to find the first block's switches");
        let next = a3
            .get(1..)
            .and_then(|rest| rest.find("\tCommand being timed:"))
            .expect("Failed to find the second block")
            + 1;
        let cut = a3
            .get(..cut_at)
            .zip(a3.get(next..))
            .map(|(first, rest)| format!("{first}{rest}"))
            .expect("Failed to cut the first block");
        let results = parsed(&cut).expect("Failed to parse the cut blocks");
        assert_eq!(results.skipped, skipped(2));
        assert_eq!(
            value(
                &results,
                "python3 cpu.py",
                "{}",
                InvoluntaryContextSwitches::SLUG_STR,
                "value"
            ),
            Some(1.0)
        );
        assert_eq!(
            value(
                &results,
                "python3 cpu.py",
                CPU,
                CpuUtilization::SLUG_STR,
                "value"
            ),
            Some(100.0)
        );
        let merged = edited(
            &fixture("gnu_v_cpu.txt"),
            "\tAverage shared text size (kbytes): 0\n",
            "cpu done 4499998500000\n\tAverage shared text size (kbytes): 0\n",
        );
        assert_skipped(&merged, 1, "merged");
    }

    /// Kills a reader looser than GNU's and busybox's printers: a label read without its tab, a
    /// number read as any float text, a fraction of any width or with a comma, and a clock out of
    /// range or of the wrong width.
    #[test]
    fn adapter_shell_time_gnu_refuses_a_value_gnu_never_prints() {
        let gnu = fixture("gnu_v.txt");
        for (from, to) in [
            (
                "\tUser time (seconds): 0.01\n",
                "User time (seconds): 0.01\n",
            ),
            (
                "User time (seconds): 0.01\n",
                "User time (seconds): 0.010\n",
            ),
            ("User time (seconds): 0.01\n", "User time (seconds): 0,01\n"),
            ("User time (seconds): 0.01\n", "User time (seconds): 1e-2\n"),
            (
                "Maximum resident set size (kbytes): 112640\n",
                "Maximum resident set size (kbytes): 1.1264e5\n",
            ),
            (
                "Maximum resident set size (kbytes): 112640\n",
                "Maximum resident set size (kbytes): inf\n",
            ),
            (
                "Percent of CPU this job got: 100%\n",
                "Percent of CPU this job got: 100\n",
            ),
            ("m:ss): 0:00.03\n", "m:ss): 0:0.03\n"),
            ("m:ss): 0:00.03\n", "m:ss): 0:00.3\n"),
            ("m:ss): 0:00.03\n", "m:ss): 0:60.00\n"),
            ("m:ss): 0:00.03\n", "m:ss): 1:60:00\n"),
            ("m:ss): 0:00.03\n", "m:ss): 1:6:40\n"),
            ("m:ss): 0:00.03\n", "m:ss): 1:00:00.00\n"),
            ("m:ss): 0:00.03\n", "m:ss): 0m 0.3s\n"),
            ("Exit status: 0", "Exit status: -0"),
        ] {
            assert_skipped(&edited(&gnu, from, to), 1, to);
        }
    }

    /// Kills a capture read one way from a file and another as `bencher run` passes it, with no
    /// blank line at the start and no last line break.
    #[test]
    fn adapter_shell_time_gnu_reads_bencher_run_output() {
        let mut paths = std::fs::read_dir("./tool_output/shell/time")
            .expect("Failed to read the captures")
            .map(|entry| entry.expect("Failed to read a capture").path())
            .collect::<Vec<_>>();
        paths.sort();
        for path in paths {
            let raw = std::fs::read_to_string(&path).expect("Failed to read a capture");
            let rebuilt = raw
                .lines()
                .skip_while(|line| line.is_empty())
                .collect::<Vec<_>>()
                .join("\n");
            assert_eq!(parsed(&rebuilt), parsed(&raw), "{}", path.display());
        }
    }
}
