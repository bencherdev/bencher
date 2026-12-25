use serde::{Deserialize, Serialize};

/// The emails that an unsubscribe link turns off.
#[typeshare::typeshare]
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum UnsubscribeScope {
    #[default]
    Digest,
    UsageAlert,
}
