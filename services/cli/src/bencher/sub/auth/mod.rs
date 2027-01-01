use bencher_json::JsonUser;

use crate::{CliError, auth::SignIn, bencher::sub::SubCmd, parser::auth::CliAuth};

mod docker;
mod login;
mod logout;
mod status;

#[derive(Debug)]
pub enum Auth {
    Login(login::Login),
    Logout(logout::Logout),
    Status(status::Status),
    Docker(docker::Docker),
}

impl TryFrom<CliAuth> for Auth {
    type Error = CliError;

    fn try_from(auth: CliAuth) -> Result<Self, Self::Error> {
        Ok(match auth {
            CliAuth::Login(login) => Self::Login(login.try_into()?),
            CliAuth::Logout(logout) => Self::Logout(logout.try_into()?),
            CliAuth::Status(status) => Self::Status(status.try_into()?),
            CliAuth::Docker(docker) => Self::Docker(docker.try_into()?),
        })
    }
}

impl SubCmd for Auth {
    async fn exec(&self) -> Result<(), CliError> {
        match self {
            Self::Login(login) => login.exec().await,
            Self::Logout(logout) => logout.exec().await,
            Self::Status(status) => status.exec().await,
            Self::Docker(docker) => docker.exec().await,
        }
    }
}

/// Who the sign-in acts as, for a line such as `Signed in to <host> as Ada (ada)`.
fn who(user: &JsonUser, sign_in: &SignIn) -> String {
    let admin = if sign_in.is_admin() { " (admin)" } else { "" };
    format!("{} ({}){admin}", user.name, user.slug)
}
