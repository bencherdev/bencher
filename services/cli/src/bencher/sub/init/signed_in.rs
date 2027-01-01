//! What the stored sign-in reads of the checkout's setups.

use bencher_client::{BencherClient, types::ProjectPermission};
use bencher_json::{
    JsonAllowed, JsonProjectSetup, JsonSetups, JsonUser, ProjectResourceId, ProjectUuid,
    UserResourceId, UserUuid,
    project::{
        ci::{SetupCiAccess, SetupCiReason},
        setup::SetupLookup,
    },
};

use super::{
    Checkout, credential,
    error::InitError,
    output::{Access, Choose, Commands, Ready, Said},
};
use crate::{
    auth::{AuthError, HostSignIn, OAuth},
    bencher::{BackendError, backend::Backend},
    code,
};

const NOT_FOUND: u16 = 404;
const FORBIDDEN: u16 = 403;

/// The stored sign-in, in use for a checkout.
pub struct SignedIn<'c> {
    client: &'c BencherClient,
    backend: Backend,
    user: UserUuid,
    checkout: &'c Checkout,
    commands: &'c Commands,
}

/// A project's setup, with the checkout's repository that it was read for.
struct Found {
    setup: JsonProjectSetup,
    repository: Option<usize>,
}

impl<'c> SignedIn<'c> {
    /// None if the CLI is not signed in to the host.
    pub async fn load(
        client: &'c BencherClient,
        oauth: &OAuth,
        checkout: &'c Checkout,
        commands: &'c Commands,
    ) -> Result<Option<Self>, AuthError> {
        let Some(sign_in) = HostSignIn::load(oauth.clone())? else {
            return Ok(None);
        };
        Ok(Some(Self {
            client,
            user: sign_in.current().await.user,
            backend: Backend::with_sign_in(client.clone(), sign_in),
            checkout,
            commands,
        }))
    }

    /// The setup of the checkout, if there is one that no approval would change.
    pub async fn set_up_already(&self) -> Result<Option<Said>, InitError> {
        let project = if let Some(project) = &self.checkout.proposal.project {
            project.clone()
        } else {
            let Some((repository, setups)) = self.setups_of_first().await? else {
                return Ok(None);
            };
            let [setup] = setups.0.as_slice() else {
                let remote = self.checkout.proposal.repositories.get(repository);
                return Ok(remote.map(|remote| {
                    let repository = remote.repository.clone();
                    Said::ChooseProject(Choose::new(self.commands, repository, setups.0))
                }));
            };
            ProjectResourceId::Uuid(setup.project)
        };
        match self.setup(&project).await? {
            Some(found) if !found.needs_approval() => self.ready(found).await.map(Some),
            Some(_) | None => Ok(None),
        }
    }

    /// The setup of the project that an approval has made. None if the person cannot read it.
    pub async fn set_up_now(&self, project: ProjectUuid) -> Result<Option<Said>, InitError> {
        match self.setup(&ProjectResourceId::Uuid(project)).await? {
            Some(found) => self.ready(found).await.map(Some),
            None => Ok(None),
        }
    }

    /// Whether the person can manage the project. The answer is the same for a project that is not
    /// theirs and for one that does not exist.
    pub async fn access(&self, project: &ProjectResourceId) -> Access {
        let allowed: Result<JsonAllowed, _> = self
            .backend
            .send_with(|client| async move {
                client
                    .proj_allowed_get()
                    .project(project.clone())
                    .permission(ProjectPermission::Manage)
                    .send()
                    .await
            })
            .await;
        match allowed {
            Ok(JsonAllowed { allowed: true }) => Access::Manage,
            Ok(JsonAllowed { allowed: false }) => Access::None,
            Err(_) => Access::Unknown,
        }
    }

    /// The setups of the first repository that has any.
    async fn setups_of_first(&self) -> Result<Option<(usize, JsonSetups)>, InitError> {
        for repository in 0..self.checkout.proposal.repositories.len() {
            let setups = self.setups(repository).await?;
            if !setups.0.is_empty() {
                return Ok(Some((repository, setups)));
            }
        }
        Ok(None)
    }

    async fn setups(&self, repository: usize) -> Result<JsonSetups, InitError> {
        let Some(remote) = self.checkout.proposal.repositories.get(repository) else {
            return Ok(JsonSetups(Vec::new()));
        };
        let setups: Result<_, BackendError> = self
            .backend
            .send_with(|client| async move {
                let request = client.setups_get().repository(remote.repository.clone());
                match &remote.github {
                    Some(github) => request.repository_id(github.id),
                    None => request,
                }
                .send()
                .await
            })
            .await;
        match setups {
            Ok(setups) => Ok(setups),
            // A server from before setups has none. What asks it for one hears its age.
            Err(err) if refusal(&err) == Some(NOT_FOUND) => Ok(JsonSetups(Vec::new())),
            Err(err) => Err(err.into()),
        }
    }

    /// Whether a run that names no project finds this setup: it is the only one of its repository,
    /// and no repository before that one has any.
    async fn is_found(&self, found: &Found) -> Result<bool, InitError> {
        let Found { setup, repository } = found;
        if setup.lookup != Some(SetupLookup::Only) {
            return Ok(false);
        }
        for earlier in 0..repository.unwrap_or_default() {
            if !self.setups(earlier).await?.0.is_empty() {
                return Ok(false);
            }
        }
        Ok(true)
    }

    /// The setup of the project for the first repository that has a part in it, or else for the
    /// proposed one. None if the project has no setup, or none that the person can read.
    async fn setup(&self, project: &ProjectResourceId) -> Result<Option<Found>, InitError> {
        let repositories = self.checkout.proposal.repositories.len();
        let mut first = None;
        for repository in 0..repositories {
            let Some(setup) = self.setup_for(project, Some(repository)).await? else {
                return Ok(None);
            };
            let is_own = matches!(
                setup.lookup,
                Some(SetupLookup::Only | SetupLookup::Several | SetupLookup::Wanted)
            );
            let found = Found {
                setup,
                repository: Some(repository),
            };
            if is_own {
                return Ok(Some(found));
            }
            first.get_or_insert(found);
        }
        if first.is_some() {
            return Ok(first);
        }
        let setup = self.setup_for(project, None).await?;
        Ok(setup.map(|setup| Found {
            setup,
            repository: None,
        }))
    }

    async fn setup_for(
        &self,
        project: &ProjectResourceId,
        repository: Option<usize>,
    ) -> Result<Option<JsonProjectSetup>, InitError> {
        let remote = repository.and_then(|at| self.checkout.proposal.repositories.get(at));
        let setup = self
            .backend
            .send_with(|client| async move {
                let mut request = client.proj_setup_get().project(project.clone());
                if let Some(remote) = remote {
                    request = request.repository(remote.repository.clone());
                    if let Some(github) = &remote.github {
                        request = request.repository_id(github.id);
                    }
                }
                request.send().await
            })
            .await;
        match setup {
            Ok(setup) => Ok(Some(setup)),
            Err(err) if matches!(refusal(&err), Some(NOT_FOUND | FORBIDDEN)) => Ok(None),
            Err(err) => Err(err.into()),
        }
    }

    async fn ready(&self, found: Found) -> Result<Said, InitError> {
        let is_found = self.is_found(&found).await?;
        let Found { setup, repository } = found;
        let project = &setup.project;
        let command = self
            .commands
            .init((!is_found).then_some(project.slug.as_ref()));
        let credential = credential::check(self.client, project, command).await?;
        let user = UserResourceId::Uuid(self.user);
        let user: JsonUser = self
            .backend
            .send_with(|client| {
                let user = user.clone();
                async move { client.user_get().user(user).send().await }
            })
            .await?;
        let projects = if let Some(repository) = repository {
            self.setups(repository).await?.0
        } else {
            Vec::new()
        };
        let ready = Ready::new(
            self.commands,
            self.checkout,
            repository,
            user.slug,
            setup,
            projects.into_iter().map(|setup| setup.slug).collect(),
            is_found,
        );
        Ok(Said::Ready(Box::new(ready.with(credential))))
    }
}

impl Found {
    /// Whether an approval has something to store: this repository for the project, or that it
    /// waits for the project, which Connections then offers.
    fn needs_approval(&self) -> bool {
        match self.setup.lookup {
            Some(SetupLookup::Other) => true,
            Some(SetupLookup::Held) => {
                self.setup.ci.access == SetupCiAccess::None
                    && self.setup.ci.reason == Some(SetupCiReason::OtherRepository)
            },
            Some(SetupLookup::Only | SetupLookup::Several | SetupLookup::Wanted) | None => false,
        }
    }
}

/// The status that the server refused a request with.
fn refusal(err: &BackendError) -> Option<u16> {
    let (BackendError::Client(err) | BackendError::ClientMismatch { err, .. }) = err else {
        return None;
    };
    code::refusal(err)
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::Found;

    // Kills a page that opens again and again for a repository whose approval changes nothing: it
    // waits already, or the project's access has ended for another reason.
    #[test]
    fn only_an_approval_that_changes_something_is_asked_for() {
        for (lookup, access, reason, needs_approval) in [
            (Some("other"), "none", None, true),
            (Some("held"), "none", Some("other_repository"), true),
            (Some("held"), "none", Some("suspended"), false),
            (Some("held"), "none", Some("removed"), false),
            (Some("held"), "key", Some("other_repository"), false),
            (Some("held"), "key", None, false),
            (Some("wanted"), "none", Some("other_repository"), false),
            (Some("only"), "none", Some("other_repository"), false),
            (Some("several"), "granted", None, false),
            (None, "key", None, false),
        ] {
            let setup = json!({
                "project": {
                    "uuid": "0b6f3f0e-6d0f-4a7e-8d3e-0a2b4c6d8e0f",
                    "organization": "00000000-0000-4000-8000-000000000001",
                    "name": "widgets",
                    "slug": "widgets",
                    "url": null,
                    "github_link": "unlinked",
                    "visibility": "public",
                    "bmf_version": 1,
                    "created": "2026-12-25T18:00:00Z",
                    "modified": "2026-12-25T18:00:00Z",
                    "claimed": "2026-12-25T18:00:00Z",
                },
                "organization": "acme",
                "lookup": lookup,
                "approved": "2026-12-25T18:00:00Z",
                "ci": { "access": access, "reason": reason, "proven": false, "job": "wait" },
                "url": "https://bencher.dev/console/projects/widgets/setup",
            });
            let found = Found {
                setup: serde_json::from_value(setup).unwrap(),
                repository: Some(0),
            };
            assert_eq!(
                found.needs_approval(),
                needs_approval,
                "{lookup:?} {access} {reason:?}"
            );
        }
    }
}
