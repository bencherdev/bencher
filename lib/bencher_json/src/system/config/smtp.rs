use bencher_valid::{Email, ResourceName, Sanitize, Secret};
#[cfg(feature = "schema")]
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(JsonSchema))]
pub struct JsonSmtp {
    pub hostname: ResourceName,
    pub port: Option<u16>,
    pub insecure_host: Option<bool>,
    pub starttls: Option<bool>,
    pub username: ResourceName,
    pub secret: Secret,
    pub from_name: ResourceName,
    pub from_email: Email,
}

impl Sanitize for JsonSmtp {
    fn sanitize(&mut self) {
        let Self {
            hostname: _,
            port: _,
            insecure_host: _,
            starttls: _,
            username: _,
            secret,
            from_name: _,
            from_email: _,
        } = self;
        secret.sanitize();
    }
}
