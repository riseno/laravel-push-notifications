use serde::{Deserialize, Serialize};

use crate::Owner;

/// APNs accepted a push for a device.
///
/// ```no_run
/// use laravel::event::{Event, listener};
/// use laravel_push_notifications::PushSent;
///
/// #[listener]
/// async fn count_push(event: Event<PushSent>) {
///     tracing::info!(apns_id = ?event.apns_id, "push sent");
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
pub struct PushSent {
    /// The device token.
    pub token: String,
    /// APNs's ID for the push, its `apns-id`.
    pub apns_id: Option<String>,
    /// The device's owner, or `None` for [`Devices::tokens`](crate::Devices::tokens).
    pub owner: Option<Owner>,
}
