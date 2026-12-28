use bencher_json::{UserUuid, system::config::JsonUserRateLimiter};
use bencher_rate_limiter::{RateLimiter, RateLimits};

#[cfg(feature = "otel")]
use super::interval_kind;
use crate::context::{RateLimitingError, rate_limiting::snapshot::UserRateLimiterSnapshot};

const DEFAULT_REQUESTS_PER_MINUTE_LIMIT: usize = 1 << 11;
const DEFAULT_REQUESTS_PER_HOUR_LIMIT: usize = 1 << 13;
const DEFAULT_REQUESTS_PER_DAY_LIMIT: usize = 1 << 14;

const DEFAULT_ATTEMPTS_PER_MINUTE_LIMIT: usize = 1 << 1;
const DEFAULT_ATTEMPTS_PER_HOUR_LIMIT: usize = 1 << 2;
const DEFAULT_ATTEMPTS_PER_DAY_LIMIT: usize = 1 << 3;

const DEFAULT_CREDENTIALS_PER_MINUTE_LIMIT: usize = 1 << 2;
const DEFAULT_CREDENTIALS_PER_HOUR_LIMIT: usize = 1 << 3;
const DEFAULT_CREDENTIALS_PER_DAY_LIMIT: usize = 1 << 4;

const DEFAULT_ORGANIZATIONS_PER_MINUTE_LIMIT: usize = 1 << 1;
const DEFAULT_ORGANIZATIONS_PER_HOUR_LIMIT: usize = 1 << 2;
const DEFAULT_ORGANIZATIONS_PER_DAY_LIMIT: usize = 1 << 3;

const DEFAULT_INVITES_PER_MINUTE_LIMIT: usize = 1 << 3;
const DEFAULT_INVITES_PER_HOUR_LIMIT: usize = 1 << 4;
const DEFAULT_INVITES_PER_DAY_LIMIT: usize = 1 << 5;

const DEFAULT_RUNS_PER_MINUTE_LIMIT: usize = 1 << 6;
const DEFAULT_RUNS_PER_HOUR_LIMIT: usize = 1 << 10;
const DEFAULT_RUNS_PER_DAY_LIMIT: usize = 1 << 12;

/// The limits that no setting changes.
#[derive(Clone, Copy)]
pub(super) struct FixedLimits {
    repository_reads: RateLimits,
    checkouts: RateLimits,
}

const FIXED_LIMITS: FixedLimits = FixedLimits {
    // Every user shares what GitHub lets the server read, which is 60 an hour for a server that
    // reads as nobody
    repository_reads: RateLimits {
        minute: 1 << 4,
        hour: 1 << 5,
        day: 1 << 7,
    },
    // A press that goes to a checkout reads from Stripe every session of the last 35 minutes for
    // its organization, so what 1 person has pressed makes each press of all its Leaders slower
    checkouts: RateLimits {
        minute: 1 << 3,
        hour: 1 << 4,
        day: 1 << 5,
    },
};

pub(super) struct UserRateLimiter {
    /// The requests of a user's API keys, API tokens, and OAuth grants, all together.
    requests: RateLimiter<UserUuid>,
    /// The requests of a user's browser sessions, all together, with the limits of `requests`.
    session_requests: RateLimiter<UserUuid>,
    attempts: RateLimiter<UserUuid>,
    credentials: RateLimiter<UserUuid>,
    organizations: RateLimiter<UserUuid>,
    invites: RateLimiter<UserUuid>,
    runs: RateLimiter<UserUuid>,
    repository_reads: RateLimiter<UserUuid>,
    checkouts: RateLimiter<UserUuid>,
}

impl Default for UserRateLimiter {
    fn default() -> Self {
        let requests = RateLimits {
            minute: DEFAULT_REQUESTS_PER_MINUTE_LIMIT,
            hour: DEFAULT_REQUESTS_PER_HOUR_LIMIT,
            day: DEFAULT_REQUESTS_PER_DAY_LIMIT,
        };

        let attempts = RateLimits {
            minute: DEFAULT_ATTEMPTS_PER_MINUTE_LIMIT,
            hour: DEFAULT_ATTEMPTS_PER_HOUR_LIMIT,
            day: DEFAULT_ATTEMPTS_PER_DAY_LIMIT,
        };

        let credentials = RateLimits {
            minute: DEFAULT_CREDENTIALS_PER_MINUTE_LIMIT,
            hour: DEFAULT_CREDENTIALS_PER_HOUR_LIMIT,
            day: DEFAULT_CREDENTIALS_PER_DAY_LIMIT,
        };

        let organizations = RateLimits {
            minute: DEFAULT_ORGANIZATIONS_PER_MINUTE_LIMIT,
            hour: DEFAULT_ORGANIZATIONS_PER_HOUR_LIMIT,
            day: DEFAULT_ORGANIZATIONS_PER_DAY_LIMIT,
        };

        let invites = RateLimits {
            minute: DEFAULT_INVITES_PER_MINUTE_LIMIT,
            hour: DEFAULT_INVITES_PER_HOUR_LIMIT,
            day: DEFAULT_INVITES_PER_DAY_LIMIT,
        };

        let runs = RateLimits {
            minute: DEFAULT_RUNS_PER_MINUTE_LIMIT,
            hour: DEFAULT_RUNS_PER_HOUR_LIMIT,
            day: DEFAULT_RUNS_PER_DAY_LIMIT,
        };

        Self::new(
            requests,
            attempts,
            credentials,
            organizations,
            invites,
            runs,
            FIXED_LIMITS,
        )
    }
}

impl From<JsonUserRateLimiter> for UserRateLimiter {
    fn from(json: JsonUserRateLimiter) -> Self {
        let JsonUserRateLimiter {
            requests,
            attempts,
            credentials,
            organizations,
            invites,
            runs,
        } = json;

        let requests = RateLimits {
            minute: requests
                .and_then(|r| r.minute)
                .unwrap_or(DEFAULT_REQUESTS_PER_MINUTE_LIMIT),
            hour: requests
                .and_then(|r| r.hour)
                .unwrap_or(DEFAULT_REQUESTS_PER_HOUR_LIMIT),
            day: requests
                .and_then(|r| r.day)
                .unwrap_or(DEFAULT_REQUESTS_PER_DAY_LIMIT),
        };

        let attempts = RateLimits {
            minute: attempts
                .and_then(|r| r.minute)
                .unwrap_or(DEFAULT_ATTEMPTS_PER_MINUTE_LIMIT),
            hour: attempts
                .and_then(|r| r.hour)
                .unwrap_or(DEFAULT_ATTEMPTS_PER_HOUR_LIMIT),
            day: attempts
                .and_then(|r| r.day)
                .unwrap_or(DEFAULT_ATTEMPTS_PER_DAY_LIMIT),
        };

        let credentials = RateLimits {
            minute: credentials
                .and_then(|r| r.minute)
                .unwrap_or(DEFAULT_CREDENTIALS_PER_MINUTE_LIMIT),
            hour: credentials
                .and_then(|r| r.hour)
                .unwrap_or(DEFAULT_CREDENTIALS_PER_HOUR_LIMIT),
            day: credentials
                .and_then(|r| r.day)
                .unwrap_or(DEFAULT_CREDENTIALS_PER_DAY_LIMIT),
        };

        let organizations = RateLimits {
            minute: organizations
                .and_then(|r| r.minute)
                .unwrap_or(DEFAULT_ORGANIZATIONS_PER_MINUTE_LIMIT),
            hour: organizations
                .and_then(|r| r.hour)
                .unwrap_or(DEFAULT_ORGANIZATIONS_PER_HOUR_LIMIT),
            day: organizations
                .and_then(|r| r.day)
                .unwrap_or(DEFAULT_ORGANIZATIONS_PER_DAY_LIMIT),
        };

        let invites = RateLimits {
            minute: invites
                .and_then(|r| r.minute)
                .unwrap_or(DEFAULT_INVITES_PER_MINUTE_LIMIT),
            hour: invites
                .and_then(|r| r.hour)
                .unwrap_or(DEFAULT_INVITES_PER_HOUR_LIMIT),
            day: invites
                .and_then(|r| r.day)
                .unwrap_or(DEFAULT_INVITES_PER_DAY_LIMIT),
        };

        let runs = RateLimits {
            minute: runs
                .and_then(|r| r.minute)
                .unwrap_or(DEFAULT_RUNS_PER_MINUTE_LIMIT),
            hour: runs
                .and_then(|r| r.hour)
                .unwrap_or(DEFAULT_RUNS_PER_HOUR_LIMIT),
            day: runs
                .and_then(|r| r.day)
                .unwrap_or(DEFAULT_RUNS_PER_DAY_LIMIT),
        };

        Self::new(
            requests,
            attempts,
            credentials,
            organizations,
            invites,
            runs,
            FIXED_LIMITS,
        )
    }
}

impl UserRateLimiter {
    pub fn new(
        requests: RateLimits,
        attempts: RateLimits,
        credentials: RateLimits,
        organizations: RateLimits,
        invites: RateLimits,
        runs: RateLimits,
        fixed: FixedLimits,
    ) -> Self {
        let FixedLimits {
            repository_reads,
            checkouts,
        } = fixed;
        Self {
            requests: RateLimiter::new(requests),
            session_requests: RateLimiter::new(requests),
            attempts: RateLimiter::new(attempts),
            credentials: RateLimiter::new(credentials),
            organizations: RateLimiter::new(organizations),
            invites: RateLimiter::new(invites),
            runs: RateLimiter::new(runs),
            repository_reads: RateLimiter::new(repository_reads),
            checkouts: RateLimiter::new(checkouts),
        }
    }

    pub fn max() -> Self {
        let max = RateLimits {
            minute: usize::MAX,
            hour: usize::MAX,
            day: usize::MAX,
        };

        let fixed = FixedLimits {
            repository_reads: max,
            checkouts: max,
        };

        Self::new(max, max, max, max, max, max, fixed)
    }

    pub fn prune(&self) -> usize {
        self.requests.prune()
            + self.session_requests.prune()
            + self.attempts.prune()
            + self.credentials.prune()
            + self.organizations.prune()
            + self.invites.prune()
            + self.runs.prune()
            + self.repository_reads.prune()
            + self.checkouts.prune()
    }

    pub fn snapshot(&self) -> UserRateLimiterSnapshot {
        UserRateLimiterSnapshot {
            requests: self.requests.snapshot(),
            session_requests: self.session_requests.snapshot(),
            attempts: self.attempts.snapshot(),
            credentials: self.credentials.snapshot(),
            organizations: self.organizations.snapshot(),
            invites: self.invites.snapshot(),
            runs: self.runs.snapshot(),
            repository_reads: self.repository_reads.snapshot(),
            checkouts: self.checkouts.snapshot(),
        }
    }

    pub fn restore(&self, snapshot: UserRateLimiterSnapshot) {
        let UserRateLimiterSnapshot {
            requests,
            session_requests,
            attempts,
            credentials,
            organizations,
            invites,
            runs,
            repository_reads,
            checkouts,
        } = snapshot;
        self.requests.restore(requests);
        self.session_requests.restore(session_requests);
        self.attempts.restore(attempts);
        self.credentials.restore(credentials);
        self.organizations.restore(organizations);
        self.invites.restore(invites);
        self.runs.restore(runs);
        self.repository_reads.restore(repository_reads);
        self.checkouts.restore(checkouts);
    }

    pub fn check_request(&self, user_uuid: UserUuid) -> Result<(), dropshot::HttpError> {
        Self::check_requests(&self.requests, user_uuid)
    }

    pub fn check_session_request(&self, user_uuid: UserUuid) -> Result<(), dropshot::HttpError> {
        Self::check_requests(&self.session_requests, user_uuid)
    }

    fn check_requests(
        requests: &RateLimiter<UserUuid>,
        user_uuid: UserUuid,
    ) -> Result<(), dropshot::HttpError> {
        if let Some(interval) = requests.check(user_uuid) {
            #[cfg(feature = "otel")]
            bencher_otel::ApiMeter::increment(bencher_otel::ApiCounter::RequestMax(
                interval_kind(interval),
                bencher_otel::AuthorizationKind::User,
            ));
            Err(RateLimitingError::UserRequests(interval).into_http_error())
        } else {
            Ok(())
        }
    }

    pub fn check_attempt(&self, user_uuid: UserUuid) -> Result<(), dropshot::HttpError> {
        if let Some(interval) = self.attempts.check(user_uuid) {
            #[cfg(feature = "otel")]
            bencher_otel::ApiMeter::increment(bencher_otel::ApiCounter::UserAttemptMax(
                interval_kind(interval),
                bencher_otel::AuthorizationKind::User,
            ));
            Err(RateLimitingError::UserAttempts(interval).into_http_error())
        } else {
            Ok(())
        }
    }

    pub fn check_credential(&self, user_uuid: UserUuid) -> Result<(), dropshot::HttpError> {
        if let Some(interval) = self.credentials.check(user_uuid) {
            #[cfg(feature = "otel")]
            bencher_otel::ApiMeter::increment(bencher_otel::ApiCounter::UserCredentialMax(
                interval_kind(interval),
            ));
            Err(RateLimitingError::UserCredentials(interval).into_http_error())
        } else {
            Ok(())
        }
    }

    pub fn check_organization(&self, user_uuid: UserUuid) -> Result<(), dropshot::HttpError> {
        if let Some(interval) = self.organizations.check(user_uuid) {
            #[cfg(feature = "otel")]
            bencher_otel::ApiMeter::increment(bencher_otel::ApiCounter::UserOrganizationMax(
                interval_kind(interval),
            ));
            Err(RateLimitingError::UserOrganizations(interval).into_http_error())
        } else {
            Ok(())
        }
    }

    pub fn check_invite(&self, user_uuid: UserUuid) -> Result<(), dropshot::HttpError> {
        if let Some(interval) = self.invites.check(user_uuid) {
            #[cfg(feature = "otel")]
            bencher_otel::ApiMeter::increment(bencher_otel::ApiCounter::UserInviteMax(
                interval_kind(interval),
            ));
            Err(RateLimitingError::UserInvites(interval).into_http_error())
        } else {
            Ok(())
        }
    }

    pub fn check_run(&self, user_uuid: UserUuid) -> Result<(), dropshot::HttpError> {
        if let Some(interval) = self.runs.check(user_uuid) {
            #[cfg(feature = "otel")]
            bencher_otel::ApiMeter::increment(bencher_otel::ApiCounter::RunClaimedMax(
                interval_kind(interval),
            ));
            Err(RateLimitingError::UserRuns(interval).into_http_error())
        } else {
            Ok(())
        }
    }

    /// Counts only a read that the server then makes, so whoever tries again does not wait longer.
    pub fn reserve_repository_read(&self, user_uuid: UserUuid) -> Result<(), dropshot::HttpError> {
        self.repository_reads
            .reserve(user_uuid)
            .map(drop)
            .map_err(|wait| {
                #[cfg(feature = "otel")]
                bencher_otel::ApiMeter::increment(bencher_otel::ApiCounter::UserRepositoryReadMax);
                RateLimitingError::UserRepositoryReads(wait.as_secs()).into_http_error()
            })
    }

    /// Counts no press over the limit, so whoever tries again does not wait longer.
    pub fn reserve_checkout(&self, user_uuid: UserUuid) -> Result<(), dropshot::HttpError> {
        self.checkouts.reserve(user_uuid).map(drop).map_err(|wait| {
            #[cfg(feature = "otel")]
            bencher_otel::ApiMeter::increment(bencher_otel::ApiCounter::UserCheckoutMax);
            RateLimitingError::UserCheckouts(wait.as_secs()).into_http_error()
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    // A wait leaves its key with no events in every window, as a key whose events have all aged
    // out has none.
    // Kills a prune that leaves out a limiter, whose map then grows for as long as the server runs.
    #[test]
    fn prune_drops_the_idle_keys_of_every_limiter() {
        let user = UserRateLimiter::default();
        let UserRateLimiter {
            requests,
            session_requests,
            attempts,
            credentials,
            organizations,
            invites,
            runs,
            repository_reads,
            checkouts,
        } = &user;
        let user_uuid = UserUuid::new();
        for limiter in [
            requests,
            session_requests,
            attempts,
            credentials,
            organizations,
            invites,
            runs,
            repository_reads,
            checkouts,
        ] {
            assert_eq!(limiter.wait(user_uuid), None);
        }

        // Each of the 9 has a minute, an hour, and a day.
        assert_eq!(user.prune(), 27);
        assert_eq!(user.prune(), 0);
    }
}
