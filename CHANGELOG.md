# Changelog

## Unreleased

Push notifications for Laravel Rust, on `laravel-rust =0.4.0`: Apple's push service (APNs) first,
FCM later.

- `PushNotificationsServiceProvider`, `ApnsConfig` (`APNS_KEY_ID`, `APNS_TEAM_ID`, `APNS_BUNDLE_ID`,
  `APNS_PRIVATE_KEY` or `APNS_PRIVATE_KEY_PATH`, `APNS_ENVIRONMENT`), `Environment` and `Error`.
  Pushes go over HTTP/2 through the framework's HTTP client, so `client::fake()` answers them, with
  one ES256 provider token shared by every server through the cache. A key that can't sign stops
  the application at startup.
- `ApnsMessage`, the push a notification builds, with Apple's payload keys: `title`, `subtitle`,
  `body`, `badge`, `sound`, `thread_id`, `category`, `interruption_level` (`InterruptionLevel`),
  `relevance_score`, `mutable_content`, `content_available` and `data`, and the headers `priority`,
  `expires_at`, `collapse_id` and `topic`. `ApnsMessage::background()` is a silent push that wakes
  the app, and a string is a push with that body. `payload()` is the JSON APNs gets, for tests.
- A message is checked when the notification builds it: the 4,096-byte payload, the priority (1,
  5 or 10, and 5 or 1 for a background push), a background push with something to show, an alert
  push with nothing to show, the relevance score, the 64-byte collapse ID and the data key `aps`.
  Each error says what to change.
- The device registry, `push_devices` (the `devices` feature, on by default): `impl HasPushDevices
  for User {}` gives a model `register_push_device(token)` (with `.sandbox()`, `.environment(..)`
  and `.topic(..)`), `forget_push_device(token)` and `push_devices()`, for a model keyed by an
  integer, a UUID or a ULID. A token is one row, whoever registered it last, on any number of
  servers at once; registering again turns on a device APNs disabled. Each device keeps its own
  APNs environment and topic. `PushDevice` is the row, with `disabled()` and `sandbox()`.
