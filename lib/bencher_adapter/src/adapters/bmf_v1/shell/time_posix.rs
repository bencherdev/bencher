use bencher_json::{
    ParameterSet,
    project::{
        measure::built_in::{
            BuiltInMeasure as _,
            default::{Latency, SystemTime, UserTime},
        },
        report::Adapter,
    },
};

use crate::{
    Adaptable, Settings,
    adapters::bmf_v1::{
        leaf::LeafResults,
        shell::time::{Precision, busybox, clock, count, failed, nanos, sexagesimal, whole},
    },
    results::adapter_results::AdapterResults,
};

/// The `real`, `user`, and `sys` block of bash (`execute_cmd.c:1163-1164` at 5.2), ksh93
/// (`sh/xec.c:163-199` at 1.0.8), busybox (`miscutils/time.c:55-58` at 1.36.1), and every `-p`.
///
/// A block is 3 lines in a row, each its label and then a time in one printer's form: a tab and
/// minutes and seconds, or a space and the seconds alone, with `.` or the locale's `,` as the
/// decimal point. A block names nothing, so its run is one benchmark that the server names by
/// the run's benchmark prefix, else `time`. The first block is read, and every later one is
/// skipped and counted, as is a block that busybox's or an older GNU's status line comes before,
/// which timed a command that failed. Lines outside a block are the timed program's own, and are
/// ignored.
pub struct AdapterShellTimePosix;

impl Adaptable for AdapterShellTimePosix {
    fn parse(input: &str, _settings: Settings) -> Option<AdapterResults> {
        let lines = input.lines().collect::<Vec<_>>();
        let mut results = LeafResults::default();
        let mut read = false;
        let mut index = 0;
        while index < lines.len() {
            let block = lines.get(index..index + 3).and_then(Block::read);
            let Some(block) = block else {
                index += 1;
                continue;
            };
            let previous = index
                .checked_sub(1)
                .and_then(|previous| lines.get(previous));
            index += 3;
            if read || previous.is_some_and(|previous| failed(previous)) {
                results.skip_benchmark();
            } else {
                read = true;
                block.insert(&mut results);
            }
        }
        results.finish_with_skips(Adapter::ShellTimePosix)
    }
}

/// The name of the benchmark when the run sets no prefix.
const TIME: &str = "time";

/// One block's times, in nanoseconds.
struct Block {
    real: f64,
    user: f64,
    system: f64,
}

impl Block {
    fn read(lines: &[&str]) -> Option<Self> {
        let [real, user, system] = lines else {
            return None;
        };
        let (form, real) = Form::read(real.strip_prefix("real")?)?;
        Some(Self {
            real,
            user: form.time(user.strip_prefix("user")?)?,
            system: form.time(system.strip_prefix("sys")?)?,
        })
    }

    fn insert(self, results: &mut LeafResults) {
        let mut variant = results.nameless_variant(TIME, ParameterSet::default());
        for (measure, value) in [
            (Latency::name_id(), self.real),
            (UserTime::name_id(), self.user),
            (SystemTime::name_id(), self.system),
        ] {
            variant.insert(measure, "value", value);
        }
    }
}

/// The form of a block's times, which its 3 lines share.
#[derive(Clone, Copy)]
enum Form {
    /// bash's `%3lR`: `\t<m>m<s>.<mmm>s` (`execute_cmd.c:1170-1230`).
    Bash,
    /// ksh93's `%lR`: `\t<m>m<ss>.<cc>s`, after `<h>h` from an hour on, and with `<s>` unpadded
    /// in posix mode (`sh/xec.c:193-198`).
    Ksh,
    /// busybox's `\t<m>m <s>.<cc>s`, or `\t<h>h <m>m <ss>s` from an hour on.
    Busybox,
    /// Every `-p`: ` <s>.<cc>`.
    Posix,
}

impl Form {
    /// The form of the time after a `real` label, and that time.
    fn read(text: &str) -> Option<(Self, f64)> {
        [Self::Bash, Self::Ksh, Self::Busybox, Self::Posix]
            .into_iter()
            .find_map(|form| form.time(text).map(|time| (form, time)))
    }

    /// The time after a label, in nanoseconds, if it is in this form.
    fn time(self, text: &str) -> Option<f64> {
        match self {
            Self::Bash => minutes(0, text.strip_prefix('\t')?, Precision::Thousandths),
            Self::Ksh => {
                let text = text.strip_prefix('\t')?;
                if let Some((hours, text)) = text.split_once('h') {
                    minutes(whole(hours)?, text, Precision::Hundredths)
                } else {
                    minutes(0, text, Precision::Hundredths)
                }
            },
            Self::Busybox => busybox(text.strip_prefix('\t')?),
            Self::Posix => {
                let (seconds, fraction) = text.strip_prefix(' ')?.split_once(['.', ','])?;
                Some(nanos(
                    count(seconds)?,
                    Precision::Hundredths.nanos(fraction)?,
                ))
            },
        }
    }
}

/// `<m>m<s>.<fraction>s` after `hours` whole hours, in nanoseconds, with `.` or `,` as the
/// decimal point.
fn minutes(hours: u32, text: &str, precision: Precision) -> Option<f64> {
    let (minutes, seconds) = text.strip_suffix('s')?.split_once('m')?;
    let (seconds, fraction) = seconds.split_once(['.', ','])?;
    Some(nanos(
        clock(hours, whole(minutes)?, sexagesimal(seconds)?)?,
        precision.nanos(fraction)?,
    ))
}

#[cfg(test)]
mod test_shell_time_posix {
    use bencher_json::{
        BmfVersion,
        project::{
            measure::built_in::{
                BuiltInMeasure as _,
                default::{Latency, SystemTime, UserTime},
            },
            report::Adapter,
        },
    };
    use pretty_assertions::assert_eq;

    use crate::{
        Adaptable as _, Settings,
        adapters::bmf_v1::{
            shell::time_posix::AdapterShellTimePosix,
            test_util::{assert_variant, convert_v1, value},
        },
        results::adapter_results::{AdapterResults, Skipped},
    };

    const LEAF: Adapter = Adapter::ShellTimePosix;

    fn fixture(suffix: &str) -> String {
        std::fs::read_to_string(format!("./tool_output/shell/time/{suffix}"))
            .expect("Failed to read a fixture")
    }

    fn parsed(input: &str) -> Option<AdapterResults> {
        AdapterShellTimePosix::parse(input, Settings::new(None, BmfVersion::V1))
    }

    /// `input` with `from` replaced by `to`, which it must hold once.
    fn edited(input: &str, from: &str, to: &str) -> String {
        assert_eq!(input.matches(from).count(), 1, "{from}");
        input.replace(from, to)
    }

    fn named(mut results: AdapterResults) -> AdapterResults {
        results.name_nameless(None);
        results
    }

    fn skipped(benchmarks: usize) -> Skipped {
        Skipped {
            benchmarks,
            ..Skipped::default()
        }
    }

    /// The block's 3 times, in nanoseconds, are the expected `real`, `user`, and `sys`.
    fn assert_times(results: AdapterResults, [real, user, system]: [f64; 3], case: &str) {
        let results = named(results);
        assert_eq!(results.inner.len(), 1, "{case}");
        assert_variant(
            &results,
            "time",
            "{}",
            &[
                (Latency::SLUG_STR, vec![("value", real)]),
                (UserTime::SLUG_STR, vec![("value", user)]),
                (SystemTime::SLUG_STR, vec![("value", system)]),
            ],
        );
    }

    /// Kills a leaf that names the benchmark itself or by another harness, one that records
    /// another leaf, and a skip counted for the blank line before bash's block.
    #[test]
    fn adapter_shell_time_posix_is_one_nameless_benchmark() {
        let results = convert_v1(LEAF, "shell/time/bash_default.txt");
        assert_eq!(results.resolved_adapter, Some(LEAF));
        assert!(results.inner.is_empty());
        assert_eq!(
            results.nameless.as_ref().map(|nameless| nameless.harness),
            Some("time")
        );
        assert_eq!(results.skipped, Skipped::default());
    }

    /// Kills each printer's form refused, a minute or an hour dropped or read as another place,
    /// bash's thousandths read as hundredths, and the 3 labels read in another order.
    #[test]
    fn adapter_shell_time_posix_forms() {
        for (suffix, times) in [
            ("bash_default.txt", [201_000_000.0, 1_000_000.0, 0.0]),
            (
                "bash_cpu.txt",
                [1_199_000_000.0, 133_000_000.0, 7_000_000.0],
            ),
            ("bash_long.txt", [61_501_000_000.0, 0.0, 1_000_000.0]),
            (
                "mac_bash32_default.txt",
                [203_000_000.0, 1_000_000.0, 1_000_000.0],
            ),
            ("bash_p.txt", [200_000_000.0, 0.0, 0.0]),
            ("bash_p_long.txt", [61_500_000_000.0, 0.0, 0.0]),
            ("ksh_default.txt", [200_000_000.0, 0.0, 0.0]),
            ("ksh_long.txt", [61_500_000_000.0, 0.0, 0.0]),
            ("ksh_hour.txt", [4_000_190_000_000.0, 0.0, 0.0]),
            ("ksh_posix.txt", [200_000_000.0, 0.0, 0.0]),
            ("ksh_p_hour.txt", [4_002_290_000_000.0, 0.0, 0.0]),
            ("busybox_time.txt", [200_000_000.0, 0.0, 0.0]),
            ("busybox_long.txt", [61_500_000_000.0, 0.0, 0.0]),
            ("gnu_p.txt", [200_000_000.0, 0.0, 0.0]),
            ("mac_p.txt", [200_000_000.0, 0.0, 0.0]),
        ] {
            assert_times(
                convert_v1(LEAF, &format!("shell/time/{suffix}")),
                times,
                suffix,
            );
        }
    }

    /// Kills busybox's hour form refused, or read with its minutes or hours in another place.
    ///
    /// busybox is static, so no preloaded clock can make it print an hour; the test puts its
    /// hour form (`miscutils/time.c:257-263` at 1.36.1) in place of a real capture's `real`.
    #[test]
    fn adapter_shell_time_posix_busybox_hour() {
        let input = edited(
            &fixture("busybox_time.txt"),
            "real\t0m 0.20s\n",
            "real\t1h 6m 40s\n",
        );
        assert_times(
            parsed(&input).expect("Failed to parse the block"),
            [4_000_000_000_000.0, 0.0, 0.0],
            "busybox hour",
        );
    }

    /// Kills the locale's decimal comma refused, in bash's and ksh's forms and in `-p`.
    #[test]
    fn adapter_shell_time_posix_decimal_comma() {
        for (suffix, times) in [
            ("bash_locale_de.txt", [529_000_000.0, 2_000_000.0, 0.0]),
            ("ksh_locale_de.txt", [200_000_000.0, 0.0, 0.0]),
            ("bash_p_locale_de.txt", [210_000_000.0, 0.0, 0.0]),
        ] {
            assert_times(
                convert_v1(LEAF, &format!("shell/time/{suffix}")),
                times,
                suffix,
            );
        }
    }

    /// Kills a later nameless block written over the first, merged into it, or dropped
    /// uncounted.
    #[test]
    fn adapter_shell_time_posix_later_blocks_are_skipped_and_counted() {
        let results = convert_v1(LEAF, "shell/time/bash_three.txt");
        assert_eq!(results.skipped, skipped(2));
        assert_times(results, [101_000_000.0, 0.0, 1_000_000.0], "bash_three.txt");
    }

    /// Kills a block after busybox's or an older GNU's status line stored as a good run, or
    /// refused with the whole input, a status line read where none comes before the block, and a
    /// failed block that takes the first block's place, so the good block after it is skipped.
    ///
    /// The joined input is 2 real captures, as a script that times a failed run and then a good
    /// one prints.
    #[test]
    fn adapter_shell_time_posix_failed_blocks_are_skipped_and_counted() {
        for suffix in [
            "busybox_fail.txt",
            "busybox_p_fail.txt",
            "busybox_signal.txt",
            "gnu17_p_fail.txt",
            "gnu18_p_fail.txt",
        ] {
            let results = parsed(&fixture(suffix)).unwrap_or_else(|| panic!("{suffix}"));
            assert_eq!(results.nameless, None, "{suffix}");
            assert_eq!(results.skipped, skipped(1), "{suffix}");
        }
        for suffix in ["bash_fail.txt", "bash_signal.txt", "gnu_p_fail.txt"] {
            let results = convert_v1(LEAF, &format!("shell/time/{suffix}"));
            assert_eq!(results.skipped, Skipped::default(), "{suffix}");
            assert!(results.nameless.is_some(), "{suffix}");
        }
        let joined = format!(
            "{}{}",
            fixture("busybox_fail.txt"),
            fixture("busybox_time.txt")
        );
        let results = parsed(&joined).expect("Failed to parse the joined captures");
        assert_eq!(results.skipped, skipped(1));
        assert_times(results, [200_000_000.0, 0.0, 0.0], "failed then good");
    }

    /// Kills a lone `real` line, or `real` and `user` alone, claimed or read as a block, and a
    /// cut block read on into the next block's lines.
    ///
    /// The inputs are real captures with lines cut, as a stream cut short, or a run cut short
    /// and the next run's output after it, would give.
    #[test]
    fn adapter_shell_time_posix_lone_or_cut_block() {
        let bash = fixture("bash_default.txt");
        for lines in [2, 3] {
            let cut = bash.lines().take(lines).collect::<Vec<_>>().join("\n");
            assert_eq!(parsed(&cut), None, "{lines} lines");
        }
        let three = fixture("bash_three.txt");
        for (cut, lines) in [
            ("sys\t0m0.001s\n", "the first sys"),
            ("user\t0m0.000s\nsys\t0m0.001s\n", "the first user and sys"),
        ] {
            let results = parsed(&edited(&three, cut, "")).expect("Failed to parse the cut blocks");
            assert_eq!(results.skipped, skipped(1), "{lines}");
            assert_times(results, [126_000_000.0, 123_000_000.0, 3_000_000.0], lines);
        }
    }

    /// Kills a reader looser than the printers: 3 lines in mixed forms, a clock out of range,
    /// a fraction of another width, a tab where `-p` prints a space or a space where the
    /// default prints a tab, busybox's form with a comma, and an hour in bash's form.
    #[test]
    fn adapter_shell_time_posix_refuses_a_time_no_printer_prints() {
        let bash = fixture("bash_default.txt");
        let posix = fixture("bash_p.txt");
        let busybox = fixture("busybox_time.txt");
        for (input, from, to) in [
            (&bash, "user\t0m0.001s\n", "user\t0m00.00s\n"),
            (&bash, "real\t0m0.201s\n", "real\t0m75.000s\n"),
            (&bash, "real\t0m0.201s\n", "real\t0m0.2010s\n"),
            (&bash, "real\t0m0.201s\n", "real\t1h0m0.201s\n"),
            (&bash, "real\t0m0.201s\n", "real 0m0.201s\n"),
            (&posix, "real 0.20\n", "real 0.2\n"),
            (&posix, "real 0.20\n", "real\t0.20\n"),
            (&posix, "real 0.20\n", "real  0.20\n"),
            (&posix, "real 0.20\n", "real 2e-1\n"),
            (&busybox, "real\t0m 0.20s\n", "real\t0m 0,20s\n"),
            (&busybox, "real\t0m 0.20s\n", "real\t1h 6m 4s\n"),
        ] {
            assert_eq!(parsed(&edited(input, from, to)), None, "{to}");
        }
    }

    /// Kills a time scaled in floating point, which reads 0.134 s as 134000000.00000001 ns.
    /// No capture holds such a time, so the test puts one in place of a real capture's `user`.
    #[test]
    fn adapter_shell_time_posix_scales_exactly() {
        let input = edited(
            &fixture("bash_cpu.txt"),
            "user\t0m0.133s\n",
            "user\t0m0.134s\n",
        );
        let results = named(parsed(&input).expect("Failed to parse the block"));
        assert_eq!(
            value(&results, "time", "{}", UserTime::SLUG_STR, "value"),
            Some(134_000_000.0)
        );
    }

    /// Kills the lines before a block, a shell's job line or the program's own, counted as
    /// skips or taken to refuse the block.
    #[test]
    fn adapter_shell_time_posix_ignores_program_output() {
        for suffix in ["bash_signal.txt", "bash_redirect_group.txt"] {
            let results = convert_v1(LEAF, &format!("shell/time/{suffix}"));
            assert_eq!(results.skipped, Skipped::default(), "{suffix}");
            assert!(results.nameless.is_some(), "{suffix}");
        }
    }

    /// Kills a capture read one way from a file and another as `bencher run` passes it, with no
    /// blank line at the start and no last line break, as a reader that needs bash's blank line
    /// or a line break after `sys` does.
    #[test]
    fn adapter_shell_time_posix_reads_bencher_run_output() {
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
