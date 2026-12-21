use laravel::model::model;
use laravel::time::Timestamp;

use crate::Environment;
use crate::models::has_push_devices::Owner;
use crate::transports::apns::Device;

/// A device that receives pushes: a row of `push_devices`, owned by one of the application's
/// models. Read a model's with [`push_devices`](crate::HasPushDevices::push_devices).
///
/// ```no_run
/// use laravel_push_notifications::{HasPushDevices, PushDevice};
///
/// # async fn example(user: impl HasPushDevices) -> laravel::Result<()> {
/// let devices: Vec<PushDevice> = user.push_devices().get().await?;
/// let active = devices.iter().filter(|device| !device.disabled()).count();
/// # Ok(()) }
/// ```
#[model(table = "push_devices")]
#[non_exhaustive]
pub struct PushDevice {
    pub id: i64,
    /// The owning model's table, such as `users`.
    pub owner_type: String,
    /// The owning model's key, as text: `42`, or a UUID or ULID.
    pub owner_id: String,
    /// The device token, in lowercase hex.
    pub token: String,
    /// Which APNs the token belongs to.
    pub environment: Environment,
    /// The bundle ID the device registered for, when it isn't `APNS_BUNDLE_ID`.
    pub topic: Option<String>,
    /// When the app last registered it.
    pub last_seen_at: Timestamp,
    /// When APNs said the token is dead. Registering it again clears it.
    pub disabled_at: Option<Timestamp>,
    pub created_at: Timestamp,
    pub updated_at: Timestamp,
}

impl PushDevice {
    /// Whether APNs said the token is dead, so pushes skip it until the app registers it again.
    ///
    /// ```no_run
    /// # fn example(device: laravel_push_notifications::PushDevice) {
    /// if device.disabled() {
    ///     // The app was removed from the device, or the token was replaced.
    /// }
    /// # }
    /// ```
    #[must_use]
    pub fn disabled(&self) -> bool {
        self.disabled_at.is_some()
    }

    /// Whether the token is a sandbox one, from a build run from Xcode.
    ///
    /// ```no_run
    /// # fn example(device: laravel_push_notifications::PushDevice) {
    /// let server = if device.sandbox() { "sandbox" } else { "production" };
    /// # }
    /// ```
    #[must_use]
    pub fn sandbox(&self) -> bool {
        self.environment == Environment::Sandbox
    }
}

/// The devices of `owner` that pushes go to: those APNs hasn't said are dead.
#[cfg_attr(
    not(test),
    expect(
        dead_code,
        reason = "its only caller is the `Apns` channel, which isn't built yet"
    )
)]
pub(crate) async fn devices_of(owner: &Owner) -> laravel::Result<Vec<Device>> {
    let devices = owner
        .devices()
        .filter(PushDevice::disabled_at.is_null())
        .get()
        .await?;

    Ok(devices
        .into_iter()
        .map(|device| Device {
            token: device.token,
            environment: device.environment,
            topic: device.topic,
        })
        .collect())
}

/// Disable the device with `token` because APNs said at `seen_dead_at` that it's dead, unless it
/// was registered since. Returns `true` only for the call that disabled it, so when several
/// servers hear the same answer at once, one of them reports it.
#[cfg_attr(
    not(test),
    expect(
        dead_code,
        reason = "its only caller is the `Apns` channel, which isn't built yet"
    )
)]
pub(crate) async fn disable(token: &str, seen_dead_at: Timestamp) -> laravel::Result<bool> {
    let disabled = PushDevice::query()
        .filter(
            PushDevice::token.eq(token)
                & PushDevice::disabled_at.is_null()
                & PushDevice::last_seen_at.lt(seen_dead_at),
        )
        .update()
        .disabled_at(Some(laravel::now().timestamp()))
        .await?;

    Ok(disabled > 0)
}

#[cfg(test)]
mod tests {
    use laravel::time::ToSpan;

    use super::*;
    use crate::HasPushDevices;
    use crate::common::{self, token, user};

    /// Every server hears APNs's 410 for the token at once: one of them disables it and reports it.
    #[tokio::test]
    async fn servers_disabling_one_token_at_once_disable_it_once() {
        let cluster = common::cluster(3, &[]).await;
        let ada = cluster
            .on(0, async || {
                let ada = user("Ada").await;
                ada.register_push_device(token(1)).await.unwrap();
                ada
            })
            .await;
        for app in &cluster.apps {
            app.travel(1.minute());
        }

        let disabled = cluster
            .race(10, |_| {
                Box::pin(async {
                    disable(&token(1), laravel::now().timestamp())
                        .await
                        .unwrap()
                })
            })
            .await;

        assert_eq!(disabled.iter().filter(|disabled| **disabled).count(), 1);
        cluster
            .on(0, async || {
                let devices = ada.push_devices().get().await.unwrap();
                assert!(devices[0].disabled());
                assert!(devices_of(&Owner::of(&ada)).await.unwrap().is_empty());
            })
            .await;
    }

    /// APNs saw the token dead before the app registered it again: it stays on.
    #[tokio::test]
    async fn a_device_registered_since_apns_saw_it_dead_stays_on() {
        let cluster = common::cluster(1, &[]).await;
        cluster
            .on(0, async || {
                let ada = user("Ada").await;
                let seen_dead_at = laravel::now().timestamp();
                cluster.apps[0].travel(1.minute());
                ada.register_push_device(token(1)).await.unwrap();

                assert!(!disable(&token(1), seen_dead_at).await.unwrap());
                assert_eq!(devices_of(&Owner::of(&ada)).await.unwrap().len(), 1);
            })
            .await;
    }

    #[tokio::test]
    async fn registering_again_turns_a_disabled_device_back_on() {
        let cluster = common::cluster(1, &[]).await;
        cluster
            .on(0, async || {
                let ada = user("Ada").await;
                ada.register_push_device(token(1))
                    .sandbox()
                    .topic("com.example.family.widget")
                    .await
                    .unwrap();
                ada.register_push_device(token(2)).await.unwrap();
                cluster.apps[0].travel(1.minute());
                assert!(
                    disable(&token(1), laravel::now().timestamp())
                        .await
                        .unwrap()
                );
                assert_eq!(devices_of(&Owner::of(&ada)).await.unwrap().len(), 1);

                cluster.apps[0].travel(1.minute());
                let device = ada.register_push_device(token(1)).sandbox().await.unwrap();

                assert!(!device.disabled());
                let mut devices = devices_of(&Owner::of(&ada)).await.unwrap();
                devices.sort_by(|a, b| a.token.cmp(&b.token));
                assert_eq!(
                    devices,
                    [
                        Device {
                            token: token(1),
                            environment: Environment::Sandbox,
                            topic: None,
                        },
                        Device {
                            token: token(2),
                            environment: Environment::Production,
                            topic: None,
                        },
                    ],
                    "each device with its own environment, and the topic it registered with last"
                );
            })
            .await;
    }
}
