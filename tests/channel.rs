//! The `Apns` channel end to end: a notification to a user's registered devices, through the fake
//! APNs, and what each answer does to the registry, the events and the queue.

mod common;

use common::{User, token, user};
use std::time::Duration;

use laravel::db;
use laravel::event::{self, EventFake};
use laravel::http::client;
use laravel::notification;
use laravel::queue;
use laravel_push_notifications::testing::{self, SentPush};
use laravel_push_notifications::{
    Apns, ApnsMessage, DeviceDisabled, Devices, Environment, Error, HasPushDevices, Owner,
    PushFailed, PushSent, RetryPush,
};

pub struct TaskAssigned {
    pub title: &'static str,
}

#[notification]
impl TaskAssigned {
    #[via(Apns)]
    fn apns(&self, _user: &User) -> ApnsMessage {
        ApnsMessage::new()
            .title("Assigned to you")
            .body(self.title)
            .thread_id("list-42")
    }
}

/// A user's devices, with an app that keeps its tokens itself.
pub struct Household {
    pub tokens: Vec<String>,
}

#[notification]
impl TaskAssigned {
    #[via(Apns)]
    fn apns(&self, _household: &Household) -> String {
        self.title.to_owned()
    }
}

impl notification::Receives<Apns> for Household {
    fn route(&self) -> Option<Devices> {
        Some(Devices::tokens(self.tokens.clone()))
    }
}

fn ada_owner(ada: &User) -> Option<Owner> {
    Some(Owner {
        owner_type: "user".into(),
        owner_id: ada.id.to_string(),
    })
}

fn tokens(sent: &[SentPush]) -> Vec<String> {
    let mut tokens: Vec<String> = sent.iter().map(|push| push.token.clone()).collect();
    tokens.sort();
    tokens
}

fn dispatched<E: Clone + Send + Sync + 'static>(events: &EventFake) -> Vec<E> {
    events
        .dispatched::<E>()
        .iter()
        .map(|event| (**event).clone())
        .collect()
}

#[tokio::test(flavor = "multi_thread")]
async fn a_notification_reaches_each_device_as_it_registered() {
    let (pem, _) = common::key();
    let cluster = common::cluster(1, &common::apns(&pem)).await;
    cluster
        .on(0, async || {
            let ada = user("Ada").await;
            ada.register_push_device(token(1)).await.unwrap();
            ada.register_push_device(token(2)).sandbox().await.unwrap();
            ada.register_push_device(token(3))
                .topic("com.example.family.widget")
                .await
                .unwrap();
            let events = event::fake();
            let apns = testing::apns();

            notification::to(&ada)
                .send(TaskAssigned { title: "Buy milk" })
                .await
                .unwrap();

            let sent = apns.sent();
            assert_eq!(tokens(&sent), [token(1), token(2), token(3)]);
            apns.assert_sent_to_where(token(1), |push| {
                push.environment == Environment::Production
                    && push.topic.as_deref() == Some("com.example.family")
                    && push.push_type.as_deref() == Some("alert")
                    && push.payload["aps"]["alert"]["body"] == "Buy milk"
                    && push.payload["aps"]["thread-id"] == "list-42"
            });
            apns.assert_sent_to_where(token(2), |push| push.environment == Environment::Sandbox);
            apns.assert_sent_to_where(token(3), |push| {
                push.topic.as_deref() == Some("com.example.family.widget")
            });
            let pushed: Vec<PushSent> = dispatched(&events);
            assert_eq!(pushed.len(), 3);
            assert!(
                pushed
                    .iter()
                    .all(|event| event.owner == ada_owner(&ada) && event.apns_id.is_some())
            );
        })
        .await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_dead_token_disables_its_device_and_says_so_once() {
    let (pem, _) = common::key();
    let cluster = common::cluster(1, &common::apns(&pem)).await;
    cluster
        .on(0, async || {
            let ada = user("Ada").await;
            for n in 1..=3 {
                ada.register_push_device(token(n)).await.unwrap();
            }
            let events = event::fake();
            let apns = testing::apns()
                .unregistered(token(1))
                .bad_device_token(token(2));

            notification::to(&ada)
                .send(TaskAssigned { title: "Buy milk" })
                .await
                .expect("a dead token isn't the send's failure");
            notification::to(&ada)
                .send(TaskAssigned { title: "Buy eggs" })
                .await
                .unwrap();

            let disabled: Vec<DeviceDisabled> = dispatched(&events);
            let mut reasons: Vec<(String, String)> = disabled
                .iter()
                .map(|event| (event.token.clone(), event.reason.clone()))
                .collect();
            reasons.sort();
            assert_eq!(
                reasons,
                [
                    (token(1), "Unregistered".to_owned()),
                    (token(2), "BadDeviceToken".to_owned()),
                ]
            );
            assert!(disabled.iter().all(|event| event.owner == ada_owner(&ada)));
            assert_eq!(
                tokens(&apns.sent()),
                [token(1), token(2), token(3), token(3)],
                "the second push skips the disabled devices"
            );
            apns.assert_sent_count(4);
            let devices = ada.push_devices().get().await.unwrap();
            assert_eq!(
                devices
                    .iter()
                    .map(|device| (device.token.clone(), device.disabled()))
                    .collect::<Vec<_>>(),
                [(token(1), true), (token(2), true), (token(3), false)]
            );
        })
        .await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_busy_apns_hands_that_device_alone_to_retry_push() {
    let (pem, _) = common::key();
    let cluster = common::cluster(1, &common::apns(&pem)).await;
    cluster
        .on(0, async || {
            let ada = user("Ada").await;
            ada.register_push_device(token(1)).await.unwrap();
            ada.register_push_device(token(2)).await.unwrap();
            let queue = queue::fake().only::<RetryPush>();
            let apns = testing::apns().too_many_requests(token(1));

            notification::to(&ada)
                .send(TaskAssigned { title: "Buy milk" })
                .await
                .expect("a push handed to the queue isn't the send's failure");

            queue.assert_pushed_times::<RetryPush>(1);
            // 10 seconds, and up to half again at random.
            queue.assert_pushed_where::<RetryPush>(|retry| {
                retry.token() == token(1)
                    && (Duration::from_secs(10)..=Duration::from_secs(15))
                        .contains(&Duration::from(retry.delay()))
            });
            assert_eq!(tokens(&apns.sent()), [token(1), token(2)]);
        })
        .await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_refusal_fails_the_send_for_good() {
    let (pem, _) = common::key();
    let cluster = common::cluster(1, &common::apns(&pem)).await;
    cluster
        .on(0, async || {
            let ada = user("Ada").await;
            ada.register_push_device(token(1)).await.unwrap();
            let events = event::fake();
            let _apns = testing::apns().refuse("BadTopic", 400);

            let error = notification::to(&ada)
                .send(TaskAssigned { title: "Buy milk" })
                .await
                .unwrap_err();

            assert!(
                matches!(
                    error.downcast_ref::<Error>(),
                    Some(Error::Refused { status: 400, reason, .. }) if reason == "BadTopic"
                ),
                "{error:?}"
            );
            assert_eq!(error.status(), 502);
            assert!(
                laravel_queue::queue::delivery::refused(&error),
                "a queued notification isn't retried"
            );
            let failed: Vec<PushFailed> = dispatched(&events);
            assert_eq!(failed.len(), 1);
            assert_eq!(
                (failed[0].status, failed[0].reason.as_str()),
                (Some(400), "BadTopic")
            );
        })
        .await;
}

/// One device's push can't even be built, as when the app registered it with a topic that isn't a
/// header value: it fails on its own, and the send fails for good, as a queued notification sent
/// again would give the other devices a second copy.
#[tokio::test(flavor = "multi_thread")]
async fn a_push_that_cant_be_built_for_one_device_isnt_sent_again_to_the_others() {
    let (pem, _) = common::key();
    let cluster = common::cluster(1, &common::apns(&pem)).await;
    cluster
        .on(0, async || {
            let ada = user("Ada").await;
            ada.register_push_device(token(1))
                .topic("com.example.family\nwidget")
                .await
                .unwrap();
            ada.register_push_device(token(2)).await.unwrap();
            let events = event::fake();
            let apns = testing::apns();

            let error = notification::to(&ada)
                .send(TaskAssigned { title: "Buy milk" })
                .await
                .unwrap_err();

            assert!(
                laravel_queue::queue::delivery::refused(&error),
                "a queued notification would be retried: {error:?}"
            );
            apns.assert_not_sent_to(token(1)).assert_sent_to(token(2));
            assert_eq!(dispatched::<PushFailed>(&events).len(), 1);
        })
        .await;
}

/// A push waiting for a retry is in the queue's storage, and in `failed_jobs` once the retry gives
/// up, with no way for the application to keep it out: its text and the device token are
/// encrypted there.
#[tokio::test(flavor = "multi_thread")]
async fn a_push_waiting_for_a_retry_is_encrypted_in_the_queue() {
    let (pem, _) = common::key();
    let cluster = common::cluster(
        1,
        &[&common::apns(&pem)[..], &[("QUEUE_CONNECTION", "database")]].concat(),
    )
    .await;
    cluster
        .on(0, async || {
            let ada = user("Ada").await;
            ada.register_push_device(token(1)).await.unwrap();
            let _apns = testing::apns().too_many_requests(token(1));

            notification::to(&ada)
                .send(TaskAssigned { title: "Buy milk" })
                .await
                .unwrap();

            let payload: String = db::table("jobs").value("payload").await.unwrap().unwrap();
            assert!(payload.contains("retry-push"), "{payload}");
            assert!(
                !payload.contains("Buy milk") && !payload.contains(&token(1)),
                "{payload}"
            );
        })
        .await;
}

/// Tests run queued work on the `sync` connection: the delivery, then `RetryPush` at once, which
/// gets the same 429 and gives up.
#[tokio::test(flavor = "multi_thread")]
async fn a_queued_notification_goes_out_on_the_sync_queue() {
    let (pem, _) = common::key();
    let cluster = common::cluster(1, &common::apns(&pem)).await;
    cluster
        .on(0, async || {
            let ada = user("Ada").await;
            ada.register_push_device(token(1)).await.unwrap();
            ada.register_push_device(token(2)).await.unwrap();
            let events = event::fake();
            let apns = testing::apns().too_many_requests(token(1));

            notification::to(&ada)
                .queue(TaskAssigned { title: "Buy milk" })
                .await
                .unwrap();

            assert_eq!(tokens(&apns.sent()), [token(1), token(1), token(2)]);
            let failed: Vec<PushFailed> = dispatched(&events);
            assert_eq!(failed.len(), 1, "{failed:?}");
            assert_eq!(
                (
                    failed[0].token.as_str(),
                    failed[0].status,
                    failed[0].reason.as_str()
                ),
                (token(1).as_str(), Some(429), "TooManyRequests")
            );
            assert_eq!(dispatched::<PushSent>(&events).len(), 1);
        })
        .await;
}

/// The coordinator's pattern for an application's own tests: the built message, by its payload.
#[tokio::test(flavor = "multi_thread")]
async fn the_notification_fake_shows_the_push() {
    let cluster = common::cluster(1, &[]).await;
    cluster
        .on(0, async || {
            let ada = user("Ada").await;
            let notifications = notification::fake();

            notification::to(&ada)
                .send(TaskAssigned { title: "Buy milk" })
                .await
                .unwrap();

            notifications.assert_sent_to_where::<TaskAssigned>(&ada, |sent| {
                sent.message::<Apns>().is_some_and(|push| {
                    push.payload()["aps"]["alert"]["title"] == "Assigned to you"
                })
            });
        })
        .await;
}

#[tokio::test(flavor = "multi_thread")]
async fn an_apps_own_tokens_get_the_push_and_their_deaths_are_reported() {
    let (pem, _) = common::key();
    let cluster = common::cluster(
        1,
        &[&common::apns(&pem)[..], &[("APNS_ENVIRONMENT", "sandbox")]].concat(),
    )
    .await;
    cluster
        .on(0, async || {
            let events = event::fake();
            let apns = testing::apns().unregistered(token(1));
            let household = Household {
                tokens: vec![token(1), "not-a-token".into(), token(2)],
            };

            let error = notification::to(&household)
                .send(TaskAssigned { title: "Buy milk" })
                .await
                .unwrap_err();

            assert_eq!(
                error.downcast_ref::<Error>(),
                Some(&Error::InvalidDeviceToken {
                    token: "not-a-token".into()
                })
            );
            assert!(laravel_queue::queue::delivery::refused(&error));
            assert_eq!(tokens(&apns.sent()), [token(1), token(2)]);
            apns.assert_sent_to_where(token(2), |push| push.environment == Environment::Sandbox);
            let disabled: Vec<DeviceDisabled> = dispatched(&events);
            assert_eq!(disabled.len(), 1);
            assert_eq!(
                (disabled[0].token.clone(), disabled[0].owner.clone()),
                (token(1), None)
            );
            assert_eq!(dispatched::<PushFailed>(&events).len(), 1);
        })
        .await;
}

/// The fake APNs needs no settings, as Apple never sees its pushes; a push that would reach Apple
/// says what to set, before anything is sent.
#[tokio::test(flavor = "multi_thread")]
async fn the_fake_apns_needs_no_key_and_a_real_push_says_what_to_set() {
    let cluster = common::cluster(1, &[]).await;
    cluster
        .on(0, async || {
            let ada = user("Ada").await;
            ada.register_push_device(token(1)).await.unwrap();
            {
                let apns = testing::apns();

                notification::to(&ada)
                    .send(TaskAssigned { title: "Buy milk" })
                    .await
                    .unwrap();

                apns.assert_sent_to_where(token(1), |push| {
                    push.topic.is_none() && push.payload["aps"]["alert"]["body"] == "Buy milk"
                });
            }
            let http = client::fake();

            let error = notification::to(&ada)
                .send(TaskAssigned { title: "Buy milk" })
                .await
                .unwrap_err();

            assert_eq!(
                error.downcast_ref::<Error>(),
                Some(&Error::NotConfigured {
                    variable: "APNS_KEY_ID"
                })
            );
            http.assert_nothing_sent();
        })
        .await;
}
