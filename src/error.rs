/// Why a push wasn't sent. A send returns it inside a `laravel::Error`, so find it with
/// `error.downcast_ref::<laravel_push_notifications::Error>()`.
///
/// Every variant but [`Refused`](Self::Refused) is found before the push to a device goes out. A
/// queued notification that fails with one isn't tried again. Returned from a handler with `?`,
/// `InvalidDeviceToken` responds with a `422`, `Refused` with a `502` and the others with a `500`.
/// Each message ends with what to do.
///
/// ```
/// use laravel_push_notifications::Error;
///
/// let error = Error::NotConfigured { variable: "APNS_KEY_ID" };
///
/// assert!(error.to_string().contains("APNS_KEY_ID"));
/// ```
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error, laravel::errors::Status)]
#[status(500)]
#[non_exhaustive]
pub enum Error {
    /// A push needs a setting that isn't set.
    #[error("APNs needs {variable} to send a push: {}", next_step(variable))]
    NotConfigured {
        /// The variable to set, such as `APNS_KEY_ID`.
        variable: &'static str,
    },

    /// The APNs auth key can't sign: it isn't a P-256 key in PKCS#8 PEM, or both key variables are
    /// set. The application doesn't start with it.
    #[error("The APNs auth key {reason}")]
    InvalidKey {
        /// What's wrong and what to do, such as `isn't PEM: set APNS_PRIVATE_KEY to ..`.
        reason: String,
    },

    /// `APNS_PRIVATE_KEY_PATH` can't be read. The application doesn't start with it.
    #[error(
        "The APNs auth key at `{path}` can't be read ({reason}): set APNS_PRIVATE_KEY_PATH to the .p8 file, relative to the application's base path"
    )]
    KeyFile {
        /// The path, as resolved against the base path.
        path: String,
        /// The operating system's reason.
        reason: String,
    },

    /// The message breaks one of APNs's rules. Found when the notification builds it.
    #[error("{reason}")]
    InvalidMessage {
        /// What's wrong and what to change.
        reason: String,
    },

    /// The payload is over APNs's 4,096 bytes. Found when the notification builds it.
    #[error(
        "The push payload is {size} bytes, over APNs's 4,096: shorten the alert or the data, or send an ID the app fetches the rest with"
    )]
    PayloadTooLarge {
        /// The encoded payload's size, in bytes.
        size: usize,
    },

    /// A device token that isn't hex, as iOS gives it. It's the client's input at registration, so
    /// it's a `422`, and the message quotes at most 64 characters of it.
    #[error(
        "{} isn't an APNs device token: send the token iOS gives `didRegisterForRemoteNotificationsWithDeviceToken` as hex, such as `deviceToken.map {{ String(format: \"%02x\", $0) }}.joined()`",
        quoted(token)
    )]
    #[status(422)]
    InvalidDeviceToken {
        /// The token as given.
        token: String,
    },

    /// APNs refused the push for a reason a retry can't change.
    #[error(
        "APNs refused the push with HTTP {status}, {reason}: {}",
        advice(reason)
    )]
    #[status(502)]
    Refused {
        /// The HTTP status of APNs's answer.
        status: u16,
        /// APNs's reason, such as `BadTopic` or `InvalidProviderToken`.
        reason: String,
        /// The ID APNs gave the push, to quote to Apple.
        apns_id: Option<String>,
    },
}

#[cfg(feature = "apns")]
impl Error {
    /// The key can't sign because it `problem`s, such as `isn't PEM`: where to give the right one.
    pub(crate) fn invalid_key(problem: &str) -> Self {
        Self::InvalidKey {
            reason: format!(
                "{problem}: set APNS_PRIVATE_KEY to the whole AuthKey_<key id>.p8 file, `-----BEGIN PRIVATE KEY-----` included, or APNS_PRIVATE_KEY_PATH to the file"
            ),
        }
    }
}

/// `token` for a message: quoted with line breaks escaped, so it can't forge a log line, and cut
/// at the length of a real token, 64 characters.
fn quoted(token: &str) -> String {
    match token.char_indices().nth(64) {
        Some((end, _)) => format!("{:?}…", &token[..end]),
        None => format!("{token:?}"),
    }
}

/// Where a missing setting comes from.
fn next_step(variable: &str) -> &'static str {
    match variable {
        "APNS_KEY_ID" => {
            "set it to the 10-character Key ID of the APNs auth key, from Certificates, Identifiers & Profiles → Keys"
        }
        "APNS_TEAM_ID" => "set it to the 10-character Team ID from your Apple Developer membership",
        "APNS_BUNDLE_ID" => "set it to the app's bundle ID, such as com.example.app",
        _ => {
            "set APNS_PRIVATE_KEY to the AuthKey_<key id>.p8 file's text, or APNS_PRIVATE_KEY_PATH to the file"
        }
    }
}

/// What to do about APNs's reason, from Apple's table of error responses.
fn advice(reason: &str) -> &'static str {
    match reason {
        "BadTopic" | "TopicDisallowed" | "MissingTopic" | "DeviceTokenNotForTopic" => {
            "check APNS_BUNDLE_ID, the device's topic and the message's topic against the app's bundle ID"
        }
        // The transport signs a new token after the first one, so this is the second.
        "ExpiredProviderToken" => {
            "a newly signed provider token was refused too, so check the server's clock: APNs takes a token issued within the last hour"
        }
        "InvalidProviderToken" => {
            "check APNS_KEY_ID and APNS_TEAM_ID, and that the key is an APNs auth key of that team"
        }
        "PayloadTooLarge" => "shorten the alert or the data",
        "TooManyProviderTokenUpdates" => {
            "share the cache store between servers, so they sign one provider token between them"
        }
        "Forbidden" => "check that the key has the Apple Push Notifications service enabled",
        "BadPriority" | "BadExpirationDate" | "BadCollapseId" | "InvalidPushType" => {
            "check the message's priority, expiration, collapse ID and push type"
        }
        _ => "look the reason up in Apple's \"Handling notification responses from APNs\"",
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn errors_say_what_to_do_next() {
        let missing = Error::NotConfigured {
            variable: "APNS_TEAM_ID",
        };
        assert!(missing.to_string().contains("Team ID"), "{missing}");

        let refused = Error::Refused {
            status: 400,
            reason: "BadTopic".into(),
            apns_id: None,
        };
        assert_eq!(
            refused.to_string(),
            "APNs refused the push with HTTP 400, BadTopic: check APNS_BUNDLE_ID, the device's topic and the message's topic against the app's bundle ID"
        );

        let expired = Error::Refused {
            status: 403,
            reason: "ExpiredProviderToken".into(),
            apns_id: None,
        };
        assert!(
            expired.to_string().contains("check the server's clock"),
            "{expired}"
        );
    }

    /// A client sends the token at registration: a forged log line, or a megabyte of it, doesn't
    /// reach the message whole.
    #[test]
    fn a_bad_token_is_quoted_short_in_its_message() {
        let forged = Error::InvalidDeviceToken {
            token: format!(
                "zz\n[2026-12-21] production.ERROR: {}",
                "x".repeat(1_000_000)
            ),
        };
        let message = forged.to_string();

        assert!(
            message.starts_with(r#""zz\n[2026-12-21] production.ERROR: xxx"#),
            "{message}"
        );
        assert!(!message.contains('\n') && message.len() < 400, "{message}");
        assert!(
            message.contains("x\"… isn't an APNs device token"),
            "{message}"
        );
    }
}
