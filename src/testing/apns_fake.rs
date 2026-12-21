use std::sync::{Arc, Mutex, PoisonError};

use laravel::http::client::{self, FakeResponse, HttpFake, Request};
use serde_json::{Value, json};

use crate::Environment;

/// The path of a push to a device, on either APNs.
const PUSH_PATH: &str = "push.apple.com/3/device/";

/// Answer this application's APNs requests, and record them: the framework's `client::fake()`,
/// with APNs's answers. Every push gets a `200` with an `apns-id`, except those the fake is told
/// to answer otherwise.
///
/// Keep the returned fake alive while the test sends: dropping it restores real requests.
///
/// ```no_run
/// use laravel::notification;
/// use laravel_push_notifications::testing;
/// # use laravel_push_notifications::{Apns, ApnsMessage, Devices};
/// # pub struct User;
/// # impl laravel::notification::Receives<Apns> for User {
/// #     fn route(&self) -> Option<Devices> { Some(Devices::tokens(["6d2c"])) }
/// # }
/// # pub struct TaskAssigned;
/// # #[notification]
/// # impl TaskAssigned { #[via(Apns)] fn apns(&self, _: &User) -> ApnsMessage { "Buy milk".into() } }
///
/// # async fn example(user: User, old_token: &str, new_token: &str) -> laravel::Result<()> {
/// let apns = testing::apns().unregistered(old_token);
///
/// notification::to(&user).send(TaskAssigned).await?;
///
/// apns.assert_sent_to(new_token, |push| push.payload["aps"]["alert"]["body"] == "Buy milk");
/// # Ok(()) }
/// ```
///
/// # Panics
///
/// Panics outside a request, a command, or an application scope, as `client::fake()` does.
#[track_caller]
pub fn apns() -> ApnsFake {
    let answers = Arc::new(Mutex::new(Vec::new()));
    let http = client::fake().with(&format!("{PUSH_PATH}*"), {
        let answers = Arc::clone(&answers);
        move |request: &Request| answer(&answers, request)
    });

    ApnsFake { http, answers }
}

/// A fake APNs, which [`apns`] starts. Its answers apply to every push for as long as it's
/// alive, and a token's own answer comes before one for every push.
#[must_use = "bind the fake to a name, as in `let apns = testing::apns();`: dropping it restores real requests"]
pub struct ApnsFake {
    http: HttpFake,
    answers: Arc<Mutex<Vec<Answer>>>,
}

/// One way the fake answers, for one token or for every push.
struct Answer {
    token: Option<String>,
    status: u16,
    reason: String,
}

impl ApnsFake {
    /// Answer pushes to `token` with a 410 `Unregistered`, as APNs does once the app is removed
    /// from the device, stamped with the time of the push: the registry disables the device.
    ///
    /// ```no_run
    /// # fn example(old_token: &str) {
    /// let apns = laravel_push_notifications::testing::apns().unregistered(old_token);
    /// # }
    /// ```
    pub fn unregistered(self, token: &str) -> Self {
        self.answer(Some(token), 410, "Unregistered")
    }

    /// Answer pushes to `token` with a 400 `BadDeviceToken`, as APNs does for a sandbox token sent
    /// to production, or the other way around: the registry disables the device.
    ///
    /// ```no_run
    /// # fn example(token: &str) {
    /// let apns = laravel_push_notifications::testing::apns().bad_device_token(token);
    /// # }
    /// ```
    pub fn bad_device_token(self, token: &str) -> Self {
        self.answer(Some(token), 400, "BadDeviceToken")
    }

    /// Answer pushes to `token` with a 429 `TooManyRequests`, APNs's limit on pushes to one
    /// device: the push to it goes to [`RetryPush`](crate::RetryPush).
    ///
    /// ```no_run
    /// # fn example(token: &str) {
    /// let apns = laravel_push_notifications::testing::apns().too_many_requests(token);
    /// # }
    /// ```
    pub fn too_many_requests(self, token: &str) -> Self {
        self.answer(Some(token), 429, "TooManyRequests")
    }

    /// Answer every push with a 503 `ServiceUnavailable`: each goes to
    /// [`RetryPush`](crate::RetryPush).
    ///
    /// ```no_run
    /// let apns = laravel_push_notifications::testing::apns().unavailable();
    /// ```
    pub fn unavailable(self) -> Self {
        self.answer(None, 503, "ServiceUnavailable")
    }

    /// Refuse every push with APNs's `reason` and `status`, such as `BadTopic` and `400`: the
    /// send fails with [`Error::Refused`](crate::Error::Refused).
    ///
    /// ```no_run
    /// let apns = laravel_push_notifications::testing::apns().refuse("BadTopic", 400);
    /// ```
    pub fn refuse(self, reason: &str, status: u16) -> Self {
        self.answer(None, status, reason)
    }

    /// The pushes APNs got while the fake was alive, in order.
    ///
    /// ```no_run
    /// # fn example(apns: laravel_push_notifications::testing::ApnsFake) {
    /// let tokens: Vec<String> = apns.sent().into_iter().map(|push| push.token).collect();
    /// # }
    /// ```
    #[must_use]
    pub fn sent(&self) -> Vec<SentPush> {
        self.http
            .sent()
            .iter()
            .filter(|request| request.url().contains(PUSH_PATH))
            .map(SentPush::from_request)
            .collect()
    }

    /// Assert that a push to `token` matches `predicate`.
    ///
    /// ```no_run
    /// # fn example(apns: laravel_push_notifications::testing::ApnsFake, token: &str) {
    /// apns.assert_sent_to(token, |push| push.payload["aps"]["alert"]["title"] == "Assigned to you");
    /// # }
    /// ```
    ///
    /// # Panics
    ///
    /// Panics when no push to `token` matches, listing the pushes APNs got.
    #[track_caller]
    pub fn assert_sent_to(&self, token: &str, predicate: impl Fn(&SentPush) -> bool) -> &Self {
        let sent = self.sent();
        assert!(
            sent.iter()
                .any(|push| push.token.eq_ignore_ascii_case(token) && predicate(push)),
            "no matching push was sent to `{token}`; APNs got: {sent:#?}"
        );
        self
    }

    fn answer(self, token: Option<&str>, status: u16, reason: &str) -> Self {
        self.answers
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .push(Answer {
                token: token.map(str::to_ascii_lowercase),
                status,
                reason: reason.to_owned(),
            });
        self
    }
}

impl std::fmt::Debug for ApnsFake {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ApnsFake")
            .field("sent", &self.sent())
            .finish_non_exhaustive()
    }
}

/// APNs's answer to `request`: the token's own, then one for every push, then a `200`.
fn answer(answers: &Mutex<Vec<Answer>>, request: &Request) -> FakeResponse {
    let token = device_token(request).to_ascii_lowercase();
    let answers = answers.lock().unwrap_or_else(PoisonError::into_inner);
    let answer = answers
        .iter()
        .find(|answer| answer.token.as_deref() == Some(token.as_str()))
        .or_else(|| answers.iter().find(|answer| answer.token.is_none()));
    let response =
        client::response().header("apns-id", &laravel::str::uuid().to_string().to_uppercase());

    match answer {
        None => response,
        // APNs stamps a 410 with when it found the token dead, in milliseconds: the next one, so a
        // device registered in this millisecond counts as registered before.
        Some(answer) if answer.status == 410 => response.status(410).json(json!({
            "reason": answer.reason,
            "timestamp": laravel::now().timestamp().as_millisecond() + 1,
        })),
        Some(answer) => response
            .status(answer.status)
            .json(json!({ "reason": answer.reason })),
    }
}

/// A push APNs got: the device, the headers, and the payload as JSON.
#[derive(Debug, Clone, PartialEq)]
#[non_exhaustive]
pub struct SentPush {
    /// The device token.
    pub token: String,
    /// Which APNs it went to.
    pub environment: Environment,
    /// `apns-topic`: the bundle ID.
    pub topic: Option<String>,
    /// `apns-push-type`: `alert` or `background`.
    pub push_type: Option<String>,
    /// `apns-priority`: 10, 5 or 1, when the push gave one.
    pub priority: Option<u8>,
    /// `apns-expiration`, in Unix seconds, when the push gave one.
    pub expiration: Option<i64>,
    /// `apns-collapse-id`, when the push gave one.
    pub collapse_id: Option<String>,
    /// The payload, as [`ApnsMessage::payload`](crate::ApnsMessage::payload) gives it.
    pub payload: Value,
}

impl SentPush {
    fn from_request(request: &Request) -> Self {
        let header = |name| request.header(name).map(str::to_owned);
        let number = |name| request.header(name).and_then(|value| value.parse().ok());

        Self {
            token: request
                .url()
                .rsplit('/')
                .next()
                .unwrap_or_default()
                .to_owned(),
            environment: if request.url().contains("sandbox") {
                Environment::Sandbox
            } else {
                Environment::Production
            },
            topic: header("apns-topic"),
            push_type: header("apns-push-type"),
            priority: number("apns-priority").and_then(|priority: i64| priority.try_into().ok()),
            expiration: number("apns-expiration"),
            collapse_id: header("apns-collapse-id"),
            payload: request.json().unwrap_or_default(),
        }
    }
}

/// The device token at the end of a push's URL.
fn device_token(request: &Request) -> &str {
    request.url().rsplit('/').next().unwrap_or_default()
}
