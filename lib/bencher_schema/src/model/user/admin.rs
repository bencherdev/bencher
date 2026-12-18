use bencher_json::Sanitize as _;
use dropshot::HttpError;

use crate::{
    context::ApiContext,
    error::{ErrorCode, api_error},
};

use super::auth::{AuthUser, BearerToken};

pub struct AdminUser(AuthUser);

impl AdminUser {
    pub async fn from_token(
        context: &ApiContext,
        bearer_token: BearerToken,
    ) -> Result<Self, HttpError> {
        let mut auth_user = AuthUser::from_token(context, bearer_token).await?;
        if !auth_user.is_admin(&context.rbac) {
            auth_user.sanitize();
            return Err(api_error(
                ErrorCode::NotAServerAdmin,
                format!("User is not an admin: {auth_user:?}"),
            ));
        }
        Ok(Self(auth_user))
    }

    pub fn user(&self) -> &AuthUser {
        &self.0
    }
}
