# laravel-push-notifications: API sketch

The design as written before the code, as the owner asked: what an application writes, and why each
piece looks the way it does. It is kept as that design, not updated line by line. 0.1.0 shipped with
the differences listed under "What changed since"; `docs/api.md` is the reference, and where the two
differ, `docs/api.md` is right.

## What changed since

The crate as built differs from this sketch in these ways; the rest stands.

- `ApnsMessage` has no getters: `payload()` is the one way to read a message, as JSON, in tests
  too (`push.payload()["aps"]["alert"]["title"]`). `.data(key, value)` takes
  `impl Into<serde_json::Value>`, not any `Serialize`.
- A background push refuses priority 10, as Apple does.
- `owner_id` is a string column and `Owner { owner_type, owner_id: String }`: `HasPushDevices: Model`
  takes models keyed by integers, UUIDs and ULIDs, with no `OwnerKey`. `Owner` exists without the
  `devices` feature, as the events name it.
- `register_push_device(..)` returns a public `PendingRegistration`, which resolves to the
  `PushDevice`.
- A queued notification that fails with this crate's `Error` isn't tried again, whichever variant:
  a retry would send the devices that got the push a second copy. `PushFailed` covers a send that
  failed too, so its `status` is an `Option<u16>`.
- `RetryPush` is dispatched 10 seconds after the answer, then waits 10 seconds, a minute, 5 minutes
  and 30 minutes between its own five tries.
- `testing::apns()`'s `assert_sent_to` takes a `SentPush` (the token, the headers and `payload` as
  JSON). `.unavailable()` and `.refuse(reason, status)` answer every push; the others answer their
  token's.
- `apns:test` without `--sandbox` sends to `APNS_ENVIRONMENT`.
- From the security review: `InvalidDeviceToken` is a 422; `RetryPush` sends to the device as
  registered when it runs, and stores its push encrypted; any error after a notification's devices
  were tried fails it for good; the provider token's cache key has the key's fingerprint.
- From the dogfood: `owner_type` is the model's morph name (`user`), not its table;
  `.environment(..)` takes an `Option`; `forget_push_device` and the fake's methods take a `String`
  or a `&str`; `testing::apns()` needs no settings and its assertions are named as the framework's
  fakes'; `ApnsMessage::headers()` beside `payload()`; the events are plain structs;
  `InvalidDeviceToken` at registration is an `InvalidInput` on `token`; `RetryPush`'s waits have
  jitter.

0.1 sends to Apple's push service (APNs). FCM comes later, as a second channel next to `Apns`, with
the same device registry.

## What the framework gives a push channel

Laravel Rust 0.4 has package notification channels: a unit struct with
`#[notification::channel(name = "..")]` on an `impl` holding `async fn send(route, message)`, and an
optional `fn check(&message)` that runs when the notification builds the message. A notification
sends through it with a `#[via(Channel)]` method, and the notifiable implements
`Receives<Channel>` to return its route. `notification::fake()` records the built message, and
`sent.message::<Apns>()` reads it back. A queued notification is one framework job per notifiable
and channel, with three tries 10 seconds and then a minute apart.

The framework's HTTP client is reqwest built without `http2`. APNs speaks HTTP/2 only. This crate
turns on reqwest's `http2` feature, and Cargo's feature unification gives the framework's client
HTTP/2, so `client::fake()`, tracing and the HTTP client's logs keep working (the spike, in the
decisions log). Requests force HTTP/2 (`http2_prior_knowledge`), so a proxy that only speaks HTTP/1.1
fails at once with a clear error rather than a parse error.

## Install and configure

```toml
laravel-push-notifications = "0.1"
```

```rust
// src/app.rs
Application::configure().with_providers(|providers| {
    providers.add(laravel_push_notifications::PushNotificationsServiceProvider::new());
});
```

```ini
APNS_KEY_ID=ABC123DEFG
APNS_TEAM_ID=DEF123GHIJ
APNS_BUNDLE_ID=com.example.family
APNS_PRIVATE_KEY_PATH=storage/apns/AuthKey_ABC123DEFG.p8
# Builds from Xcode get sandbox tokens; TestFlight and the App Store get production ones.
APNS_ENVIRONMENT=sandbox
```

| Variable | Default | What it is |
| --- | --- | --- |
| `APNS_KEY_ID` | none | The 10-character Key ID of the APNs auth key (Certificates, Identifiers & Profiles → Keys). |
| `APNS_TEAM_ID` | none | The 10-character Team ID (Membership details). |
| `APNS_BUNDLE_ID` | none | The app's bundle ID, sent as the `apns-topic`. |
| `APNS_PRIVATE_KEY` | none | The `.p8` file's text, `-----BEGIN PRIVATE KEY-----` included; line breaks may be written `\n`. For hosts that take secrets as variables, such as Laravel Cloud. |
| `APNS_PRIVATE_KEY_PATH` | none | The `.p8` file, relative to the app's base path. Set this or `APNS_PRIVATE_KEY`, not both. |
| `APNS_ENVIRONMENT` | `production` | `production` or `sandbox`: where pushes go when the device doesn't say. |

The app boots without any of these, so tests and local runs without a key work, and the first push
then fails with the variable to set. A key that is set but isn't a P-256 key in PKCS#8 PEM, or both
key variables set, stops the app at boot with what to fix.

`ApnsConfig` is a config section, and `ApnsConfig::from_env(&env)` builds one for tests. Its
`Debug` redacts the key.

## Sending a push

```rust
use laravel::notification;
use laravel_push_notifications::{Apns, ApnsMessage};

pub struct TaskAssigned {
    pub task: Task,
}

#[notification]
impl TaskAssigned {
    #[via(Apns)]
    fn apns(&self, _user: &User) -> ApnsMessage {
        ApnsMessage::new()
            .title("Assigned to you")
            .body(&self.task.title)
            .thread_id(format!("list-{}", self.task.list_id))
            .data("task_id", self.task.id)
    }
}

notification::to(&user).queue(TaskAssigned { task }).await?;
```

The framework's `notification::to(&user).queue(..)` (or `.send(..)` to send now) is the one way
to send, as for mail and SMS. A `user.notify(..)` would belong to the framework, for every channel;
it is in package-gaps.md for the owner.

A plain string is a push with that body, so the shortest notification method is one line:

```rust
#[via(Apns)]
fn apns(&self, _user: &User) -> String {
    format!("{} is ready to check.", self.capture.title)
}
```

### Where it goes: `Receives<Apns>`

```rust
use laravel::notification::Receives;
use laravel_push_notifications::{Apns, Devices, HasPushDevices};

impl HasPushDevices for User {}

impl Receives<Apns> for User {
    fn route(&self) -> Option<Devices> {
        Some(Devices::of(self))
    }
}
```

`Devices::of(&user)` sends to the user's registered devices that aren't disabled, read from
`push_devices` when the push goes out (so a queued push skips a device disabled in the meantime,
and reaches one registered in the meantime). An app that keeps tokens itself returns
`Devices::tokens(self.apns_tokens.clone())`; those go to `APNS_ENVIRONMENT` with `APNS_BUNDLE_ID`.
`None` skips the channel for that notifiable, as every framework channel does.

The framework can't implement `Receives<Apns>` for every `HasPushDevices` model (Rust's orphan
rule), so the app writes these three lines once per notifiable type.

## The message: `ApnsMessage`

Every option of Apple's payload and headers that 0.1 covers, as one fluent builder. Each method
returns `Self`.

| Method | Sends | Notes |
| --- | --- | --- |
| `ApnsMessage::new()` | an alert push, priority 10 | |
| `ApnsMessage::background()` | `content-available: 1`, push type `background`, priority 5 | No alert, badge or sound (Apple drops a background push that has one). |
| `.title(..)`, `.subtitle(..)`, `.body(..)` | `aps.alert.title`, `.subtitle`, `.body` | |
| `.badge(n)` | `aps.badge` | `0` clears the badge. |
| `.sound("default")` | `aps.sound` | A file in the app bundle, or `default`. |
| `.thread_id(..)` | `aps.thread-id` | Groups notifications on the device. |
| `.category(..)` | `aps.category` | The app's `UNNotificationCategory` identifier, for its actions. |
| `.interruption_level(InterruptionLevel::TimeSensitive)` | `aps.interruption-level` | `Passive`, `Active` (Apple's default), `TimeSensitive`, `Critical`. |
| `.relevance_score(0.8)` | `aps.relevance-score` | 0 to 1, for the notification summary. |
| `.mutable_content()` | `aps.mutable-content: 1` | Lets a notification service extension change it. |
| `.content_available()` | `aps.content-available: 1` | Wakes the app too; `background()` sets it. |
| `.data("task_id", 42)` | a top-level key next to `aps` | Any `Serialize` value; the key can't be `aps`. |
| `.priority(5)` | `apns-priority` | `10` (now), `5` (when the device saves power) or `1` (lowest). |
| `.expires_at(laravel::now() + 1.hour())` | `apns-expiration` | APNs keeps trying an offline device until then; without it, it tries once. |
| `.collapse_id("list-42")` | `apns-collapse-id` | A newer push with the same ID replaces the older one on the device; 64 bytes at most. |
| `.topic("com.example.family.watchkitapp")` | `apns-topic` | Instead of the device's topic or `APNS_BUNDLE_ID`. |

The message is checked when the notification builds it (the channel's `check`), so a mistake fails
in the code that sends it and in the app's tests, not on the queue worker: the 4 KB payload limit
(the encoded JSON, as APNs counts it), a priority other than 1, 5 or 10, a background push with an
alert, a relevance score outside 0 to 1, a collapse ID over 64 bytes, a data key `aps`, an empty
alert push. Each error says what to change, as in "The push payload is 4,213 bytes, over APNs's
4,096: shorten the body or send an ID the app fetches the rest with".

Not in 0.1: localized alert keys (`title-loc-key`, `loc-args`), critical alert sound dictionaries,
`target-content-id`, `filter-criteria`, Live Activities, VoIP and Safari web push. Each is a method
or a channel later, with no change to what's here.

## The device registry

An optional table, `push_devices`, which the provider migrates:

| Column | Type | Notes |
| --- | --- | --- |
| `id` | big integer, primary | |
| `owner_type` | string | The owner model's table, as laravel-rewards stores owners. |
| `owner_id` | big integer | The owner's key. |
| `token` | string(200), unique | The device token, in lowercase hex. |
| `environment` | string(10) | `production` or `sandbox`. |
| `topic` | string, nullable | The bundle ID it was registered for; `APNS_BUNDLE_ID` when null. |
| `last_seen_at` | timestamp | When the app last registered it. |
| `disabled_at` | timestamp, nullable | When APNs said the token is dead. |
| `created_at`, `updated_at` | timestamps | |

```rust
// POST /devices, from the app at every launch, as Apple advises.
user.register_push_device(&input.token).await?;
user.register_push_device(&input.token).sandbox().await?;    // an Xcode build
user.register_push_device(&input.token).topic("com.example.family.widget").await?;

// When the user signs out on that device.
user.forget_push_device(&input.token).await?;

// Their devices, as a query.
let devices: Vec<PushDevice> = user.push_devices().get().await?;
```

- **`register_push_device` is an upsert on the token.** A token that moves to another user (sign
  out, sign in as someone else) moves with its row. Registering again sets `last_seen_at`, clears
  `disabled_at`, and takes the new environment and topic, so a device APNs disabled by mistake (a
  sandbox token sent to production) comes back the next time the app launches.
- **Disabling is conditional and happens once.** APNs answers 410 `Unregistered` or `ExpiredToken`
  with the time it last saw the token dead, and 400 `BadDeviceToken` without one. The channel runs
  `update push_devices set disabled_at = now where token = ? and disabled_at is null and
  last_seen_at < {that time, or when the push was sent}`. A device that registered again after
  APNs saw the token dead stays on, and when several servers get the same 410 at once, one update
  changes the row and only that server dispatches `DeviceDisabled`.
- `HasPushDevices` is implemented with an empty `impl`, for a model whose key is `i64` or `u64`, as
  laravel-rewards' `HasPoints`. UUID keys aren't in 0.1. (As built: any key, above.)
- `PushDevice` is a model: `PushDevice::query()`, `device.disabled()`, `device.sandbox()`.

The registry is the `devices` feature, on by default. Without it the crate doesn't need the
database, `Devices::of` and `HasPushDevices` don't exist, and dead tokens are only reported by
`DeviceDisabled` for the app to delete.

## Retries, on the queue

One push to a user is one request per device, sent at once over the shared HTTP/2 connection (16 at
a time). Each device's answer is handled alone:

| APNs answers | What happens |
| --- | --- |
| 200 | `PushSent`. |
| 410 `Unregistered`, `ExpiredToken`; 400 `BadDeviceToken` | The device is disabled (above) and `DeviceDisabled` dispatched. |
| 429 `TooManyRequests`, 500, 503, a connection failure, a timeout | `RetryPush` for that device alone, on the queue: 5 tries, 10 s, 1 min, 5 min, then 30 min apart, and none after the message's `expires_at`. |
| 403 `ExpiredProviderToken` | A new provider token, and the request again, once. |
| Any other 4xx (`BadTopic`, `PayloadTooLarge`, `InvalidProviderToken`, `TopicDisallowed`, ..) | `PushFailed`, and the send returns `Error::Refused` with what to fix. The queue doesn't retry it. |

So a 503 for one of a user's three devices retries that device, and never sends the other two a
second copy, which retrying the framework's whole delivery would. The channel's own `send` succeeds
once every device is sent, disabled or handed to `RetryPush`, so the framework's delivery job never
retries a set that partly went out.

`RetryPush` is a public job, so a test can `queue::fake()` and `assert_pushed::<RetryPush>()`.

## The provider token

An ES256 JWT (`alg: ES256`, `kid` = key ID; claims `iss` = team ID, `iat`), signed with the `.p8`
key, which never leaves the process.

- **Shared by every server.** It's kept in the app's default cache store for 50 minutes, under
  `laravel-push-notifications:apns-token:{team}:{key}`, encrypted with `APP_KEY`. A server that
  finds none signs one and stores it with `cache::add`, so when several servers find none at once,
  one token wins and all of them use it. Apple refuses a token over an hour old, and refuses
  (`TooManyProviderTokenUpdates`) a provider that changes tokens more often than every 20 minutes;
  one shared token every 50 minutes stays inside both on any number of servers.
- Each server also remembers the token in memory until it is 50 minutes old, so a push doesn't read
  the cache.
- If the cache can't be read or written, the server signs and uses its own token, logs a warning,
  and the push still goes. (laravel-rust 0.3's database store deadlocked on `add` under MySQL;
  this keeps a cache problem from stopping pushes.)
- A 403 `ExpiredProviderToken` (a stopped clock, or a cache that kept a token too long) drops the
  token everywhere and signs a new one.

None of this is public: there's nothing to call or configure.

## Events

All three are `laravel::event::Event`s with `Serialize`/`Deserialize`, so listeners may be queued.

| Event | Fields | When |
| --- | --- | --- |
| `PushSent` | `token`, `apns_id`, `owner: Option<Owner>` | APNs accepted the push for a device. |
| `PushFailed` | `token`, `status`, `reason`, `apns_id`, `owner` | APNs refused it for a reason other than a dead token, or `RetryPush` ran out of tries. |
| `DeviceDisabled` | `token`, `reason`, `owner` | APNs said the token is dead, once per token, after the registry disabled it. |

`Owner` is `{ owner_type: String, owner_id: i64 }`, `None` for `Devices::tokens`. A listener that
fails is reported and doesn't fail the push (it was sent).

## Testing an app

The framework's notification fake works as for any channel:

```rust
let notifications = notification::fake();
// ...
notifications.assert_sent_to_where::<TaskAssigned>(&user, |sent| {
    sent.message::<Apns>().is_some_and(|push| push.title() == Some("Assigned to you"))
});
```

`ApnsMessage` has getters for what a test asks (`title`, `body`, `badge`, `data::<T>(key)`,
`payload()` as the JSON APNs gets).

To test the channel itself, the device registry or a listener, `testing::apns()` answers APNs
requests (it is `client::fake()` with APNs's answers) and records them:

```rust
use laravel_push_notifications::testing;

let apns = testing::apns().unregistered(&old_token);
notification::to(&user).send(TaskAssigned { task }).await?;

apns.assert_sent_to(&new_token, |push| push.body() == Some("Buy milk"));
assert!(user.push_devices().get().await?.iter().all(|device| device.token != old_token || device.disabled()));
```

Its answers: `.unregistered(token)`, `.bad_device_token(token)`, `.too_many_requests(token)`,
`.unavailable()`, `.refuse(reason, status)`. Every other request gets a 200 with an `apns-id`.

## Commands

- `apns:test {token} [--sandbox] [--topic ..] [--body ..]` sends one push now and prints APNs's
  answer, for checking the key and a device from a terminal: `Sent (apns-id 7D9A..)`, or the
  refusal with what to fix.

## Errors

`laravel_push_notifications::Error`, inside the `laravel::Error` a send returns
(`error.downcast_ref::<Error>()`), `#[non_exhaustive]`. Returned from a handler, `Refused` is a 502
and the others 500. Each message ends with what to do.

| Variant | When |
| --- | --- |
| `NotConfigured { variable }` | A push with `APNS_KEY_ID`, `APNS_TEAM_ID`, `APNS_BUNDLE_ID` or a key unset. |
| `InvalidKey { reason }` | The key isn't a P-256 key in PKCS#8 PEM, or both key variables are set (at boot). |
| `KeyFile { path, reason }` | `APNS_PRIVATE_KEY_PATH` can't be read (at boot). |
| `InvalidMessage { reason }` | The message breaks a rule above (when it's built). |
| `PayloadTooLarge { size }` | The payload is over 4,096 bytes (when it's built). |
| `InvalidDeviceToken { token }` | A token that isn't hex (at registration, and for `Devices::tokens` at send). |
| `Refused { status, reason, apns_id }` | APNs refused the push for a reason a retry can't change. |

## Why it looks like this

- **`Apns`, `ApnsMessage`**: Apple's own name for the service (laravel-notification-channels/apn
  says `Apn`; the HTTP/2 API is "APNs"). FCM will be `Fcm` and `FcmMessage`, next to them.
- **`HasPushDevices` and `Devices::of`**: the registry belongs to the app's models, as Cashier's
  `Billable` and laravel-rewards' `HasPoints` do, and the route stays a key, not a list of tokens,
  so the device list is read when the push goes out.
- **Per-device environment and topic**: one server sends to TestFlight (production) and Xcode
  (sandbox) builds, and to an app's widget or watch extension, without a second configuration.
- **Retries per device as a job of our own**: the framework's channel delivery retries the whole
  route, which would send a second copy to devices that already got it.
- **Shared, encrypted provider token**: the owner's rule that the package is safe on any number of
  servers; neither laravel-apn nor laravel-rust-apn shares it.
- **The framework's HTTP client, not our own**: `client::fake()`, tracing and logs work, and the
  spike showed it reaches APNs over HTTP/2.

## Not in 0.1

FCM, Live Activities, VoIP pushes, Safari and web push, certificate (`.p12`) authentication,
localized alert keys, broadcast channels (iOS 18), a prune command for disabled devices, UUID owner
keys.
