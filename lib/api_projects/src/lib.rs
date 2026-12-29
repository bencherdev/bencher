// Dev dependencies used by integration tests
#[cfg(test)]
use bencher_api_tests as _;
#[cfg(test)]
use diesel_migrations as _;
#[cfg(test)]
use reqwest as _;
#[cfg(test)]
use serde_json as _;
#[cfg(test)]
use tokio as _;
#[cfg(test)]
use uuid as _;

pub mod alerts;
mod allowed;
#[cfg(feature = "plus")]
pub mod artifacts;
pub mod badge;
pub mod bar;
pub mod benchmarks;
pub mod branches;
mod budget;
pub mod changepoints;
mod choice;
mod ci;
pub mod console;
mod console_project;
mod github;
pub mod jobs;
mod keys;
pub mod measures;
pub mod metrics;
pub mod perf;
pub mod plots;
pub mod projects;
mod registry;
pub mod reports;
mod search;
mod setup;
pub mod testbeds;
pub mod thresholds;
pub mod variants;

#[cfg(test)]
mod test_db;

mod macros;

pub use bencher_schema::model::project::report::DELETE_CHUNK_SIZE;

pub struct Api;

impl bencher_endpoint::Registrar for Api {
    #[expect(clippy::too_many_lines, reason = "registration")]
    fn register(
        api_description: &mut dropshot::ApiDescription<bencher_schema::ApiContext>,
        http_options: bool,
        #[cfg(feature = "plus")] _is_bencher_cloud: bool,
    ) -> Result<(), dropshot::ApiDescriptionRegisterError> {
        // Projects
        // All of a projects's GET APIs are public if the project is public
        if http_options {
            api_description.register(projects::project_options)?;
        }
        api_description.register(projects::project_get)?;
        api_description.register(projects::project_patch)?;
        api_description.register(projects::project_delete)?;

        // Project Permission
        if http_options {
            api_description.register(allowed::proj_allowed_options)?;
        }
        api_description.register(allowed::proj_allowed_get)?;

        // Console project
        if http_options {
            api_description.register(console_project::proj_console_options)?;
        }
        api_description.register(console_project::proj_console_get)?;

        // Project Keys
        if http_options {
            api_description.register(keys::proj_keys_options)?;
            api_description.register(keys::proj_key_options)?;
        }
        api_description.register(keys::proj_keys_get)?;
        api_description.register(keys::proj_key_post)?;
        api_description.register(keys::proj_key_get)?;
        api_description.register(keys::proj_key_patch)?;
        api_description.register(keys::proj_key_delete)?;

        // Reports
        if http_options {
            api_description.register(reports::proj_reports_options)?;
            api_description.register(reports::proj_report_options)?;
        }
        api_description.register(reports::proj_report_post)?;
        api_description.register(reports::proj_reports_get)?;
        api_description.register(reports::proj_report_get)?;
        api_description.register(reports::proj_report_delete)?;

        // Artifacts
        #[cfg(feature = "plus")]
        artifacts::register(api_description, http_options)?;

        // Jobs
        #[cfg(feature = "plus")]
        {
            if http_options {
                api_description.register(jobs::proj_jobs_options)?;
                api_description.register(jobs::proj_job_options)?;
            }
            api_description.register(jobs::proj_jobs_get)?;
            api_description.register(jobs::proj_job_get)?;
        }

        // GitHub
        #[cfg(feature = "plus")]
        {
            if http_options {
                api_description.register(github::proj_github_options)?;
                api_description.register(github::proj_github_urls_options)?;
                api_description.register(github::github_exchange_options)?;
            }
            api_description.register(github::proj_github_get)?;
            api_description.register(github::proj_github_put)?;
            api_description.register(github::proj_github_delete)?;
            api_description.register(github::proj_github_urls_get)?;
            api_description.register(github::github_exchange_post)?;
            api_description.register(github::github_webhook_post)?;
        }

        // CI access, and the registry credentials that a job pushes with
        #[cfg(feature = "plus")]
        {
            if http_options {
                api_description.register(ci::proj_ci_options)?;
                api_description.register(ci::proj_ci_tokens_options)?;
                api_description.register(registry::proj_registry_credentials_options)?;
            }
            api_description.register(ci::proj_ci_get)?;
            api_description.register(ci::proj_ci_put)?;
            api_description.register(ci::proj_ci_delete)?;
            api_description.register(ci::proj_ci_token_post)?;
            api_description.register(registry::proj_registry_credential_post)?;
        }

        // Setups
        #[cfg(feature = "plus")]
        setup::register(api_description, http_options)?;

        // Console
        if http_options {
            api_description.register(console::report::proj_console_report_options)?;
        }
        api_description.register(console::report::proj_console_report_get)?;
        if http_options {
            api_description.register(console::runs::proj_console_runs_options)?;
            api_description.register(console::runs::proj_console_run_options)?;
        }
        api_description.register(console::runs::proj_console_runs_get)?;
        api_description.register(console::runs::proj_console_run_get)?;
        if http_options {
            api_description.register(console::perf::proj_console_perf_options)?;
        }
        api_description.register(console::perf::proj_console_perf_get)?;
        if http_options {
            api_description.register(console::plots::proj_console_plots_options)?;
        }
        api_description.register(console::plots::proj_console_plots_get)?;

        // Perf
        if http_options {
            api_description.register(perf::proj_perf_options)?;
        }
        api_description.register(perf::proj_perf_get)?;

        // Plots
        if http_options {
            api_description.register(plots::proj_plots_options)?;
            api_description.register(plots::proj_plot_options)?;
        }
        api_description.register(plots::proj_plots_get)?;
        api_description.register(plots::proj_plot_post)?;
        api_description.register(plots::proj_plot_get)?;
        api_description.register(plots::proj_plot_patch)?;
        api_description.register(plots::proj_plot_delete)?;

        // Branches
        if http_options {
            api_description.register(branches::proj_branches_options)?;
            api_description.register(branches::proj_branch_options)?;
        }
        api_description.register(branches::proj_branches_get)?;
        api_description.register(branches::proj_branch_post)?;
        api_description.register(branches::proj_branch_get)?;
        api_description.register(branches::proj_branch_patch)?;
        api_description.register(branches::proj_branch_delete)?;

        // Testbeds
        if http_options {
            api_description.register(testbeds::proj_testbeds_options)?;
            api_description.register(testbeds::proj_testbed_options)?;
        }
        api_description.register(testbeds::proj_testbeds_get)?;
        api_description.register(testbeds::proj_testbed_post)?;
        api_description.register(testbeds::proj_testbed_get)?;
        api_description.register(testbeds::proj_testbed_patch)?;
        api_description.register(testbeds::proj_testbed_delete)?;

        // Benchmarks
        if http_options {
            api_description.register(benchmarks::proj_benchmarks_options)?;
            api_description.register(benchmarks::proj_benchmark_options)?;
        }
        api_description.register(benchmarks::proj_benchmarks_get)?;
        api_description.register(benchmarks::proj_benchmark_post)?;
        api_description.register(benchmarks::proj_benchmark_get)?;
        api_description.register(benchmarks::proj_benchmark_patch)?;
        api_description.register(benchmarks::proj_benchmark_delete)?;

        // Variants
        if http_options {
            api_description.register(variants::proj_variants_options)?;
            api_description.register(variants::proj_variant_options)?;
        }
        api_description.register(variants::proj_variants_get)?;
        api_description.register(variants::proj_variant_post)?;
        api_description.register(variants::proj_variant_get)?;
        api_description.register(variants::proj_variant_patch)?;
        api_description.register(variants::proj_variant_delete)?;

        // Measures
        if http_options {
            api_description.register(measures::proj_measures_options)?;
            api_description.register(measures::proj_measure_options)?;
        }
        api_description.register(measures::proj_measures_get)?;
        api_description.register(measures::proj_measure_post)?;
        api_description.register(measures::proj_measure_get)?;
        api_description.register(measures::proj_measure_patch)?;
        api_description.register(measures::proj_measure_delete)?;

        // Metrics
        if http_options {
            api_description.register(metrics::proj_metric_options)?;
        }
        api_description.register(metrics::proj_metric_get)?;

        // Thresholds
        if http_options {
            api_description.register(thresholds::proj_thresholds_options)?;
            api_description.register(thresholds::proj_threshold_options)?;
        }
        api_description.register(thresholds::proj_thresholds_get)?;
        api_description.register(thresholds::proj_threshold_post)?;
        api_description.register(thresholds::proj_threshold_get)?;
        api_description.register(thresholds::proj_threshold_put)?;
        api_description.register(thresholds::proj_threshold_delete)?;

        // Threshold Alerts
        if http_options {
            api_description.register(alerts::proj_alerts_options)?;
            api_description.register(alerts::proj_alert_options)?;
        }
        api_description.register(alerts::proj_alerts_get)?;
        api_description.register(alerts::proj_alert_get)?;
        api_description.register(alerts::proj_alert_patch)?;

        #[cfg(feature = "plus")]
        changepoints::register(api_description, http_options)?;

        // Badge and bar
        register_images(api_description, http_options)?;

        // Console
        if http_options {
            api_description.register(console::alerts::proj_console_alerts_options)?;
            api_description.register(console::alerts::proj_console_alert_options)?;
            api_description.register(console::thresholds::proj_console_thresholds_options)?;
            api_description.register(console::thresholds::proj_console_threshold_options)?;
        }
        api_description.register(console::alerts::proj_console_alerts_get)?;
        api_description.register(console::alerts::proj_console_alerts_patch)?;
        api_description.register(console::alerts::proj_console_alert_get)?;
        api_description.register(console::thresholds::proj_console_thresholds_get)?;
        api_description.register(console::thresholds::proj_console_threshold_get)?;
        #[cfg(feature = "plus")]
        console::changepoints::register(api_description, http_options)?;
        if http_options {
            api_description.register(console::dimensions::proj_console_branches_options)?;
            api_description.register(console::dimensions::proj_console_testbeds_options)?;
            api_description.register(console::dimensions::proj_console_benchmarks_options)?;
            api_description.register(console::dimensions::proj_console_measures_options)?;
        }
        api_description.register(console::dimensions::proj_console_branches_get)?;
        api_description.register(console::dimensions::proj_console_testbeds_get)?;
        api_description.register(console::dimensions::proj_console_benchmarks_get)?;
        api_description.register(console::dimensions::proj_console_measures_get)?;

        Ok(())
    }
}

/// The images a README or a pull request comment embeds.
fn register_images(
    api_description: &mut dropshot::ApiDescription<bencher_schema::ApiContext>,
    http_options: bool,
) -> Result<(), dropshot::ApiDescriptionRegisterError> {
    if http_options {
        api_description.register(badge::proj_badge_options)?;
        api_description.register(bar::bar_options)?;
    }
    api_description.register(badge::proj_badge_get)?;
    api_description.register(bar::bar_get)?;
    Ok(())
}
