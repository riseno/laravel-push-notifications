use serde::{Deserialize, Serialize};

use crate::Owner;

/// APNs said a device's token is dead: the app was removed from the device, or the token was
/// replaced. Dispatched once per token, after the registry disabled it, however many servers heard
/// it. For [`Devices::tokens`](crate::Devices::tokens), it's the application's cue to delete the
/// token.
///
/// ```no_run
/// use laravel::event::{Event, listener};
/// use laravel_push_notifications::DeviceDisabled;
///
/// #[listener]
/// async fn log_dead_token(event: Event<DeviceDisabled>) {
///     tracing::info!(reason = %event.reason, "device disabled");
/// }
/// ```
#[derive(
    Debug,
    Clone,
    PartialEq,
    Eq,
    Serialize,
    Deserialize,
    laravel::event::Event,
    laravel::queue::Queueable,
)]
#[non_exhaustive]
pub struct DeviceDisabled {
    /// The device token.
    pub token: String,
    /// APNs's reason: `Unregistered`, `ExpiredToken` or `BadDeviceToken`.
    pub reason: String,
    /// The device's owner, or `None` for [`Devices::tokens`](crate::Devices::tokens).
    pub owner: Option<Owner>,
}
