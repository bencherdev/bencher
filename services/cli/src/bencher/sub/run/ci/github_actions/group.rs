use std::time::Duration;

use bencher_comment::{CommentTag, MAX_LENGTH, SectionCheck};
use octocrab::{Octocrab, models::CommentId};
use url::Url;

use crate::{cli_eprintln_quietable, cli_println_quietable};

use super::{
    super::SectionReports,
    GitHubError, comment_error,
    round::{Comments, Plan, Sections, State, Writer},
};

// Long enough for the checks that other jobs completed meanwhile to show in the list.
const SETTLE: Duration = Duration::from_secs(2);
const PER_PAGE: u8 = 100;
const FORBIDDEN: u16 = 403;
const NOT_FOUND: u16 = 404;
const BOT: &str = "Bot";

/// One job's write of its Project's pull request comment, a section per job.
pub struct GroupWrite<'a, R> {
    pub client: Octocrab,
    pub owner: &'a str,
    pub repo: &'a str,
    pub issue_number: u64,
    pub writer: Writer<'a>,
    pub author: Author,
    pub reports: &'a R,
    /// The console URL of the job's own report, which the other reports share.
    pub console_url: &'a Url,
    pub require_threshold: bool,
    pub only_on_alert: bool,
    pub log: bool,
}

/// The bot user of the GitHub App that owns the job's own check:
/// the only author whose comments the job reads, takes over, or deletes.
pub struct Author {
    app: u64,
    login: String,
}

/// Whether the group write took the comment, or left it to today's comment for the job alone.
pub enum Outcome {
    Done,
    Fallback,
}

impl<R: SectionReports> GroupWrite<'_, R> {
    pub async fn write(self) -> Result<Outcome, GitHubError> {
        if !self.is_head().await? {
            cli_println_quietable!(
                self.log,
                "The pull request head is no longer {}. Skipping PR comment.",
                self.writer.head_sha
            );
            return Ok(Outcome::Done);
        }
        let listed = match self.list_checks().await {
            Ok(listed) => listed,
            Err(err) => {
                cli_eprintln_quietable!(
                    self.log,
                    "Failed to list the GitHub Checks, so the pull request comment holds this job alone.\n{err}"
                );
                return Ok(Outcome::Fallback);
            },
        };
        let mut state = State::new(listed, self.comments().await?);
        while state.start_round() {
            match self.round(&mut state).await {
                Ok(Round::Again) => {},
                Ok(Round::Done) => break,
                Err(err) => {
                    if !state.is_posted() {
                        return Err(err);
                    }
                    cli_eprintln_quietable!(
                        self.log,
                        "Warning: failed to update the pull request comment, so it may miss a Report.\n{err}"
                    );
                    break;
                },
            }
        }
        Ok(Outcome::Done)
    }

    /// Write the sections, unless the target already holds them, then read it back.
    async fn round(&self, state: &mut State) -> Result<Round, GitHubError> {
        let settled = loop {
            match state.plan(&self.writer) {
                Plan::Fetch(wants) => {
                    for want in wants {
                        let report = self
                            .reports
                            .section_report(
                                self.console_url,
                                self.writer.project_slug,
                                want.report,
                                want.kind.into(),
                            )
                            .await;
                        state.fetched(want, report);
                    }
                },
                Plan::Stale => {
                    cli_println_quietable!(
                        self.log,
                        "A newer run of `{}` is on commit {}. Skipping PR comment.",
                        self.writer.own.key.label(),
                        self.writer.head_sha
                    );
                    return Ok(Round::Done);
                },
                Plan::Hold { settled } => {
                    state.mark_posted();
                    break settled;
                },
                Plan::Write(sections) => {
                    match self.put(sections, state).await? {
                        Put::Wrote => {},
                        Put::Again => return Ok(Round::Again),
                        Put::Stop => return Ok(Round::Done),
                    }
                    break false;
                },
            }
        };
        for old in state.take_old() {
            self.delete(old).await?;
        }
        // A report that could not be fetched may change the render once it can be.
        if settled {
            return Ok(Round::Done);
        }

        tokio::time::sleep(SETTLE).await;
        if !self.read_back(state).await? {
            cli_println_quietable!(
                self.log,
                "The pull request head is no longer {}. Skipping PR comment.",
                self.writer.head_sha
            );
            return Ok(Round::Done);
        }
        state.relist(self.list_checks().await.map_err(GitHubError::CheckRuns)?);
        Ok(Round::Again)
    }

    /// Render the sections and write them to the target, else to a new comment.
    async fn put(&self, sections: Sections, state: &mut State) -> Result<Put, GitHubError> {
        let Sections { others, missing } = sections;
        let body = {
            let group = state.group(&self.writer, &others);
            if self.require_threshold && !group.has_threshold() {
                cli_println_quietable!(
                    self.log,
                    "No threshold checked these results. Skipping pull request comment."
                );
                return Ok(Put::Stop);
            }
            if state.comments().target_id().is_none() && self.only_on_alert && !group.has_alert() {
                cli_println_quietable!(self.log, "No alerts found. Skipping CI integration.");
                return Ok(Put::Stop);
            }
            group.html(self.require_threshold, MAX_LENGTH)
        };
        if let Some(id) = state.comments().target_id() {
            if !self.update(id, &body).await? {
                // Another job deleted it since it was read, so the target is found again.
                state.set_comments(self.comments().await?);
                return Ok(Put::Again);
            }
            state.wrote(id, body, missing);
            return Ok(Put::Wrote);
        }
        let created = self.create(&body).await?;
        state.mark_posted();
        state.set_comments(self.comments().await?);
        if state
            .comments()
            .group()
            .is_some_and(|(lowest, _)| lowest < created)
        {
            // Another job created one first: write there, with the sections it holds.
            self.delete(created).await?;
            return Ok(Put::Again);
        }
        state.wrote(created, body, missing);
        Ok(Put::Wrote)
    }

    /// The SHA guard. A number that names an issue has no head,
    /// and a token that cannot read the pull request cannot check it, so both pass.
    async fn is_head(&self) -> Result<bool, GitHubError> {
        let route = format!(
            "/repos/{owner}/{repo}/pulls/{number}",
            owner = self.owner,
            repo = self.repo,
            number = self.issue_number
        );
        match self.client.get::<PullRequest, _, ()>(route, None).await {
            Ok(PullRequest {
                head: PullRequestHead { sha },
            }) => Ok(sha.eq_ignore_ascii_case(self.writer.head_sha.as_ref())),
            Err(err) => {
                if has_status(&err, NOT_FOUND) {
                    Ok(true)
                } else if has_status(&err, FORBIDDEN) {
                    cli_eprintln_quietable!(
                        self.log,
                        "Warning: failed to read the pull request, so the comment is written without checking its head SHA.\n{err}"
                    );
                    Ok(true)
                } else {
                    Err(GitHubError::PullRequest(err))
                }
            },
        }
    }

    /// Every check run on the head SHA, not only the latest of each name,
    /// since two jobs without `--ci-id` share a check name.
    async fn list_checks(&self) -> Result<Vec<SectionCheck>, octocrab::Error> {
        let route = format!(
            "/repos/{owner}/{repo}/commits/{head_sha}/check-runs",
            owner = self.owner,
            repo = self.repo,
            head_sha = self.writer.head_sha
        );
        let mut checks = Vec::new();
        let mut page: u32 = 1;
        loop {
            let CheckRuns { check_runs } = self
                .client
                .get(
                    &route,
                    Some(&CheckRunsQuery {
                        filter: "all",
                        per_page: PER_PAGE,
                        page,
                    }),
                )
                .await?;
            let len = check_runs.len();
            checks.extend(
                check_runs
                    .into_iter()
                    .filter_map(ListedCheckRun::into_check),
            );
            if len < usize::from(PER_PAGE) {
                return Ok(checks);
            }
            page += 1;
        }
    }

    async fn comments(&self) -> Result<Comments, GitHubError> {
        let route = format!(
            "/repos/{owner}/{repo}/issues/{number}/comments",
            owner = self.owner,
            repo = self.repo,
            number = self.issue_number
        );
        let mut comments = Vec::new();
        let mut page: u32 = 1;
        loop {
            let listed: Vec<IssueComment> = self
                .client
                .get(
                    &route,
                    Some(&CommentsQuery {
                        per_page: PER_PAGE,
                        page,
                    }),
                )
                .await
                .map_err(GitHubError::Comments)?;
            let len = listed.len();
            comments.extend(listed);
            if len < usize::from(PER_PAGE) {
                let written = comments
                    .into_iter()
                    .filter(|comment| self.author.wrote(comment))
                    .filter_map(|IssueComment { id, body, .. }| Some((id, body?)))
                    .collect();
                return Ok(Comments::new(written, self.writer.project_slug));
            }
            page += 1;
        }
    }

    /// `false` when the comment is gone.
    async fn update(&self, id: CommentId, body: &str) -> Result<bool, GitHubError> {
        match self
            .client
            .issues(self.owner, self.repo)
            .update_comment(id, body)
            .await
        {
            Ok(_) => Ok(true),
            Err(err) => {
                if has_status(&err, NOT_FOUND) {
                    Ok(false)
                } else {
                    Err(comment_error(err, GitHubError::UpdateComment))
                }
            },
        }
    }

    async fn create(&self, body: &str) -> Result<CommentId, GitHubError> {
        self.client
            .issues(self.owner, self.repo)
            .create_comment(self.issue_number, body)
            .await
            .map(|comment| comment.id)
            .map_err(|err| comment_error(err, GitHubError::CreateComment))
    }

    /// A comment the token may not delete, or that is gone, is passed over.
    async fn delete(&self, id: CommentId) -> Result<(), GitHubError> {
        match self
            .client
            .issues(self.owner, self.repo)
            .delete_comment(id)
            .await
        {
            Ok(()) => Ok(()),
            Err(err) => {
                if has_status(&err, FORBIDDEN) || has_status(&err, NOT_FOUND) {
                    Ok(())
                } else {
                    Err(GitHubError::DeleteComment(err))
                }
            },
        }
    }

    /// `false` when a job of the pull request's new head SHA wrote the target meanwhile.
    async fn read_back(&self, state: &mut State) -> Result<bool, GitHubError> {
        if let Some(id) = state.comments().target_id() {
            let route = format!(
                "/repos/{owner}/{repo}/issues/comments/{id}",
                owner = self.owner,
                repo = self.repo,
            );
            match self.client.get::<IssueComment, _, ()>(route, None).await {
                Ok(comment) => state.read_back(id, comment.body.unwrap_or_default()),
                Err(err) => {
                    if has_status(&err, NOT_FOUND) {
                        state.set_comments(self.comments().await?);
                    } else {
                        return Err(GitHubError::Comment(err));
                    }
                },
            }
        }
        let other_head = state
            .comments()
            .group()
            .and_then(|(_, body)| CommentTag::parse(body, self.writer.project_slug))
            .is_some_and(|tag| tag != CommentTag::Group(self.writer.head_sha.clone()));
        Ok(!other_head || self.is_head().await?)
    }
}

impl Author {
    /// `None` without the app's slug, which names its bot user.
    pub fn new(app: CheckApp) -> Option<Self> {
        let CheckApp { id, slug } = app;
        Some(Self {
            app: id,
            login: format!("{}[bot]", slug?),
        })
    }

    /// A person cannot take a login that ends in `[bot]`, and GitHub names the app,
    /// where it names one, by ID.
    fn wrote(&self, comment: &IssueComment) -> bool {
        let by_bot = comment
            .user
            .as_ref()
            .is_some_and(|user| user.kind == BOT && user.login == self.login);
        let via_app = comment
            .performed_via_github_app
            .as_ref()
            .is_none_or(|app| app.id == self.app);
        by_bot && via_app
    }
}

enum Round {
    Again,
    Done,
}

/// What one write did: wrote the target, found it gone or lost a create race, or stopped at a gate.
enum Put {
    Wrote,
    Again,
    Stop,
}

// https://docs.github.com/en/rest/checks/runs?apiVersion=2022-11-28#list-check-runs-for-a-git-reference
#[derive(serde::Serialize)]
struct CheckRunsQuery {
    filter: &'static str,
    per_page: u8,
    page: u32,
}

#[derive(serde::Deserialize)]
struct CheckRuns {
    check_runs: Vec<ListedCheckRun>,
}

#[derive(serde::Deserialize)]
struct ListedCheckRun {
    id: u64,
    name: String,
    conclusion: Option<String>,
    external_id: Option<String>,
}

impl ListedCheckRun {
    fn into_check(self) -> Option<SectionCheck> {
        let Self {
            id,
            name,
            conclusion,
            external_id,
        } = self;
        Some(SectionCheck {
            id,
            name,
            conclusion,
            external_id: external_id?,
        })
    }
}

/// The app of a check run, as GitHub returns it.
#[derive(serde::Deserialize)]
pub struct CheckApp {
    id: u64,
    slug: Option<String>,
}

#[derive(serde::Serialize)]
struct CommentsQuery {
    per_page: u8,
    page: u32,
}

// https://docs.github.com/en/rest/issues/comments?apiVersion=2022-11-28#get-an-issue-comment
#[derive(serde::Deserialize)]
struct IssueComment {
    id: CommentId,
    body: Option<String>,
    user: Option<User>,
    performed_via_github_app: Option<GitHubApp>,
}

#[derive(serde::Deserialize)]
struct User {
    login: String,
    #[serde(rename = "type")]
    kind: String,
}

#[derive(serde::Deserialize)]
struct GitHubApp {
    id: u64,
}

#[derive(serde::Deserialize)]
struct PullRequest {
    head: PullRequestHead,
}

#[derive(serde::Deserialize)]
struct PullRequestHead {
    sha: String,
}

fn has_status(err: &octocrab::Error, status: u16) -> bool {
    matches!(err, octocrab::Error::GitHub { source, .. } if source.status_code.as_u16() == status)
}

#[cfg(test)]
mod tests {
    use super::{Author, CheckApp, IssueComment};

    const APP: u64 = 15368;

    fn comment(user: &serde_json::Value, via: Option<u64>) -> IssueComment {
        serde_json::from_value(serde_json::json!({
            "id": 1,
            "body": "",
            "user": user,
            "performed_via_github_app": via.map(|id| serde_json::json!({ "id": id })),
        }))
        .unwrap()
    }

    fn user(login: &str, kind: &str) -> serde_json::Value {
        serde_json::json!({ "login": login, "type": kind })
    }

    // Kills an author check that reads only the login or only the type,
    // or that passes over the app GitHub names by ID.
    #[test]
    fn only_the_bot_of_the_check_s_app_wrote_it() {
        let author = Author::new(CheckApp {
            id: APP,
            slug: Some("github-actions".to_owned()),
        })
        .unwrap();
        let bot = || user("github-actions[bot]", "Bot");
        assert!(author.wrote(&comment(&bot(), None)));
        assert!(author.wrote(&comment(&bot(), Some(APP))));
        assert!(!author.wrote(&comment(&bot(), Some(APP + 1))));
        assert!(!author.wrote(&comment(&user("github-actions[bot]", "User"), None)));
        assert!(!author.wrote(&comment(&user("other-app[bot]", "Bot"), None)));
        assert!(!author.wrote(&comment(&serde_json::Value::Null, None)));
    }
}
