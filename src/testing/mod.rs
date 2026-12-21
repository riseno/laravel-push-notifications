//! Testing an application's pushes: [`apns()`] answers its APNs requests, as `client::fake()` does
//! for any HTTP request, and records them.

mod apns_fake;

pub use apns_fake::{ApnsFake, SentPush, apns};
