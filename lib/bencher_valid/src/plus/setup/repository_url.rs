use derive_more::Display;
use percent_encoding::percent_decode_str;
#[cfg(feature = "schema")]
use schemars::JsonSchema;
use std::{net::Ipv6Addr, str::FromStr};

use serde::{Deserialize, Serialize};
use url::{Host, Url};

use crate::ValidError;

const MAX_LEN: usize = 512;
const HTTP_PORT: u16 = 80;
const GIT_SUFFIX: &str = ".git";

/// A repository on a git host, by the one URL that all of its remote URLs share.
///
/// The form is `https://<host>[:port]/<path>`: a lowercase host, no user info, no default port, no
/// `.git`, and one percent-encoding. Any other form is refused.
#[typeshare::typeshare]
#[derive(Debug, Display, Clone, Eq, PartialEq, Hash, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(JsonSchema))]
#[serde(try_from = "String")]
#[cfg_attr(feature = "db", derive(diesel::FromSqlRow, diesel::AsExpression))]
#[cfg_attr(feature = "db", diesel(sql_type = diesel::sql_types::Text))]
pub struct RepositoryUrl(String);

#[cfg(feature = "db")]
crate::typed_string!(RepositoryUrl);

/// What makes 2 URLs the same repository: a [`RepositoryUrl`] in lowercase.
///
/// GitHub ignores case. On a host that does not, 2 repositories can share a key.
#[derive(Debug, Display, Clone, Eq, PartialEq, Hash)]
#[cfg_attr(feature = "db", derive(diesel::FromSqlRow, diesel::AsExpression))]
#[cfg_attr(feature = "db", diesel(sql_type = diesel::sql_types::Text))]
pub struct RepositoryKey(String);

#[cfg(feature = "db")]
crate::typed_string!(RepositoryKey);

impl RepositoryUrl {
    /// Read the URL of a git remote as git does, or `None` if it leads to no repository on a host.
    pub fn from_remote(remote: &str) -> Option<Self> {
        Remote::new(remote)?.url()
    }

    /// The host of an SSH remote as it is written, since an SSH configuration is case-sensitive.
    pub fn ssh_host(remote: &str) -> Option<String> {
        Remote::new(remote)
            .filter(|remote| remote.transport == Transport::Ssh)
            .map(|remote| remote.host)
    }

    /// Read an SSH remote whose host is an alias of `hostname` in an SSH configuration.
    pub fn from_ssh_remote(remote: &str, hostname: &str) -> Option<Self> {
        let remote = Remote::new(remote).filter(|remote| remote.transport == Transport::Ssh)?;
        Remote {
            host: hostname.to_owned(),
            ..remote
        }
        .url()
    }

    /// The repository's own name, which is the last part of its path, not percent-encoded.
    pub fn name(&self) -> String {
        let name = self.0.rsplit('/').next().unwrap_or_default();
        percent_decode_str(name).decode_utf8_lossy().into_owned()
    }

    pub fn key(&self) -> RepositoryKey {
        RepositoryKey(self.0.to_ascii_lowercase())
    }
}

/// The URL of a git remote, in the parts that a [`RepositoryUrl`] is made of.
struct Remote {
    transport: Transport,
    /// The host as written, without any user info, port, or `[]`.
    host: String,
    port: Option<u16>,
    /// The path as git finds it, not percent-encoded.
    path: String,
}

#[derive(PartialEq, Eq)]
enum Transport {
    Https,
    Http,
    Ssh,
    Git,
}

impl Remote {
    fn new(remote: &str) -> Option<Self> {
        if remote.contains(['?', '#']) {
            return None;
        }
        let Some((scheme, rest)) = remote.split_once("://") else {
            return Self::scp(remote);
        };
        let transport = match scheme {
            "https" => Transport::Https,
            "http" => Transport::Http,
            "ssh" | "git+ssh" | "ssh+git" => Transport::Ssh,
            "git" => Transport::Git,
            _ => return None,
        };
        match transport {
            Transport::Https | Transport::Http => {
                let (authority, path) = rest.split_once('/')?;
                // An encoded `/` separates nothing, and no segment can hold a `/`.
                if path.to_ascii_lowercase().contains("%2f") {
                    return None;
                }
                Self::from_parts(transport, authority, &percent_decode(path)?)
            },
            // Git decodes these before it splits them.
            Transport::Ssh | Transport::Git => {
                let rest = percent_decode(rest)?;
                let (authority, path) = split_authority(&rest, '/')?;
                Self::from_parts(transport, &authority, path)
            },
        }
    }

    /// Read `[user@]host:path`, where an IPv6 address, or a host with its port, is in `[]`.
    fn scp(remote: &str) -> Option<Self> {
        let (before, after) = remote.split_once(':')?;
        // `C:/` is a Windows drive, and `https:/` a URL that lacks a `/`. No path has a `\`.
        let is_drive = before.len() == 1 && before.starts_with(|c: char| c.is_ascii_alphabetic());
        let is_scheme = ["https", "http", "ssh", "git"]
            .iter()
            .any(|scheme| before.eq_ignore_ascii_case(scheme));
        let is_no_host = after.starts_with('/') && (is_drive || is_scheme);
        // `<helper>::<address>` runs a program of git's.
        let is_helper = after.starts_with(':') && !before.contains('[');
        if before.contains('/') || is_no_host || is_helper {
            return None;
        }
        let (authority, path) = split_authority(remote, ':')?;
        let path = path.strip_prefix('/').unwrap_or(path);
        // Git decodes nothing here, so a `%40` ends no user info. It can end a credential.
        Self::from_parts(Transport::Ssh, &authority, path)
            .filter(|remote| !remote.host.contains("%40") && !remote.path.contains("%40"))
    }

    fn from_parts(transport: Transport, authority: &str, path: &str) -> Option<Self> {
        // An `@` in the path can end a credential, as in `user:token@host/path`.
        if path.contains(|c: char| c.is_control() || matches!(c, '@' | '\\')) {
            return None;
        }
        let path = trim_path(path);
        if path.split('/').any(|part| matches!(part, "" | "." | "..")) {
            return None;
        }
        let (host, port) = split_port(authority)?;
        // Git refuses a host that `ssh` would read as an option.
        if host.is_empty() || host.starts_with('-') || host.contains(char::is_control) {
            return None;
        }
        Some(Self {
            transport,
            host,
            port,
            path: path.to_owned(),
        })
    }

    fn url(&self) -> Option<RepositoryUrl> {
        let Self {
            transport,
            host,
            port,
            path,
        } = self;
        let host = host
            .parse()
            .map(Host::Ipv6)
            .or_else(|_| Host::parse(host))
            .ok()?
            .to_string();
        let host = match host.trim_end_matches('.') {
            "www.github.com" | "ssh.github.com" => "github.com",
            "altssh.gitlab.com" => "gitlab.com",
            "ssh.bitbucket.org" | "altssh.bitbucket.org" => "bitbucket.org",
            host if host.starts_with('-') => return None,
            host => host,
        };
        let mut url = Url::parse(&format!("https://{host}/")).ok()?;
        let port = match transport {
            Transport::Https => *port,
            Transport::Http => port.filter(|port| *port != HTTP_PORT),
            // This is not the port of the web.
            Transport::Ssh | Transport::Git => None,
        };
        url.set_port(port).ok()?;
        url.set_path(&path.replace('%', "%25"));
        let url = String::from(url);
        (url.len() <= MAX_LEN).then_some(RepositoryUrl(url))
    }
}

fn percent_decode(text: &str) -> Option<String> {
    percent_decode_str(text).decode_utf8().ok().map(Into::into)
}

/// Split where git does: at the first separator after a host in `[]`, or else at the first one.
fn split_authority(remote: &str, separator: char) -> Option<(String, &str)> {
    let bracketed = remote
        .split_once("@[")
        .map(|(_user_info, host)| host)
        .or_else(|| remote.strip_prefix('['));
    if let Some((host, rest)) = bracketed.and_then(|bracketed| bracketed.split_once(']')) {
        let (port, path) = rest.split_once(separator)?;
        return Some((format!("[{host}]{port}"), path));
    }
    let (authority, path) = remote.split_once(separator)?;
    Some((authority.to_owned(), path))
}

/// Read `[user@]host[:port]`, where `[]` can be around the host, or around all of it.
fn split_port(authority: &str) -> Option<(String, Option<u16>)> {
    let host = authority
        .rsplit_once('@')
        .map_or(authority, |(_user_info, host)| host);
    let (host, after) = host.split_once(']').unwrap_or((host, ""));
    let host = host.strip_prefix('[').unwrap_or(host);
    let (host, port) = if let Some(port) = after.strip_prefix(':') {
        (host, port)
    } else if !after.is_empty() {
        return None;
    } else if host.parse::<Ipv6Addr>().is_ok() {
        (host, "")
    } else {
        host.split_once(':').unwrap_or((host, ""))
    };
    let port = if port.is_empty() {
        None
    } else {
        Some(port.parse().ok()?)
    };
    Some((host.to_owned(), port))
}

/// The path without any `/` or `.git` at its end, since git finds a repository with or without them.
fn trim_path(path: &str) -> &str {
    let mut path = path.trim_end_matches('/');
    while let Some((start, suffix)) = path
        .len()
        .checked_sub(GIT_SUFFIX.len())
        .and_then(|at| path.split_at_checked(at))
        && suffix.eq_ignore_ascii_case(GIT_SUFFIX)
    {
        path = start.trim_end_matches('/');
    }
    path
}

impl TryFrom<String> for RepositoryUrl {
    type Error = ValidError;

    fn try_from(url: String) -> Result<Self, Self::Error> {
        match Self::from_remote(&url) {
            Some(repository) if repository.0 == url => Ok(repository),
            Some(_) | None => Err(ValidError::RepositoryUrl),
        }
    }
}

impl FromStr for RepositoryUrl {
    type Err = ValidError;

    fn from_str(url: &str) -> Result<Self, Self::Err> {
        Self::try_from(url.to_owned())
    }
}

impl AsRef<str> for RepositoryUrl {
    fn as_ref(&self) -> &str {
        &self.0
    }
}

impl From<RepositoryUrl> for String {
    fn from(url: RepositoryUrl) -> Self {
        url.0
    }
}

impl FromStr for RepositoryKey {
    type Err = ValidError;

    fn from_str(key: &str) -> Result<Self, Self::Err> {
        RepositoryUrl::from_remote(key)
            .map(|url| url.key())
            .filter(|lowercase| lowercase.0 == key)
            .ok_or(ValidError::RepositoryKey)
    }
}

impl AsRef<str> for RepositoryKey {
    fn as_ref(&self) -> &str {
        &self.0
    }
}

#[cfg(test)]
mod tests {
    use hegel::{Generator as _, TestCase, generators as gs};
    use pretty_assertions::assert_eq;

    use super::{MAX_LEN, RepositoryKey, RepositoryUrl};

    fn read(remote: &str) -> Option<String> {
        RepositoryUrl::from_remote(remote).map(String::from)
    }

    fn assert_reads(remotes: &[(&str, &str)]) {
        for (remote, url) in remotes {
            assert_eq!(read(remote).as_deref(), Some(*url), "{remote}");
        }
    }

    #[test]
    fn remote_forms_have_one_url() {
        assert_reads(&[
            // HTTPS
            (
                "https://github.com/acme/widgets",
                "https://github.com/acme/widgets",
            ),
            (
                "https://user:secret@GitHub.com/Acme/Widgets.git/",
                "https://github.com/Acme/Widgets",
            ),
            (
                "https://us@er:sec@ret@github.com/acme/widgets",
                "https://github.com/acme/widgets",
            ),
            (
                "https://www.github.com/acme/widgets.git",
                "https://github.com/acme/widgets",
            ),
            // SSH
            (
                "git@github.com:acme/widgets.git",
                "https://github.com/acme/widgets",
            ),
            (
                "github.com:/acme/widgets.git",
                "https://github.com/acme/widgets",
            ),
            (
                "ssh://git@github.com:22/acme/widgets",
                "https://github.com/acme/widgets",
            ),
            (
                "git+ssh://git@github.com/acme/widgets",
                "https://github.com/acme/widgets",
            ),
            (
                "ssh+git://git@github.com/acme/widgets",
                "https://github.com/acme/widgets",
            ),
            (
                "ssh://git@ssh.github.com:443/acme/widgets.git",
                "https://github.com/acme/widgets",
            ),
        ]);
    }

    #[test]
    fn name_is_the_last_part_of_the_path() {
        for (remote, name) in [
            ("https://github.com/acme/Widgets.git", "Widgets"),
            ("https://gitlab.com/acme/platform/parser", "parser"),
            (
                "https://host.example/a/caf%C3%A9%20100%25",
                "caf\u{e9} 100%",
            ),
        ] {
            let repository = RepositoryUrl::from_remote(remote).unwrap();
            assert_eq!(repository.name(), name);
        }
    }

    #[test]
    fn user_info_ends_where_git_ends_it() {
        assert_reads(&[
            (
                "ada:secret@[github.com]:acme/widgets",
                "https://github.com/acme/widgets",
            ),
            ("ada:sec/ret@[::1]:a/b", "https://[::1]/a/b"),
            ("ada:p@ss@[host.example]:a/b", "https://host.example/a/b"),
            (
                "ssh://ada:sec/ret@[host.example]:22/a/b",
                "https://host.example/a/b",
            ),
            (
                "ssh://DOMAIN\\ada@host.example/a/b",
                "https://host.example/a/b",
            ),
            (
                "https://DOMAIN\\ada:secret@host.example/a/b",
                "https://host.example/a/b",
            ),
            ("DOMAIN\\ada@host.example:a/b", "https://host.example/a/b"),
            (
                "ssh://git%40github.com/acme/widgets",
                "https://github.com/acme/widgets",
            ),
            (
                "ssh://ada%3Asecret%40github.com/acme/widgets",
                "https://github.com/acme/widgets",
            ),
        ]);
    }

    #[test]
    fn hosts_have_one_name() {
        assert_reads(&[
            // `[]` around a host name
            (
                "ssh://[git@host.example:22]/a/b",
                "https://host.example/a/b",
            ),
            (
                "ssh://git@[host.example]:22/a/b",
                "https://host.example/a/b",
            ),
            // Other names of one server
            (
                "https://github.com./acme/widgets",
                "https://github.com/acme/widgets",
            ),
            ("https://host.example../a/b", "https://host.example/a/b"),
            (
                "https://www.github.com.:443/acme/widgets",
                "https://github.com/acme/widgets",
            ),
            (
                "ssh://git@altssh.gitlab.com:443/acme/widgets.git",
                "https://gitlab.com/acme/widgets",
            ),
            (
                "git@ssh.bitbucket.org:acme/widgets.git",
                "https://bitbucket.org/acme/widgets",
            ),
            (
                "ssh://git@altssh.bitbucket.org:443/acme/widgets.git",
                "https://bitbucket.org/acme/widgets",
            ),
            // The alias of an SSH configuration
            (
                "git@github-work:acme/widgets",
                "https://github-work/acme/widgets",
            ),
            // Ports
            ("git://host.example/path", "https://host.example/path"),
            ("git://host.example:9418/path", "https://host.example/path"),
            (
                "http://host.example:8080/a/b",
                "https://host.example:8080/a/b",
            ),
            ("http://host.example:80/a/b", "https://host.example/a/b"),
            ("https://host.example:443/a/b", "https://host.example/a/b"),
            ("https://host.example:80/a/b", "https://host.example:80/a/b"),
            ("[git@host.example:2222]:a/b", "https://host.example/a/b"),
            // IPv6
            (
                "ssh://git@[2001:DB8::1]:22/a/b",
                "https://[2001:db8::1]/a/b",
            ),
            ("git@[2001:db8::1]:a/b", "https://[2001:db8::1]/a/b"),
            ("[::1]:a/b", "https://[::1]/a/b"),
            (
                "https://[2001:db8::1]:8443/a/b",
                "https://[2001:db8::1]:8443/a/b",
            ),
        ]);
    }

    #[test]
    fn paths_have_one_form() {
        assert_reads(&[
            (
                "git@gitlab.com:group/subgroup/widgets.git",
                "https://gitlab.com/group/subgroup/widgets",
            ),
            (
                "https://git.example/~ada/widgets",
                "https://git.example/~ada/widgets",
            ),
            (
                "ssh://git.example/srv/widgets/.git",
                "https://git.example/srv/widgets",
            ),
            ("https://git.example/a/b.git.git", "https://git.example/a/b"),
            ("https://git.example/a/b.GIT//", "https://git.example/a/b"),
            (
                "https://github.com/acme/.github",
                "https://github.com/acme/.github",
            ),
            // Every percent-encoding of a path is one URL
            (
                "https://github.com/%61cme/widgets%2Egit",
                "https://github.com/acme/widgets",
            ),
            (
                "ssh://git@github.com/acme%2Fwidgets%2Egit",
                "https://github.com/acme/widgets",
            ),
            (
                "https://git.example/%7Eada/widgets",
                "https://git.example/~ada/widgets",
            ),
            (
                "git@git.example:~ada/widgets",
                "https://git.example/~ada/widgets",
            ),
            (
                "https://git.example/caf%c3%a9/b",
                "https://git.example/caf%C3%A9/b",
            ),
            ("https://git.example/100%/a", "https://git.example/100%25/a"),
            (
                "https://git.example/100%25/a",
                "https://git.example/100%25/a",
            ),
            ("git@git.example:100%/a", "https://git.example/100%25/a"),
            // Only a URL is percent-encoded
            (
                "https://git.example/my%20team/b",
                "https://git.example/my%20team/b",
            ),
            (
                "git@git.example:my team/caf\u{e9}",
                "https://git.example/my%20team/caf%C3%A9",
            ),
            (
                "git@git.example:my%20team/b",
                "https://git.example/my%2520team/b",
            ),
        ]);
    }

    #[test]
    fn local_paths_are_no_repository() {
        for remote in [
            "",
            ".",
            "../widgets",
            "./git@github.com:acme/widgets",
            "/srv/git/widgets",
            "/srv/git:hub/widgets",
            "widgets",
            "widgets.bundle",
            "C:/repos/widgets",
            "C:\\repos\\widgets",
            "file:///srv/git/widgets",
            "file://server/share/widgets",
            "ext::ssh -i key git@github.com %S acme/widgets",
            "ext::https://github.com/acme/widgets",
            "ext::ssh git@[github.com]:acme/widgets",
            "ftp://github.com/acme/widgets",
        ] {
            assert_eq!(read(remote), None, "{remote}");
        }
    }

    #[test]
    fn dot_segments_are_refused() {
        for path in [
            "..",
            ".",
            "acme/..",
            "acme/../evil/widgets",
            "acme/./widgets",
            "./widgets",
            "acme/%2e%2E/widgets",
            "acme%2F..%2Fevil/widgets",
            "acme/.%2e",
            "acme/..git",
            "acme/...git",
            "acme//widgets",
        ] {
            for remote in [
                format!("https://git.example/{path}"),
                format!("ssh://git@git.example/{path}"),
            ] {
                assert_eq!(read(&remote), None, "{remote}");
            }
        }
        assert_eq!(read("git@git.example:acme/../widgets"), None);
        // The path of an SSH remote is not percent-encoded, so this names a directory.
        assert_eq!(
            read("git@git.example:acme/%2e%2e").as_deref(),
            Some("https://git.example/acme/%252e%252e")
        );
    }

    #[test]
    fn a_remote_is_one_host_and_one_path() {
        for remote in [
            // No path
            "https://github.com",
            "https://github.com/",
            "https://github.com/.git",
            "git@github.com:",
            // No host
            "https:///acme/widgets",
            "ssh://git@/acme/widgets",
            ":acme/widgets",
            // No end of the host after its `[]`
            "git@[github.com]x:acme/widgets",
            // No port that git takes
            "ssh://git@github.com:acme/widgets",
            "https://github.com:99999/acme/widgets",
            // An option to `ssh`, which git refuses as a host
            "ssh://-oProxyCommand=id/acme/widgets",
            "-oProxyCommand=id:acme/widgets",
            "ssh://%2DoProxyCommand=id/acme/widgets",
            // A query or a fragment
            "https://github.com/acme/widgets?ref=main",
            "https://github.com/acme/widgets#readme",
            // What a URL parser drops, or reads as another separator
            "https://github.com/acme/wid\ngets",
            "https://github.com/acme/wid\tgets",
            "https://github.com/acme/wid\u{85}gets",
            "https://github.com/acme/wid%0Agets",
            "https://github.com/acme/wid%00gets",
            "ssh://git@github.com/acme/wid%C2%85gets",
            "https://github.com\\acme/widgets",
            "https://github.com/acme\\widgets",
            "https://github.com/acme%5Cwidgets",
            "ssh://git@github.com%5Cacme/widgets",
            // An encoded `/`, which separates nothing in a web URL
            "https://github.com/acme%2Fwidgets",
            "https://github.com/acme%2fwidgets",
            // Text that is not UTF-8
            "https://github.com/acme/caf%E9",
        ] {
            assert_eq!(read(remote), None, "{remote:?}");
        }
    }

    // Git reads each of these as a host and a path, or as no remote. The credential would then be
    // in the host or the path.
    #[test]
    fn a_credential_out_of_place_is_refused() {
        for remote in [
            "ada:secret@github.com/acme/widgets",
            "ada:secret@github.com:acme/widgets",
            "ada:sec/ret@github.com/acme/widgets",
            "https:/ada:secret@github.com/acme/widgets",
            "https:ada:secret@github.com/acme/widgets",
            "https://sec/ret@github.com/acme/widgets",
            "https://se/cr/et@github.com/acme/widgets",
            "https://secret/@github.com/acme/widgets",
            "https://sec/ret%40github.com/acme/widgets",
            "ssh://sec%2Fret@github.com/acme/widgets",
            // An encoded `@`
            "https:/ada%3Asecret%40host/acme/widgets",
            "https:ada%3Asecret%40github.com/acme/widgets",
            "ada%3Asecret%40github.com:acme/widgets",
            // A URL that lacks a `/`, whose host is then a part of the path
            "https:/github.com/acme/widgets",
            "HTTP:/github.com/acme/widgets",
            "ssh:/github.com/acme/widgets",
            "git:/github.com/acme/widgets",
        ] {
            assert_eq!(read(remote), None, "{remote}");
            assert_eq!(RepositoryUrl::ssh_host(remote), None, "{remote}");
            remote.parse::<RepositoryUrl>().unwrap_err();
        }
    }

    #[test]
    fn an_ssh_host_keeps_its_case() {
        for (remote, host) in [
            ("git@GitHub-Work:acme/widgets", "GitHub-Work"),
            ("GitHub-Work:acme/widgets", "GitHub-Work"),
            ("ada:secret@[GitHub-Work]:acme/widgets", "GitHub-Work"),
            ("[git@GitHub-Work:2222]:acme/widgets", "GitHub-Work"),
            ("ssh://git@GitHub-Work:22/acme/widgets", "GitHub-Work"),
            ("git@1:acme/widgets", "1"),
            ("h:acme/widgets", "h"),
            ("git:acme/widgets", "git"),
            ("git@[2001:db8::1]:acme/widgets", "2001:db8::1"),
        ] {
            assert_eq!(
                RepositoryUrl::ssh_host(remote).as_deref(),
                Some(host),
                "{remote}"
            );
            assert_eq!(
                RepositoryUrl::from_ssh_remote(remote, "ssh.github.com")
                    .unwrap()
                    .as_ref(),
                "https://github.com/acme/widgets",
                "{remote}"
            );
        }
        for remote in [
            "https://intranet/acme/widgets",
            "git://intranet/acme/widgets",
            "/srv/git/widgets",
            "ssh://git@/acme/widgets",
            "git@github\n-work:acme/widgets",
            "ssh://git@github%1B-work/acme/widgets",
            "-oProxyCommand=id:acme/widgets",
            "ssh://%2DoProxyCommand=id/acme/widgets",
            "ada:secret@github.com/acme/widgets",
        ] {
            assert_eq!(RepositoryUrl::ssh_host(remote), None, "{remote}");
            assert_eq!(
                RepositoryUrl::from_ssh_remote(remote, "github.com"),
                None,
                "{remote}"
            );
        }
    }

    #[test]
    fn an_ssh_hostname_is_only_a_host() {
        let read =
            |hostname| RepositoryUrl::from_ssh_remote("git@work:a/b", hostname).map(String::from);
        assert_eq!(
            read("2001:db8::1").as_deref(),
            Some("https://[2001:db8::1]/a/b")
        );
        for hostname in ["", "ada:secret@git.example", "git.example/evil", "-x"] {
            assert_eq!(read(hostname), None, "{hostname}");
        }
    }

    #[test]
    fn a_url_has_a_length_limit() {
        let host = "https://git.example/";
        let longest = format!("{host}{}", "a".repeat(MAX_LEN - host.len()));
        assert_eq!(read(&longest).as_deref(), Some(longest.as_str()));
        assert_eq!(read(&format!("{longest}a")), None);
    }

    #[test]
    fn only_the_normal_form_parses() {
        let url = "https://github.com/Acme/Widgets";
        assert_eq!(url.parse::<RepositoryUrl>().unwrap().as_ref(), url);
        assert_eq!(
            serde_json::from_str::<RepositoryUrl>(&format!("{url:?}")).unwrap(),
            url.parse().unwrap()
        );
        for url in [
            "http://github.com/acme/widgets",
            "https://GitHub.com/acme/widgets",
            "https://www.github.com/acme/widgets",
            "https://github.com:443/acme/widgets",
            "https://github.com/acme/widgets.git",
            "https://github.com/acme/widgets/",
            "https://github.com/%61cme/widgets",
            "https://github.com./acme/widgets",
            "git@github.com:acme/widgets",
            "/srv/git/widgets",
        ] {
            url.parse::<RepositoryUrl>().unwrap_err();
            serde_json::from_str::<RepositoryUrl>(&format!("{url:?}")).unwrap_err();
        }
    }

    // Kills an error that quotes its value, which can be a remote with a token in it.
    #[test]
    fn an_error_never_quotes_the_url() {
        let error = "https://ada:secret@github.com/acme/widgets"
            .parse::<RepositoryUrl>()
            .unwrap_err();
        assert!(!error.to_string().contains("secret"), "{error}");
        assert!(!format!("{error:?}").contains("secret"), "{error:?}");
    }

    #[test]
    fn keys_ignore_case() {
        let key = |url: &str| url.parse::<RepositoryUrl>().unwrap().key();

        assert_eq!(
            key("https://github.com/Acme/Widgets").as_ref(),
            "https://github.com/acme/widgets"
        );
        assert_eq!(
            key("https://github.com/Acme/Widgets"),
            key("https://github.com/acme/widgets")
        );
        // The digits of a percent-encoding are in lowercase too.
        let encoded = key("https://git.example/Caf%C3%A9");
        assert_eq!(encoded.as_ref(), "https://git.example/caf%c3%a9");
        assert_eq!(encoded.as_ref().parse::<RepositoryKey>().unwrap(), encoded);
        assert_ne!(
            key("https://github.com/acme/widgets"),
            key("https://github.com/acme/gadgets")
        );
        "https://github.com/Acme/Widgets"
            .parse::<RepositoryKey>()
            .unwrap_err();
    }

    /// A git remote in a form that git reads, or close to one.
    #[hegel::composite]
    fn draw_remote(tc: &TestCase) -> String {
        let prefix = tc.draw(gs::sampled_from(vec![
            "https://", "http://", "ssh://", "git://", "file://", "",
        ]));
        let user = tc.draw(gs::sampled_from(vec![
            "",
            "git@",
            "ada:secret@",
            "git%40",
            "D\\ada@",
        ]));
        let host = tc.draw(gs::sampled_from(vec![
            "github.com",
            "www.GitHub.com",
            "ssh.github.com",
            "host",
            "[::1]",
            "[github.com]",
            "GitHub.com.",
            "host..",
            "%2Dhost",
            "caf\u{e9}.example",
            "",
        ]));
        let port = tc.draw(gs::sampled_from(vec![
            "", ":", ":22", ":80", ":443", ":8443",
        ]));
        let separator = tc.draw(gs::sampled_from(vec!["/", ":", ":/"]));
        let segments = tc.draw(
            gs::vecs(hegel::one_of!(
                gs::sampled_from(vec![
                    "Acme", ".", "..", "", "%2e%2e", ".git", "b.git", "b%2Egit", "%C3", "%c3%a9",
                    "%", "%25", "%2f", "%3F", "%40", "@",
                ])
                .map(ToOwned::to_owned),
                gs::text().max_size(6),
            ))
            .max_size(4),
        );
        let suffix = tc.draw(gs::sampled_from(vec![
            "", "/", ".git", ".git/", ".GIT.git", " ",
        ]));
        format!(
            "{prefix}{user}{host}{port}{separator}{}{suffix}",
            segments.join("/")
        )
    }

    // What `from_remote` gives is what the server accepts, and reads as itself. Its key parses too.
    #[hegel::test]
    fn property_normal_form_is_a_fixed_point(tc: TestCase) {
        let remote = tc.draw(draw_remote());
        let Some(url) = RepositoryUrl::from_remote(&remote) else {
            return;
        };
        assert_eq!(RepositoryUrl::from_remote(url.as_ref()), Some(url.clone()));
        assert_eq!(url.as_ref().parse::<RepositoryUrl>().unwrap(), url);

        let key = url.key();
        assert_eq!(key.as_ref().parse::<RepositoryKey>().unwrap(), key);
    }

    // Whatever the user info is, it is dropped, or the remote is refused.
    #[hegel::test]
    #[hegel::explicit_test_case(user = "ada".to_owned(), password = "p@ss:word".to_owned())]
    #[hegel::explicit_test_case(user = "ada".to_owned(), password = "p/ss".to_owned())]
    fn property_user_info_never_survives(tc: TestCase) {
        let user_info = || {
            gs::text()
                .min_size(1)
                .max_size(16)
                .filter(|text| !text.contains(['?', '#']))
        };
        let user = tc.draw(user_info());
        let password = tc.draw(user_info());

        let url = "https://git.example/acme/widgets"
            .parse::<RepositoryUrl>()
            .unwrap();
        for user_info in [format!("{user}:{password}"), password.clone()] {
            let read = RepositoryUrl::from_remote(&format!(
                "https://{user_info}@git.example/acme/widgets"
            ));
            // A `/` ends the user info for git.
            let expected = (!user_info.contains('/')).then_some(&url);
            assert_eq!(read.as_ref(), expected, "{user_info}");
        }
        for remote in [
            format!("ssh://{user}:{password}@git.example:22/acme/widgets"),
            format!("ssh://{user}:{password}@[git.example]:22/acme/widgets"),
            format!("{user}:{password}@[git.example]:acme/widgets"),
            format!("{user}:{password}@git.example:acme/widgets"),
            format!("{user}:{password}@git.example/acme/widgets"),
            format!("{password}@git.example:acme/widgets"),
            format!("https:/{user}:{password}@git.example/acme/widgets"),
            format!("https://{user}/{password}@git.example/acme/widgets"),
        ] {
            if let Some(read) = RepositoryUrl::from_remote(&remote) {
                assert_eq!(read, url, "{remote}");
            }
        }
    }
}
