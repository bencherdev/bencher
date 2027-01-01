//! What the stored sign-in reads of the checkout's setups.

use bencher_client::{BencherClient, types::ProjectPermission};
use bencher_json::{
    JobUuid, JsonAllowed, JsonProjectSetup, JsonProjectSteps, JsonReport, JsonSetups, JsonUser,
    ProjectResourceId, ProjectUuid, ReportUuid, UserResourceId, UserUuid,
    project::{
        ci::{SetupCiAccess, SetupCiReason},
        setup::{JsonSetupStep, SetupLookup, SetupStepName, SetupStepState},
    },
};
use futures_concurrency::future::Join as _;

use super::{
    Checkout, credential,
    error::InitError,
    limits::Limits,
    output::{Access, Choose, Commands, Progress, Ready, Said},
    programs::Programs,
    workflow::{Baseline, Ci, Facts, Workflow, has_docker, provider},
};
use crate::{
    auth::{AuthError, HostSignIn, OAuth, session::before},
    bencher::{BackendError, backend::Backend},
    code::{self, has_no_endpoint},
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
    limits: Limits,
}

/// A project's setup, with the checkout's repository that it was read for.
pub struct Found {
    pub setup: JsonProjectSetup,
    pub repository: Option<usize>,
}

impl<'c> SignedIn<'c> {
    /// None if the CLI is not signed in to the host.
    pub async fn load(
        client: &'c BencherClient,
        oauth: &OAuth,
        checkout: &'c Checkout,
        commands: &'c Commands,
        limits: Limits,
    ) -> Result<Option<Self>, AuthError> {
        let Some(sign_in) = HostSignIn::load(oauth.clone())? else {
            return Ok(None);
        };
        Ok(Some(
            Self::new(client, sign_in, checkout, commands, limits).await,
        ))
    }

    pub async fn new(
        client: &'c BencherClient,
        sign_in: HostSignIn,
        checkout: &'c Checkout,
        commands: &'c Commands,
        limits: Limits,
    ) -> Self {
        Self {
            client,
            user: sign_in.current().await.user,
            backend: Backend::with_sign_in(client.clone(), sign_in),
            checkout,
            commands,
            limits,
        }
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

    /// How far the setup has come, or none on a server that does not say it, and for a checkout whose
    /// repository the setup is not of.
    async fn progress(&self, found: &Found) -> Result<Option<Progress>, InitError> {
        if !found.is_of_checkout() {
            return Ok(None);
        }
        let project = ProjectResourceId::Uuid(found.setup.project.uuid);
        let steps: Result<JsonProjectSteps, _> = self
            .backend
            .send_with(|client| {
                let project = project.clone();
                async move { client.proj_setup_steps_get().project(project).send().await }
            })
            .await;
        match steps {
            Ok(JsonProjectSteps { setup: None }) => Ok(None),
            Ok(JsonProjectSteps { setup: Some(setup) }) => Ok(Some(Progress {
                provider: setup.provider,
                waits: Box::pin(self.waits(found, &setup.steps)).await,
                steps: setup.steps,
            })),
            Err(BackendError::Client(err) | BackendError::ClientMismatch { err, .. })
                if has_no_endpoint(&err) =>
            {
                Ok(None)
            },
            Err(err) => Err(err.into()),
        }
    }

    /// The command that waits for the job of each run that has not ended. A job that the server does
    /// not name in time leaves out only its command.
    async fn waits(&self, found: &Found, steps: &[JsonSetupStep]) -> Vec<(ReportUuid, String)> {
        let project = &found.setup.project;
        let end = self.limits.call();
        steps
            .iter()
            .filter(|step| step.state == SetupStepState::Active)
            .filter_map(|step| step.run.as_ref())
            .map(async |run| {
                let job = before(Some(end), self.job(project.uuid, run.report)).await??;
                let command = self.commands.command(
                    "bencher run",
                    &[
                        ("--project", Some(project.slug.as_ref())),
                        ("--job", Some(&job.to_string())),
                    ],
                );
                Some((run.report, command))
            })
            .collect::<Vec<_>>()
            .join()
            .await
            .into_iter()
            .flatten()
            .collect()
    }

    async fn job(&self, project: ProjectUuid, report: ReportUuid) -> Option<JobUuid> {
        let project = ProjectResourceId::Uuid(project);
        let report: Result<JsonReport, _> = self
            .backend
            .send_with(|client| {
                let project = project.clone();
                async move {
                    let request = client.proj_report_get().project(project).report(report);
                    request.send().await
                }
            })
            .await;
        report.ok()?.job
    }

    /// How the setup goes on from what the server says, and from what is on this machine.
    async fn workflow<'steps>(
        &self,
        found: &Found,
        progress: Option<&'steps Progress>,
    ) -> Workflow<'steps> {
        let Found { setup, repository } = found;
        let remote = repository.and_then(|at| self.checkout.proposal.repositories.get(at));
        let baseline = progress.and_then(|progress| progress.step(SetupStepName::Baseline));
        let provider = progress.map_or_else(
            || provider(remote.map(|remote| &remote.repository), setup),
            |progress| progress.provider,
        );
        let facts = Facts {
            provider,
            ci: remote.map(|_| Ci::new(&self.checkout.root, provider)),
            push: remote.and_then(|remote| remote.github.as_ref()?.push),
            has_bare_metal: setup.bare_metal.is_some(),
            baseline: Baseline::new(baseline),
        };
        let has_docker =
            facts.needs_docker() && has_docker(&Programs::default(), self.limits.call()).await;
        Workflow::new(facts, has_docker, setup.url.clone(), progress)
    }

    async fn ready(&self, found: Found) -> Result<Said, InitError> {
        let is_found = self.is_found(&found).await?;
        let progress = self.progress(&found).await?;
        let workflow = self.workflow(&found, progress.as_ref()).await;
        let project = &found.setup.project;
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
        let projects = if let Some(repository) = found.repository {
            self.setups(repository).await?.0
        } else {
            Vec::new()
        };
        let ready = Ready::new(
            self.commands,
            self.checkout,
            found,
            user.slug,
            projects.into_iter().map(|setup| setup.slug).collect(),
            is_found,
            &workflow,
        );
        Ok(Said::Ready(Box::new(ready.with(credential))))
    }
}

impl Found {
    /// Whether the runs of the setup are of the checkout's repository. They are of the one that waits
    /// while there is one, and of the project's own otherwise.
    fn is_of_checkout(&self) -> bool {
        match self.setup.lookup {
            Some(SetupLookup::Wanted) | None => true,
            Some(SetupLookup::Only | SetupLookup::Several) => self.setup.wanted.is_none(),
            Some(SetupLookup::Held | SetupLookup::Other) => false,
        }
    }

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

    fn found(
        lookup: Option<&str>,
        access: &str,
        reason: Option<&str>,
        wanted: Option<&str>,
    ) -> Found {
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
            "wanted": wanted,
            "approved": "2026-12-25T18:00:00Z",
            "ci": { "access": access, "reason": reason, "proven": false, "job": "wait" },
            "url": "https://bencher.dev/console/projects/widgets/setup",
        });
        Found {
            setup: serde_json::from_value(setup).unwrap(),
            repository: Some(0),
        }
    }

    // Kills a baseline of another repository that this checkout reads as its own: of the one that holds
    // the project, and of the one that waits for it.
    #[test]
    fn the_runs_of_a_setup_are_of_1_repository() {
        let other = Some("https://github.com/acme/other");
        for (lookup, wanted, is_of_checkout) in [
            (Some("only"), None, true),
            (Some("several"), None, true),
            (Some("only"), other, false),
            (Some("several"), other, false),
            (Some("wanted"), other, true),
            (Some("held"), None, false),
            (Some("held"), other, false),
            (Some("other"), None, false),
            (None, None, true),
            (None, other, true),
        ] {
            assert_eq!(
                found(lookup, "key", None, wanted).is_of_checkout(),
                is_of_checkout,
                "{lookup:?} {wanted:?}"
            );
        }
    }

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
            let found = found(lookup, access, reason, None);
            assert_eq!(
                found.needs_approval(),
                needs_approval,
                "{lookup:?} {access} {reason:?}"
            );
        }
    }
}
