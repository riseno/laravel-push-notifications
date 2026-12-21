// The README's examples use the device registry, so it's the crate's documentation, and its
// doctests, with the `devices` feature on, as by default and on docs.rs.
#![cfg_attr(feature = "devices", doc = include_str!("../README.md"))]
#![cfg_attr(
    not(feature = "devices"),
    doc = "Push notifications for Laravel Rust: an APNs notification channel over HTTP/2, retries per device on the queue, events, and a fake APNs for tests. The README, which these docs show with the `devices` feature on, is the guide."
)]

#[cfg(feature = "apns")]
mod channels;
#[cfg(feature = "apns")]
mod config;
#[cfg(feature = "apns")]
mod console;
mod error;
#[cfg(feature = "apns")]
mod events;
#[cfg(feature = "apns")]
mod jobs;
#[cfg(feature = "apns")]
mod messages;
#[cfg(feature = "devices")]
mod models;
mod service_provider;
#[cfg(feature = "apns")]
pub mod testing;
#[cfg(feature = "apns")]
mod transports;

#[cfg(test)]
extern crate self as laravel_push_notifications;
#[cfg(test)]
#[path = "../tests/common/mod.rs"]
mod common;

#[cfg(feature = "apns")]
pub use channels::apns::Apns;
#[cfg(feature = "apns")]
pub use channels::devices::{Devices, Owner};
#[cfg(feature = "apns")]
pub use config::{ApnsConfig, Environment};
pub use error::Error;
#[cfg(feature = "apns")]
pub use events::{device_disabled::DeviceDisabled, push_failed::PushFailed, push_sent::PushSent};
#[cfg(feature = "apns")]
pub use jobs::retry_push::RetryPush;
#[cfg(feature = "apns")]
pub use messages::apns::{ApnsMessage, InterruptionLevel};
#[cfg(feature = "devices")]
pub use models::has_push_devices::{HasPushDevices, PendingRegistration};
#[cfg(feature = "devices")]
pub use models::push_device::PushDevice;
pub use service_provider::PushNotificationsServiceProvider;
