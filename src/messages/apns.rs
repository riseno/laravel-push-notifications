use laravel::time::Timestamp;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};

use crate::Error;
use crate::transports::apns::Push;

/// The largest payload APNs takes for an alert or background push, in bytes of encoded JSON.
const MAX_PAYLOAD: usize = 4096;

/// The longest `apns-collapse-id` APNs takes, in bytes.
const MAX_COLLAPSE_ID: usize = 64;

/// A push for Apple's push service: what the device shows, the app's own data, and how APNs
/// delivers it. Return it from a notification's `#[via(Apns)]` method.
///
/// ```
/// use laravel::time::ToSpan;
/// use laravel_push_notifications::{ApnsMessage, InterruptionLevel};
///
/// # fn example() {
/// let message = ApnsMessage::new()
///     .title("Assigned to you")
///     .body("Buy milk")
///     .thread_id("list-42")
///     .interruption_level(InterruptionLevel::TimeSensitive)
///     .data("task_id", 42)
///     .expires_at(laravel::now() + 1.hour());
///
/// assert_eq!(message.payload()["aps"]["alert"]["body"], "Buy milk");
/// assert_eq!(message.payload()["task_id"], 42);
/// # }
/// ```
///
/// A plain string is a push with that body:
///
/// ```
/// use laravel_push_notifications::ApnsMessage;
///
/// assert_eq!(ApnsMessage::from("Buy milk"), ApnsMessage::new().body("Buy milk"));
/// ```
///
/// The message is checked when the notification builds it, against APNs's rules, such as its
/// 4,096-byte payload: a message APNs would refuse fails in the code that sends it, and in the
/// app's tests, not on the queue worker.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct ApnsMessage {
    title: Option<String>,
    subtitle: Option<String>,
    body: Option<String>,
    badge: Option<u32>,
    sound: Option<String>,
    thread_id: Option<String>,
    category: Option<String>,
    interruption_level: Option<InterruptionLevel>,
    relevance_score: Option<f64>,
    mutable_content: bool,
    content_available: bool,
    data: Map<String, Value>,
    background: bool,
    priority: Option<u8>,
    /// Unix seconds.
    expiration: Option<i64>,
    collapse_id: Option<String>,
    topic: Option<String>,
}

/// How much a notification may interrupt: Apple's `interruption-level`.
///
/// ```
/// use laravel_push_notifications::{ApnsMessage, InterruptionLevel};
///
/// // Quiet hours: shown in the list, with no sound and no lit screen.
/// let message = ApnsMessage::new()
///     .body("Lists changed")
///     .interruption_level(InterruptionLevel::Passive);
/// ```
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum InterruptionLevel {
    /// Added to the notification list without lighting the screen or playing a sound.
    Passive,
    /// Shown, with a sound, as notifications are by default.
    Active,
    /// Shown at once, through Focus and scheduled summaries. The app needs the Time Sensitive
    /// Notifications capability.
    TimeSensitive,
    /// Shown and heard even when the device is muted. The app needs Apple's critical alerts
    /// entitlement.
    Critical,
}

impl ApnsMessage {
    /// A visible push, sent at once (priority 10). Give it a title, a body, a badge or a sound.
    ///
    /// ```
    /// let message = laravel_push_notifications::ApnsMessage::new().title("Letters to check");
    /// ```
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// A silent push that wakes the app to fetch new data: `content-available: 1`, push type
    /// `background`, priority 5. It can't have an alert, a badge or a sound, as Apple drops a
    /// background push that has one.
    ///
    /// ```
    /// let message = laravel_push_notifications::ApnsMessage::background().data("sync", true);
    /// ```
    #[must_use]
    pub fn background() -> Self {
        Self {
            background: true,
            content_available: true,
            ..Self::default()
        }
    }

    /// The alert's title, `aps.alert.title`.
    ///
    /// ```
    /// let message = laravel_push_notifications::ApnsMessage::new().title("Assigned to you");
    /// ```
    #[must_use]
    pub fn title(mut self, title: impl Into<String>) -> Self {
        self.title = Some(title.into());
        self
    }

    /// The line under the title, `aps.alert.subtitle`.
    ///
    /// ```
    /// let message = laravel_push_notifications::ApnsMessage::new().subtitle("Shopping");
    /// ```
    #[must_use]
    pub fn subtitle(mut self, subtitle: impl Into<String>) -> Self {
        self.subtitle = Some(subtitle.into());
        self
    }

    /// The alert's text, `aps.alert.body`.
    ///
    /// ```
    /// let message = laravel_push_notifications::ApnsMessage::new().body("Buy milk");
    /// ```
    #[must_use]
    pub fn body(mut self, body: impl Into<String>) -> Self {
        self.body = Some(body.into());
        self
    }

    /// The number on the app's icon, `aps.badge`; `0` clears it.
    ///
    /// ```
    /// let message = laravel_push_notifications::ApnsMessage::new().badge(3);
    /// ```
    #[must_use]
    pub fn badge(mut self, badge: u32) -> Self {
        self.badge = Some(badge);
        self
    }

    /// The sound, `aps.sound`: a file in the app's bundle, or `default`.
    ///
    /// ```
    /// let message = laravel_push_notifications::ApnsMessage::new().body("Buy milk").sound("default");
    /// ```
    #[must_use]
    pub fn sound(mut self, sound: impl Into<String>) -> Self {
        self.sound = Some(sound.into());
        self
    }

    /// Groups the notification with others of the same thread on the device, `aps.thread-id`.
    ///
    /// ```
    /// let message = laravel_push_notifications::ApnsMessage::new().body("Buy milk").thread_id("list-42");
    /// ```
    #[must_use]
    pub fn thread_id(mut self, thread_id: impl Into<String>) -> Self {
        self.thread_id = Some(thread_id.into());
        self
    }

    /// The app's `UNNotificationCategory` identifier, for the notification's actions,
    /// `aps.category`.
    ///
    /// ```
    /// let message = laravel_push_notifications::ApnsMessage::new().body("Buy milk").category("TASK");
    /// ```
    #[must_use]
    pub fn category(mut self, category: impl Into<String>) -> Self {
        self.category = Some(category.into());
        self
    }

    /// How much the notification may interrupt, `aps.interruption-level`. Apple's default is
    /// [`Active`](InterruptionLevel::Active).
    ///
    /// ```
    /// use laravel_push_notifications::{ApnsMessage, InterruptionLevel};
    ///
    /// let message = ApnsMessage::new()
    ///     .body("Dentist in 15 minutes")
    ///     .interruption_level(InterruptionLevel::TimeSensitive);
    /// ```
    #[must_use]
    pub fn interruption_level(mut self, level: InterruptionLevel) -> Self {
        self.interruption_level = Some(level);
        self
    }

    /// How relevant the notification is to the user, from 0 to 1, for the notification summary,
    /// `aps.relevance-score`.
    ///
    /// ```
    /// let message = laravel_push_notifications::ApnsMessage::new().body("Buy milk").relevance_score(0.8);
    /// ```
    #[must_use]
    pub fn relevance_score(mut self, score: f64) -> Self {
        self.relevance_score = Some(score);
        self
    }

    /// Lets the app's notification service extension change the notification before it's shown,
    /// `aps.mutable-content: 1`.
    ///
    /// ```
    /// let message = laravel_push_notifications::ApnsMessage::new().body("A photo").mutable_content();
    /// ```
    #[must_use]
    pub fn mutable_content(mut self) -> Self {
        self.mutable_content = true;
        self
    }

    /// Wakes the app as well as showing the notification, `aps.content-available: 1`.
    /// [`background`](Self::background) sets it for a silent push.
    ///
    /// ```
    /// let message = laravel_push_notifications::ApnsMessage::new().body("Buy milk").content_available();
    /// ```
    #[must_use]
    pub fn content_available(mut self) -> Self {
        self.content_available = true;
        self
    }

    /// A key of the app's own, next to `aps` in the payload, such as an ID the app opens. For a
    /// struct, pass `serde_json::to_value(&value)?` or `json!({..})`.
    ///
    /// ```
    /// let message = laravel_push_notifications::ApnsMessage::new()
    ///     .body("Buy milk")
    ///     .data("task_id", 42)
    ///     .data("list", "Shopping");
    /// ```
    #[must_use]
    pub fn data(mut self, key: impl Into<String>, value: impl Into<Value>) -> Self {
        self.data.insert(key.into(), value.into());
        self
    }

    /// When APNs delivers the push, `apns-priority`: `10` at once (an alert's default), `5` when
    /// the device saves power (a background push's), or `1`, the lowest.
    ///
    /// ```
    /// let message = laravel_push_notifications::ApnsMessage::new().body("Weekly summary").priority(5);
    /// ```
    #[must_use]
    pub fn priority(mut self, priority: u8) -> Self {
        self.priority = Some(priority);
        self
    }

    /// Until when APNs keeps trying a device that's offline, `apns-expiration`. Without it, APNs
    /// tries once.
    ///
    /// ```
    /// use laravel::time::ToSpan;
    ///
    /// # fn example() {
    /// let message = laravel_push_notifications::ApnsMessage::new()
    ///     .body("Dentist in 15 minutes")
    ///     .expires_at(laravel::now() + 15.minutes());
    /// # }
    /// ```
    #[must_use]
    pub fn expires_at(mut self, at: impl Into<Timestamp>) -> Self {
        self.expiration = Some(at.into().as_second());
        self
    }

    /// Replaces an earlier push with the same ID on the device, `apns-collapse-id`; 64 bytes at
    /// most.
    ///
    /// ```
    /// let message = laravel_push_notifications::ApnsMessage::new().body("3 changes").collapse_id("list-42");
    /// ```
    #[must_use]
    pub fn collapse_id(mut self, collapse_id: impl Into<String>) -> Self {
        self.collapse_id = Some(collapse_id.into());
        self
    }

    /// Sends to this bundle ID, `apns-topic`, instead of the device's or `APNS_BUNDLE_ID`, such as
    /// the app's watch app.
    ///
    /// ```
    /// let message = laravel_push_notifications::ApnsMessage::new()
    ///     .body("Buy milk")
    ///     .topic("com.example.family.watchkitapp");
    /// ```
    #[must_use]
    pub fn topic(mut self, topic: impl Into<String>) -> Self {
        self.topic = Some(topic.into());
        self
    }

    /// The payload as APNs gets it, `aps` and the app's own keys, with Apple's names: read it in
    /// tests.
    ///
    /// ```
    /// use laravel_push_notifications::ApnsMessage;
    ///
    /// let message = ApnsMessage::new().title("Assigned to you").badge(3).data("task_id", 42);
    ///
    /// assert_eq!(message.payload()["aps"]["alert"]["title"], "Assigned to you");
    /// assert_eq!(message.payload()["aps"]["badge"], 3);
    /// assert_eq!(message.payload()["task_id"], 42);
    /// ```
    #[must_use]
    pub fn payload(&self) -> Value {
        let mut alert = Map::new();
        for (key, value) in [
            ("title", &self.title),
            ("subtitle", &self.subtitle),
            ("body", &self.body),
        ] {
            if let Some(value) = value {
                alert.insert(key.into(), value.as_str().into());
            }
        }

        let mut aps = Map::new();
        if !alert.is_empty() {
            aps.insert("alert".into(), alert.into());
        }
        if let Some(badge) = self.badge {
            aps.insert("badge".into(), badge.into());
        }
        for (key, value) in [
            ("sound", &self.sound),
            ("thread-id", &self.thread_id),
            ("category", &self.category),
        ] {
            if let Some(value) = value {
                aps.insert(key.into(), value.as_str().into());
            }
        }
        if self.content_available {
            aps.insert("content-available".into(), 1.into());
        }
        if self.mutable_content {
            aps.insert("mutable-content".into(), 1.into());
        }
        if let Some(level) = self.interruption_level {
            aps.insert("interruption-level".into(), json!(level));
        }
        if let Some(score) = self.relevance_score {
            aps.insert("relevance-score".into(), json!(score));
        }

        let mut payload = Map::new();
        payload.insert("aps".into(), aps.into());
        payload.extend(self.data.clone());
        payload.into()
    }

    /// The headers APNs gets for this message, by Apple's names, as text: `apns-push-type`, and
    /// `apns-priority`, `apns-expiration`, `apns-collapse-id` and `apns-topic` when the message
    /// has them. Read them in tests, as [`payload`](Self::payload) for the payload. A push without
    /// a topic of its own goes to the device's or `APNS_BUNDLE_ID`.
    ///
    /// ```
    /// use laravel_push_notifications::ApnsMessage;
    ///
    /// let message = ApnsMessage::new().body("Milk added").collapse_id("list-42");
    /// assert_eq!(message.headers()["apns-collapse-id"], "list-42");
    /// assert_eq!(message.headers()["apns-push-type"], "alert");
    ///
    /// let sync = ApnsMessage::background().data("sync", true);
    /// assert_eq!(sync.headers()["apns-priority"], "5");
    /// assert!(sync.headers().get("apns-expiration").is_none());
    /// ```
    #[must_use]
    pub fn headers(&self) -> Value {
        let push = self.to_push();
        let mut headers: Map<String, Value> = push
            .headers()
            .map(|(name, value)| (name.into(), value.into()))
            .collect();
        if let Some(topic) = push.topic {
            headers.insert("apns-topic".into(), topic.into());
        }
        headers.into()
    }

    /// Check the message against APNs's rules, as the channel does when a notification builds it.
    pub(crate) fn check(&self) -> Result<(), Error> {
        let invalid = |reason: &str| {
            Err(Error::InvalidMessage {
                reason: reason.into(),
            })
        };
        let shows_something = self.title.is_some()
            || self.subtitle.is_some()
            || self.body.is_some()
            || self.badge.is_some()
            || self.sound.is_some();

        if self.background && shows_something {
            return invalid(
                "A background push can't have an alert, a badge or a sound, as Apple drops it: use ApnsMessage::new() for a push the user sees",
            );
        }
        if !self.background && !shows_something {
            return invalid(
                "A push needs a title, a body, a badge or a sound: add one, or use ApnsMessage::background() for a silent push that wakes the app",
            );
        }
        match self.priority {
            Some(10) if self.background => {
                return invalid(
                    "A background push goes with priority 5 or 1, as Apple requires: leave the priority out",
                );
            }
            None | Some(1 | 5 | 10) => {}
            Some(priority) => {
                return Err(Error::InvalidMessage {
                    reason: format!(
                        "The push priority is {priority}: use 10 (at once), 5 (when the device saves power) or 1 (the lowest)"
                    ),
                });
            }
        }
        if self
            .relevance_score
            .is_some_and(|score| !(0.0..=1.0).contains(&score))
        {
            return invalid("The relevance score must be from 0 to 1");
        }
        if self
            .collapse_id
            .as_ref()
            .is_some_and(|id| id.len() > MAX_COLLAPSE_ID)
        {
            return invalid(
                "The collapse ID is over APNs's 64 bytes: shorten it, such as to the list's ID",
            );
        }
        // A header can't carry them, so APNs would never get the push.
        let has_control = |value: &Option<String>| {
            value
                .as_deref()
                .is_some_and(|value| value.chars().any(char::is_control))
        };
        if has_control(&self.collapse_id) {
            return invalid(
                "The collapse ID has a line break or another control character, which an HTTP header can't carry: take it out",
            );
        }
        if has_control(&self.topic) {
            return invalid(
                "The topic has a line break or another control character: give the bundle ID alone",
            );
        }
        if self.data.contains_key("aps") {
            return invalid("The data key `aps` is Apple's: give the app's data another name");
        }
        let size = self.encoded().len();
        if size > MAX_PAYLOAD {
            return Err(Error::PayloadTooLarge { size });
        }

        Ok(())
    }

    /// The headers and the payload APNs gets for this message.
    pub(crate) fn to_push(&self) -> Push {
        Push {
            push_type: if self.background {
                "background"
            } else {
                "alert"
            }
            .into(),
            priority: self.priority.or(self.background.then_some(5)),
            expiration: self.expiration,
            collapse_id: self.collapse_id.clone(),
            topic: self.topic.clone(),
            payload: self.encoded(),
        }
    }

    /// The payload's JSON, as sent and as its size is measured.
    fn encoded(&self) -> String {
        self.payload().to_string()
    }
}

/// A push with `body` as its text.
///
/// ```
/// use laravel_push_notifications::ApnsMessage;
///
/// let message = ApnsMessage::from(format!("{} is ready to check.", "The council tax letter"));
/// ```
impl From<String> for ApnsMessage {
    fn from(body: String) -> Self {
        Self::new().body(body)
    }
}

/// A push with `body` as its text.
///
/// ```
/// use laravel_push_notifications::ApnsMessage;
///
/// let message = ApnsMessage::from("Buy milk");
/// ```
impl From<&str> for ApnsMessage {
    fn from(body: &str) -> Self {
        Self::new().body(body)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn reason(message: ApnsMessage) -> String {
        match message.check() {
            Err(Error::InvalidMessage { reason }) => reason,
            other => panic!("not refused as invalid: {other:?}"),
        }
    }

    #[test]
    fn messages_apns_takes_pass() {
        for message in [
            ApnsMessage::new().body("Buy milk"),
            ApnsMessage::new().badge(0),
            ApnsMessage::new().sound("default"),
            ApnsMessage::new().title("Assigned to you").priority(1),
            ApnsMessage::background(),
            ApnsMessage::background().priority(1).data("sync", true),
            ApnsMessage::new()
                .body("Buy milk")
                .relevance_score(1.0)
                .collapse_id("x".repeat(64)),
        ] {
            assert_eq!(message.check(), Ok(()), "{message:?}");
        }
    }

    #[test]
    fn each_rule_says_what_to_change() {
        for (message, says) in [
            (
                ApnsMessage::new(),
                "add one, or use ApnsMessage::background()",
            ),
            (
                ApnsMessage::background().body("Buy milk"),
                "use ApnsMessage::new() for a push the user sees",
            ),
            (
                ApnsMessage::background().badge(1),
                "can't have an alert, a badge or a sound",
            ),
            (
                ApnsMessage::background().priority(10),
                "priority 5 or 1, as Apple requires",
            ),
            (
                ApnsMessage::new().body("Buy milk").priority(7),
                "The push priority is 7: use 10 (at once), 5 (when the device saves power) or 1",
            ),
            (
                ApnsMessage::new().body("Buy milk").relevance_score(1.5),
                "from 0 to 1",
            ),
            (
                ApnsMessage::new()
                    .body("Buy milk")
                    .relevance_score(f64::NAN),
                "from 0 to 1",
            ),
            (
                ApnsMessage::new()
                    .body("Buy milk")
                    .collapse_id("x".repeat(65)),
                "over APNs's 64 bytes",
            ),
            (
                ApnsMessage::new().body("Buy milk").data("aps", 1),
                "The data key `aps` is Apple's",
            ),
            (
                ApnsMessage::new().body("Buy milk").collapse_id("list\n42"),
                "The collapse ID has a line break or another control character",
            ),
            (
                ApnsMessage::new()
                    .body("Buy milk")
                    .topic("com.example.family\r\n"),
                "The topic has a line break or another control character",
            ),
        ] {
            let reason = reason(message);
            assert!(reason.contains(says), "{reason}");
        }
    }

    /// APNs counts the encoded JSON's bytes, so a multibyte body reaches the limit sooner.
    #[test]
    fn the_payload_is_at_most_4096_bytes_of_json() {
        let overhead = ApnsMessage::new().body("").to_push().payload.len();
        let fits = ApnsMessage::new().body("a".repeat(MAX_PAYLOAD - overhead));
        assert_eq!(fits.to_push().payload.len(), 4096);
        assert_eq!(fits.check(), Ok(()));

        let over = ApnsMessage::new().body("a".repeat(MAX_PAYLOAD - overhead + 1));
        assert_eq!(over.check(), Err(Error::PayloadTooLarge { size: 4097 }));

        let accents = ApnsMessage::new().body("é".repeat(2100));
        assert!(matches!(
            accents.check(),
            Err(Error::PayloadTooLarge { size }) if size > 4096
        ));
    }

    #[test]
    fn a_message_becomes_apns_headers_and_the_payload_it_measured() {
        let alert = ApnsMessage::new()
            .body("Buy milk")
            .expires_at("2026-12-21T09:00:00Z".parse::<Timestamp>().unwrap())
            .collapse_id("list-42")
            .topic("com.example.family.watchkitapp");
        assert_eq!(
            alert.to_push(),
            Push {
                push_type: "alert".into(),
                priority: None,
                expiration: Some(1_797_843_600),
                collapse_id: Some("list-42".into()),
                topic: Some("com.example.family.watchkitapp".into()),
                payload: alert.payload().to_string(),
            }
        );

        let background = ApnsMessage::background().to_push();
        assert_eq!(background.push_type, "background");
        assert_eq!(
            background.priority,
            Some(5),
            "Apple's priority for a background push"
        );
        assert_eq!(
            ApnsMessage::background().priority(1).to_push().priority,
            Some(1)
        );
    }
}
