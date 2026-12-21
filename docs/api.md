# laravel-push-notifications: reference

Every public item, message option, setting, event and error. The README is the guide;
`docs/api-sketch.md` has the reasoning behind the shape.

## Features

| Feature | Adds |
| --- | --- |
| `apns` (default) | The `Apns` channel, `ApnsMessage`, `Devices::tokens`, the events, `RetryPush`, `apns:test` and `testing::apns()` |
| `devices` (default) | The `push_devices` table and its migration, `HasPushDevices`, `PushDevice`, `Devices::of`; needs `laravel-rust`'s `database` with a driver, which the application's own features pick |

## Public items

| Item | What it is |
| --- | --- |
| `PushNotificationsServiceProvider::new()` | Registers the settings, the APNs connection (built at startup), the `push_devices` migration, `RetryPush` and `apns:test` |
| `Apns` | The notification channel, `apns`: route `Devices`, message `ApnsMessage` (or a `String`, a push with that body) |
| `Devices::of(&model)` | Route: the model's registered devices that aren't disabled, read when the push goes out |
| `Devices::tokens(tokens)` | Route: these tokens, to `APNS_ENVIRONMENT` with `APNS_BUNDLE_ID` |
| `ApnsMessage` | The push (below) |
| `InterruptionLevel` | `Passive`, `Active`, `TimeSensitive`, `Critical` |
| `HasPushDevices` | For a model keyed by an integer, a UUID or a ULID, with an empty `impl`: `register_push_device(token)`, `forget_push_device(token)` (a `String` or a `&str`), `push_devices()` |
| `PendingRegistration` | What `register_push_device` returns: `.sandbox()`, `.environment(..)` (an `Environment`, or an `Option` whose `None` keeps `APNS_ENVIRONMENT`), `.topic(bundle_id)`; await it for the `PushDevice` |
| `PushDevice` | A row of `push_devices` (below), a model: `PushDevice::query()`, `.disabled()`, `.sandbox()` |
| `Owner { owner_type, owner_id }` | Whose devices: the model's morph name (`user`), and its key as text |
| `Environment` | `Production` (default) or `Sandbox`; `as_str()`; `FromStr` and `Deserialize`, so a request's field too, where `development` (the `aps-environment` entitlement's name) reads as sandbox |
| `ApnsConfig` | Section: `key_id`, `team_id`, `bundle_id`, `private_key`, `private_key_path`, `environment`; `ApnsConfig::from_env(&env)`; `Debug` redacts the key |
| `PushSent`, `PushFailed`, `DeviceDisabled` | The events (below) |
| `RetryPush` | The job that retries one device's push (below); `.token()` |
| `Error` | The errors (below) |
| `testing::apns()`, `ApnsFake`, `SentPush` | The fake APNs for tests (below) |

## Settings

| Variable | Sets | Default |
| --- | --- | --- |
| `APNS_KEY_ID` | The 10-character Key ID of the APNs auth key (Certificates, Identifiers & Profiles → Keys) | none: a push fails with `NotConfigured` |
| `APNS_TEAM_ID` | The 10-character Team ID (Membership details) | none |
| `APNS_BUNDLE_ID` | The app's bundle ID, the `apns-topic` of a device without its own | none |
| `APNS_PRIVATE_KEY` | The `.p8` file's text, `-----BEGIN PRIVATE KEY-----` included; line breaks may be written `\n` | none |
| `APNS_PRIVATE_KEY_PATH` | The `.p8` file, relative to the application's base path; set this or `APNS_PRIVATE_KEY`, not both | none |
| `APNS_ENVIRONMENT` | `production` or `sandbox`: the APNs of a device registered without saying, and of `Devices::tokens` | `production` |

The application starts without any of them. A key that is set but isn't a P-256 key in PKCS#8
PEM, a key file that can't be read, or both key variables set, stops it at startup.

## ApnsMessage

Each method returns `Self`. For tests, `payload()` returns the JSON APNs gets, `aps` and the data
keys, and `headers()` its headers by Apple's names, as text (`apns-push-type`, and
`apns-priority`, `apns-expiration`, `apns-collapse-id` and `apns-topic` when the message has them),
both as `serde_json::Value`.

| Method | Sends | Notes |
| --- | --- | --- |
| `ApnsMessage::new()` | An alert push | Push type `alert`; APNs's default priority, 10 |
| `ApnsMessage::background()` | `content-available: 1` | Push type `background`, priority 5; nothing to show |
| `.title(..)`, `.subtitle(..)`, `.body(..)` | `aps.alert.title`, `.subtitle`, `.body` | |
| `.badge(n)` | `aps.badge` | `0` clears the badge |
| `.sound(..)` | `aps.sound` | A file in the app bundle, or `default` |
| `.thread_id(..)` | `aps.thread-id` | Groups notifications on the device |
| `.category(..)` | `aps.category` | The app's `UNNotificationCategory`, for its actions |
| `.interruption_level(level)` | `aps.interruption-level` | `passive`, `active`, `time-sensitive`, `critical` |
| `.relevance_score(0.8)` | `aps.relevance-score` | 0 to 1, for the notification summary |
| `.mutable_content()` | `aps.mutable-content: 1` | Lets a notification service extension change it |
| `.content_available()` | `aps.content-available: 1` | Wakes the app too |
| `.data(key, value)` | A top-level key next to `aps` | Any `Into<serde_json::Value>`, such as `42`, `"list"` or `json!({..})` |
| `.priority(n)` | `apns-priority` | `10` (now), `5` (when the device saves power) or `1` |
| `.expires_at(time)` | `apns-expiration`, in Unix seconds | APNs keeps trying an offline device until then; `RetryPush` stops then too |
| `.collapse_id(..)` | `apns-collapse-id` | A newer push with the same ID replaces the older one |
| `.topic(..)` | `apns-topic` | Instead of the device's topic or `APNS_BUNDLE_ID` |
| `From<&str>`, `From<String>` | A push with that body | So a `#[via(Apns)]` method may return a `String` |

The channel checks the message when the notification builds it, before anything is sent:

| Rule | Error |
| --- | --- |
| The encoded payload is at most 4,096 bytes | `PayloadTooLarge { size }` |
| An alert push has a title, subtitle, body, badge or sound | `InvalidMessage` |
| A background push has no title, subtitle, body, badge or sound | `InvalidMessage` |
| The priority is 1, 5 or 10, and not 10 for a background push | `InvalidMessage` |
| The relevance score is from 0 to 1 | `InvalidMessage` |
| The collapse ID is at most 64 bytes | `InvalidMessage` |
| The collapse ID and the topic have no line break or other control character | `InvalidMessage` |
| No data key is `aps` | `InvalidMessage` |

## The device registry

`push_devices`, which the provider migrates:

| Column | Type | Notes |
| --- | --- | --- |
| `id` | big integer, primary | |
| `owner_type` | string | The owning model's morph name, such as `user`: the struct's name in snake case, or `#[model(morph = "..")]`, as laravel-sanctum's `tokenable_type` |
| `owner_id` | string | The owning model's key, as text, so integer, UUID and ULID keys all fit |
| `token` | string(200), unique | The device token, in lowercase hex |
| `environment` | string(10) | `production` or `sandbox` |
| `topic` | string, nullable | The bundle ID it registered for; `APNS_BUNDLE_ID` when null |
| `last_seen_at` | timestamp | When the app last registered it |
| `disabled_at` | timestamp, nullable | When APNs said the token is dead |
| `created_at`, `updated_at` | timestamps | |

Indexed on (`owner_type`, `owner_id`). Registering is an upsert on `token` that sets the owner,
environment, topic and `last_seen_at`, and clears `disabled_at`. Disabling sets `disabled_at` where
the token's `last_seen_at` is before APNs found it dead (a 410's `timestamp`, or when the push was
sent for a 400 `BadDeviceToken`), and `disabled_at` is still null, so it happens once.

## What each answer does

| APNs answers | What happens |
| --- | --- |
| 200 | `PushSent` |
| 410 `Unregistered` or `ExpiredToken`, 400 `BadDeviceToken` | The device is disabled and `DeviceDisabled` dispatched, by the one server that disabled it; for `Devices::tokens`, `DeviceDisabled` each time |
| 429, 5xx, a connection failure | `RetryPush` for that device, dispatched 10 to 15 seconds later |
| 403 `ExpiredProviderToken` | A new provider token, and the push again, once |
| Any other status | `PushFailed`, and the send fails with `Error::Refused` |

The send fails with the first of its devices' errors once every device is handled, and a queued
notification that fails then isn't tried again, whatever the error. An event listener's error, and a
database error while disabling a device or the queue's while dispatching `RetryPush`, are reported
and don't fail the send.

## RetryPush

`laravel-push-notifications.retry-push`: 5 tries, 10 seconds, a minute, 5 minutes and 30 minutes
apart, each wait up to half as long again at random, so the retries of a broadcast that APNs
couldn't take don't all come back at once. Each try sends the push to the device as its owner has
it registered then, with its environment and topic, and handles the answer as the channel does; a
device that isn't the owner's any more (forgotten, or registered by someone else) or is disabled
gets nothing, and the job ends. After a 429, a 5xx or no answer the job releases itself for the
next try, and the last try fails with it; a refusal, or an `Error`, fails it for good; a push past
its `expires_at` fails without a request. When it fails for good, `PushFailed`. On the `sync`
connection, as in tests, it runs once, at once. The queue stores the push's payload and the token
encrypted with `APP_KEY`, so every server needs the same key.

## Events

`laravel::event::Event`s, `Serialize`, `Deserialize` and `Queueable`, so listeners may be queued.
They're plain structs with public fields, so a test builds one for `app.listener(listener, event)`.
`owner` is `None` for `Devices::tokens`.

| Event | Fields | When |
| --- | --- | --- |
| `PushSent` | `token`, `apns_id`, `owner` | APNs accepted the push for a device |
| `PushFailed` | `token`, `status: Option<u16>`, `reason`, `apns_id`, `owner` | The push won't reach the device: APNs refused it (its status and reason), the send failed (the error), or `RetryPush` ran out of tries or time |
| `DeviceDisabled` | `token`, `reason`, `owner` | APNs said the token is dead (`Unregistered`, `ExpiredToken`, `BadDeviceToken`), once per token |

## Commands

| Command | Does |
| --- | --- |
| `apns:test {token} [--sandbox] [--topic ..] [--body ..]` | Sends one push now, to `APNS_ENVIRONMENT` or the sandbox, and prints APNs's answer on stderr (`assert_error_output_contains` in a test): `Sent (apns-id ..)` and exit 0, or what to fix and exit 1. No events, no registry |

## Testing

`testing::apns()` starts an `ApnsFake` over the framework's `client::fake()`: every request to APNs
gets a 200 with an `apns-id` unless told otherwise, and the fake is active until it's dropped. A
token's own answer comes before one for every push. It needs no settings: while it's alive, a push
without the key or its IDs goes unsigned, and one without `APNS_BUNDLE_ID` or a topic of its own
has no `apns-topic`. With the settings, pushes are signed as on a server. Tokens are a `String` or
a `&str`.

| Method | Answers |
| --- | --- |
| `.unregistered(token)` | 410 `Unregistered`, stamped with the time of the push |
| `.bad_device_token(token)` | 400 `BadDeviceToken` |
| `.too_many_requests(token)` | 429 `TooManyRequests` |
| `.unavailable()` | 503 `ServiceUnavailable`, every push |
| `.refuse(reason, status)` | `status` with `reason`, every push |
| `.sent()` | The pushes APNs got, as `SentPush`es |
| `.assert_sent_to(token)` | Panics unless a push went to `token` |
| `.assert_sent_to_where(token, \|push\| ..)` | Panics unless a push to `token` matches |
| `.assert_not_sent_to(token)` | Panics if a push went to `token` |
| `.assert_sent_count(n)` | Panics unless APNs got `n` pushes |
| `.assert_nothing_sent()` | Panics if APNs got a push |

`SentPush` has `token`, `environment`, `topic`, `push_type`, `priority`, `expiration`,
`collapse_id` and `payload` (JSON).

The framework's `notification::fake()` records the built message: `sent.message::<Apns>()` is the
`ApnsMessage`, and its `payload()` and `headers()` are what APNs would get.

## Errors

`laravel_push_notifications::Error`, `#[non_exhaustive]`, inside the `laravel::Error` a send
returns: `error.downcast_ref::<Error>()`. From a handler, `InvalidDeviceToken` is a 422 (its
message quotes at most 64 characters of the token), and at registration it's also the framework's
`InvalidInput` on `token`, so a JSON client gets `errors.token` and a form goes back with it;
`Refused` is a 502, and the others 500.

| Variant | When |
| --- | --- |
| `NotConfigured { variable }` | A push with `APNS_KEY_ID`, `APNS_TEAM_ID`, `APNS_BUNDLE_ID` or the key unset |
| `InvalidKey { reason }` | The key isn't a P-256 key in PKCS#8 PEM, or both key variables are set (at startup) |
| `KeyFile { path, reason }` | `APNS_PRIVATE_KEY_PATH` can't be read (at startup) |
| `InvalidMessage { reason }` | The message breaks a rule above (when it's built) |
| `PayloadTooLarge { size }` | The payload is over 4,096 bytes (when it's built) |
| `InvalidDeviceToken { token }` | A token that isn't hex: at registration, and for `Devices::tokens` at send |
| `Refused { status, reason, apns_id }` | APNs refused the push for a reason another try can't change |
