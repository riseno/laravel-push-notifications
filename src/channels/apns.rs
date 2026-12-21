use laravel::notification;
use laravel::stream::{self, StreamExt as _};
use laravel::time::{Timestamp, ToSpan as _};
use laravel_queue::queue::delivery::Refused;

use crate::events::announce;
use crate::jobs::retry_push::{RetryPush, Unanswered};
use crate::transports::apns::{ApnsTransport, Device, Outcome, Push};
use crate::{ApnsMessage, DeviceDisabled, Devices, Error, Owner, PushFailed, PushSent};

/// How many of a notifiable's devices a push goes to at once, over the one HTTP/2 connection.
const AT_ONCE: usize = 16;

/// The APNs notification channel. A notification sends through it with a `#[via(Apns)]` method
/// that returns an [`ApnsMessage`], or a `String` for a push with that body, and the notifiable
/// says where with `Receives<Apns>` (see [`Devices`]):
///
/// ```no_run
/// use laravel::notification;
/// use laravel_push_notifications::{Apns, ApnsMessage};
/// # use laravel_push_notifications::Devices;
/// # #[laravel::model::model] pub struct User { pub id: u64 }
/// # impl notification::Receives<Apns> for User { fn route(&self) -> Option<Devices> { None } }
///
/// pub struct TaskAssigned {
///     pub title: String,
/// }
///
/// #[notification]
/// impl TaskAssigned {
///     #[via(Apns)]
///     fn apns(&self, _user: &User) -> ApnsMessage {
///         ApnsMessage::new().title("Assigned to you").body(&self.title)
///     }
/// }
/// ```
///
/// Each device's answer is settled on its own: a dead token disables the device, a busy APNs
/// hands that device to [`RetryPush`], and a refusal fails the send with [`Error::Refused`], which
/// a queued notification doesn't retry, so no device gets a push twice.
#[derive(Debug, Clone, Copy)]
pub struct Apns;

#[notification::channel(name = "apns")]
impl Apns {
    async fn send(devices: Devices, message: ApnsMessage) -> laravel::Result<()> {
        let transport = laravel::container::resolve::<ApnsTransport>().await?;
        let push = message.to_push();
        let (devices, owner) = devices.resolve().await?;

        // Every device is handled before the send fails, with the first device's error.
        let errors: Vec<laravel::Error> = stream::iter(devices)
            .map(|device| send_to(&transport, device, &push, owner.clone()))
            .buffer_unordered(AT_ONCE)
            .filter_map(std::future::ready)
            .collect()
            .await;

        errors
            .into_iter()
            .next()
            .map_or(Ok(()), |error| Err(permanent(error)))
    }

    fn check(message: &ApnsMessage) -> laravel::Result<()> {
        Ok(message.check()?)
    }
}

/// The channel's push to one device: one worth another try goes to `RetryPush`, and one that
/// failed is `PushFailed` and the send's error.
async fn send_to(
    transport: &ApnsTransport,
    device: Device,
    push: &Push,
    owner: Option<Owner>,
) -> Option<laravel::Error> {
    match push_to(transport, &device, push, owner.as_ref()).await {
        Ok(()) => None,
        Err(error) if error.is::<Unanswered>() => {
            let retry = RetryPush {
                device,
                push: push.clone(),
                owner,
            };
            // The first of the job's own waits, which the queue counts from its second try.
            if let Err(error) = retry.dispatch().delay(10.seconds()).await {
                laravel::report(error);
            }
            None
        }
        Err(error) => {
            announce(PushFailed::new(&device, owner, &error)).await;
            Some(error)
        }
    }
}

/// Send `push` to `device` and settle APNs's answer: `PushSent`, or the device disabled and
/// `DeviceDisabled`. An answer worth another try is an [`Unanswered`] error, and a refusal an
/// [`Error::Refused`].
pub(crate) async fn push_to(
    transport: &ApnsTransport,
    device: &Device,
    push: &Push,
    owner: Option<&Owner>,
) -> laravel::Result<()> {
    let sent_at = laravel::now().timestamp();
    match transport.send(device, push).await? {
        Outcome::Sent { apns_id } => {
            announce(PushSent {
                token: device.token.clone(),
                apns_id,
                owner: owner.cloned(),
            })
            .await;
        }
        Outcome::Dead { reason, since, .. } => {
            // A 410 says when APNs found the token dead; a 400 `BadDeviceToken` says it is now.
            let seen_dead_at = since
                .and_then(|since| Timestamp::from_millisecond(since).ok())
                .unwrap_or(sent_at);
            if disable(&device.token, owner, seen_dead_at).await {
                announce(DeviceDisabled {
                    token: device.token.clone(),
                    reason,
                    owner: owner.cloned(),
                })
                .await;
            }
        }
        Outcome::Retry { status, reason } => return Err(Unanswered { status, reason }.into()),
        Outcome::Refused(error) => return Err(error.into()),
    }

    Ok(())
}

/// Disable the dead device in the registry, unless it registered again since APNs found it dead:
/// `true` for the one call that did, of every server that heard it. A token of
/// [`Devices::tokens`] isn't in the registry, and the application hears of it every time.
async fn disable(token: &str, owner: Option<&Owner>, seen_dead_at: Timestamp) -> bool {
    #[cfg(feature = "devices")]
    if owner.is_some() {
        return crate::models::push_device::disable(token, seen_dead_at)
            .await
            .unwrap_or_else(|error| {
                laravel::report(error);
                false
            });
    }
    #[cfg(not(feature = "devices"))]
    let _ = (token, owner, seen_dead_at);

    true
}

/// A device's `error`, marked so a queued notification fails without another try: what another
/// try can help, `RetryPush` tries for that device alone, and trying the whole delivery again would
/// send the other devices a second copy. One of this crate's stays an [`Error`] to downcast to.
fn permanent(error: laravel::Error) -> laravel::Error {
    let refused = anyhow::Error::new(Refused("sending it again can't change this".into()));
    match error.downcast_ref::<Error>() {
        Some(ours) => refused.context(ours.clone()).into(),
        None => refused.context(error).into(),
    }
}
