use bencher_runner::RunArgs;

use crate::error::RunnerCliError;
use crate::parser::CliRun;

#[derive(Debug)]
pub struct Run {
    args: RunArgs,
}

impl TryFrom<CliRun> for Run {
    type Error = RunnerCliError;

    fn try_from(task: CliRun) -> Result<Self, Self::Error> {
        let tuning = task.tuning.try_into()?;
        let jail_user = bencher_runner::JailUser::new(task.jail_uid, task.jail_gid)
            .map_err(bencher_runner::RunnerError::from)?;

        let vcpus = task.vcpus.map(bencher_runner::Cpu::try_from).transpose()?;
        let memory = task
            .memory
            .map(|mib| {
                bencher_runner::Memory::from_mib(mib).ok_or(RunnerCliError::InvalidMemory(mib))
            })
            .transpose()?;
        let disk = task
            .disk
            .map(|mib| bencher_runner::Disk::from_mib(mib).ok_or(RunnerCliError::InvalidDisk(mib)))
            .transpose()?;

        let env = task.env.map(bencher_parser::parse_env);

        Ok(Self {
            args: RunArgs {
                image: task.image,
                token: task.token,
                vcpus,
                memory,
                disk,
                timeout_secs: task.timeout,
                file_paths: if task.output.is_empty() {
                    None
                } else {
                    Some(task.output)
                },
                max_output_size: task.max_output_size,
                max_file_count: task.max_file_count,
                max_symlinks: task.max_symlinks,
                entrypoint: task.entrypoint,
                cmd: task.cmd,
                env,
                network: task.network,
                profile: task.profile,
                profile_output: task.profile_output,
                iter: task.iter,
                allow_failure: task.allow_failure,
                tuning,
                sandbox_log_level: task.sandbox_log_level,
                sandbox: task.sandbox,
                state_dir: task.state_dir,
                jail_user,
            },
        })
    }
}

impl Run {
    pub fn exec(self, log: &slog::Logger) -> Result<(), RunnerCliError> {
        bencher_runner::run_with_args(log, &self.args)?;
        Ok(())
    }
}
