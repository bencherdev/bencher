use clap::{Parser, Subcommand};

#[derive(Parser, Debug)]
pub struct TaskTask {
    #[clap(subcommand)]
    pub sub: TaskSub,
}

#[derive(Subcommand, Debug)]
pub enum TaskSub {
    Dev(TaskTestConsole),
    Prod(TaskTestConsole),
    /// Run the console end-to-end suite against a fresh, seeded API
    #[cfg(feature = "plus")]
    E2e(TaskE2e),
    /// Explore a console against a fresh, seeded API with Bombadil
    #[cfg(feature = "plus")]
    Bombadil(TaskBombadil),
}

#[derive(Parser, Debug)]
pub struct TaskTestConsole {
    pub ref_name: String,

    #[clap(long)]
    pub agent_key: Option<String>,
}

#[cfg(feature = "plus")]
#[derive(Parser, Debug)]
pub struct TaskE2e {
    /// Serve the build in `services/console/dist`, unless it is missing or was not built with the test Sentry DSN
    #[clap(long)]
    pub skip_console_build: bool,

    /// Arguments passed through to Playwright, after `--`
    #[clap(last = true)]
    pub playwright: Vec<String>,
}

#[cfg(feature = "plus")]
#[derive(Parser, Debug)]
pub struct TaskBombadil {
    /// Serve the build in `services/console/dist`, unless it is missing or was not built with the test Sentry DSN
    #[clap(long)]
    pub skip_console_build: bool,

    /// How long to explore: every reader covers its routes, then they share what is left (`90s`, `5m`)
    #[clap(long)]
    pub time_limit: String,
}
