use bencher_json::{OrganizationUuid, ProjectUuid, RunnerUuid, SessionUuid, UserUuid};
use bencher_rate_limiter::snapshot::{
    BandwidthSnapshot, RateLimiterSnapshot as GenericRateLimiterSnapshot,
};
use serde::{Deserialize, Serialize};

use super::{EmailKey, EmailRequesterKey, IpKey, SelfHostedStats};

#[derive(Debug, Serialize, Deserialize)]
pub(super) struct RateLimitingSnapshot {
    pub public: PublicRateLimiterSnapshot,
    pub user: UserRateLimiterSnapshot,
    pub project: ProjectRateLimiterSnapshot,
    pub runner: RunnerRateLimiterSnapshot,
    pub bandwidth: BandwidthSnapshot<OrganizationUuid>,
    /// Missing from a snapshot saved before the limit existed.
    #[serde(default)]
    pub sign_in_email: GenericRateLimiterSnapshot<EmailRequesterKey>,
    /// Missing from a snapshot saved before the limit existed.
    #[serde(default)]
    pub sign_in_email_ceiling: GenericRateLimiterSnapshot<EmailKey>,
    /// Missing from a snapshot saved before the limit existed.
    #[serde(default)]
    pub fresh_sign_in_email_ceiling: GenericRateLimiterSnapshot<SessionUuid>,
    /// Missing from a snapshot saved before the limit existed.
    #[serde(default)]
    pub self_hosted_stats_email: GenericRateLimiterSnapshot<SelfHostedStats>,
}

#[derive(Debug, Serialize, Deserialize)]
pub(super) struct PublicRateLimiterSnapshot {
    pub requests: GenericRateLimiterSnapshot<IpKey>,
    pub attempts: GenericRateLimiterSnapshot<IpKey>,
    pub runs: GenericRateLimiterSnapshot<IpKey>,
}

#[derive(Debug, Serialize, Deserialize)]
pub(super) struct UserRateLimiterSnapshot {
    pub requests: GenericRateLimiterSnapshot<UserUuid>,
    /// Missing from a snapshot saved before the limit existed.
    #[serde(default)]
    pub session_requests: GenericRateLimiterSnapshot<UserUuid>,
    pub attempts: GenericRateLimiterSnapshot<UserUuid>,
    pub credentials: GenericRateLimiterSnapshot<UserUuid>,
    pub organizations: GenericRateLimiterSnapshot<UserUuid>,
    pub invites: GenericRateLimiterSnapshot<UserUuid>,
    pub runs: GenericRateLimiterSnapshot<UserUuid>,
    /// Missing from a snapshot saved before the limit existed.
    #[serde(default)]
    pub repository_reads: GenericRateLimiterSnapshot<UserUuid>,
    /// Missing from a snapshot saved before the limit existed.
    #[serde(default)]
    pub checkouts: GenericRateLimiterSnapshot<UserUuid>,
}

#[derive(Debug, Serialize, Deserialize)]
pub(super) struct ProjectRateLimiterSnapshot {
    pub requests: GenericRateLimiterSnapshot<ProjectUuid>,
    pub runs: GenericRateLimiterSnapshot<ProjectUuid>,
}

#[derive(Debug, Serialize, Deserialize)]
pub(super) struct RunnerRateLimiterSnapshot {
    pub requests: GenericRateLimiterSnapshot<RunnerUuid>,
}

#[cfg(test)]
mod tests {
    use std::{collections::HashMap, hash::Hash, net::IpAddr, time::SystemTime};

    use bencher_rate_limiter::snapshot::WindowSnapshot;

    use super::*;
    use crate::context::SignInEmailCeiling;

    fn empty_window_snapshot<K: Eq + Hash>() -> WindowSnapshot<K> {
        WindowSnapshot {
            events: HashMap::new(),
        }
    }

    fn empty_limiter_snapshot<K: Eq + Hash>() -> GenericRateLimiterSnapshot<K> {
        GenericRateLimiterSnapshot {
            minute: empty_window_snapshot(),
            hour: empty_window_snapshot(),
            day: empty_window_snapshot(),
        }
    }

    #[test]
    fn round_trip_json() {
        let now = bencher_rate_limiter::epoch_bucket(
            SystemTime::now()
                .duration_since(SystemTime::UNIX_EPOCH)
                .unwrap()
                .as_secs(),
            60,
        );
        let ip = IpKey::from("192.168.1.1".parse::<IpAddr>().unwrap());

        let snapshot = RateLimitingSnapshot {
            public: PublicRateLimiterSnapshot {
                requests: GenericRateLimiterSnapshot {
                    minute: WindowSnapshot {
                        events: HashMap::from([(ip, vec![(now, 2), (now - 1, 1)])]),
                    },
                    hour: empty_window_snapshot(),
                    day: empty_window_snapshot(),
                },
                attempts: empty_limiter_snapshot(),
                runs: empty_limiter_snapshot(),
            },
            user: UserRateLimiterSnapshot {
                requests: empty_limiter_snapshot(),
                session_requests: empty_limiter_snapshot(),
                attempts: empty_limiter_snapshot(),
                credentials: empty_limiter_snapshot(),
                organizations: empty_limiter_snapshot(),
                invites: empty_limiter_snapshot(),
                runs: empty_limiter_snapshot(),
                repository_reads: empty_limiter_snapshot(),
                checkouts: empty_limiter_snapshot(),
            },
            project: ProjectRateLimiterSnapshot {
                requests: empty_limiter_snapshot(),
                runs: empty_limiter_snapshot(),
            },
            runner: RunnerRateLimiterSnapshot {
                requests: empty_limiter_snapshot(),
            },
            bandwidth: BandwidthSnapshot {
                events: HashMap::new(),
            },
            sign_in_email: empty_limiter_snapshot(),
            sign_in_email_ceiling: empty_limiter_snapshot(),
            fresh_sign_in_email_ceiling: empty_limiter_snapshot(),
            self_hosted_stats_email: empty_limiter_snapshot(),
        };

        let json = serde_json::to_string(&snapshot).unwrap();
        let restored: RateLimitingSnapshot = serde_json::from_str(&json).unwrap();

        let restored_events = &restored.public.requests.minute.events;
        assert_eq!(
            restored_events.get(&ip).unwrap(),
            &vec![(now, 2), (now - 1, 1)]
        );
    }

    #[test]
    fn save_load_round_trip() {
        use crate::context::RateLimiting;

        let limiter = RateLimiting::default();
        let ip: IpAddr = "10.0.0.1".parse().unwrap();
        limiter.public_request(ip).unwrap();

        let dir = tempfile::tempdir().unwrap();
        let db_path = dir.path().join("bencher.db");
        let log = slog::Logger::root(slog::Discard, slog::o!());

        limiter.save(&db_path, &log).unwrap();

        let snapshot_path = db_path.parent().unwrap().join("rate_limiting.json");
        assert!(snapshot_path.exists());

        let limiter2 = RateLimiting::default();
        limiter2.load(&db_path, &log).unwrap();

        assert!(snapshot_path.exists());

        limiter2.save(&db_path, &log).unwrap();
        let json = std::fs::read_to_string(&snapshot_path).unwrap();
        let snap: RateLimitingSnapshot = serde_json::from_str(&json).unwrap();
        assert!(
            snap.public
                .requests
                .minute
                .events
                .contains_key(&IpKey::from(ip))
        );
    }

    #[test]
    fn save_load_expired_entries_filtered() {
        use crate::context::RateLimiting;

        let dir = tempfile::tempdir().unwrap();
        let db_path = dir.path().join("bencher.db");
        let snapshot_path = dir.path().join("rate_limiting.json");
        let log = slog::Logger::root(slog::Discard, slog::o!());

        let now_secs = SystemTime::now()
            .duration_since(SystemTime::UNIX_EPOCH)
            .unwrap()
            .as_secs();
        let old_secs = now_secs - 7200;
        let ip = IpKey::from("10.0.0.1".parse::<IpAddr>().unwrap());

        let snapshot = RateLimitingSnapshot {
            public: PublicRateLimiterSnapshot {
                requests: GenericRateLimiterSnapshot {
                    minute: WindowSnapshot {
                        events: HashMap::from([(
                            ip,
                            vec![(bencher_rate_limiter::epoch_bucket(old_secs, 60), 1)],
                        )]),
                    },
                    hour: WindowSnapshot {
                        events: HashMap::from([(
                            ip,
                            vec![(bencher_rate_limiter::epoch_bucket(old_secs, 3600), 1)],
                        )]),
                    },
                    day: empty_window_snapshot(),
                },
                attempts: empty_limiter_snapshot(),
                runs: empty_limiter_snapshot(),
            },
            user: UserRateLimiterSnapshot {
                requests: empty_limiter_snapshot(),
                session_requests: empty_limiter_snapshot(),
                attempts: empty_limiter_snapshot(),
                credentials: empty_limiter_snapshot(),
                organizations: empty_limiter_snapshot(),
                invites: empty_limiter_snapshot(),
                runs: empty_limiter_snapshot(),
                repository_reads: empty_limiter_snapshot(),
                checkouts: empty_limiter_snapshot(),
            },
            project: ProjectRateLimiterSnapshot {
                requests: empty_limiter_snapshot(),
                runs: empty_limiter_snapshot(),
            },
            runner: RunnerRateLimiterSnapshot {
                requests: empty_limiter_snapshot(),
            },
            bandwidth: BandwidthSnapshot {
                events: HashMap::new(),
            },
            sign_in_email: empty_limiter_snapshot(),
            sign_in_email_ceiling: empty_limiter_snapshot(),
            fresh_sign_in_email_ceiling: empty_limiter_snapshot(),
            self_hosted_stats_email: empty_limiter_snapshot(),
        };
        let json = serde_json::to_string(&snapshot).unwrap();
        std::fs::write(&snapshot_path, json).unwrap();

        let limiter = RateLimiting::default();
        limiter.load(&db_path, &log).unwrap();

        limiter.save(&db_path, &log).unwrap();
        let json = std::fs::read_to_string(&snapshot_path).unwrap();
        let snap: RateLimitingSnapshot = serde_json::from_str(&json).unwrap();
        assert!(snap.public.requests.minute.events.is_empty());
        assert!(snap.public.requests.hour.events.is_empty());
    }

    /// Every window over any limit, indexed in buckets the size of the whole window.
    fn window_sized_limiter_snapshot<K: Eq + Hash + Copy>(
        key: K,
        now_secs: u64,
    ) -> GenericRateLimiterSnapshot<K> {
        let window = |window: std::time::Duration| WindowSnapshot {
            events: HashMap::from([(
                key,
                vec![(
                    bencher_rate_limiter::epoch_bucket(now_secs, window.as_secs()),
                    u32::MAX,
                )],
            )]),
        };
        GenericRateLimiterSnapshot {
            minute: window(bencher_rate_limiter::MINUTE),
            hour: window(bencher_rate_limiter::HOUR),
            day: window(bencher_rate_limiter::DAY),
        }
    }

    #[test]
    #[expect(clippy::too_many_lines, reason = "one snapshot of every limit")]
    fn load_drops_window_sized_buckets() {
        use crate::context::RateLimiting;

        let dir = tempfile::tempdir().unwrap();
        let db_path = dir.path().join("bencher.db");
        let snapshot_path = dir.path().join("rate_limiting.json");
        let log = slog::Logger::root(slog::Discard, slog::o!());

        let now_secs = SystemTime::now()
            .duration_since(SystemTime::UNIX_EPOCH)
            .unwrap()
            .as_secs();
        let ip: IpAddr = "10.0.0.1".parse().unwrap();
        let user = UserUuid::from(uuid::Uuid::nil());
        let project = ProjectUuid::from(uuid::Uuid::nil());
        let runner = RunnerUuid::from(uuid::Uuid::nil());
        let organization = OrganizationUuid::from(uuid::Uuid::nil());
        let address: bencher_json::Email = "ada@example.com".parse().unwrap();
        let email = EmailKey::from(&address);
        let session = SessionUuid::from(uuid::Uuid::nil());

        let snapshot = RateLimitingSnapshot {
            public: PublicRateLimiterSnapshot {
                requests: window_sized_limiter_snapshot(IpKey::from(ip), now_secs),
                attempts: window_sized_limiter_snapshot(IpKey::from(ip), now_secs),
                runs: window_sized_limiter_snapshot(IpKey::from(ip), now_secs),
            },
            user: UserRateLimiterSnapshot {
                requests: window_sized_limiter_snapshot(user, now_secs),
                session_requests: window_sized_limiter_snapshot(user, now_secs),
                attempts: window_sized_limiter_snapshot(user, now_secs),
                credentials: window_sized_limiter_snapshot(user, now_secs),
                organizations: window_sized_limiter_snapshot(user, now_secs),
                invites: window_sized_limiter_snapshot(user, now_secs),
                runs: window_sized_limiter_snapshot(user, now_secs),
                repository_reads: window_sized_limiter_snapshot(user, now_secs),
                checkouts: window_sized_limiter_snapshot(user, now_secs),
            },
            project: ProjectRateLimiterSnapshot {
                requests: window_sized_limiter_snapshot(project, now_secs),
                runs: window_sized_limiter_snapshot(project, now_secs),
            },
            runner: RunnerRateLimiterSnapshot {
                requests: window_sized_limiter_snapshot(runner, now_secs),
            },
            bandwidth: BandwidthSnapshot {
                events: HashMap::from([(
                    organization,
                    vec![(
                        bencher_rate_limiter::epoch_bucket(
                            now_secs,
                            bencher_rate_limiter::DAY.as_secs(),
                        ),
                        u64::MAX,
                    )],
                )]),
            },
            sign_in_email: window_sized_limiter_snapshot(
                EmailRequesterKey::new(email, Some(ip)),
                now_secs,
            ),
            sign_in_email_ceiling: window_sized_limiter_snapshot(email, now_secs),
            fresh_sign_in_email_ceiling: window_sized_limiter_snapshot(session, now_secs),
            self_hosted_stats_email: window_sized_limiter_snapshot(
                SelfHostedStats::Every,
                now_secs,
            ),
        };
        std::fs::write(&snapshot_path, serde_json::to_string(&snapshot).unwrap()).unwrap();

        let limiter = RateLimiting::default();
        limiter.load(&db_path, &log).unwrap();

        limiter.save(&db_path, &log).unwrap();
        let empty = RateLimitingSnapshot {
            public: PublicRateLimiterSnapshot {
                requests: empty_limiter_snapshot(),
                attempts: empty_limiter_snapshot(),
                runs: empty_limiter_snapshot(),
            },
            user: UserRateLimiterSnapshot {
                requests: empty_limiter_snapshot(),
                session_requests: empty_limiter_snapshot(),
                attempts: empty_limiter_snapshot(),
                credentials: empty_limiter_snapshot(),
                organizations: empty_limiter_snapshot(),
                invites: empty_limiter_snapshot(),
                runs: empty_limiter_snapshot(),
                repository_reads: empty_limiter_snapshot(),
                checkouts: empty_limiter_snapshot(),
            },
            project: ProjectRateLimiterSnapshot {
                requests: empty_limiter_snapshot(),
                runs: empty_limiter_snapshot(),
            },
            runner: RunnerRateLimiterSnapshot {
                requests: empty_limiter_snapshot(),
            },
            bandwidth: BandwidthSnapshot {
                events: HashMap::new(),
            },
            sign_in_email: empty_limiter_snapshot(),
            sign_in_email_ceiling: empty_limiter_snapshot(),
            fresh_sign_in_email_ceiling: empty_limiter_snapshot(),
            self_hosted_stats_email: empty_limiter_snapshot(),
        };
        let saved: serde_json::Value =
            serde_json::from_str(&std::fs::read_to_string(&snapshot_path).unwrap()).unwrap();
        assert_eq!(saved, serde_json::to_value(&empty).unwrap());

        limiter.public_request(ip).unwrap();
        limiter.public_auth_attempt(ip).unwrap();
        limiter.unclaimed_run(ip).unwrap();
        limiter.user_request(user).unwrap();
        limiter.session_request(user).unwrap();
        limiter.auth_attempt(user).unwrap();
        limiter.create_credential(user).unwrap();
        limiter.create_organization(user).unwrap();
        limiter.user_invite(user).unwrap();
        limiter.claimed_run(user).unwrap();
        limiter.repository_read(user).unwrap();
        limiter.setup_checkout(user).unwrap();
        limiter.project_request(project).unwrap();
        limiter.project_run(project).unwrap();
        limiter.runner_request(runner).unwrap();
        let _held = limiter
            .sign_in_email(&address, Some(ip), SignInEmailCeiling::Address)
            .unwrap();
        let _fresh = limiter
            .sign_in_email(&address, None, SignInEmailCeiling::Session(session))
            .unwrap();
        assert!(limiter.self_hosted_stats_email());
    }

    // A restart keeps what every limit has counted.
    // Kills a limit that the snapshot leaves out, or that a restart starts over.
    #[test]
    fn every_limit_survives_a_restart() {
        use crate::context::RateLimiting;

        let dir = tempfile::tempdir().unwrap();
        let db_path = dir.path().join("bencher.db");
        let log = slog::Logger::root(slog::Discard, slog::o!());
        let ip: IpAddr = "10.0.0.1".parse().unwrap();
        let user = UserUuid::new();
        let project = ProjectUuid::new();
        let address: bencher_json::Email = "ada@example.com".parse().unwrap();

        let limiter = RateLimiting::default();
        limiter.public_request(ip).unwrap();
        limiter.public_auth_attempt(ip).unwrap();
        limiter.unclaimed_run(ip).unwrap();
        limiter.user_request(user).unwrap();
        limiter.session_request(user).unwrap();
        limiter.auth_attempt(user).unwrap();
        limiter.create_credential(user).unwrap();
        limiter.create_organization(user).unwrap();
        limiter.user_invite(user).unwrap();
        limiter.claimed_run(user).unwrap();
        limiter.repository_read(user).unwrap();
        limiter.setup_checkout(user).unwrap();
        limiter.project_request(project).unwrap();
        limiter.project_run(project).unwrap();
        limiter.runner_request(RunnerUuid::new()).unwrap();
        limiter.record_oci_bandwidth(OrganizationUuid::new(), 1);
        for (requester, ceiling) in [
            (Some(ip), SignInEmailCeiling::Address),
            (None, SignInEmailCeiling::Session(SessionUuid::new())),
        ] {
            let _held = limiter.sign_in_email(&address, requester, ceiling).unwrap();
        }
        assert!(limiter.self_hosted_stats_email());
        let counted = serde_json::to_value(limiter.snapshot()).unwrap();
        // A limit that this test does not reach has no events.
        assert!(!counted.to_string().contains(r#""events":{}"#), "{counted}");
        limiter.save(&db_path, &log).unwrap();

        let restored = RateLimiting::default();
        restored.load(&db_path, &log).unwrap();
        assert_eq!(serde_json::to_value(restored.snapshot()).unwrap(), counted);
    }

    // The snapshot keeps an address at its cap, keyed so that the file holds no address.
    #[test]
    fn email_cap_survives_a_restart_without_the_address() {
        use crate::context::RateLimiting;

        let dir = tempfile::tempdir().unwrap();
        let db_path = dir.path().join("bencher.db");
        let log = slog::Logger::root(slog::Discard, slog::o!());
        let address: bencher_json::Email = "ada.lovelace@example.com".parse().unwrap();

        let limiter = RateLimiting::default();
        let send = |limiter: &RateLimiting, address: &bencher_json::Email| {
            limiter.sign_in_email(address, None, SignInEmailCeiling::Address)
        };
        let _first = send(&limiter, &address).unwrap();
        let _second = send(&limiter, &address).unwrap();
        send(&limiter, &address).unwrap_err();
        limiter.save(&db_path, &log).unwrap();

        let json = std::fs::read_to_string(dir.path().join("rate_limiting.json")).unwrap();
        assert!(!json.contains("ada.lovelace"), "{json}");
        assert!(!json.contains("example.com"), "{json}");
        let snapshot: serde_json::Value = serde_json::from_str(&json).unwrap();
        let sha256 = {
            use sha2::Digest as _;
            hex::encode(sha2::Sha256::digest(b"ada.lovelace@example.com"))
        };
        for limit in ["sign_in_email", "sign_in_email_ceiling"] {
            let keys = snapshot[limit]["day"]["events"]
                .as_object()
                .unwrap()
                .keys()
                .cloned()
                .collect::<Vec<_>>();
            assert_eq!(keys, std::slice::from_ref(&sha256), "{limit}");
        }

        let restored = RateLimiting::default();
        restored.load(&db_path, &log).unwrap();
        send(&restored, &address).unwrap_err();
        let other: bencher_json::Email = "grace@example.com".parse().unwrap();
        let _other = send(&restored, &other).unwrap();
    }

    // The snapshot keeps a session at its ceiling on fresh sign-in emails, and no other session.
    #[test]
    fn session_ceiling_survives_a_restart() {
        use crate::context::RateLimiting;

        let dir = tempfile::tempdir().unwrap();
        let db_path = dir.path().join("bencher.db");
        let log = slog::Logger::root(slog::Discard, slog::o!());
        let address: bencher_json::Email = "ada@example.com".parse().unwrap();
        let session = SignInEmailCeiling::Session(SessionUuid::new());

        let limiter = RateLimiting::default();
        for n in 1..=12 {
            for _ in 0..2 {
                let requester = IpAddr::from([10, 0, 0, n]);
                let _held = limiter
                    .sign_in_email(&address, Some(requester), session)
                    .unwrap();
            }
        }
        let requester = IpAddr::from([10, 0, 0, 13]);
        limiter
            .sign_in_email(&address, Some(requester), session)
            .unwrap_err();
        limiter.save(&db_path, &log).unwrap();

        let restored = RateLimiting::default();
        restored.load(&db_path, &log).unwrap();
        restored
            .sign_in_email(&address, Some(requester), session)
            .unwrap_err();
        let other = SignInEmailCeiling::Session(SessionUuid::new());
        let _other = restored
            .sign_in_email(&address, Some(requester), other)
            .unwrap();
    }

    // Fails if a restart gives the emails of self-hosted stats a new day, or if a server with no
    // limits holds them to one.
    #[test]
    fn self_hosted_stats_emails_survive_a_restart() {
        use crate::context::{RateLimiting, rate_limiting::SELF_HOSTED_STATS_EMAILS_PER_DAY};

        let dir = tempfile::tempdir().unwrap();
        let db_path = dir.path().join("bencher.db");
        let log = slog::Logger::root(slog::Discard, slog::o!());
        let tries = SELF_HOSTED_STATS_EMAILS_PER_DAY + 1;
        let sent = |limiter: &RateLimiting| {
            (0..tries)
                .filter(|_| limiter.self_hosted_stats_email())
                .count()
        };

        let limiter = RateLimiting::default();
        assert_eq!(sent(&limiter), SELF_HOSTED_STATS_EMAILS_PER_DAY);
        limiter.save(&db_path, &log).unwrap();

        let restored = RateLimiting::default();
        restored.load(&db_path, &log).unwrap();
        assert_eq!(sent(&restored), 0);

        assert_eq!(sent(&RateLimiting::max()), tries);
    }

    /// A limit that no setting changes: its name in the snapshot, what counts 1 more, and how many
    /// it takes in a minute, an hour, and a day.
    type FixedLimit = (
        &'static str,
        fn(&crate::context::RateLimiting, UserUuid) -> Result<(), dropshot::HttpError>,
        [u32; 3],
    );

    const FIXED_LIMITS: [FixedLimit; 2] = [
        (
            "repository_reads",
            crate::context::RateLimiting::repository_read,
            [16, 32, 128],
        ),
        (
            "checkouts",
            crate::context::RateLimiting::setup_checkout,
            [8, 16, 32],
        ),
    ];

    // Kills a limit of an hour or of a day that is another one, or that a restart forgets: 1 person
    // could then use up what GitHub lets the whole server read, or make every press at a checkout
    // slower.
    #[test]
    fn a_fixed_limit_of_an_hour_and_a_day_survives_a_restart() {
        use crate::context::RateLimiting;

        let log = slog::Logger::root(slog::Discard, slog::o!());
        let user = UserUuid::from(uuid::Uuid::nil());
        let now_secs = SystemTime::now()
            .duration_since(SystemTime::UNIX_EPOCH)
            .unwrap()
            .as_secs();
        for (name, count, [_, hour, day]) in FIXED_LIMITS {
            for (window, bucket_secs, age_secs, limit) in [
                ("hour", 5 * 60, 2 * 60, hour),
                ("day", 2 * 60 * 60, 2 * 60 * 60, day),
            ] {
                let dir = tempfile::tempdir().unwrap();
                let db_path = dir.path().join("bencher.db");
                let snapshot_path = dir.path().join("rate_limiting.json");
                RateLimiting::default().save(&db_path, &log).unwrap();
                let saved = std::fs::read_to_string(&snapshot_path).unwrap();
                let mut json: serde_json::Value = serde_json::from_str(&saved).unwrap();
                let bucket = bencher_rate_limiter::epoch_bucket(now_secs - age_secs, bucket_secs);
                json["user"][name][window]["events"][user.to_string()] =
                    serde_json::json!([[bucket, limit - 1]]);
                std::fs::write(&snapshot_path, json.to_string()).unwrap();

                let restored = RateLimiting::default();
                restored.load(&db_path, &log).unwrap();
                let case = format!("{name} of a {window}");
                count(&restored, user).expect(&case);
                count(&restored, user).expect_err(&case);
            }
        }
    }

    // Kills a refusal that counts: a person who tries again would use up the hour and the day with
    // nothing done.
    #[test]
    fn a_refusal_of_a_fixed_limit_uses_up_nothing() {
        use crate::context::RateLimiting;

        let limiter = RateLimiting::default();
        let user = UserUuid::from(uuid::Uuid::nil());
        for (name, count, [minute, ..]) in FIXED_LIMITS {
            for _ in 0..minute {
                count(&limiter, user).expect(name);
            }
            for _ in 0..100 {
                count(&limiter, user).expect_err(name);
            }
        }

        let UserRateLimiterSnapshot {
            repository_reads,
            checkouts,
            ..
        } = limiter.user.snapshot();
        for (snapshot, (name, _, [counted, ..])) in
            [repository_reads, checkouts].into_iter().zip(FIXED_LIMITS)
        {
            let GenericRateLimiterSnapshot { minute, hour, day } = snapshot;
            for window in [minute, hour, day] {
                let events = &window.events[&user];
                let sum = events.iter().map(|(_, count)| count).sum::<u32>();
                assert_eq!(sum, counted, "{name}");
            }
        }
    }

    // A snapshot saved before any 1 of the newer limits existed still loads, and so does one from
    // before all of them.
    #[test]
    fn load_a_snapshot_without_the_newer_limits() {
        use crate::context::RateLimiting;

        let dir = tempfile::tempdir().unwrap();
        let db_path = dir.path().join("bencher.db");
        let log = slog::Logger::root(slog::Discard, slog::o!());
        let ip: IpAddr = "10.0.0.1".parse().unwrap();

        let limiter = RateLimiting::default();
        limiter.public_request(ip).unwrap();
        limiter.save(&db_path, &log).unwrap();
        let snapshot_path = dir.path().join("rate_limiting.json");
        let saved: serde_json::Value =
            serde_json::from_str(&std::fs::read_to_string(&snapshot_path).unwrap()).unwrap();
        // Each with the JSON pointer of what holds it.
        let newer = [
            ("", "sign_in_email"),
            ("", "sign_in_email_ceiling"),
            ("", "fresh_sign_in_email_ceiling"),
            ("", "self_hosted_stats_email"),
            ("/user", "session_requests"),
            ("/user", "repository_reads"),
            ("/user", "checkouts"),
        ];
        for missing in newer.chunks(1).chain([newer.as_slice()]) {
            let mut json = saved.clone();
            for (holder, limit) in missing {
                let holder = json.pointer_mut(holder).unwrap();
                holder.as_object_mut().unwrap().remove(*limit).unwrap();
            }
            std::fs::write(&snapshot_path, json.to_string()).unwrap();

            let restored = RateLimiting::default();
            restored.load(&db_path, &log).unwrap();
            assert!(
                restored
                    .snapshot()
                    .public
                    .requests
                    .minute
                    .events
                    .contains_key(&IpKey::from(ip)),
                "{missing:?}"
            );
        }
    }

    #[test]
    fn load_missing_file() {
        use crate::context::RateLimiting;

        let dir = tempfile::tempdir().unwrap();
        let db_path = dir.path().join("bencher.db");
        let log = slog::Logger::root(slog::Discard, slog::o!());

        let limiter = RateLimiting::default();
        limiter.load(&db_path, &log).unwrap();
    }

    #[test]
    fn load_corrupt_file() {
        use crate::context::RateLimiting;

        let dir = tempfile::tempdir().unwrap();
        let db_path = dir.path().join("bencher.db");
        let snapshot_path = dir.path().join("rate_limiting.json");
        std::fs::write(&snapshot_path, "not valid json").unwrap();

        let log = slog::Logger::root(slog::Discard, slog::o!());
        let limiter = RateLimiting::default();
        limiter.load(&db_path, &log).unwrap_err();
        assert!(snapshot_path.exists());
    }

    #[test]
    fn bandwidth_snapshot_round_trip() {
        use crate::context::RateLimiting;

        let limiter = RateLimiting::default();
        let org_uuid = OrganizationUuid::from(uuid::Uuid::nil());
        limiter.record_oci_bandwidth(org_uuid, 1024);
        limiter.record_oci_bandwidth(org_uuid, 2048);

        let dir = tempfile::tempdir().unwrap();
        let db_path = dir.path().join("bencher.db");
        let log = slog::Logger::root(slog::Discard, slog::o!());

        limiter.save(&db_path, &log).unwrap();

        let snapshot_path = dir.path().join("rate_limiting.json");
        let json = std::fs::read_to_string(&snapshot_path).unwrap();
        let snap: RateLimitingSnapshot = serde_json::from_str(&json).unwrap();

        let entries = snap
            .bandwidth
            .events
            .get(&org_uuid)
            .expect("org_uuid present");
        assert_eq!(entries.len(), 1);
        assert_eq!(entries.first().expect("first entry").1, 3072);

        let limiter2 = RateLimiting::default();
        limiter2.load(&db_path, &log).unwrap();

        limiter2.save(&db_path, &log).unwrap();
        let json = std::fs::read_to_string(&snapshot_path).unwrap();
        let snap: RateLimitingSnapshot = serde_json::from_str(&json).unwrap();
        let entries = snap
            .bandwidth
            .events
            .get(&org_uuid)
            .expect("org_uuid present");
        assert_eq!(entries.len(), 1);
    }

    #[test]
    fn load_legacy_format_errs() {
        use crate::context::RateLimiting;

        let dir = tempfile::tempdir().unwrap();
        let db_path = dir.path().join("bencher.db");
        let snapshot_path = dir.path().join("rate_limiting.json");

        // Regression for the production failure: a snapshot written by the pre-bucketing format stored
        // raw second timestamps in a flat array, but the current code expects `Vec<(EpochBucket, u32)>`
        // (arrays of `[bucket, count]`). Deserializing `[1778809249, 1]` as a list of tuples yields:
        // "invalid type: integer `1778809249`, expected a tuple of size 2".
        let legacy = r#"{"public":{"requests":{"minute":{"events":{"1.2.3.4":[1778809249,1]}}}}}"#;
        std::fs::write(&snapshot_path, legacy).unwrap();

        let log = slog::Logger::root(slog::Discard, slog::o!());
        let limiter = RateLimiting::default();
        let err = limiter.load(&db_path, &log).unwrap_err();

        assert!(matches!(
            err,
            super::super::RateLimitingPersistError::Deserialize(_)
        ));
        // The bad file is left in place; the next successful save overwrites it.
        assert!(snapshot_path.exists());
    }
}
