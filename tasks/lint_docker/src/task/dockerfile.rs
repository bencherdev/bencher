//! What a Dockerfile takes from outside of the repository.

use std::fmt;

/// An input of a build that can change while the repository stays the same.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Unpinned {
    Image,
    Add,
    Download,
}

impl fmt::Display for Unpinned {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::Image => "an image needs its digest: `<image>:<tag>@sha256:<digest>`",
            Self::Add => "a remote `ADD` needs `--checksum=sha256:<sum>`",
            Self::Download => {
                "a download needs `curl <url> && sha256sum --check <sums>`, and only `&&` between the commands after it"
            },
        })
    }
}

/// Each unpinned input, with the line of its instruction.
pub fn lint(dockerfile: &str) -> Vec<(usize, Unpinned)> {
    let mut found = Vec::new();
    if let Some((line, image)) = syntax(dockerfile)
        && !has_digest(image)
    {
        found.push((line, Unpinned::Image));
    }
    let mut stages = vec!["scratch".to_owned()];
    for (line, instruction) in instructions(dockerfile) {
        let (mut keyword, mut arguments) = split_keyword(&instruction);
        if keyword.eq_ignore_ascii_case("ONBUILD") {
            (keyword, arguments) = split_keyword(arguments);
        }
        let keyword = keyword.to_ascii_uppercase();
        if images(&keyword, arguments)
            .into_iter()
            .any(|image| !has_digest(image) && !is_stage(image, &stages))
        {
            found.push((line, Unpinned::Image));
        }
        match keyword.as_str() {
            // After `<image> AS`
            "FROM" => stages.extend(operands(arguments).nth(2).map(ToOwned::to_owned)),
            "ADD" if arguments.contains("://") && !arguments.contains("--checksum=sha256:") => {
                found.push((line, Unpinned::Add));
            },
            "RUN" if !checks_downloads(arguments) => found.push((line, Unpinned::Download)),
            _ => {},
        }
    }
    found
}

/// The image that the `syntax` directive names, which runs the whole build, with its line.
fn syntax(dockerfile: &str) -> Option<(usize, &str)> {
    (1..).zip(dockerfile.lines()).find_map(|(number, line)| {
        let (key, image) = line.strip_prefix('#')?.split_once('=')?;
        key.trim()
            .eq_ignore_ascii_case("syntax")
            .then_some((number, image))
    })
}

fn split_keyword(instruction: &str) -> (&str, &str) {
    let instruction = instruction.trim_start();
    instruction
        .split_once(char::is_whitespace)
        .unwrap_or((instruction, ""))
}

/// The images that an instruction reads, or the stages.
fn images<'a>(keyword: &str, arguments: &'a str) -> Vec<&'a str> {
    match keyword {
        "FROM" => operands(arguments).take(1).collect(),
        "COPY" => flags(arguments)
            .filter_map(|flag| flag.strip_prefix("--from="))
            .collect(),
        "RUN" => flags(arguments)
            .filter_map(|flag| flag.strip_prefix("--mount="))
            .flat_map(|mount| mount.split(','))
            .filter_map(|option| option.strip_prefix("from="))
            .collect(),
        _ => Vec::new(),
    }
}

/// The flags of an instruction, which come before its other words.
fn flags(arguments: &str) -> impl Iterator<Item = &str> {
    arguments
        .split_whitespace()
        .take_while(|word| word.starts_with("--"))
}

fn operands(arguments: &str) -> impl Iterator<Item = &str> {
    arguments
        .split_whitespace()
        .skip_while(|word| word.starts_with("--"))
}

fn has_digest(image: &str) -> bool {
    image.contains("@sha256:")
}

/// Whether the name is that of an earlier stage, or its number.
fn is_stage(name: &str, stages: &[String]) -> bool {
    stages.iter().any(|stage| stage.eq_ignore_ascii_case(name)) || name.parse::<usize>().is_ok()
}

/// The instructions without their comments, each on 1 line, with the number of its first.
fn instructions(dockerfile: &str) -> Vec<(usize, String)> {
    let mut instructions: Vec<(usize, String)> = Vec::new();
    let mut continued = false;
    let mut document = None;
    for (number, line) in (1..).zip(dockerfile.lines()) {
        let line = line.trim();
        if let Some(end) = &document
            && let Some((_, instruction)) = instructions.last_mut()
        {
            if line == end {
                document = None;
            } else {
                instruction.push_str(" ; ");
                instruction.push_str(line);
            }
            continue;
        }
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let text = line.strip_suffix('\\').unwrap_or(line);
        match instructions.last_mut() {
            Some((_, instruction)) if continued => {
                instruction.push(' ');
                instruction.push_str(text);
            },
            _ => instructions.push((number, text.to_owned())),
        }
        continued = text.len() < line.len();
        if !continued {
            document = instructions
                .last()
                .and_then(|(_, instruction)| here_document(instruction));
        }
    }
    instructions
}

/// The word that ends the here-document of an instruction.
fn here_document(instruction: &str) -> Option<String> {
    instruction.split_whitespace().find_map(|word| {
        let word = word.strip_prefix("<<")?;
        let word = word
            .strip_prefix('-')
            .unwrap_or(word)
            .trim_matches(['"', '\'']);
        // Neither a shift nor a `<<<`
        (!word.is_empty() && !word.starts_with('<')).then(|| word.to_owned())
    })
}

/// Whether the command after each download checks its SHA-256, and nothing more runs when it is wrong.
fn checks_downloads(run: &str) -> bool {
    let commands = commands(run);
    commands
        .iter()
        .enumerate()
        .skip_while(|(_, command)| !command.downloads())
        .all(|(index, command)| {
            let next = commands.get(index + 1);
            // `; fi` hands on the result of the command before it.
            let runs_on = matches!(command.operator, Some("||" | "&" | ";"))
                && next.is_none_or(|next| next.text.trim() != "fi");
            let checked = command.operator == Some("&&") && next.is_some_and(Command::checks);
            !runs_on && (!command.downloads() || (checked && !command.is_substituted()))
        })
}

/// A command of a shell line, and the operator after it.
struct Command<'a> {
    text: &'a str,
    operator: Option<&'static str>,
}

/// The commands of a shell line, and those of a quoted one in it too.
fn commands(mut line: &str) -> Vec<Command<'_>> {
    let mut commands = Vec::new();
    while let Some((text, operator, rest)) = split_operator(line) {
        commands.push(Command {
            text,
            operator: Some(operator),
        });
        line = rest;
    }
    commands.push(Command {
        text: line,
        operator: None,
    });
    commands
}

/// A shell line at its first operator.
fn split_operator(line: &str) -> Option<(&str, &'static str, &str)> {
    line.char_indices().find_map(|(at, _)| {
        let (text, rest) = line.split_at(at);
        ["&&", "||", "|", "&", ";"]
            .into_iter()
            .find_map(|operator| Some((text, operator, rest.strip_prefix(operator)?)))
            // `>&` and `<&` redirect.
            .filter(|(text, operator, _)| *operator != "&" || !text.ends_with(['<', '>']))
    })
}

impl Command<'_> {
    /// Whether the command names `curl` or `wget` anywhere, since there are many ways to run a program.
    fn downloads(&self) -> bool {
        self.text.split(['(', ')', '`']).any(names_download)
    }

    /// Whether the command around the download may read what it prints.
    fn is_substituted(&self) -> bool {
        let before = self.text.split('(').next().unwrap_or_default();
        !names_download(before) || before.contains(')') || self.text.contains('`')
    }

    fn checks(&self) -> bool {
        let mut words = self.text.split_whitespace();
        words.next() == Some("sha256sum")
            && words.any(|word| matches!(word, "-c" | "--check"))
            && self.operator != Some("|")
    }
}

/// Whether a command without its substitutions names `curl` or `wget`. After `apt-get` it is the name of a package.
fn names_download(command: &str) -> bool {
    command
        .split(|c: char| !c.is_alphanumeric() && !matches!(c, '-' | '_' | '.' | '/'))
        .filter_map(|word| word.rsplit('/').next())
        .take_while(|program| *program != "apt-get")
        .any(|program| matches!(program, "curl" | "wget"))
}

#[cfg(test)]
mod tests {
    use super::{Unpinned, lint};

    #[test]
    fn a_download_that_is_used_unchecked_is_found() {
        for run in [
            // Into a shell or into tar
            "RUN curl https://a.example/init.sh -sSf | sh",
            "RUN curl -L https://a.example/a-$(uname -m).tar.gz | tar -C /usr/local -xzf -",
            "RUN wget -qO- https://a.example/init.sh | sudo bash",
            "RUN apt-get install -y curl && curl https://a.example/init.sh | sh",
            r#"RUN sh -c "$(curl -fsSL https://a.example/init.sh)""#,
            "RUN bash <(curl -fsSL https://a.example/init.sh)",
            r#"RUN ["sh", "-c", "curl https://a.example/init.sh | sh"]"#,
            // Into a file that nothing checks
            "RUN wget https://a.example/a.tgz && tar -xzf a.tgz",
            "RUN A=a.tgz && curl -O https://a.example/$A",
            "RUN if true; then curl -O https://a.example/a.tgz && tar -xzf a.tgz; fi",
            r#"RUN ["curl", "-O", "https://a.example/a.tgz"]"#,
            // Checked too late
            "RUN curl -O https://a.example/a.tgz && tar -xzf a.tgz && sha256sum --check a.sha256",
            "RUN curl -O https://a.example/a & true && sha256sum --check a.sha256 && ./a",
            r#"RUN sh -c "$(curl https://a.example/init.sh)" && sha256sum --check a.sha256"#,
            r#"RUN sh -c "$(true && curl https://a.example/init.sh)" && sha256sum --check a.sha256"#,
            "RUN sh -c `curl https://a.example/init.sh` && sha256sum --check a.sha256",
            // Only the last of them checked
            "RUN curl -O https://a.example/a && wget https://a.example/b && sha256sum --check b.sha256",
            // Checked, with a result that does not stop the build
            "RUN curl -O https://a.example/a.tgz; sha256sum --check a.sha256 && tar -xzf a.tgz",
            "RUN curl -O https://a.example/a.tgz && sha256sum --check a.sha256; tar -xzf a.tgz",
            "RUN curl -O https://a.example/a.tgz && sha256sum --check a.sha256 || true",
            "RUN curl -O https://a.example/a && sha256sum --check a.sha256 | tee a.log && ./a",
            "RUN curl -O https://a.example/a && sha256sum --check a.sha256 && chmod +x a; ./a",
            "RUN curl -O https://a.example/a && sha256sum --check a.sha256 && chmod +x a || true",
            "RUN curl -O https://a.example/a && sha256sum --check a.sha256 && ./a & true",
            "RUN if true; then curl -O https://a.example/a && sha256sum --check a.sha256; fi; ./a",
            // Compared with nothing
            "RUN curl -O https://a.example/a.tgz && sha256sum a.tgz && tar -xzf a.tgz",
            "RUN curl -O https://a.example/a && echo sha256sum --check a.sha256 && ./a",
            "RUN curl https://a.example/a | sha256sum --check a.sha256 && ./a",
        ] {
            assert_eq!(lint(run), [(1, Unpinned::Download)], "{run}");
        }
    }

    // Kills a reader that knows only some of the ways to run a program.
    #[test]
    fn a_download_is_found_however_it_is_run() {
        for run in [
            "RUN /usr/bin/curl https://a.example/init.sh | sh",
            r"RUN \curl https://a.example/init.sh | sh",
            r#"RUN "curl" https://a.example/init.sh | sh"#,
            "RUN CURL=curl; $CURL https://a.example/init.sh | sh",
            "RUN X=1 curl https://a.example/init.sh | sh",
            "RUN env X=1 curl https://a.example/init.sh | sh",
            "RUN sudo -E curl https://a.example/init.sh | sh",
            "RUN time curl https://a.example/init.sh | sh",
            "RUN exec curl https://a.example/init.sh | sh",
            "RUN command curl https://a.example/init.sh | sh",
            "RUN busybox wget -qO- https://a.example/init.sh | sh",
            "RUN timeout 60 wget -qO- https://a.example/init.sh | sh",
            "RUN true & curl https://a.example/init.sh | sh",
            "RUN { curl https://a.example/init.sh; } | sh",
            "RUN (curl https://a.example/init.sh) | sh",
            "RUN if ! curl -O https://a.example/a.tgz; then exit 1; fi; tar -xf a.tgz",
            "RUN until curl -O https://a.example/a.tgz; do sleep 1; done; tar -xf a.tgz",
            "RUN while ! curl -O https://a.example/a.tgz; do sleep 1; done; tar -xf a.tgz",
            "RUN --network=host curl https://a.example/init.sh | sh",
            "RUN apt-get install -y $(curl https://a.example/packages)",
            "RUN apt-get install -y `curl https://a.example/packages`",
            "RUN X=$(apt-get --version) curl https://a.example/init.sh | sh",
            "ONBUILD RUN curl https://a.example/init.sh | sh",
            "onbuild  run curl https://a.example/init.sh | sh",
        ] {
            assert_eq!(lint(run), [(1, Unpinned::Download)], "{run}");
        }
    }

    #[test]
    fn a_download_that_is_checked_first_passes() {
        for run in [
            "RUN curl -O https://a.example/a.tgz && sha256sum --check a.sha256 && tar -xzf a.tgz",
            "RUN curl -O https://a.example/a.tgz && sha256sum -c a.sha256",
            "RUN curl -O https://a.example/a && sha256sum --check a.sha256 \
                && wget https://a.example/b && sha256sum --check b.sha256 && ./a",
            "RUN if true; then curl -O https://a.example/a && sha256sum --check a.sha256 && ./a; fi",
            "RUN if true; then curl -O https://a.example/a && sha256sum --check a.sha256; fi && ./a",
            "RUN sudo timeout 60 curl -O https://a.example/a.tgz && sha256sum --check a.sha256",
            "RUN curl -O https://a.example/a-$(uname -m).tgz && sha256sum --check a.sha256",
            // Whatever comes before
            "RUN apt-get update; curl -O https://a.example/a.tgz && sha256sum --check a.sha256",
            // A wrong sum stops a pipe after it too.
            "RUN curl -O https://a.example/a && sha256sum --check a.sha256 && gunzip -c a | tar -x",
            // These redirect.
            "RUN curl -O https://a.example/a 2>&1 && sha256sum --check a.sha256 <&- && ./a",
        ] {
            assert_eq!(lint(run), [], "{run}");
        }
    }

    #[test]
    fn a_run_without_a_download_passes() {
        for run in [
            "RUN apt-get update && apt-get install -y curl wget",
            "RUN X=1 /usr/bin/apt-get install -y curl linux-headers-$(uname -r)",
            "RUN cargo bench --no-run --message-format=json | jq -r .executable",
            // Other names
            "RUN ./configure --with-curl --log=curl.log --out=curl_dir && ls /opt/curl/bin | sort",
        ] {
            assert_eq!(lint(run), [], "{run}");
        }
    }

    #[test]
    fn a_remote_add_needs_its_checksum() {
        assert_eq!(
            lint("ADD https://a.example/a.tgz /a.tgz\nONBUILD ADD https://a.example/a.tgz /a.tgz"),
            [(1, Unpinned::Add), (2, Unpinned::Add)]
        );
        assert_eq!(
            lint("ADD --checksum=sha256:0a https://a.example/a.tgz /a.tgz\nADD a /a"),
            []
        );
    }

    #[test]
    fn an_image_needs_its_digest_and_a_stage_does_not() {
        let dockerfile = "\
FROM rust:1 AS base
FROM --platform=$BUILDPLATFORM rust:1@sha256:0a as chef
FROM base AS Builder
FROM scratch
FROM rust:1@${DIGEST}
FROM builder
FROM gcr.io/distroless/cc-debian12
";
        assert_eq!(
            lint(dockerfile),
            [
                (1, Unpinned::Image),
                (5, Unpinned::Image),
                (7, Unpinned::Image)
            ]
        );
    }

    // Kills a reader that knows an image only by its `FROM`.
    #[test]
    fn an_image_that_a_step_reads_needs_its_digest() {
        let dockerfile = "\
FROM scratch AS base
COPY --from=alpine:3 /a /a
COPY --chown=1:1 --from=alpine:3 /a /a
RUN --mount=type=bind,from=alpine:3,target=/m ls /m
RUN --network=none --mount=target=/m,from=alpine:3 ls /m
ONBUILD COPY --from=alpine:3 /a /a
COPY --from=base /a /a
COPY --from=0 /a /a
COPY --from=alpine:3@sha256:0a /a /a
COPY a /a
RUN --mount=type=bind,from=base,target=/m ls /m
RUN --mount=type=bind,from=alpine:3@sha256:0a,target=/m ls /m
RUN --mount=type=secret,id=a ls /run/secrets
RUN docker run --mount=type=bind,from=alpine:3
RUN --mount=type=bind,from=alpine:3,target=/m curl https://a.example/init.sh | sh
";
        assert_eq!(
            lint(dockerfile),
            [
                (2, Unpinned::Image),
                (3, Unpinned::Image),
                (4, Unpinned::Image),
                (5, Unpinned::Image),
                (6, Unpinned::Image),
                (15, Unpinned::Image),
                (15, Unpinned::Download)
            ]
        );
    }

    #[test]
    fn the_image_that_runs_the_build_needs_its_digest() {
        for (directives, line) in [
            ("# syntax=docker/dockerfile:1", 1),
            ("#syntax=docker/dockerfile:1", 1),
            ("#  Syntax = docker/dockerfile:1", 1),
            ("# check=skip=all\n# syntax=docker/dockerfile:1", 2),
        ] {
            let dockerfile = format!("{directives}\nFROM scratch\n");
            assert_eq!(lint(&dockerfile), [(line, Unpinned::Image)], "{directives}");
            let pinned = dockerfile.replace(":1\n", ":1@sha256:0a\n");
            assert_eq!(lint(&pinned), [], "{pinned}");
        }
    }

    // Kills a reader that takes the lines of a here-document for instructions or for 1 command, that
    // never ends it, or that sees one where there is none.
    #[test]
    fn a_here_document_belongs_to_its_instruction() {
        let dockerfile = "\
FROM scratch
RUN <<-'EOF'
    apt-get install -y curl
    /usr/bin/curl https://a.example/init.sh | sh
EOF
RUN echo $((1 << 2))
RUN cat <<< word
COPY <<EOF /a
FROM rust:1
EOF
FROM rust:1
";
        assert_eq!(
            lint(dockerfile),
            [(2, Unpinned::Download), (11, Unpinned::Image)]
        );
    }

    // Kills a reader that sees each line of a continued instruction on its own, or that ends the
    // instruction at a comment between them.
    #[test]
    fn a_continued_instruction_is_read_whole() {
        let checked = "\
FROM scratch

RUN apt-get install -y \\
    # Linker
    clang \\

    && curl -O \\
        https://a.example/a.tgz \\
    && sha256sum --check a.sha256 \\
    && tar -xzf a.tgz
";
        assert_eq!(lint(checked), []);
        assert_eq!(
            lint(&checked.replace("--check a.sha256", "a.tgz")),
            [(3, Unpinned::Download)]
        );
    }
}
