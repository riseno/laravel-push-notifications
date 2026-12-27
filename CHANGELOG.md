# Changelog

## 0.3.0

2026-12-27

- Supports `laravel-rust` 0.7.0 (`=0.7.0`). laravel-push-notifications 0.2.x stays on `laravel-rust` 0.5. No API changes.
- `laravel::queue::Refused` is public and built with `Refused::new(..)`, so the crate uses it, and no longer depends on `laravel-rust-queue` (its tests still do).
- The device registry's writes outside a transaction are still safe to run again after a dropped connection, as described under 0.2.0.

## 0.2.0

2026-12-23

- Supports `laravel-rust` 0.5.0 (`=0.5.0`, and `laravel-rust-queue` `=0.5.0`). laravel-push-notifications 0.1.x stays on `laravel-rust` 0.4. No API changes; nothing else was forced.
- The device registry's writes outside a transaction (the upsert on registering a token, disabling a device, and deleting a user's devices) give the same result when laravel-rust 0.5.0 runs them again after a dropped connection.

## 0.1.0

2026-12-21

Push notifications for Laravel Rust, on `laravel-rust =0.4.0`: Apple's push service (APNs) first,
FCM later.

- `PushNotificationsServiceProvider`, `ApnsConfig` (`APNS_KEY_ID`, `APNS_TEAM_ID`, `APNS_BUNDLE_ID`,
  `APNS_PRIVATE_KEY` or `APNS_PRIVATE_KEY_PATH`, `APNS_ENVIRONMENT`), `Environment` (read from
  `production`, `sandbox` and the entitlement's `development`, parsed or as a request's field) and
  `Error` (`InvalidDeviceToken`, the client's input at registration, is a 422 with `errors.token`,
  as the framework's validation errors are).
  Pushes go over HTTP/2 through the framework's HTTP client, so `client::fake()` answers them, with
  one ES256 provider token shared by every server through the cache. A key that can't sign stops
  the application at startup.
- `ApnsMessage`, the push a notification builds, with Apple's payload keys: `title`, `subtitle`,
  `body`, `badge`, `sound`, `thread_id`, `category`, `interruption_level` (`InterruptionLevel`),
  `relevance_score`, `mutable_content`, `content_available` and `data`, and the headers `priority`,
  `expires_at`, `collapse_id` and `topic`. `ApnsMessage::background()` is a silent push that wakes
  the app, and a string is a push with that body. For tests, `payload()` is the JSON APNs gets and
  `headers()` its headers.
- A message is checked when the notification builds it: the 4,096-byte payload, the priority (1,
  5 or 10, and 5 or 1 for a background push), a background push with something to show, an alert
  push with nothing to show, the relevance score, the 64-byte collapse ID, a control character in
  the collapse ID or topic, and the data key `aps`. Each error says what to change.
- The device registry, `push_devices` (the `devices` feature, on by default): `impl HasPushDevices
  for User {}` gives a model `register_push_device(token)` (with `.sandbox()`, `.environment(..)`,
  which takes a request's `Option` with `None` for `APNS_ENVIRONMENT`, and `.topic(..)`),
  `forget_push_device(token)` and `push_devices()`, for a model keyed by an integer, a UUID or a
  ULID. The owner is stored by the model's morph name (`user`), as laravel-sanctum's tokens are. A
  token is one row, whoever registered it last, on any number of servers at once; registering
  again turns on a device APNs disabled. Each device keeps its own APNs environment and topic.
  `PushDevice` is the row, with `disabled()` and `sandbox()`.
- The `Apns` notification channel: a `#[via(Apns)]` method returns an `ApnsMessage` or a string,
  and `Receives<Apns>` returns `Devices::of(self)`, the registry's devices read when the push goes
  out, or `Devices::tokens(..)`. Each device gets its push with its own environment and topic, 16
  at a time over one connection, and each answer is handled on its own: a dead token disables its
  device once, however many servers hear it; a 429, a 5xx or no answer hands that device alone to
  `RetryPush` (5 tries, 10 s, 1 min, 5 min and 30 min apart, each wait up to half as long again
  at random so a broadcast's retries don't come back at once, none after `expires_at`, to the
  device as registered then and never once it's another owner's, its text and token encrypted in
  the queue); any other refusal fails the send with `Error::Refused`. A queued notification that
  fails isn't tried again, so no device gets a push twice.
- Events: `PushSent`, `PushFailed` and `DeviceDisabled`, plain structs with the token and its
  `Owner`, queueable. A listener that fails is reported and doesn't fail the push.
- `apns:test {token} [--sandbox] [--topic ..] [--body ..]` sends one push and prints APNs's answer
  on stderr.
- `testing::apns()`, a fake APNs over `client::fake()` that needs no settings and records each push
  as a `SentPush`: `.unregistered(token)`, `.bad_device_token(token)`, `.too_many_requests(token)`,
  `.unavailable()`, `.refuse(reason, status)`, `.sent()`, and assertions named as the framework's
  fakes': `.assert_sent_to(token)`, `.assert_sent_to_where(token, ..)`, `.assert_not_sent_to(token)`,
  `.assert_sent_count(n)` and `.assert_nothing_sent()`.
- The README is the guide, with every example a doctest; `docs/api.md` is the reference.
