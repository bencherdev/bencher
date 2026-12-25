use bencher_json::{
    MeasureBetter, MeasureResourceId, MeasureSlug, ProjectResourceId, ResourceName, Scale,
};
use clap::{Parser, Subcommand, ValueEnum};

use crate::parser::{CliArchived, CliBackend, CliPagination, ElidedOption};

#[derive(Subcommand, Debug)]
pub enum CliMeasure {
    /// List measures
    #[clap(alias = "ls")]
    List(CliMeasureList),
    /// Create a measure
    #[clap(alias = "add")]
    Create(CliMeasureCreate),
    /// Update a measure
    #[clap(alias = "edit")]
    Update(CliMeasureUpdate),
    /// View a measure
    #[clap(alias = "get")]
    View(CliMeasureView),
    /// Delete a measure
    #[clap(alias = "rm")]
    Delete(CliMeasureDelete),
}

#[derive(Parser, Debug)]
pub struct CliMeasureList {
    /// Project slug or UUID
    pub project: ProjectResourceId,

    /// Measure name
    #[clap(long)]
    pub name: Option<ResourceName>,

    /// Measure search string
    #[clap(long, value_name = "QUERY")]
    pub search: Option<String>,

    #[clap(flatten)]
    pub pagination: CliPagination<CliMeasuresSort>,

    /// Filter for archived measures
    #[clap(long)]
    pub archived: bool,

    #[clap(flatten)]
    pub backend: CliBackend,
}

#[derive(ValueEnum, Debug, Clone)]
#[clap(rename_all = "snake_case")]
pub enum CliMeasuresSort {
    /// Name of the measure
    Name,
}

#[derive(Parser, Debug)]
pub struct CliMeasureCreate {
    /// Project slug or UUID
    pub project: ProjectResourceId,

    /// Measure name
    #[clap(long)]
    pub name: ResourceName,

    /// Measure slug
    #[clap(long)]
    pub slug: Option<MeasureSlug>,

    /// Units of measure
    #[clap(long)]
    pub units: ResourceName,

    /// Which direction is better: `lower` or `higher`
    #[clap(long)]
    pub better: Option<MeasureBetter>,

    /// The units values print in besides the measure's own, as a JSON list:
    /// `[{"factor": 1000, "units": "kilobytes (KB)"}]`, where 1000 of its units make 1 KB.
    /// The default is by the units, and `[]` is none.
    #[clap(long, value_name = "JSON")]
    pub scale: Option<Scale>,

    #[clap(flatten)]
    pub backend: CliBackend,
}

#[derive(Parser, Debug)]
pub struct CliMeasureView {
    /// Project slug or UUID
    pub project: ProjectResourceId,

    /// Measure slug or UUID
    pub measure: MeasureResourceId,

    #[clap(flatten)]
    pub backend: CliBackend,
}

#[derive(Parser, Debug)]
pub struct CliMeasureUpdate {
    /// Project slug or UUID
    pub project: ProjectResourceId,

    /// Measure slug or UUID
    pub measure: MeasureResourceId,

    /// Measure name
    #[clap(long)]
    pub name: Option<ResourceName>,

    /// Measure slug
    #[clap(long)]
    pub slug: Option<MeasureSlug>,

    /// Units of measure
    #[clap(long)]
    pub units: Option<ResourceName>,

    /// Which direction is better: `lower` or `higher`
    /// To make the direction unknown, use an underscore (`_`).
    #[clap(long)]
    pub better: Option<ElidedOption<MeasureBetter>>,

    /// The units values print in besides the measure's own, as a JSON list:
    /// `[{"factor": 1000, "units": "kilobytes (KB)"}]`, where 1000 of its units make 1 KB.
    /// `[]` is none. For the default of its units, use an underscore (`_`).
    #[clap(long, value_name = "JSON")]
    pub scale: Option<ElidedOption<Scale>>,

    #[clap(flatten)]
    pub archived: CliArchived,

    #[clap(flatten)]
    pub backend: CliBackend,
}

#[derive(Parser, Debug)]
pub struct CliMeasureDelete {
    /// Project slug or UUID
    pub project: ProjectResourceId,

    /// Measure slug or UUID
    pub measure: MeasureResourceId,

    #[clap(flatten)]
    pub backend: CliBackend,
}
