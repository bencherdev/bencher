//! Finds the kernel's code that starts a program.

use std::io::{self, BufRead};
use std::ops::Range;

use bencher_output_protocol::kallsyms;

#[derive(Debug, thiserror::Error)]
pub(super) enum ExecveError {
    #[error("failed to read {path}: {0}", path = kallsyms::PATH)]
    Read(#[from] io::Error),
    #[error("{path} has no address of a function for execve", path = kallsyms::PATH)]
    Missing,
}

/// Where each of the kernel's functions for `execve` is, from the kernel's `list` of its symbols. A
/// function ends where the next one starts.
pub(super) fn functions<R>(list: R) -> Result<Vec<Range<u64>>, ExecveError>
where
    R: BufRead,
{
    const NAME: &[u8] = b"execve";
    let mut functions: Vec<Range<u64>> = Vec::new();
    for line in list.split(b'\n') {
        let line = line?;
        let Some((start, name)) = kallsyms::code(&line) else {
            continue;
        };
        for function in &mut functions {
            if function.start < start {
                function.end = function.end.min(start);
            }
        }
        if name.windows(NAME.len()).any(|part| part == NAME) {
            functions.push(start..u64::MAX);
        }
    }
    if functions.is_empty() {
        return Err(ExecveError::Missing);
    }
    Ok(functions)
}

#[cfg(test)]
mod tests {
    use super::*;

    // Kills a function that takes in what comes after it, also where it has 2 names or its module is
    // listed later, and data or another function taken for one.
    #[test]
    fn each_function_for_execve_ends_where_the_next_one_starts() {
        let list = b"\
0000000000000000 A execve_offset
0000000000000100 t bprm_execve.part.0
0000000000000180 d execve_table
0000000000000200 T do_exit
0000000000000300 T __x64_sys_execve
0000000000000300 T __ia32_sys_execve
0000000000000400 T do_fork
0000000000000500 t trace_execve\t[module]
0000000000000480 t other\t[module]
0000000000000520 t last\t[module]
";

        let functions = functions(&list[..]).unwrap();

        assert_eq!(
            functions,
            [0x100..0x200, 0x300..0x400, 0x300..0x400, 0x500..0x520]
        );
    }

    // Kills a list that hides its addresses, or has no such function, and that passes for one where no
    // program ever starts.
    #[test]
    fn a_list_without_a_function_for_execve_is_an_error() {
        for list in [
            "",
            "0000000000000000 T __x64_sys_execve\n",
            "0000000000000100 T do_exit\n",
        ] {
            let functions = functions(list.as_bytes());

            assert!(matches!(functions, Err(ExecveError::Missing)), "{list}");
        }
    }
}
