use bencher_json::{OAuthIssuer, OAuthResource, PROD_BENCHER_API_URL_STR, SETUP_PROMPT};
use bencher_schema::{
    auth_conn,
    context::{ApiContext, request_issuer},
    model::user::actor::ApiActor,
};
use dropshot::{HttpError, RequestContext};

use crate::docs::Console;

/// Bencher Cloud serves MCP at a host of its own.
const CLOUD_MCP: &str = "https://mcp.bencher.dev/mcp";

/// What a signed-in user whose organizations have no project does next, and nothing for any other
/// caller.
///
/// The text names a page and a command that come with the console's setup. The API can be newer
/// than its console, so there is no next step until the console serves the setup's steps.
pub async fn next_step(
    rqctx: &RequestContext<ApiContext>,
    api_actor: &ApiActor,
) -> Result<Option<String>, HttpError> {
    let context = rqctx.context();
    let ApiActor::Public(public_user) = api_actor else {
        return Ok(None);
    };
    let Some(auth_user) = public_user.auth_user() else {
        return Ok(None);
    };
    if auth_user.has_project(auth_conn!(context))? {
        return Ok(None);
    }
    let Some(api) = api_url(rqctx) else {
        return Ok(None);
    };
    let console = Console::new(&rqctx.log, context);
    Ok(console
        .has_setup()
        .await
        .then(|| next_step_text(&api, console.origin())))
}

/// The API's own URL, as `bencher init --host` takes it.
fn api_url(rqctx: &RequestContext<ApiContext>) -> Option<OAuthIssuer> {
    if let Some(oauth) = &rqctx.context().oauth {
        return Some(oauth.issuer().clone());
    }
    request_issuer(
        rqctx.request.headers(),
        rqctx.request.uri(),
        rqctx.server.using_tls(),
    )
}

fn next_step_text(api: &OAuthIssuer, console: &str) -> String {
    // The CLI goes to Bencher Cloud by itself.
    let (mcp, init) = if api.as_ref() == PROD_BENCHER_API_URL_STR {
        (CLOUD_MCP.to_owned(), "bencher init".to_owned())
    } else {
        (
            OAuthResource::mcp(api).to_string(),
            format!("bencher init --host {api}"),
        )
    };
    let prompt = [("mcp", mcp.as_str()), ("console", console), ("init", &init)]
        .into_iter()
        .fold(
            SETUP_PROMPT.trim_end().to_owned(),
            |prompt, (name, value)| prompt.replace(&format!("{{{name}}}"), value),
        );
    format!(
        "This account has no project yet. To set one up, open {console}/console/setup and sign in. A coding agent with a shell can do the work: give it the prompt below, or run `{init}` in the repository, and the person approves the setup in the browser.\n\n{prompt}"
    )
}

#[cfg(test)]
mod tests {
    use bencher_json::OAuthIssuer;

    use super::next_step_text;

    fn text(api: &str, console: &str) -> String {
        let api = OAuthIssuer::of_request(api).unwrap();
        let text = next_step_text(&api, console);
        assert!(!text.contains(['{', '}']), "{text}");
        assert!(!text.contains("Authorization"), "{text}");
        assert!(
            text.ends_with("\nNever ask me for a key or a token."),
            "{text}"
        );
        text
    }

    // Kills a placeholder left in the text, and one filled with another server's address.
    #[test]
    fn the_text_names_the_server_s_own_addresses() {
        let cloud = text("https://api.bencher.dev", "https://bencher.dev");
        for part in [
            "open https://bencher.dev/console/setup and",
            "or run `bencher init` in the repository",
            "\n\nSet up Bencher for this repository.\n",
            "at https://mcp.bencher.dev/mcp.\n",
            "`curl -sSfL https://bencher.dev/.well-known/agent-skills/bencher/setup.md`",
            "and run `bencher init`. I approve",
        ] {
            assert!(cloud.contains(part), "{part} is not in {cloud}");
        }

        let own = text("https://api.example.com", "https://bencher.example.com");
        for part in [
            "open https://bencher.example.com/console/setup and",
            "or run `bencher init --host https://api.example.com` in the repository",
            "at https://api.example.com/mcp.\n",
            "`curl -sSfL https://bencher.example.com/.well-known/agent-skills/bencher/setup.md`",
            "and run `bencher init --host https://api.example.com`. I approve",
        ] {
            assert!(own.contains(part), "{part} is not in {own}");
        }
        assert!(!own.contains("bencher.dev/"), "{own}");
    }
}
