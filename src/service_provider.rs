use laravel::config::{Config, Env};
use laravel::container::{Container, Registrar};
use laravel::foundation::ServiceProvider;

#[cfg(feature = "apns")]
use crate::ApnsConfig;
#[cfg(feature = "apns")]
use crate::transports::apns::{ApnsTransport, Fakes};

#[cfg(feature = "devices")]
laravel::db::migrations!(fn migrations = "database/migrations");

/// Registers the APNs settings and connection, and the `push_devices` migration with the
/// `devices` feature.
///
/// ```
/// use laravel::Application;
/// use laravel_push_notifications::PushNotificationsServiceProvider;
///
/// let app = Application::configure().with_providers(|providers| {
///     providers.add(PushNotificationsServiceProvider::new());
/// });
/// # let _ = app;
/// ```
///
/// Then give the APNs key in `.env`: `APNS_KEY_ID`, `APNS_TEAM_ID`, `APNS_BUNDLE_ID`, and
/// `APNS_PRIVATE_KEY_PATH` or `APNS_PRIVATE_KEY`. The application starts without them, and stops at
/// startup when a key is set that can't sign.
#[derive(Debug, Clone, Default)]
pub struct PushNotificationsServiceProvider {
    _private: (),
}

impl PushNotificationsServiceProvider {
    /// The provider.
    ///
    /// ```
    /// let provider = laravel_push_notifications::PushNotificationsServiceProvider::new();
    /// ```
    #[must_use]
    pub const fn new() -> Self {
        Self { _private: () }
    }
}

impl ServiceProvider for PushNotificationsServiceProvider {
    fn config(&self, config: &mut Config, env: &Env) {
        config.discover(env!("CARGO_CRATE_NAME"), env);
        #[cfg(feature = "apns")]
        config.set(Fakes::default());
    }

    fn register(&self, app: &mut Registrar) {
        #[cfg(feature = "devices")]
        app.migrations().add(migrations());
        #[cfg(feature = "apns")]
        app.singleton(async |app: Container| {
            let config = app.config();
            let mut transport =
                ApnsTransport::new(config.section::<ApnsConfig>(), &config.app.base_path)?;
            transport.fakes = config.section::<Fakes>().clone();
            Ok(transport)
        });
        app.discover(env!("CARGO_CRATE_NAME"));
    }

    async fn boot(&self, app: &Container) -> laravel::Result<()> {
        // Builds the connection now, so a key that can't sign stops the application here.
        #[cfg(feature = "apns")]
        app.resolve::<ApnsTransport>().await?;
        #[cfg(not(feature = "apns"))]
        let _ = app;

        Ok(())
    }
}
