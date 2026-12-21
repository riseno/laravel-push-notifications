//! How a push reaches Apple: the provider token, and one request per device over HTTP/2.

pub(crate) mod apns;
pub(crate) mod provider_token;
