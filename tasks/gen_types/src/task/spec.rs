use std::fs;

use bencher_api::api::Api;
use bencher_endpoint::Registrar as _;
use dropshot::ApiDescription;

use crate::{API_VERSION, parser::TaskSpec};

const SPEC_PATH: &str = "./services/api/openapi.json";

#[derive(Debug)]
pub struct Spec;

impl TryFrom<TaskSpec> for Spec {
    type Error = anyhow::Error;

    fn try_from(_task: TaskSpec) -> Result<Self, Self::Error> {
        Ok(Self)
    }
}

impl Spec {
    #[expect(
        clippy::unused_self,
        reason = "consistent exec(&self) interface across tasks"
    )]
    pub fn exec(&self) -> anyhow::Result<()> {
        let _log = bencher_logger::bootstrap_logger();

        println!("🐰 Bencher OpenAPI Spec v{API_VERSION}");

        println!("Generating OpenAPI Spec JSON file at: {SPEC_PATH}");
        fs::write(SPEC_PATH, openapi_json()?)?;
        println!("Saved OpenAPI JSON file to: {SPEC_PATH}");

        test_spec()?;
        fs::create_dir_all("./services/console/public/download")?;
        fs::copy(SPEC_PATH, "./services/console/public/download/openapi.json")?;

        Ok(())
    }
}

/// The checked-in form of the `OpenAPI` spec.
fn openapi_json() -> anyhow::Result<Vec<u8>> {
    // The tag config comes first, so that registering checks each operation's tag.
    let mut api_description = ApiDescription::new().tag_config(bencher_endpoint::tag_config());
    // TODO add an argument to toggle whether to include the plus endpoints
    Api::register(
        &mut api_description,
        false,
        #[cfg(feature = "plus")]
        true,
    )
    .map_err(|e| anyhow::anyhow!("Failed to register API: {e}"))?;
    let api_version = API_VERSION.parse()?;
    let mut json = Vec::new();
    api_description
        .openapi(bencher_config::API_NAME, api_version)
        .write(&mut json)?;
    Ok(json)
}

pub fn test_spec() -> anyhow::Result<()> {
    let spec_str = fs::read_to_string(SPEC_PATH)?;
    let spec: bencher_json::JsonOpenApiSpec = serde_json::from_str(&spec_str)?;
    let version = spec
        .version()
        .ok_or_else(|| anyhow::anyhow!("No version found in openapi.json"))?;
    anyhow::ensure!(
        version == API_VERSION,
        "OpenAPI Spec version {version} does not match current version {API_VERSION}"
    );
    Ok(())
}

#[cfg(all(test, feature = "plus"))]
mod tests {
    use super::{SPEC_PATH, openapi_json};

    // Kills a stale checked-in file: an endpoint, a type, or a doc comment lands with its spec.
    #[test]
    fn openapi_json_is_current() {
        let checked_in =
            std::fs::read(format!("{}/../../{SPEC_PATH}", env!("CARGO_MANIFEST_DIR"))).unwrap();
        assert!(
            checked_in == openapi_json().unwrap(),
            "{SPEC_PATH} is stale: run `cargo gen-spec`"
        );
    }
}
