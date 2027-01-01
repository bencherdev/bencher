//! The counts a runner reads of each execution's guest, which a report stores as ordinary metrics
//! on the image's benchmark.

use std::{
    borrow::Cow,
    collections::{BTreeSet, HashMap},
};

use bencher_adapter::results::{
    AdapterResultsArray,
    adapter_metrics::AdapterMetric,
    adapter_results::{AdapterResults, BenchmarkEntries, ResultsMap},
};
use bencher_json::{
    BenchmarkName, BenchmarkNameId, BmfVersion, JsonNewMetric, ParameterValue,
    project::report::Iteration,
    runner::{CounterEvent, CounterRing, JsonCounter, JsonIterationOutput, JsonJobConfig},
};
use sha2::{Digest as _, Sha256};
use slog::Logger;

use super::on_blocking_pool;

/// The counts of each execution that has any, under the benchmark its image names.
#[derive(Debug, Default)]
pub struct RunnerCounters {
    /// The iteration of each of `results`.
    pub numbers: Vec<Iteration>,
    pub results: AdapterResultsArray,
}

impl RunnerCounters {
    /// The counts of each execution in `results`, numbered by its place, on the benchmark named by
    /// the repository of the job's image, as results of the report's `bmf_version`, or none for a
    /// job that never asked for them. Counts of an event or a ring this server does not know are
    /// left out.
    ///
    /// A count that folds is left out unless every counted execution holds it, since a fold over
    /// only some of them would state a figure that is true of none.
    ///
    /// They are put together on the blocking pool, as a report's payloads are read, since a
    /// runner can send as many of them as a message holds.
    pub async fn new(
        log: &Logger,
        config: &JsonJobConfig,
        bmf_version: BmfVersion,
        results: &[JsonIterationOutput],
    ) -> Self {
        if !config.profile.unwrap_or_default() {
            return Self::default();
        }
        let counted: Vec<(usize, Vec<JsonCounter>)> = results
            .iter()
            .enumerate()
            .filter_map(|(number, run)| Some((number, run.counters.clone()?)))
            .collect();
        if counted.is_empty() {
            return Self::default();
        }
        let (log, config) = (log.clone(), config.clone());
        on_blocking_pool(move || Self::of_counted(&log, &config, bmf_version, &counted)).await
    }

    /// The counts of each of the `counted` executions, by its number.
    fn of_counted(
        log: &Logger,
        config: &JsonJobConfig,
        bmf_version: BmfVersion,
        counted: &[(usize, Vec<JsonCounter>)],
    ) -> Self {
        let Some(image) = &config.image else {
            slog::warn!(log, "Counters left out: the job names no image");
            return Self::default();
        };
        let benchmark = match image.repository_path().parse::<BenchmarkName>() {
            Ok(benchmark) => BenchmarkNameId::new_name(benchmark),
            Err(e) => {
                slog::warn!(log, "Counters left out: the image's repository is no benchmark name"; "image" => %image, "error" => %e);
                return Self::default();
            },
        };
        let command = match command_parameter(config.entrypoint.as_deref(), config.cmd.as_deref()) {
            Ok(command) => command,
            Err(e) => {
                slog::warn!(log, "Counters left out: the job's command is no parameter value"; "error" => %e);
                return Self::default();
            },
        };
        let whole =
            (config.fold.is_some() && bmf_version == BmfVersion::V0).then(|| whole_counts(counted));
        let (numbers, results) = counted
            .iter()
            .filter_map(|(number, counters)| {
                let mut entries = BenchmarkEntries::default();
                for counter in counters
                    .iter()
                    .filter(|counter| {
                        whole
                            .as_ref()
                            .is_none_or(|whole| whole.contains(&(counter.event, counter.ring)))
                    })
                {
                    let (Some(measure), Some(parameters)) =
                        (counter.event.measure(), counter.ring.parameters(&command))
                    else {
                        continue;
                    };
                    #[expect(
                        clippy::cast_precision_loss,
                        reason = "a count past 2^53 rounds to the nearest f64, by far less than it varies"
                    )]
                    let value = counter.value.0 as f64;
                    entries
                        .or_default(parameters)
                        .inner
                        .insert(
                            measure,
                            AdapterMetric::from(JsonNewMetric {
                                value: value.into(),
                                ..Default::default()
                            }),
                        );
                }
                (!entries.is_empty()).then(|| {
                    let inner: ResultsMap = std::iter::once((benchmark.clone(), entries)).collect();
                    (
                        Iteration::from(*number),
                        AdapterResults {
                            version: bmf_version,
                            ..AdapterResults::from(inner)
                        },
                    )
                })
            })
            .unzip::<_, _, Vec<_>, Vec<_>>();
        Self {
            numbers,
            results: AdapterResultsArray::from_iterations(results),
        }
    }
}

/// Each event and ring that every one of the `counted` executions holds.
fn whole_counts(counted: &[(usize, Vec<JsonCounter>)]) -> BTreeSet<(CounterEvent, CounterRing)> {
    counted
        .iter()
        .map(|(_, counters)| {
            counters
                .iter()
                .map(|count| (count.event, count.ring))
                .collect::<BTreeSet<_>>()
        })
        .reduce(|whole, held| &whole & &held)
        .unwrap_or_default()
}

/// Add each iteration of `counters` to the same iteration of `results_array`, or as an iteration
/// of its own where the job's results left none, in iteration order.
pub fn merge_counters(
    results_array: &mut Vec<(Iteration, AdapterResults)>,
    counters: Vec<(Iteration, AdapterResults)>,
) {
    let places: HashMap<Iteration, usize> = results_array
        .iter()
        .enumerate()
        .map(|(place, (iteration, _))| (*iteration, place))
        .collect();
    for (iteration, counters) in counters {
        if let Some((_, results)) = places
            .get(&iteration)
            .and_then(|&place| results_array.get_mut(place))
        {
            for (benchmark, entries) in counters.inner {
                results.inner.entry(benchmark).or_default().extend(entries);
            }
        } else {
            results_array.push((iteration, counters));
        }
    }
    results_array.sort_by_key(|(iteration, _)| iteration.0);
}

/// How much of the SHA-256 of a cut command its parameter keeps, in hexadecimal digits.
const COMMAND_HASH_LEN: usize = 16;
/// What stands between the start of a cut command and its hash.
const CUT: &str = "... ";

/// The job's entrypoint in brackets, if it sets one, and its arguments, so the commands of one
/// image form a series each: the same words as arguments of the image's own entrypoint have no
/// brackets. A command too long for a value is cut, and ends in a hash of the whole command.
///
/// A job with neither runs what its image names, which the job does not state, so its value is
/// empty: a line always has the parameter, and a filter can select the image's own command. A job
/// that sets no entrypoint and an empty list of arguments clears the image's own, which its value
/// says with a pair of parentheses, as an argument that holds one is quoted.
pub(crate) fn command_parameter(
    entrypoint: Option<&[String]>,
    cmd: Option<&[String]>,
) -> Result<ParameterValue, bencher_json::ValidError> {
    let arguments = match (entrypoint, cmd) {
        (None, Some([])) => Some("()".to_owned()),
        (Some(_), Some([])) | (_, None) => None,
        (_, Some(words)) => Some(quote_all(words)),
    };
    let command = entrypoint
        .map(|words| format!("[{}]", quote_all(words)))
        .into_iter()
        .chain(arguments)
        .collect::<Vec<_>>()
        .join(" ");
    if command.len() <= ParameterValue::MAX_LEN {
        return command.parse();
    }
    let mut hash = hex::encode(Sha256::digest(&command));
    hash.truncate(COMMAND_HASH_LEN);
    let kept = ParameterValue::MAX_LEN - CUT.len() - COMMAND_HASH_LEN;
    let start = command
        .get(..command.floor_char_boundary(kept))
        .unwrap_or_default();
    format!("{start}{CUT}{hash}").parse()
}

fn quote_all(words: &[String]) -> String {
    let words: Vec<_> = words.iter().map(|word| quote(word)).collect();
    words.join(" ")
}

/// `word` as a shell reads it back: quoted unless every character is plain, so 2 commands that
/// split into different words never join into one value, and with each control character written
/// as its escape.
fn quote(word: &str) -> Cow<'_, str> {
    let plain = |c: char| c.is_ascii_alphanumeric() || "_@%+=:,./-".contains(c);
    if !word.is_empty() && word.chars().all(plain) {
        Cow::Borrowed(word)
    } else if word.contains(is_control) {
        Cow::Owned(format!(
            "$'{}'",
            word.chars().map(escape).collect::<String>()
        ))
    } else {
        Cow::Owned(format!("'{}'", word.replace('\'', r"'\''")))
    }
}

/// Whether the character is a control character, or one of the 2 separators that also end a line.
fn is_control(character: char) -> bool {
    character.is_control() || matches!(character, '\u{2028}' | '\u{2029}')
}

/// `character` inside `$'...'`.
fn escape(character: char) -> Cow<'static, str> {
    match character {
        '\n' => Cow::Borrowed(r"\n"),
        '\r' => Cow::Borrowed(r"\r"),
        '\t' => Cow::Borrowed(r"\t"),
        '\\' => Cow::Borrowed(r"\\"),
        '\'' => Cow::Borrowed(r"\'"),
        _ => Cow::Owned(if is_control(character) {
            format!("\\u{:04x}", u32::from(character))
        } else {
            character.to_string()
        }),
    }
}

#[cfg(test)]
mod tests {
    use bencher_adapter::{AdapterResults, results::adapter_metrics::AdapterMetrics};
    use bencher_json::{
        ParameterValue,
        project::report::Iteration,
        runner::{CounterEvent, CounterRing, CounterValue, JsonCounter, JsonJobConfig},
    };

    use super::{command_parameter, merge_counters, whole_counts};

    /// So many executions that a search through all of them for each one takes minutes.
    const EXECUTIONS: usize = 1 << 19;

    // Kills a count that is looked for in every other execution.
    #[test]
    fn whole_counts_reads_each_execution_once() {
        let counters = vec![JsonCounter {
            event: CounterEvent::Instructions,
            ring: CounterRing::User,
            value: CounterValue(1),
            raw: 1u64.into(),
            baseline: 0u64.into(),
        }];
        let counted = vec![(0, counters); EXECUTIONS];

        assert_eq!(whole_counts(&counted).len(), 1);
    }

    // Kills an iteration that is looked for in every iteration of the results.
    #[test]
    fn merge_counters_reads_each_iteration_once() {
        let every_other = |first| {
            (first..EXECUTIONS)
                .step_by(2)
                .map(|number| (Iteration::from(number), AdapterResults::default()))
                .collect::<Vec<_>>()
        };
        let mut results_array = every_other(0);

        merge_counters(&mut results_array, every_other(1));

        let numbers = results_array
            .iter()
            .map(|(iteration, _)| iteration.as_usize());
        assert!(numbers.eq(0..EXECUTIONS));
    }

    // Kills counts that take the place of their iteration's results or of its other variants, that
    // are dropped where the results have an iteration or a benchmark for them, and that become an
    // iteration of their own beside it.
    #[test]
    fn merge_counters_joins_the_results_of_the_same_iteration() {
        let of = |variants: &[(&str, Option<CounterRing>)]| {
            let mut results = AdapterResults::default();
            for (benchmark, ring) in variants {
                let parameters = ring.map_or_default(|ring| {
                    let command = "--size".parse().unwrap();
                    ring.parameters(&command).unwrap()
                });
                results
                    .inner
                    .entry(benchmark.parse().unwrap())
                    .or_default()
                    .insert(parameters, AdapterMetrics::default());
            }
            results
        };
        let user = Some(CounterRing::User);
        let measured = of(&[("image", None), ("other", None)]);
        let mut results_array = vec![
            (Iteration(0), measured.clone()),
            (Iteration(1), measured.clone()),
        ];

        let counts = of(&[("image", user), ("counted", user)]);
        merge_counters(&mut results_array, vec![(Iteration(1), counts)]);

        let joined = of(&[
            ("image", None),
            ("image", user),
            ("other", None),
            ("counted", user),
        ]);
        assert_eq!(
            results_array,
            [(Iteration(0), measured), (Iteration(1), joined)]
        );
    }

    fn command(entrypoint: Option<&[&str]>, cmd: Option<&[&str]>) -> String {
        let config: JsonJobConfig = serde_json::from_value(serde_json::json!({
            "registry": "https://registry.bencher.dev",
            "project": bencher_json::ProjectUuid::new(),
            "digest": format!("sha256:{}", "0".repeat(64)),
            "timeout": 60,
            "entrypoint": entrypoint,
            "cmd": cmd,
            "env": { "TOKEN": "hush" },
        }))
        .unwrap();
        command_parameter(config.entrypoint.as_deref(), config.cmd.as_deref())
            .unwrap()
            .to_string()
    }

    // Kills a command that drops the entrypoint or the arguments, that joins 2 argument lists
    // into one value, that holds an environment variable's value, and that a shell would expand or
    // split.
    #[test]
    fn a_command_is_the_entrypoint_and_the_arguments() {
        assert_eq!(
            command(Some(&["/bin/bench"]), Some(&["--size", "16"])),
            "[/bin/bench] --size 16"
        );
        assert_eq!(command(None, Some(&["--size", "16"])), "--size 16");
        assert_eq!(command(Some(&["/bin/bench"]), None), "[/bin/bench]");
        assert_eq!(command(None, Some(&["a b"])), "'a b'");
        assert_eq!(command(None, Some(&["it's", ""])), r"'it'\''s' ''");
        assert_eq!(command(None, Some(&["\u{a0}"])), "'\u{a0}'");
        assert_eq!(
            command(None, Some(&["$HOME", "a;b", "*", "~"])),
            "'$HOME' 'a;b' '*' '~'"
        );
        assert_eq!(command(None, None), "");
    }

    // Kills an entrypoint that reads as the arguments of the image's own, one that takes in the
    // arguments after it, an entrypoint of no words that reads as none, and a mark that an
    // argument can write.
    #[test]
    fn an_entrypoint_and_the_same_words_as_arguments_are_2_commands() {
        assert_eq!(command(Some(&["a", "b"]), None), "[a b]");
        assert_eq!(command(None, Some(&["a", "b"])), "a b");
        assert_eq!(command(Some(&["a"]), Some(&["b"])), "[a] b");
        assert_eq!(command(Some(&[]), Some(&["a", "b"])), "[] a b");
        assert_eq!(command(None, Some(&["[a", "b]"])), "'[a' 'b]'");
    }

    // Kills a job that clears the image's own arguments and reads as one that keeps them, a mark
    // that an argument can write, and one where the entrypoint alone says there are no arguments.
    #[test]
    fn a_job_that_clears_the_image_s_arguments_has_a_mark_of_its_own() {
        assert_eq!(command(None, Some(&[])), "()");
        assert_eq!(command(None, Some(&["()"])), "'()'");
        assert_eq!(command(Some(&["a"]), Some(&[])), "[a]");
        assert_eq!(command(Some(&["a"]), None), "[a]");
    }

    // Kills a raw control character, which breaks the value over lines, an escape that reads as
    // one the job wrote out, and an escaped word that ends at its own quote.
    #[test]
    fn a_command_is_one_line_with_its_control_characters_escaped() {
        assert_eq!(
            command(None, Some(&["sh", "-c", "set -e\n\n./bench"])),
            r"sh -c $'set -e\n\n./bench'"
        );
        assert_eq!(
            command(None, Some(&["\t\r\0\u{1b}[0m\u{7f}"])),
            r"$'\t\r\u0000\u001b[0m\u007f'"
        );
        assert_eq!(
            command(None, Some(&["\u{85}\u{2028}\u{2029}"])),
            r"$'\u0085\u2028\u2029'"
        );
        assert_eq!(command(None, Some(&["it's\n\\n"])), r"$'it\'s\n\\n'");
        assert_eq!(command(None, Some(&[r"a\nb"])), r"'a\nb'");
        assert_eq!(command(None, Some(&[r"$'a\n'"])), r"'$'\''a\n'\'''");
    }

    // Kills a cut that keeps only the start, which joins 2 long commands into one series, a cut
    // of a command that fits, and a cut through a character.
    #[test]
    fn a_long_command_is_cut_and_ends_in_a_hash_of_the_whole() {
        let fits = "x".repeat(ParameterValue::MAX_LEN);
        assert_eq!(command(None, Some(&[&fits])), fits);

        let long = format!("{fits}{fits}");
        let one = command(None, Some(&[&long, "1"]));
        let two = command(None, Some(&[&long, "2"]));
        assert_ne!(one, two);
        for cut in [&one, &two] {
            assert_eq!(cut.len(), ParameterValue::MAX_LEN);
            assert!(cut.starts_with("xxxx"), "{cut}");
        }
        assert_eq!(one, command(None, Some(&[&long, "1"])), "the hash holds");

        let wide = command(None, Some(&[&"\u{65e5}".repeat(40)]));
        assert!(wide.starts_with("'\u{65e5}"), "{wide}");
    }
}
