use crate::{
    Adaptable, Settings,
    adapters::bmf_v1::shell::{time_gnu::AdapterShellTimeGnu, time_posix::AdapterShellTimePosix},
    results::adapter_results::AdapterResults,
};

/// Unix `time` at version 1: GNU's and busybox's `-v` block, then the `real`, `user`, and `sys`
/// block of the shells, busybox, and every `-p`.
pub struct AdapterShellTime;

impl Adaptable for AdapterShellTime {
    fn parse(input: &str, settings: Settings) -> Option<AdapterResults> {
        AdapterShellTimeGnu::parse(input, settings)
            .or_else(|| AdapterShellTimePosix::parse(input, settings))
    }
}

/// Whether `line` is the status line GNU `time` (`time.c:435-446` at 1.9, `:330-338` at 1.7) and
/// busybox `time` (`miscutils/time.c:195-204` at 1.36.1) print just before the report of a
/// command that did not exit 0.
pub(super) fn failed(line: &str) -> bool {
    [
        "Command exited with non-zero status ",
        "Command terminated by signal ",
        "Command stopped by signal ",
    ]
    .iter()
    .any(|status| line.strip_prefix(status).and_then(whole).is_some())
}

/// busybox's `%E`, `%u`, and `%T` in nanoseconds (`miscutils/time.c:257-268`, `:304-332` at
/// 1.36.1): `<m>m <s>.<cc>s`, or `<h>h <m>m <ss>s` from an hour on.
pub(super) fn busybox(text: &str) -> Option<f64> {
    let text = text.strip_suffix('s')?;
    if let Some((hours, rest)) = text.split_once("h ") {
        let (minutes, seconds) = rest.split_once("m ")?;
        if seconds.len() != 2 {
            return None;
        }
        let seconds = clock(whole(hours)?, sexagesimal(minutes)?, sexagesimal(seconds)?)?;
        return Some(nanos(seconds, 0.0));
    }
    let (minutes, seconds) = text.split_once("m ")?;
    let (seconds, fraction) = seconds.split_once('.')?;
    Some(nanos(
        clock(0, whole(minutes)?, sexagesimal(seconds)?)?,
        Precision::Hundredths.nanos(fraction)?,
    ))
}

/// The seconds in a clock's `hours`, `minutes`, and `seconds`, or `None` for a clock no `time`
/// prints: `seconds` at 60 or more, or `minutes` at 60 or more beside `hours`.
pub(super) fn clock(hours: u32, minutes: u32, seconds: u32) -> Option<f64> {
    (seconds < 60 && (hours == 0 || minutes < 60)).then(|| {
        f64::from(hours).mul_add(
            3_600.0,
            f64::from(minutes).mul_add(60.0, f64::from(seconds)),
        )
    })
}

/// A clock's minutes or seconds: 1 or 2 digits.
pub(super) fn sexagesimal(digits: &str) -> Option<u32> {
    (digits.len() <= 2).then(|| whole(digits)).flatten()
}

/// `seconds` and `fraction`, the nanoseconds of the digits after the decimal point, in
/// nanoseconds. Each is a whole number scaled apart, so the time is exact.
pub(super) fn nanos(seconds: f64, fraction: f64) -> f64 {
    seconds.mul_add(1e9, fraction)
}

/// How many digits a time prints after its decimal point.
#[derive(Clone, Copy)]
pub(super) enum Precision {
    Hundredths,
    Thousandths,
}

impl Precision {
    /// The nanoseconds in `digits`, the fraction of a second printed at this precision.
    pub(super) fn nanos(self, digits: &str) -> Option<f64> {
        let (places, scale) = match self {
            Self::Hundredths => (2, 1e7),
            Self::Thousandths => (3, 1e6),
        };
        (digits.len() == places)
            .then(|| count(digits))
            .flatten()
            .map(|fraction| fraction * scale)
    }
}

/// A count printed in decimal digits alone.
pub(super) fn count(digits: &str) -> Option<f64> {
    self::digits(digits).and_then(|digits| digits.parse().ok())
}

/// A small whole number printed in decimal digits alone.
pub(super) fn whole(digits: &str) -> Option<u32> {
    self::digits(digits).and_then(|digits| digits.parse().ok())
}

fn digits(text: &str) -> Option<&str> {
    (!text.is_empty() && text.bytes().all(|byte| byte.is_ascii_digit())).then_some(text)
}

#[cfg(test)]
mod test_shell_time {
    use bencher_json::{BmfVersion, project::report::Adapter};
    use pretty_assertions::assert_eq;

    use crate::{Adaptable as _, Settings};

    fn fixture(suffix: &str) -> String {
        std::fs::read_to_string(format!("./tool_output/shell/time/{suffix}"))
            .expect("Failed to read a fixture")
    }

    /// Kills a node that tries the block of `real`, `user`, and `sys` first, and so reads a
    /// script's output with both blocks as the nameless one, or that reads one leaf alone.
    ///
    /// The joined input is 2 real captures, as a script that runs `time -v` and then the
    /// `time` keyword prints.
    #[test]
    fn adapter_shell_time_reads_the_verbose_block_first() {
        let settings = Settings::new(None, BmfVersion::V1);
        let both = format!("{}{}", fixture("gnu_v.txt"), fixture("bash_default.txt"));
        for (input, leaf) in [
            (both, Adapter::ShellTimeGnu),
            (fixture("gnu_v.txt"), Adapter::ShellTimeGnu),
            (fixture("bash_default.txt"), Adapter::ShellTimePosix),
        ] {
            assert_eq!(
                Adapter::ShellTime
                    .convert(&input, settings)
                    .and_then(|results| results.resolved_adapter),
                Some(leaf)
            );
        }
    }

    /// Kills a capture read one way from a file and another as `bencher run` passes it, with no
    /// blank line at the start and no last line break, as a reader that needs bash's blank line
    /// or a line break after `sys` does.
    #[test]
    fn adapter_shell_time_leaves_read_bencher_run_output() {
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
            for leaf in [Adapter::ShellTimePosix, Adapter::ShellTimeGnu] {
                let settings = Settings::new(None, BmfVersion::V1);
                assert_eq!(
                    leaf.convert(&rebuilt, settings),
                    leaf.convert(&raw, settings),
                    "{leaf} {}",
                    path.display()
                );
            }
        }
    }
}
