use bencher_valid::{NonEmpty, Sanitize, Secret, Url};
#[cfg(feature = "schema")]
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(JsonSchema))]
pub struct JsonIndex {
    pub bing: JsonBingIndex,
    pub google: JsonGoogleIndex,
}

impl Sanitize for JsonIndex {
    fn sanitize(&mut self) {
        let Self {
            bing:
                JsonBingIndex {
                    // The site publishes its key, which proves who owns the site.
                    key: _,
                    key_location,
                },
            google,
        } = self;
        key_location.sanitize();
        google.sanitize();
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(JsonSchema))]
pub struct JsonBingIndex {
    pub key: NonEmpty,
    pub key_location: Option<Url>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(JsonSchema))]
pub struct JsonGoogleIndex {
    pub private_key: Secret,
    pub client_email: NonEmpty,
    pub token_uri: NonEmpty,
}

impl Sanitize for JsonGoogleIndex {
    fn sanitize(&mut self) {
        let Self {
            private_key,
            client_email: _,
            token_uri,
        } = self;
        private_key.sanitize();
        token_uri.sanitize_url();
    }
}
