//! The provider: what it migrates, and what stops the application at startup.

mod common;

use laravel::db::{self, col, values};
use laravel::testing::prelude::*;
use laravel_push_notifications::PushNotificationsServiceProvider;

fn app(env: &[(&str, &str)]) -> Application {
    Application::configure()
        .for_testing(env!("CARGO_MANIFEST_DIR"))
        .with_envs(env.iter().copied())
        .with_providers(|providers| {
            providers.add(PushNotificationsServiceProvider::new());
        })
        .create()
}

#[tokio::test(flavor = "multi_thread")]
async fn the_application_starts_without_apns_settings() {
    app(&[])
        .boot()
        .await
        .expect("no key, no problem until a push");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_key_that_cant_sign_stops_the_application() {
    for (env, says) in [
        (
            vec![("APNS_PRIVATE_KEY", "AuthKey_ABC123DEFG.p8")],
            "The APNs auth key isn't PEM",
        ),
        (
            vec![("APNS_PRIVATE_KEY_PATH", "storage/apns/missing.p8")],
            "storage/apns/missing.p8` can't be read",
        ),
    ] {
        let error = app(&env).boot().await.unwrap_err().to_string();

        assert!(error.contains(says), "{error}");
    }

    let (pem, _) = common::key();
    app(&[("APNS_PRIVATE_KEY", &pem), ("APNS_KEY_ID", "ABC123DEFG")])
        .boot()
        .await
        .expect("a key that signs starts, and the missing team ID waits for a push");
}

/// A token is one row, whoever registered it last, on every database.
#[tokio::test(flavor = "multi_thread")]
async fn the_provider_migrates_push_devices() {
    let cluster = common::cluster(1, &[]).await;
    cluster
        .on(0, async || {
            let device = |owner_id: i64| {
                values! {
                    owner_type: "users",
                    owner_id: owner_id.to_string(),
                    token: "6d2c1bb3a3e0f2f8d1c8a3b1f0e4c9b2a7d6e5f4c3b2a1908f7e6d5c4b3a2918",
                    environment: "production",
                    last_seen_at: laravel::now().timestamp(),
                }
            };
            db::table("push_devices").insert(device(1)).await.unwrap();

            assert!(
                db::table("push_devices").insert(device(2)).await.is_err(),
                "the token is unique"
            );
            let enabled = db::table("push_devices")
                .filter(
                    col("owner_id").eq("1") & col("topic").is_null() & col("disabled_at").is_null(),
                )
                .count()
                .await
                .unwrap();
            assert_eq!(
                enabled, 1,
                "the topic is optional and a device starts enabled"
            );
        })
        .await;
}
