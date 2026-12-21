# laravel-push-notifications

Push notifications for [Laravel Rust](https://laravel.com/rust): an APNs notification channel over
HTTP/2 with a fluent message builder, a device registry that disables dead tokens once, retries
per device on the queue, events, and a fake APNs for tests. Safe on any number of servers.

## At a glance

```rust,no_run
// Cargo.toml:  laravel-push-notifications = "0.1"
// src/app.rs:  providers.add(laravel_push_notifications::PushNotificationsServiceProvider::new());
// .env:        APNS_KEY_ID, APNS_TEAM_ID, APNS_BUNDLE_ID, APNS_PRIVATE_KEY_PATH=storage/apns/AuthKey_ABC123DEFG.p8
use laravel::notification;
use laravel::notification::Receives;
use laravel_push_notifications::{Apns, ApnsMessage, Devices, HasPushDevices};
# #[laravel::model::model] pub struct User { pub id: u64 }

impl HasPushDevices for User {}            // its devices, in `push_devices`, which `migrate` creates
impl Receives<Apns> for User {
    fn route(&self) -> Option<Devices> { Some(Devices::of(self)) }
}

pub struct TaskAssigned { pub title: String }

#[notification]
impl TaskAssigned {
    #[via(Apns)]
    fn apns(&self, _user: &User) -> ApnsMessage {
        ApnsMessage::new().title("Assigned to you").body(&self.title).data("task_id", 42)
    }
}

# async fn example(user: User, token: String) -> laravel::Result<()> {
user.register_push_device(token).await?;   // from the app, at every launch
notification::to(&user).queue(TaskAssigned { title: "Buy milk".into() }).await?;
// A dead token disables its device, once; a busy APNs retries that device alone, on the queue.
# Ok(()) }
```

`docs/api.md` has the reference: every public item, message option, setting, event and error.

- [Install](#install)
- [Register devices](#register-devices)
- [Send a push](#send-a-push)
- [Write the message](#write-the-message)
- [Keep the tokens yourself](#keep-the-tokens-yourself)
- [Dead tokens, retries and errors](#dead-tokens-retries-and-errors)
- [Listen for what became of a push](#listen-for-what-became-of-a-push)
- [Check a device from a terminal](#check-a-device-from-a-terminal)
- [Run on many servers](#run-on-many-servers)
- [Test your application](#test-your-application)
- [Coming from Laravel PHP](#coming-from-laravel-php)
- [What isn't supported yet](#what-isnt-supported-yet)

## Install

Requirements: Rust 1.99 and `laravel-rust` 0.4.0 with a database driver, for the device registry.

```toml
[dependencies]
laravel-push-notifications = "0.1"
```

Register the provider in `src/app.rs`, and run `migrate` for the `push_devices` table:

```rust,no_run
use laravel::Application;

Application::configure().with_providers(|providers| {
    providers.add(laravel_push_notifications::PushNotificationsServiceProvider::new());
});
```

Then give it an APNs auth key, from Certificates, Identifiers & Profiles → Keys:

```ini
APNS_KEY_ID=ABC123DEFG
APNS_TEAM_ID=DEF123GHIJ
APNS_BUNDLE_ID=com.example.family
APNS_PRIVATE_KEY_PATH=storage/apns/AuthKey_ABC123DEFG.p8
# Builds run from Xcode have sandbox tokens; TestFlight and the App Store have production ones.
APNS_ENVIRONMENT=production
```

On a host that takes secrets as variables, set `APNS_PRIVATE_KEY` to the `.p8` file's text
instead, line breaks written `\n` if need be. The application starts without any of these, so
tests and local runs need no key, and a push then fails with the variable to set. A key that
can't sign stops the application at startup, with what to fix.

## Register devices

```rust,no_run
use laravel_push_notifications::HasPushDevices;

# async fn example(user: impl HasPushDevices, token: &str) -> laravel::Result<()> {
user.register_push_device(token).await?;
# Ok(()) }
```

The app sends its token at every launch, as Apple advises, and registering again is an upsert on
the token: it moves the token to this user if someone else had it, and turns a disabled device back
on. So whoever has a device's token can take its pushes: register only for the signed-in user, rate
limit the route, and keep tokens out of logs and of what other users see. Say when the device
isn't the default, from a list on the server, not a topic the request names:

```rust,no_run
# use laravel_push_notifications::{HasPushDevices, PushDevice};
# async fn example(user: impl HasPushDevices, token: &str) -> laravel::Result<()> {
user.register_push_device(token).sandbox().await?;                              // a build run from Xcode
user.register_push_device(token).topic("com.example.family.widget").await?;     // the app's widget
user.forget_push_device(token).await?;                                          // signed out on that device
let devices: Vec<PushDevice> = user.push_devices().get().await?;
# Ok(()) }
```

`HasPushDevices` takes a model keyed by an integer, a UUID or a ULID, with an empty `impl`.

## Send a push

```rust,no_run
use laravel::notification;
use laravel::notification::Receives;
use laravel_push_notifications::{Apns, Devices, HasPushDevices};
# #[laravel::model::model] pub struct User { pub id: u64 }
# impl HasPushDevices for User {}
# pub struct TaskAssigned;
# #[notification]
# impl TaskAssigned { #[via(Apns)] fn apns(&self, _: &User) -> String { "Buy milk".into() } }

impl Receives<Apns> for User {
    fn route(&self) -> Option<Devices> {
        Some(Devices::of(self))
    }
}

# async fn example(user: User) -> laravel::Result<()> {
notification::to(&user).queue(TaskAssigned).await?;    // or .send(..) to send now
# Ok(()) }
```

The notification's `#[via(Apns)]` method returns an `ApnsMessage`, or a `String` for a push with
that body:

```rust,no_run
# use laravel::notification;
# use laravel_push_notifications::{Apns, Devices};
# #[laravel::model::model] pub struct User { pub id: u64 }
# impl notification::Receives<Apns> for User { fn route(&self) -> Option<Devices> { None } }
# pub struct CaptureReady { pub title: String }
#[notification]
impl CaptureReady {
    #[via(Apns)]
    fn apns(&self, _user: &User) -> String {
        format!("{} is ready to check.", self.title)
    }
}
```

`Devices::of(&user)` reads the user's devices when the push goes out, so a queued push skips a
device disabled in the meantime and reaches one registered since. Each device gets its push with
its own environment and topic, 16 at a time over one HTTP/2 connection.

## Write the message

```rust,no_run
use laravel::time::ToSpan;
use laravel_push_notifications::{ApnsMessage, InterruptionLevel};

# fn example() {
let message = ApnsMessage::new()
    .title("Assigned to you")
    .body("Buy milk")
    .badge(3)
    .sound("default")
    .thread_id("list-42")                                   // groups them on the device
    .interruption_level(InterruptionLevel::TimeSensitive)
    .data("task_id", 42)                                    // a key next to `aps`, for the app
    .expires_at(laravel::now() + 1.hour())                  // APNs keeps trying until then
    .collapse_id("list-42");                                // a newer one replaces it
# }
```

`ApnsMessage::background()` wakes the app without showing anything (`content-available`, push type
`background`, priority 5). The message is checked when the notification builds it, so a mistake
fails in the code that sends it and in your tests: the 4 KB payload limit, a priority other than
1, 5 or 10, a background push with an alert, and the rest in `docs/api.md`, each with what to
change.

## Keep the tokens yourself

```rust,no_run
use laravel::notification::Receives;
use laravel_push_notifications::{Apns, Devices};
# pub struct Team { pub apns_tokens: Vec<String> }

impl Receives<Apns> for Team {
    fn route(&self) -> Option<Devices> {
        Some(Devices::tokens(self.apns_tokens.clone()))
    }
}
```

Those go to `APNS_ENVIRONMENT` with `APNS_BUNDLE_ID`. The registry doesn't know them, so a dead one
is only reported, by `DeviceDisabled`, for you to delete. Without the `devices` feature (on by
default) the crate needs no database and this is the only route.

## Dead tokens, retries and errors

```rust,no_run
use laravel_push_notifications::Error;

# async fn example(send: impl Future<Output = laravel::Result<()>>) {
if let Err(error) = send.await {
    if let Some(Error::Refused { reason, .. }) = error.downcast_ref::<Error>() {
        // APNs refused the push: `reason` is Apple's, such as `BadTopic`, and the message says what to fix.
    }
}
# }
```

Each device's answer is handled on its own:

| APNs answers | What happens |
| --- | --- |
| 200 | `PushSent` |
| 410 `Unregistered` or `ExpiredToken`, 400 `BadDeviceToken` | The device is disabled, unless the app registered it again since APNs found it dead, and `DeviceDisabled` |
| 429 `TooManyRequests`, 5xx, no answer | `RetryPush` for that device alone, as registered then, and not once it's someone else's or forgotten: 5 tries, 10 seconds, a minute, 5 minutes and 30 minutes apart, none after `expires_at`, then `PushFailed` |
| 403 `ExpiredProviderToken` | A new provider token, and the push again, once |
| Any other 4xx, such as `BadTopic` | `PushFailed`, and the send fails with `Error::Refused` |

A queued notification that fails isn't tried again: what another try can help, `RetryPush` tries
for that device alone, and trying the whole notification again would send the other devices a
second copy.

A queued notification's message, its text included, waits in the queue's storage until it's sent,
as a queued mail does, and stays in `failed_jobs` if it fails. `RetryPush` keeps its push's text and
token encrypted with `APP_KEY`. For text that mustn't wait in the queue, queue a job of your own
that carries IDs and sends the notification with `.send(..)`.

## Listen for what became of a push

```rust,no_run
use laravel::event::{Event, listener};
use laravel_push_notifications::DeviceDisabled;

#[listener]
pub async fn log_dead_token(event: Event<DeviceDisabled>) {
    tracing::info!(reason = %event.reason, owner = ?event.owner, "device disabled");
}
```

`PushSent`, `PushFailed` and `DeviceDisabled` name the token and its owner, and are queueable, so
`#[listener(queued)]` works. A listener that fails is reported and doesn't fail the push: it went
out.

## Check a device from a terminal

```sh
./app apns:test 6d2c1bb3a3e0f2f8... --sandbox --body "Hello from the server"
```

It sends one push now and prints APNs's answer, `Sent (apns-id 7D9A84EC-..)` or what to fix: a
sandbox token sent to production, a removed app, a wrong topic. `--topic` sends to another bundle
ID.

## Run on many servers

Nothing to set up. The provider token is signed by one server and shared through the cache,
encrypted with `APP_KEY`, so Apple sees one token every 50 minutes however many servers push. When
several servers hear that a token is dead at once, one of them disables the device and dispatches
`DeviceDisabled`. Registering one token from several requests at once leaves one row. Retries are
jobs on the queue, so any worker runs them.

## Test your application

The framework's notification fake records the message before anything is sent, so your tests need
no key. Read it with `payload()`, the JSON APNs would get:

```rust,no_run
use laravel::notification;
use laravel_push_notifications::Apns;
# use laravel_push_notifications::{Devices, HasPushDevices};
# #[laravel::model::model] pub struct User { pub id: u64 }
# impl HasPushDevices for User {}
# impl notification::Receives<Apns> for User { fn route(&self) -> Option<Devices> { Some(Devices::of(self)) } }
# pub struct TaskAssigned;
# #[notification]
# impl TaskAssigned { #[via(Apns)] fn apns(&self, _: &User) -> String { "Buy milk".into() } }

# async fn example(user: User) {
let notifications = notification::fake();
// ... the code under test notifies the user ...
notifications.assert_sent_to_where::<TaskAssigned>(&user, |sent| {
    sent.message::<Apns>().is_some_and(|push| push.payload()["aps"]["alert"]["title"] == "Assigned to you")
});
# }
```

To test the sending itself, the registry or your listeners, `testing::apns()` answers APNs's
requests (it's `client::fake()` with APNs's answers) and records them. Every push gets a 200,
unless you say:

```rust,no_run
use laravel_push_notifications::{HasPushDevices, testing};
# #[laravel::model::model] pub struct User { pub id: u64 }
# impl HasPushDevices for User {}

# async fn example(user: User, old_token: &str, new_token: &str) -> laravel::Result<()> {
let apns = testing::apns().unregistered(old_token);   // .bad_device_token, .too_many_requests, .unavailable, .refuse
// ... the code under test notifies the user ...
apns.assert_sent_to(new_token, |push| push.payload["aps"]["alert"]["body"] == "Buy milk");
assert!(user.push_devices().get().await?.iter().all(|device| device.token != old_token || device.disabled()));
# Ok(()) }
```

## Coming from Laravel PHP

| laravel-notification-channels/apn | Here |
| --- | --- |
| `via()` returns `[ApnChannel::class]`, and `toApn($notifiable)` | `#[via(Apns)] fn apns(&self, user: &User)` |
| `ApnMessage::create()->badge(1)->title(..)->body(..)` | `ApnsMessage::new().badge(1).title(..).body(..)` |
| `routeNotificationForApn()` returns the tokens | `Receives<Apns>` returns `Devices::of(self)` or `Devices::tokens(..)` |
| `APN_KEY_ID`, `APN_TEAM_ID`, `APN_BUNDLE_ID`, `APN_PRIVATE_KEY` | `APNS_KEY_ID`, `APNS_TEAM_ID`, `APNS_BUNDLE_ID`, `APNS_PRIVATE_KEY` or `APNS_PRIVATE_KEY_PATH` |
| `APN_PRODUCTION=false` | `APNS_ENVIRONMENT=sandbox`, or `.sandbox()` per device |

## What isn't supported yet

- FCM, as a second channel next to `Apns` with the same registry.
- Live Activities, VoIP pushes, Safari and web push, broadcast channels.
- Certificate (`.p12`) authentication: only auth keys.
- Localized alert keys (`title-loc-key`, `loc-args`), critical alert sound dictionaries,
  `target-content-id` and `filter-criteria`.
- A command that prunes disabled devices.

Testing the crate: `cargo test --features laravel/database-sqlite` runs on SQLite;
`TEST_DATABASE_URL` runs the database tests on PostgreSQL or MySQL. No test reaches Apple but one,
which is ignored.
