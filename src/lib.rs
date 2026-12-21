//! Push notifications for Laravel Rust: an APNs notification channel over HTTP/2, a device
//! registry, retries per device on the queue, events, and a fake APNs for tests.
//!
//! `docs/api-sketch.md` is the design 0.1 is built to.

mod channels;
#[cfg(feature = "apns")]
mod config;
mod console;
mod error;
mod events;
mod jobs;
#[cfg(feature = "apns")]
mod messages;
mod models;
mod service_provider;
mod testing;
#[cfg(feature = "apns")]
#[cfg_attr(
    not(test),
    expect(
        dead_code,
        reason = "its only caller is the `Apns` channel, which isn't built yet"
    )
)]
mod transports;

#[cfg(test)]
extern crate self as laravel_push_notifications;
#[cfg(test)]
#[path = "../tests/common/mod.rs"]
mod common;

#[cfg(feature = "apns")]
pub use config::{ApnsConfig, Environment};
pub use error::Error;
#[cfg(feature = "apns")]
pub use messages::apns::{ApnsMessage, InterruptionLevel};
pub use service_provider::PushNotificationsServiceProvider;
