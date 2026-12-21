//! The device registry: registering, moving, forgetting, and models keyed by UUIDs, on one server
//! and on several at once.

mod common;

use common::{Member, token, user};
use laravel::model::create;
use laravel::time::ToSpan;
use laravel_push_notifications::{Environment, Error, HasPushDevices, PushDevice};

#[tokio::test(flavor = "multi_thread")]
async fn registering_again_updates_the_one_row() {
    let cluster = common::cluster(1, &[]).await;
    cluster
        .on(0, async || {
            let ada = user("Ada").await;
            let first = ada
                .register_push_device(token(1).to_uppercase())
                .await
                .unwrap();
            assert_eq!(first.token, token(1), "stored in lowercase");
            assert_eq!(first.environment, Environment::Production);
            assert_eq!(first.topic, None);
            assert_eq!(
                (first.owner_type.as_str(), first.owner_id.as_str()),
                ("users", "1")
            );
            assert!(!first.disabled() && !first.sandbox());

            cluster.apps[0].travel(1.hour());
            let again = ada
                .register_push_device(token(1))
                .sandbox()
                .topic("com.example.family.widget")
                .await
                .unwrap();

            assert_eq!(again.id, first.id);
            assert!(again.sandbox());
            assert_eq!(again.topic.as_deref(), Some("com.example.family.widget"));
            assert!(again.last_seen_at > first.last_seen_at);
            assert_eq!(again.created_at, first.created_at);
            assert_eq!(ada.push_devices().count().await.unwrap(), 1);
        })
        .await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_device_goes_to_apns_environment_unless_it_says() {
    let cluster = common::cluster(1, &[("APNS_ENVIRONMENT", "sandbox")]).await;
    cluster
        .on(0, async || {
            let ada = user("Ada").await;

            let device = ada.register_push_device(token(1)).await.unwrap();
            assert_eq!(device.environment, Environment::Sandbox);

            let device = ada
                .register_push_device(token(1))
                .environment(Environment::Production)
                .await
                .unwrap();
            assert_eq!(device.environment, Environment::Production);
        })
        .await;
}

/// The user signed out on the phone and someone else signed in.
#[tokio::test(flavor = "multi_thread")]
async fn a_token_moves_with_its_device() {
    let cluster = common::cluster(1, &[]).await;
    cluster
        .on(0, async || {
            let (ada, grace) = (user("Ada").await, user("Grace").await);
            let before = ada.register_push_device(token(1)).await.unwrap();

            let after = grace.register_push_device(token(1)).await.unwrap();

            assert_eq!(after.id, before.id);
            assert_eq!(ada.push_devices().count().await.unwrap(), 0);
            assert_eq!(grace.push_devices().count().await.unwrap(), 1);
        })
        .await;
}

#[tokio::test(flavor = "multi_thread")]
async fn ten_servers_registering_one_token_at_once_leave_one_row() {
    let cluster = common::cluster(3, &[]).await;
    let users = cluster
        .on(0, async || {
            let mut users = Vec::new();
            for i in 0..10 {
                users.push(user(&format!("User {i}")).await);
            }
            users
        })
        .await;

    let registered = cluster
        .race(10, |i| {
            let user = users[i].clone();
            Box::pin(async move { user.register_push_device(token(1)).await })
        })
        .await;

    for device in &registered {
        assert!(device.is_ok(), "{device:?}");
    }
    cluster
        .on(0, async || {
            let rows = PushDevice::query().get().await.unwrap();
            assert_eq!(rows.len(), 1);
            assert!(
                users
                    .iter()
                    .any(|user| user.id.to_string() == rows[0].owner_id),
                "one of them owns it"
            );
        })
        .await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_model_keyed_by_a_uuid_owns_devices() {
    let cluster = common::cluster(1, &[]).await;
    cluster
        .on(0, async || {
            let member = create!(Member { name: "Ada" }).await.unwrap();

            let device = member.register_push_device(token(1)).await.unwrap();

            assert_eq!(device.owner_type, "members");
            assert_eq!(device.owner_id, member.id.to_string());
            let devices = member.push_devices().get().await.unwrap();
            assert_eq!(devices.len(), 1);
            assert_eq!(devices[0].id, device.id);
        })
        .await;
}

#[tokio::test(flavor = "multi_thread")]
async fn forgetting_a_device_removes_only_the_models_own() {
    let cluster = common::cluster(1, &[]).await;
    cluster
        .on(0, async || {
            let (ada, grace) = (user("Ada").await, user("Grace").await);
            ada.register_push_device(token(1)).await.unwrap();
            ada.register_push_device(token(2)).await.unwrap();
            grace.register_push_device(token(3)).await.unwrap();

            ada.forget_push_device(&token(1).to_uppercase())
                .await
                .unwrap();
            ada.forget_push_device(&token(3)).await.unwrap();

            let left: Vec<String> = PushDevice::query()
                .get()
                .await
                .unwrap()
                .into_iter()
                .map(|device| device.token)
                .collect();
            assert_eq!(left, [token(2), token(3)]);
        })
        .await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_token_that_isnt_hex_says_how_ios_gives_it() {
    let cluster = common::cluster(1, &[]).await;
    cluster
        .on(0, async || {
            let ada = user("Ada").await;

            for bad in ["", "not-a-token", "<6d2c1bb3 a3e0f2f8>", &"ab".repeat(101)] {
                let error = ada.register_push_device(bad).await.unwrap_err();

                assert_eq!(
                    error.downcast_ref::<Error>(),
                    Some(&Error::InvalidDeviceToken {
                        token: bad.to_owned()
                    })
                );
                assert_eq!(error.status(), 422, "the client's input, not a failure");
            }
            assert_eq!(PushDevice::query().count().await.unwrap(), 0);
        })
        .await;
}
