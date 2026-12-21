//! Sending one push to one device over HTTP/2, and reading APNs's answer.

use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

use laravel::http::client::{self, Client, reqwest};
use serde::{Deserialize, Serialize};

use crate::transports::provider_token::ProviderToken;
use crate::{ApnsConfig, Environment, Error};

/// The application's connection to APNs: its own HTTP/2 client, so connections are never shared
/// between applications' runtimes, and its provider token. A container singleton, built at
/// startup, so a key that can't sign stops the application there.
#[derive(Debug)]
pub(crate) struct ApnsTransport {
    client: Client,
    /// The provider token, or the variable to set before a push can go.
    token: Result<ProviderToken, &'static str>,
    bundle_id: Option<String>,
    pub(crate) fakes: Fakes,
}

/// How many `testing::apns()` fakes answer for an application now. While one does, a push needs
/// no settings: Apple never sees it. The provider puts it in the application's configuration,
/// where the fake, which can't wait for the container, finds it.
#[derive(Debug, Clone, Default)]
pub(crate) struct Fakes(pub(crate) Arc<AtomicUsize>);

/// One device a push goes to. `RetryPush` stores it, with the token encrypted.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct Device {
    /// The device token, in hex.
    #[serde(with = "sealed")]
    pub(crate) token: String,
    pub(crate) environment: Environment,
    /// The bundle ID the device registered for, when it isn't `APNS_BUNDLE_ID`.
    pub(crate) topic: Option<String>,
}

/// A push as APNs takes it: its headers, and its payload as JSON. `ApnsMessage` builds it, and
/// `RetryPush` stores it, with the payload encrypted.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct Push {
    /// `apns-push-type`: `alert` or `background`.
    pub(crate) push_type: String,
    /// `apns-priority`: 10, 5 or 1.
    pub(crate) priority: Option<u8>,
    /// `apns-expiration`, in Unix seconds.
    pub(crate) expiration: Option<i64>,
    /// `apns-collapse-id`.
    pub(crate) collapse_id: Option<String>,
    /// `apns-topic`, instead of the device's or `APNS_BUNDLE_ID`.
    pub(crate) topic: Option<String>,
    /// The JSON payload, `aps` and the custom keys.
    #[serde(with = "sealed")]
    pub(crate) payload: String,
}

impl Push {
    /// The push's own headers, by Apple's names: all but `apns-topic`, which the device may give.
    pub(crate) fn headers(&self) -> impl Iterator<Item = (&'static str, String)> {
        [
            ("apns-push-type", Some(self.push_type.clone())),
            (
                "apns-priority",
                self.priority.map(|priority| priority.to_string()),
            ),
            ("apns-expiration", self.expiration.map(|at| at.to_string())),
            ("apns-collapse-id", self.collapse_id.clone()),
        ]
        .into_iter()
        .filter_map(|(name, value)| Some((name, value?)))
    }
}

/// A field encrypted with `APP_KEY` where it's stored: the queue keeps a retry's push until it's
/// sent, and `failed_jobs` keeps it after, and its text and token are the user's.
mod sealed {
    use serde::{Deserialize, Deserializer, Serializer, de, ser};

    pub(super) fn serialize<S: Serializer>(value: &str, serializer: S) -> Result<S::Ok, S::Error> {
        let sealed = laravel::crypt::encrypt_string(value).map_err(ser::Error::custom)?;
        serializer.serialize_str(&sealed)
    }

    pub(super) fn deserialize<'de, D: Deserializer<'de>>(
        deserializer: D,
    ) -> Result<String, D::Error> {
        laravel::crypt::decrypt_string(&String::deserialize(deserializer)?)
            .map_err(de::Error::custom)
    }
}

/// What became of a push to one device.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Outcome {
    /// APNs accepted it.
    Sent { apns_id: Option<String> },
    /// The token is dead: 410 `Unregistered` or `ExpiredToken`, or 400 `BadDeviceToken`. `since` is
    /// when APNs last found it dead, in Unix milliseconds, which it gives with a 410.
    Dead {
        reason: String,
        apns_id: Option<String>,
        since: Option<i64>,
    },
    /// Worth sending again later: a 429, a 5xx, or no answer. `status` is `None` without an answer.
    Retry { status: Option<u16>, reason: String },
    /// APNs refused it, and sending again can't change that: an [`Error::Refused`].
    Refused(Error),
}

/// APNs's error body, `{"reason": "..", "timestamp": ..}`.
#[derive(Deserialize)]
struct Answer {
    reason: Option<String>,
    timestamp: Option<i64>,
}

impl ApnsTransport {
    /// The transport for `config`, reading the key from the application's base path.
    pub(crate) fn new(config: &ApnsConfig, base_path: &std::path::Path) -> Result<Self, Error> {
        let token = match (&config.key_id, &config.team_id, config.key(base_path)?) {
            (Some(key_id), Some(team_id), Some(pem)) => {
                Ok(ProviderToken::new(key_id.clone(), team_id.clone(), &pem)?)
            }
            (key_id, team_id, pem) => {
                // A key without its IDs is still checked, so it fails at startup, not at a push.
                if let Some(pem) = pem {
                    ProviderToken::new(String::new(), String::new(), &pem)?;
                }
                Err(match (key_id, team_id) {
                    (None, _) => "APNS_KEY_ID",
                    (_, None) => "APNS_TEAM_ID",
                    _ => "APNS_PRIVATE_KEY",
                })
            }
        };
        // APNs speaks HTTP/2 only, so a proxy or server that answers in HTTP/1.1 fails at once.
        // The provider's API follows no redirect, so the token goes to Apple only, and the
        // transport never retries: the queue's tries are the only ones.
        let client = Client::new().configure_transport(|transport| {
            transport
                .http2_prior_knowledge()
                .redirect(reqwest::redirect::Policy::none())
                .retry(reqwest::retry::never())
        });

        Ok(Self {
            client,
            token,
            bundle_id: config.bundle_id.clone(),
            fakes: Fakes::default(),
        })
    }

    /// Send `push` to `device`, once, or twice when APNs answers that the provider token
    /// expired.
    ///
    /// # Errors
    ///
    /// Returns [`Error::NotConfigured`] when a setting is missing, unless a `testing::apns()` fake
    /// answers, [`Error::InvalidDeviceToken`] for a token that isn't hex, and the HTTP client's
    /// error for a request it can't build. Everything APNs answers, and no answer at all, is an
    /// [`Outcome`].
    pub(crate) async fn send(&self, device: &Device, push: &Push) -> laravel::Result<Outcome> {
        let faked = self.fakes.0.load(Ordering::Acquire) > 0;
        let signer = match &self.token {
            Ok(signer) => Some(signer),
            Err(_) if faked => None,
            Err(variable) => return Err(Error::NotConfigured { variable }.into()),
        };
        if !is_device_token(&device.token) {
            return Err(Error::InvalidDeviceToken {
                token: device.token.clone(),
            }
            .into());
        }
        let topic = push
            .topic
            .as_ref()
            .or(device.topic.as_ref())
            .or(self.bundle_id.as_ref());
        if topic.is_none() && !faked {
            return Err(Error::NotConfigured {
                variable: "APNS_BUNDLE_ID",
            }
            .into());
        }

        let mut renewed = false;
        loop {
            let token = match signer {
                Some(signer) => signer.get().await?,
                None => "unsigned, for the fake APNs".to_owned(),
            };
            let mut pending = self
                .client
                .post(format!(
                    "{}/3/device/{}",
                    origin(device.environment),
                    device.token
                ))
                // The path holds the device token, which logs and traces leave out.
                .redact_url()
                .header("authorization", format!("bearer {token}"));
            if let Some(topic) = topic {
                pending = pending.header("apns-topic", topic);
            }
            for (name, value) in push.headers() {
                pending = pending.header(name, value);
            }
            let response = match pending.body(push.payload.clone(), "application/json").await {
                Ok(response) => response,
                Err(client::Error::Connection(error)) => {
                    return Ok(Outcome::Retry {
                        status: None,
                        reason: error.to_string(),
                    });
                }
                Err(error) => return Err(error.into()),
            };

            let outcome = outcome(&response);
            if !renewed
                && matches!(&outcome, Outcome::Refused(Error::Refused { reason, .. }) if reason == "ExpiredProviderToken")
            {
                if let Some(signer) = signer {
                    signer.forget(&token).await;
                }
                renewed = true;
                continue;
            }

            return Ok(outcome);
        }
    }
}

/// The APNs origin for `environment`.
const fn origin(environment: Environment) -> &'static str {
    match environment {
        Environment::Production => "https://api.push.apple.com",
        Environment::Sandbox => "https://api.sandbox.push.apple.com",
    }
}

/// What APNs's answer means for the push.
fn outcome(response: &client::Response) -> Outcome {
    let status = response.status().as_u16();
    let apns_id = response.header("apns-id").map(str::to_owned);
    if response.successful() {
        return Outcome::Sent { apns_id };
    }

    let answer: Option<Answer> = serde_json::from_str(&response.text()).ok();
    let since = answer.as_ref().and_then(|answer| answer.timestamp);
    let reason = answer
        .and_then(|answer| answer.reason)
        .unwrap_or_else(|| format!("HTTP {status}"));
    match status {
        410 => Outcome::Dead {
            reason,
            apns_id,
            since,
        },
        400 if reason == "BadDeviceToken" => Outcome::Dead {
            reason,
            apns_id,
            since: None,
        },
        429 | 500.. => Outcome::Retry {
            status: Some(status),
            reason,
        },
        _ => Outcome::Refused(Error::Refused {
            status,
            reason,
            apns_id,
        }),
    }
}

/// Whether `token` is a device token as iOS gives it: hex, and no longer than `push_devices` keeps.
pub(crate) fn is_device_token(token: &str) -> bool {
    (1..=200).contains(&token.len()) && token.bytes().all(|byte| byte.is_ascii_hexdigit())
}

#[cfg(test)]
mod tests {
    use laravel::config::Env;
    use laravel::testing::prelude::*;
    use serde_json::json;

    use super::*;
    use crate::common::key;

    const TOKEN: &str = "6d2c1bb3a3e0f2f8d1c8a3b1f0e4c9b2a7d6e5f4c3b2a1908f7e6d5c4b3a2918";

    fn transport(pem: &str) -> ApnsTransport {
        let config = ApnsConfig::from_env(&Env::from_iter([
            ("APNS_KEY_ID", "ABC123DEFG"),
            ("APNS_TEAM_ID", "DEF123GHIJ"),
            ("APNS_BUNDLE_ID", "com.example.family"),
            ("APNS_PRIVATE_KEY", pem),
        ]));
        ApnsTransport::new(&config, std::path::Path::new(".")).unwrap()
    }

    fn device() -> Device {
        Device {
            token: TOKEN.into(),
            environment: Environment::Production,
            topic: None,
        }
    }

    fn push() -> Push {
        Push {
            push_type: "alert".into(),
            priority: Some(10),
            expiration: Some(1_766_275_200),
            collapse_id: Some("list-42".into()),
            topic: None,
            payload: json!({ "aps": { "alert": { "title": "Buy milk" } } }).to_string(),
        }
    }

    fn app() -> Application {
        Application::configure()
            .for_testing(env!("CARGO_MANIFEST_DIR"))
            .create()
    }

    fn refused(reason: &str, status: u16) -> client::FakeResponse {
        client::response()
            .status(status)
            .header("apns-id", "E1F1D6B4-0B4C-4C6F-8F43-1A2B3C4D5E6F")
            .json(json!({ "reason": reason }))
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn a_push_is_the_request_apple_documents() {
        let (pem, _) = key();
        app()
            .scope(async || {
                let apns = client::fake()
                    .with(
                        "https://api.push.apple.com/*",
                        client::response()
                            .header("apns-id", "7D9A84EC-3BEF-9BEB-BBCE-A27D631072F4"),
                    )
                    .prevent_stray_requests();

                let outcome = transport(&pem).send(&device(), &push()).await.unwrap();

                assert_eq!(
                    outcome,
                    Outcome::Sent {
                        apns_id: Some("7D9A84EC-3BEF-9BEB-BBCE-A27D631072F4".into())
                    }
                );
                let sent = apns.sent();
                let [request] = sent.as_slice() else {
                    panic!("one request, not {}", sent.len());
                };
                assert_eq!(request.method().as_str(), "POST");
                assert_eq!(
                    request.url(),
                    format!("https://api.push.apple.com/3/device/{TOKEN}")
                );
                assert!(
                    request
                        .header("authorization")
                        .is_some_and(|value| value.starts_with("bearer ey"))
                );
                for (name, value) in [
                    ("apns-topic", "com.example.family"),
                    ("apns-push-type", "alert"),
                    ("apns-priority", "10"),
                    ("apns-expiration", "1766275200"),
                    ("apns-collapse-id", "list-42"),
                    ("content-type", "application/json"),
                ] {
                    assert_eq!(request.header(name), Some(value), "{name}");
                }
                assert_eq!(
                    request.json::<serde_json::Value>().unwrap(),
                    json!({ "aps": { "alert": { "title": "Buy milk" } } })
                );
            })
            .await;
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn sandbox_devices_go_to_the_sandbox_with_their_own_topic() {
        let (pem, _) = key();
        app()
            .scope(async || {
                let apns = client::fake()
                    .with("https://api.sandbox.push.apple.com/*", client::response())
                    .prevent_stray_requests();
                let widget = Device {
                    environment: Environment::Sandbox,
                    topic: Some("com.example.family.widget".into()),
                    ..device()
                };

                transport(&pem).send(&widget, &push()).await.unwrap();
                let override_topic = Push {
                    topic: Some("com.example.family.watchkitapp".into()),
                    ..push()
                };
                transport(&pem)
                    .send(&widget, &override_topic)
                    .await
                    .unwrap();

                let topics: Vec<_> = apns
                    .sent()
                    .iter()
                    .map(|request| request.header("apns-topic").unwrap().to_owned())
                    .collect();
                assert_eq!(
                    topics,
                    [
                        "com.example.family.widget",
                        "com.example.family.watchkitapp"
                    ]
                );
            })
            .await;
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn each_answer_becomes_what_the_channel_does_next() {
        let (pem, _) = key();
        let apns_id = Some("E1F1D6B4-0B4C-4C6F-8F43-1A2B3C4D5E6F".to_owned());
        let cases = [
            (
                client::response()
                    .status(410)
                    .header("apns-id", "E1F1D6B4-0B4C-4C6F-8F43-1A2B3C4D5E6F")
                    .json(json!({ "reason": "Unregistered", "timestamp": 1_766_275_200_000_i64 })),
                Outcome::Dead {
                    reason: "Unregistered".into(),
                    apns_id: apns_id.clone(),
                    since: Some(1_766_275_200_000),
                },
            ),
            (
                refused("BadDeviceToken", 400),
                Outcome::Dead {
                    reason: "BadDeviceToken".into(),
                    apns_id: apns_id.clone(),
                    since: None,
                },
            ),
            (
                refused("TooManyRequests", 429),
                Outcome::Retry {
                    status: Some(429),
                    reason: "TooManyRequests".into(),
                },
            ),
            (
                refused("ServiceUnavailable", 503),
                Outcome::Retry {
                    status: Some(503),
                    reason: "ServiceUnavailable".into(),
                },
            ),
            (
                client::response().status(500),
                Outcome::Retry {
                    status: Some(500),
                    reason: "HTTP 500".into(),
                },
            ),
            (
                refused("BadTopic", 400),
                Outcome::Refused(Error::Refused {
                    status: 400,
                    reason: "BadTopic".into(),
                    apns_id: apns_id.clone(),
                }),
            ),
            (
                refused("InvalidProviderToken", 403),
                Outcome::Refused(Error::Refused {
                    status: 403,
                    reason: "InvalidProviderToken".into(),
                    apns_id,
                }),
            ),
        ];

        for (answer, expected) in cases {
            app()
                .scope(async || {
                    let _apns = client::fake().with("*", answer).prevent_stray_requests();

                    let outcome = transport(&pem).send(&device(), &push()).await.unwrap();

                    assert_eq!(outcome, expected);
                })
                .await;
        }
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn no_answer_is_tried_again_later() {
        let (pem, _) = key();
        app()
            .scope(async || {
                let _apns = client::fake()
                    .with("*", client::failed_connection())
                    .prevent_stray_requests();

                let outcome = transport(&pem).send(&device(), &push()).await.unwrap();

                assert!(
                    matches!(outcome, Outcome::Retry { status: None, .. }),
                    "{outcome:?}"
                );
            })
            .await;
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn an_expired_provider_token_is_replaced_and_the_push_sent_again_once() {
        let (pem, _) = key();
        let app = app();
        let transport = transport(&pem);
        let first = app
            .scope(async || {
                let apns = client::fake()
                    .with(
                        "*",
                        client::sequence()
                            .push(refused("ExpiredProviderToken", 403))
                            .push(client::response()),
                    )
                    .prevent_stray_requests();

                let outcome = transport.send(&device(), &push()).await.unwrap();

                assert!(matches!(outcome, Outcome::Sent { .. }), "{outcome:?}");
                let tokens: Vec<String> = apns
                    .sent()
                    .iter()
                    .map(|request| request.header("authorization").unwrap().to_owned())
                    .collect();
                assert_eq!(tokens.len(), 2);
                assert_ne!(tokens[0], tokens[1], "a new token for the second try");
                tokens[1].clone()
            })
            .await;

        // A token that expires again isn't renewed in a loop.
        app.scope(async || {
            let apns = client::fake()
                .with("*", refused("ExpiredProviderToken", 403))
                .prevent_stray_requests();

            let outcome = transport.send(&device(), &push()).await.unwrap();

            assert!(
                matches!(&outcome, Outcome::Refused(Error::Refused { reason, .. }) if reason == "ExpiredProviderToken"),
                "{outcome:?}"
            );
            assert_eq!(apns.sent().len(), 2);
            assert_eq!(apns.sent()[0].header("authorization"), Some(first.as_str()));
        })
        .await;
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn a_missing_setting_is_named_before_anything_is_sent() {
        let (pem, _) = key();
        app()
            .scope(async || {
                let apns = client::fake().prevent_stray_requests();

                for (variable, config) in [
                    (
                        "APNS_KEY_ID",
                        vec![("APNS_TEAM_ID", "T"), ("APNS_BUNDLE_ID", "B")],
                    ),
                    (
                        "APNS_TEAM_ID",
                        vec![("APNS_KEY_ID", "K"), ("APNS_BUNDLE_ID", "B")],
                    ),
                    (
                        "APNS_PRIVATE_KEY",
                        vec![("APNS_KEY_ID", "K"), ("APNS_TEAM_ID", "T")],
                    ),
                ] {
                    let config = ApnsConfig::from_env(&Env::from_iter(config));
                    let transport = ApnsTransport::new(&config, std::path::Path::new(".")).unwrap();
                    let error = transport.send(&device(), &push()).await.unwrap_err();

                    assert_eq!(
                        error.downcast_ref::<Error>(),
                        Some(&Error::NotConfigured { variable })
                    );
                }
                let no_bundle = ApnsConfig::from_env(&Env::from_iter([
                    ("APNS_KEY_ID", "K".to_owned()),
                    ("APNS_TEAM_ID", "T".to_owned()),
                    ("APNS_PRIVATE_KEY", pem.clone()),
                ]));
                let error = ApnsTransport::new(&no_bundle, std::path::Path::new("."))
                    .unwrap()
                    .send(&device(), &push())
                    .await
                    .unwrap_err();
                assert_eq!(
                    error.downcast_ref::<Error>(),
                    Some(&Error::NotConfigured {
                        variable: "APNS_BUNDLE_ID"
                    })
                );
                assert!(apns.sent().is_empty());
            })
            .await;
    }

    #[test]
    fn a_key_that_cant_sign_fails_at_startup_even_without_ids() {
        let config = ApnsConfig::from_env(&Env::from_iter([("APNS_PRIVATE_KEY", "not a key")]));

        assert!(matches!(
            ApnsTransport::new(&config, std::path::Path::new(".")),
            Err(Error::InvalidKey { .. })
        ));
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn a_token_that_isnt_hex_never_reaches_the_url() {
        let (pem, _) = key();
        app()
            .scope(async || {
                let apns = client::fake().prevent_stray_requests();
                let device = Device {
                    token: "../../3/device/abc".into(),
                    ..device()
                };

                let error = transport(&pem).send(&device, &push()).await.unwrap_err();

                assert!(matches!(
                    error.downcast_ref::<Error>(),
                    Some(Error::InvalidDeviceToken { .. })
                ));
                assert!(apns.sent().is_empty());
            })
            .await;
    }

    /// Reaches Apple's sandbox with a key Apple never issued, so APNs reads the token and refuses
    /// it: the request is HTTP/2, the JWT is well formed, and the answer is mapped.
    #[tokio::test(flavor = "multi_thread")]
    #[ignore = "reaches Apple's sandbox: cargo test -- --ignored"]
    async fn apple_reads_the_provider_token_over_http2() {
        let (pem, _) = key();
        app()
            .scope(async || {
                let sandbox = Device {
                    environment: Environment::Sandbox,
                    ..device()
                };

                let outcome = transport(&pem).send(&sandbox, &push()).await.unwrap();

                assert!(
                    matches!(&outcome, Outcome::Refused(Error::Refused { status: 403, reason, apns_id: Some(_) }) if reason == "InvalidProviderToken"),
                    "{outcome:?}"
                );
            })
            .await;
    }
}
