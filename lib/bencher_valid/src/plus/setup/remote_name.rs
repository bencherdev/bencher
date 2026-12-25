use derive_more::Display;
use git_validate::reference;
#[cfg(feature = "schema")]
use schemars::JsonSchema;
use std::str::FromStr;

use serde::{Deserialize, Serialize};

use crate::ValidError;

const MAX_LEN: usize = 64;

/// The name of a git remote, such as `origin`: 1 to 64 printable ASCII characters that
/// `git remote add` takes as a name.
///
/// Git can also keep a remote under its URL, which can hold a credential. That is no name here.
#[typeshare::typeshare]
#[derive(Debug, Display, Clone, Eq, PartialEq, Hash, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(JsonSchema))]
#[serde(try_from = "String")]
pub struct SetupRemoteName(String);

impl TryFrom<String> for SetupRemoteName {
    type Error = ValidError;

    fn try_from(remote: String) -> Result<Self, Self::Error> {
        if is_valid_setup_remote_name(&remote) {
            Ok(Self(remote))
        } else {
            Err(ValidError::SetupRemoteName)
        }
    }
}

impl FromStr for SetupRemoteName {
    type Err = ValidError;

    fn from_str(remote: &str) -> Result<Self, Self::Err> {
        Self::try_from(remote.to_owned())
    }
}

impl AsRef<str> for SetupRemoteName {
    fn as_ref(&self) -> &str {
        &self.0
    }
}

impl From<SetupRemoteName> for String {
    fn from(remote: SetupRemoteName) -> Self {
        remote.0
    }
}

fn is_valid_setup_remote_name(remote: &str) -> bool {
    // Git takes a name that can be a part of a reference.
    let tracking = format!("refs/remotes/{remote}/test");
    remote.len() <= MAX_LEN
        && remote.bytes().all(|byte| byte.is_ascii_graphic())
        && reference::name(tracking.as_str().into()).is_ok()
}

#[cfg(test)]
mod tests {
    use super::{MAX_LEN, SetupRemoteName};

    #[test]
    fn remote_name_is_one_that_git_adds() {
        for remote in ["origin", "up/stream", "a@b!", &"a".repeat(MAX_LEN)] {
            assert_eq!(remote.parse::<SetupRemoteName>().unwrap().as_ref(), remote);
        }
        for remote in [
            "",
            "my remote",
            " ",
            "origin\n",
            "orig\u{7f}in",
            "caf\u{e9}",
            "a~b",
            "a:b",
            "a..b",
            "/origin",
            "origin/",
            &"a".repeat(MAX_LEN + 1),
        ] {
            remote.parse::<SetupRemoteName>().unwrap_err();
        }
    }

    // Git names a remote by its URL after a partial fetch from that URL.
    #[test]
    fn a_url_is_no_remote_name() {
        for remote in [
            "https://secret@github.com/a/b",
            "https://ada:secret@github.com/a/b",
            "ada:secret@[github.com]:a/b",
            &format!("https://secret@github.com/{}", "a".repeat(MAX_LEN)),
        ] {
            let error = remote.parse::<SetupRemoteName>().unwrap_err();
            assert!(!error.to_string().contains("secret"), "{error}");
            assert!(!format!("{error:?}").contains("secret"), "{error:?}");
        }
    }
}
