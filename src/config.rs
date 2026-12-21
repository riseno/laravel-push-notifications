//! The APNs settings, and the two APNs environments.

use std::fmt;
use std::path::Path;
use std::str::FromStr;

use laravel::config::Section;
use serde::{Deserialize, Serialize};

use crate::Error;

/// How the application signs in to APNs, and where its pushes go.
///
/// The application starts without any of these, so tests and local runs without a key work, and
/// the first push then fails with the variable to set. A key that is set but can't sign stops the
/// application at startup.
///
/// ```
/// use laravel::config::Env;
/// use laravel_push_notifications::{ApnsConfig, Environment};
///
/// let config = ApnsConfig::from_env(&Env::from_iter([
///     ("APNS_BUNDLE_ID", "com.example.family"),
///     ("APNS_ENVIRONMENT", "sandbox"),
/// ]));
///
/// assert_eq!(config.bundle_id.as_deref(), Some("com.example.family"));
/// assert_eq!(config.environment, Environment::Sandbox);
/// ```
#[derive(Clone, Section)]
pub struct ApnsConfig {
    /// The 10-character Key ID of the APNs auth key, from Certificates, Identifiers & Profiles →
    /// Keys.
    #[env("APNS_KEY_ID")]
    pub key_id: Option<String>,
    /// The 10-character Team ID of the Apple Developer account the key belongs to.
    #[env("APNS_TEAM_ID")]
    pub team_id: Option<String>,
    /// The app's bundle ID, sent as each push's `apns-topic` unless the device or the message
    /// names another.
    #[env("APNS_BUNDLE_ID")]
    pub bundle_id: Option<String>,
    /// The `.p8` file's text, `-----BEGIN PRIVATE KEY-----` included. Line breaks may be written
    /// `\n`, for hosts that take secrets as one-line variables.
    #[env("APNS_PRIVATE_KEY")]
    pub private_key: Option<String>,
    /// The `.p8` file, relative to the application's base path. Set this or `private_key`.
    #[env("APNS_PRIVATE_KEY_PATH")]
    pub private_key_path: Option<String>,
    /// Where a push goes when its device doesn't say: production unless `APNS_ENVIRONMENT=sandbox`.
    #[env("APNS_ENVIRONMENT")]
    pub environment: Environment,
}

impl ApnsConfig {
    /// The key's PEM text, from `private_key` or the file at `private_key_path`, or `None` when
    /// neither is set.
    pub(crate) fn key(&self, base_path: &Path) -> Result<Option<String>, Error> {
        match (&self.private_key, &self.private_key_path) {
            (Some(_), Some(_)) => Err(Error::InvalidKey {
                reason: "is set twice: set APNS_PRIVATE_KEY or APNS_PRIVATE_KEY_PATH, not both"
                    .into(),
            }),
            (Some(pem), None) => Ok(Some(pem.clone())),
            (None, Some(path)) => {
                let path = base_path.join(path);
                std::fs::read_to_string(&path)
                    .map(Some)
                    .map_err(|error| Error::KeyFile {
                        path: path.display().to_string(),
                        reason: error.to_string(),
                    })
            }
            (None, None) => Ok(None),
        }
    }
}

impl fmt::Debug for ApnsConfig {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ApnsConfig")
            .field("key_id", &self.key_id)
            .field("team_id", &self.team_id)
            .field("bundle_id", &self.bundle_id)
            .field(
                "private_key",
                &self.private_key.as_ref().map(|_| "[redacted]"),
            )
            .field("private_key_path", &self.private_key_path)
            .field("environment", &self.environment)
            .finish()
    }
}

/// Which APNs a device token belongs to: production for TestFlight and App Store builds, sandbox
/// for builds run from Xcode.
///
/// Read from `production` or `sandbox`, and from `development`, the `aps-environment`
/// entitlement's name for the sandbox, whether parsed or as a request's field.
///
/// ```
/// use laravel_push_notifications::Environment;
///
/// assert_eq!("development".parse(), Ok(Environment::Sandbox));
/// assert_eq!(serde_json::from_str::<Environment>(r#""development""#).unwrap(), Environment::Sandbox);
/// assert_eq!(Environment::default(), Environment::Production);
/// ```
#[derive(
    Debug, Clone, Copy, Default, PartialEq, Eq, Hash, Serialize, Deserialize, laravel::Enum,
)]
#[serde(rename_all = "lowercase")]
pub enum Environment {
    /// `api.push.apple.com`.
    #[default]
    Production,
    /// `api.sandbox.push.apple.com`.
    #[serde(alias = "development")]
    Sandbox,
}

impl Environment {
    /// The environment's name, as `push_devices.environment` stores it.
    ///
    /// ```
    /// assert_eq!(laravel_push_notifications::Environment::Sandbox.as_str(), "sandbox");
    /// ```
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Production => "production",
            Self::Sandbox => "sandbox",
        }
    }
}

impl FromStr for Environment {
    type Err = String;

    fn from_str(value: &str) -> Result<Self, String> {
        match value {
            "production" => Ok(Self::Production),
            "sandbox" | "development" => Ok(Self::Sandbox),
            _ => Err("use `production` (TestFlight and App Store builds) or `sandbox` (builds run from Xcode)".into()),
        }
    }
}

#[cfg(test)]
mod tests {
    use laravel::config::Env;

    use super::*;

    #[test]
    fn the_key_is_never_printed() {
        let config = ApnsConfig::from_env(&Env::from_iter([(
            "APNS_PRIVATE_KEY",
            "-----BEGIN PRIVATE KEY-----\nsecret\n-----END PRIVATE KEY-----",
        )]));

        assert!(!format!("{config:?}").contains("secret"));
    }

    #[test]
    fn the_key_comes_from_one_place() {
        let both = ApnsConfig::from_env(&Env::from_iter([
            ("APNS_PRIVATE_KEY", "pem"),
            ("APNS_PRIVATE_KEY_PATH", "AuthKey.p8"),
        ]));
        assert!(matches!(
            both.key(Path::new(".")),
            Err(Error::InvalidKey { reason }) if reason.ends_with("not both")
        ));

        let missing = ApnsConfig::from_env(&Env::from_iter([(
            "APNS_PRIVATE_KEY_PATH",
            "no/such/AuthKey.p8",
        )]));
        assert!(matches!(
            missing.key(Path::new("/srv/app")),
            Err(Error::KeyFile { path, .. }) if path == "/srv/app/no/such/AuthKey.p8"
        ));
    }

    /// An app sends its `aps-environment` entitlement as it is: `development` for a build run
    /// from Xcode.
    #[test]
    fn the_entitlements_names_read_as_both_environments() {
        for (name, environment) in [
            ("production", Environment::Production),
            ("sandbox", Environment::Sandbox),
            ("development", Environment::Sandbox),
        ] {
            assert_eq!(name.parse(), Ok(environment), "{name}");
            assert_eq!(
                serde_json::from_value::<Environment>(name.into()).unwrap(),
                environment,
                "{name}"
            );
        }
        assert_eq!(
            serde_json::to_value(Environment::Sandbox).unwrap(),
            "sandbox"
        );
    }

    #[test]
    fn an_unknown_environment_says_which_to_use() {
        assert!(
            "staging"
                .parse::<Environment>()
                .unwrap_err()
                .contains("sandbox")
        );
    }
}
