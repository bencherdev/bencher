use bencher_json::{
    BranchName, DateTime, GitHubOwnerId, GitHubRepositoryId, RepositoryKey, RepositoryUrl,
    SetupAgent, SetupDirectory,
};
use diesel::{
    ExpressionMethods as _, OptionalExtension as _, QueryDsl as _, RunQueryDsl as _,
    SelectableHelper as _, result::QueryResult,
};
use serde::{Deserialize, Serialize};

use super::ProjectId;
use crate::{
    context::DbConnection,
    model::{
        stored_json::StoredJson,
        user::{UserId, oauth::OAuthGrantId},
    },
    schema::{self, project_setup as project_setup_table},
};

/// The setup of a project, as its newest approval left it.
#[derive(
    Debug, Clone, PartialEq, Eq, diesel::Queryable, diesel::Selectable, diesel::Insertable,
)]
#[diesel(table_name = project_setup_table)]
pub struct QueryProjectSetup {
    pub project_id: ProjectId,
    pub repository: Option<RepositoryKey>,
    pub repository_url: Option<RepositoryUrl>,
    pub default_branch: Option<BranchName>,
    pub directory: Option<SetupDirectory>,
    /// Whether the user can push to the repository, which nobody checked, or `None` if nobody
    /// knows.
    pub push: Option<bool>,
    pub agent: Option<SetupAgent>,
    /// Who approved the setup.
    pub user_id: UserId,
    /// The sign-in that the approval made.
    pub grant_id: Option<OAuthGrantId>,
    /// The repository of the newest approval, if another one held the project.
    pub wanted: Option<StoredJson<SetupWanted>>,
    /// When GitHub said that an administrator must approve the GitHub App.
    pub install_requested: Option<DateTime>,
    /// When GitHub said, after that, that the GitHub App can read the repository.
    pub installed: Option<DateTime>,
    pub approved: DateTime,
    pub modified: DateTime,
}

impl QueryProjectSetup {
    pub fn get(conn: &mut DbConnection, project_id: ProjectId) -> QueryResult<Option<Self>> {
        schema::project_setup::table
            .filter(schema::project_setup::project_id.eq(project_id))
            .select(Self::as_select())
            .first(conn)
            .optional()
    }

    /// Set up the project, in place of any setup it had.
    pub fn replace(&self, conn: &mut DbConnection) -> QueryResult<usize> {
        diesel::replace_into(schema::project_setup::table)
            .values(self)
            .execute(conn)
    }
}

/// What an approval said of its repository while another one held the project. Nobody checked any
/// of it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SetupWanted {
    pub repository: RepositoryUrl,
    pub repository_id: Option<GitHubRepositoryId>,
    pub owner_id: Option<GitHubOwnerId>,
    pub default_branch: Option<BranchName>,
    pub directory: Option<SetupDirectory>,
    pub push: Option<bool>,
}

#[cfg(test)]
mod tests {
    use bencher_json::DateTime;
    use diesel::{ExpressionMethods as _, QueryDsl as _, RunQueryDsl as _, SqliteConnection};
    use pretty_assertions::assert_eq;

    use super::{QueryProjectSetup, SetupWanted};
    use crate::{
        model::{
            project::ProjectId,
            stored_json::StoredJson,
            user::{UserId, oauth::OAuthGrantId},
        },
        schema,
        test_util::{create_base_entities, create_user, setup_test_db},
    };

    /// A setup that says as little as one can.
    fn least(project_id: ProjectId, user_id: UserId) -> QueryProjectSetup {
        QueryProjectSetup {
            project_id,
            repository: None,
            repository_url: None,
            default_branch: None,
            directory: None,
            push: None,
            agent: None,
            user_id,
            grant_id: None,
            wanted: None,
            install_requested: None,
            installed: None,
            approved: DateTime::TEST,
            modified: DateTime::TEST,
        }
    }

    fn create_grant(conn: &mut SqliteConnection, user_id: UserId) -> OAuthGrantId {
        diesel::insert_into(schema::oauth_grant::table)
            .values((
                schema::oauth_grant::uuid.eq("00000000-0000-0000-0000-000000000004"),
                schema::oauth_grant::user_id.eq(user_id),
                schema::oauth_grant::client_id.eq("bencher_cli"),
                schema::oauth_grant::client_name.eq("Bencher CLI"),
                schema::oauth_grant::scope.eq("user"),
                schema::oauth_grant::resource.eq("http://localhost:6610"),
                schema::oauth_grant::created.eq(DateTime::TEST),
                schema::oauth_grant::modified.eq(DateTime::TEST),
                schema::oauth_grant::expiration.eq(DateTime::TEST),
            ))
            .execute(conn)
            .unwrap();
        schema::oauth_grant::table
            .select(schema::oauth_grant::id)
            .first(conn)
            .unwrap()
    }

    #[test]
    fn a_setup_reads_back_the_repository_that_waits() {
        let mut conn = setup_test_db();
        let user_id = create_user(&mut conn);
        let project_id = create_base_entities(&mut conn).project_id;
        let least = least(project_id, user_id);
        let unknown = SetupWanted {
            repository: "https://git.example.com/acme/widgets".parse().unwrap(),
            repository_id: None,
            owner_id: None,
            default_branch: None,
            directory: None,
            push: None,
        };
        let known = SetupWanted {
            repository: "https://github.com/acme/widgets".parse().unwrap(),
            repository_id: Some(1.try_into().unwrap()),
            owner_id: Some(2.try_into().unwrap()),
            default_branch: Some("main".parse().unwrap()),
            directory: Some("services/gateway".parse().unwrap()),
            push: Some(false),
        };

        for wanted in [None, Some(unknown), Some(known)] {
            let written = QueryProjectSetup {
                wanted: wanted.map(StoredJson),
                ..least.clone()
            };
            written.replace(&mut conn).unwrap();
            assert_eq!(
                QueryProjectSetup::get(&mut conn, project_id).unwrap(),
                Some(written)
            );
        }
    }

    #[test]
    fn a_setup_outlives_its_sign_in_and_goes_with_its_project() {
        let mut conn = setup_test_db();
        let user_id = create_user(&mut conn);
        let project_id = create_base_entities(&mut conn).project_id;
        let least = least(project_id, user_id);
        QueryProjectSetup {
            grant_id: Some(create_grant(&mut conn, user_id)),
            ..least.clone()
        }
        .replace(&mut conn)
        .unwrap();

        diesel::delete(schema::oauth_grant::table)
            .execute(&mut conn)
            .unwrap();
        assert_eq!(
            QueryProjectSetup::get(&mut conn, project_id).unwrap(),
            Some(least)
        );

        diesel::delete(schema::project::table.filter(schema::project::id.eq(project_id)))
            .execute(&mut conn)
            .unwrap();
        assert_eq!(QueryProjectSetup::get(&mut conn, project_id).unwrap(), None);
    }
}
