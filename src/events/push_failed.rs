use serde::{Deserialize, Serialize};

use crate::jobs::retry_push::Unanswered;
use crate::transports::apns::Device;
use crate::{Error, Owner};

/// A push won't reach a device: APNs refused it for a reason other than a dead token, the send
/// failed, or [`RetryPush`](crate::RetryPush) ran out of tries or time.
///
/// ```no_run
/// use laravel::event::{Event, listener};
/// use laravel_push_notifications::PushFailed;
///
/// #[listener]
/// async fn log_failure(event: Event<PushFailed>) {
///     tracing::warn!(status = ?event.status, reason = %event.reason, "push failed");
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
pub struct PushFailed {
    /// The device token.
    pub token: String,
    /// APNs's HTTP status, or `None` when APNs didn't answer.
    pub status: Option<u16>,
    /// APNs's reason, such as `BadTopic`, or what else kept the push from going.
    pub reason: String,
    /// APNs's ID for the push, its `apns-id`, when it answered with one.
    pub apns_id: Option<String>,
    /// The device's owner, or `None` for [`Devices::tokens`](crate::Devices::tokens).
    pub owner: Option<Owner>,
}

impl PushFailed {
    /// The failure of the push to `device`, with `error`.
    pub(crate) fn new(device: &Device, owner: Option<Owner>, error: &laravel::Error) -> Self {
        let (status, reason, apns_id) = if let Some(Error::Refused {
            status,
            reason,
            apns_id,
        }) = error.downcast_ref()
        {
            (Some(*status), reason.clone(), apns_id.clone())
        } else if let Some(Unanswered { status, reason }) = error.downcast_ref() {
            (*status, reason.clone(), None)
        } else {
            (None, error.to_string(), None)
        };

        Self {
            token: device.token.clone(),
            status,
            reason,
            apns_id,
            owner,
        }
    }
}
