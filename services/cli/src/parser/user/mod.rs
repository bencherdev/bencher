use bencher_json::{Email, Hour, TimeZone, UserName, UserResourceId, UserSlug};
use clap::{Parser, Subcommand, ValueEnum};

use crate::parser::{CliBackend, CliPagination};

pub mod key;

#[derive(Subcommand, Debug)]
pub enum CliUser {
    /// List users
    #[clap(alias = "ls")]
    List(CliUserList),
    /// View a user
    #[clap(alias = "get")]
    View(CliUserView),
    /// Update a user
    ///
    /// The API changes an email, an admin, or a lock only from a browser session and refuses an API key: use the Bencher Console.
    #[clap(alias = "edit")]
    Update(CliUserUpdate),
    /// Manage user API keys
    #[clap(subcommand)]
    Key(key::CliUserKey),
}

#[derive(Parser, Debug)]
pub struct CliUserList {
    /// User name
    #[clap(long)]
    pub name: Option<UserName>,

    /// User search string
    #[clap(long, value_name = "QUERY")]
    pub search: Option<String>,

    #[clap(flatten)]
    pub pagination: CliPagination<CliUsersSort>,

    #[clap(flatten)]
    pub backend: CliBackend,
}

#[derive(ValueEnum, Debug, Clone)]
#[clap(rename_all = "snake_case")]
pub enum CliUsersSort {
    /// Name of the user
    Name,
}

#[derive(Parser, Debug)]
pub struct CliUserView {
    /// User slug or UUID
    pub user: UserResourceId,

    #[clap(flatten)]
    pub backend: CliBackend,
}

#[derive(Parser, Debug)]
pub struct CliUserUpdate {
    /// User slug or UUID
    pub user: UserResourceId,

    /// User name
    #[clap(long)]
    pub name: Option<UserName>,
    /// User slug
    #[clap(long)]
    pub slug: Option<UserSlug>,
    /// User email
    #[clap(long)]
    pub email: Option<Email>,
    /// User IANA time zone, such as `America/New_York`
    #[clap(long)]
    pub time_zone: Option<TimeZone>,
    /// How often the user gets the alert digest
    #[clap(value_enum, long)]
    pub digest: Option<CliAlertDigest>,
    /// Hour of the day, from 0 to 23 in the user's time zone, for the alert digest
    #[clap(long)]
    pub digest_hour: Option<Hour>,
    /// When the user gets usage alerts
    #[clap(value_enum, long)]
    pub usage_alert: Option<CliUsageAlert>,
    /// User is admin
    #[clap(long)]
    pub admin: Option<bool>,
    /// User is locked
    #[clap(long)]
    pub locked: Option<bool>,

    #[clap(flatten)]
    pub backend: CliBackend,
}

#[derive(ValueEnum, Debug, Clone, Copy)]
#[clap(rename_all = "snake_case")]
pub enum CliAlertDigest {
    /// Each day at the digest hour
    Daily,
    /// Never
    Never,
}

#[derive(ValueEnum, Debug, Clone, Copy)]
#[clap(rename_all = "snake_case")]
pub enum CliUsageAlert {
    /// As soon as usage nears or passes a price tier or the bare metal amount
    Immediate,
    /// Never
    Never,
}
