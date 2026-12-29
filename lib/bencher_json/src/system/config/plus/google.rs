use bencher_valid::{NonEmpty, Sanitize, Secret};
#[cfg(feature = "schema")]
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(JsonSchema))]
pub struct JsonGoogle {
    pub client_id: NonEmpty,
    pub client_secret: Secret,
}

impl Sanitize for JsonGoogle {
    fn sanitize(&mut self) {
        let Self {
            client_id: _,
            client_secret,
        } = self;
        client_secret.sanitize();
    }
}
