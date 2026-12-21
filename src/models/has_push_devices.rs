use std::future::{Future, IntoFuture};
use std::pin::Pin;

use laravel::db::{self, values};
use laravel::model::Model;
use laravel::validation::InvalidInput;

use crate::channels::devices::Owner;
use crate::models::push_device::PushDevice;
use crate::transports::apns::is_device_token;
use crate::{ApnsConfig, Environment, Error};

/// A model whose devices receive pushes, such as the application's user. Implement it with an
/// empty `impl`, for a model keyed by an integer, a UUID or a ULID:
///
/// ```no_run
/// use laravel::model::model;
/// use laravel_push_notifications::HasPushDevices;
///
/// #[model]
/// pub struct User {
///     pub id: u64,
///     pub name: String,
/// }
///
/// impl HasPushDevices for User {}
///
/// # async fn example(user: User, token: &str) -> laravel::Result<()> {
/// // When the app launches and iOS gives it a token.
/// user.register_push_device(token).await?;
/// # Ok(()) }
/// ```
pub trait HasPushDevices: Model {
    /// Register the device with `token` as this model's, or register it again: the app does it at
    /// every launch, as Apple advises. A token that moves to another model (the user signed out
    /// and someone else signed in) moves with its row, and registering clears what APNs disabled,
    /// as a sandbox token sent to production once is.
    ///
    /// The device's APNs is `APNS_ENVIRONMENT` unless the registration says, and its topic
    /// `APNS_BUNDLE_ID` unless it names another.
    ///
    /// ```no_run
    /// use laravel_push_notifications::HasPushDevices;
    ///
    /// # async fn example(user: impl HasPushDevices, token: &str) -> laravel::Result<()> {
    /// user.register_push_device(token).await?;
    /// // A build run from Xcode.
    /// user.register_push_device(token).sandbox().await?;
    /// // The app's widget extension.
    /// user.register_push_device(token).topic("com.example.family.widget").await?;
    /// # Ok(()) }
    /// ```
    ///
    /// # Errors
    ///
    /// Awaiting it returns [`Error::InvalidDeviceToken`] for a token that isn't hex, which responds
    /// as a validation error on `token` (a `422` with `errors.token`), and the database's error
    /// when it can't write.
    fn register_push_device(&self, token: impl Into<String>) -> PendingRegistration {
        PendingRegistration {
            owner: Owner::of(self),
            token: token.into(),
            environment: None,
            topic: None,
        }
    }

    /// Stop sending to the device with `token`, if it's this model's: when the user signs out on
    /// that device.
    ///
    /// ```no_run
    /// use laravel_push_notifications::HasPushDevices;
    ///
    /// # async fn example(user: impl HasPushDevices, token: String) -> laravel::Result<()> {
    /// user.forget_push_device(token).await?;
    /// # Ok(()) }
    /// ```
    ///
    /// # Errors
    ///
    /// Returns the database's error when it can't delete.
    fn forget_push_device(
        &self,
        token: impl AsRef<str>,
    ) -> impl Future<Output = laravel::Result<()>> + Send {
        let devices = Owner::of(self)
            .devices()
            .filter(PushDevice::token.eq(token.as_ref().to_ascii_lowercase()));
        async move { devices.delete().await.map(drop) }
    }

    /// The model's devices, disabled ones included, as a query: filter, order or count it.
    ///
    /// ```no_run
    /// use laravel_push_notifications::{HasPushDevices, PushDevice};
    ///
    /// # async fn example(user: impl HasPushDevices) -> laravel::Result<()> {
    /// let devices: Vec<PushDevice> = user.push_devices().get().await?;
    /// let enabled = user.push_devices().filter(PushDevice::disabled_at.is_null()).count().await?;
    /// # Ok(()) }
    /// ```
    fn push_devices(&self) -> db::Builder<PushDevice> {
        Owner::of(self).devices()
    }
}

impl Owner {
    /// The owner that is `model`, by its morph name, as the framework's polymorphic relations and
    /// laravel-sanctum's tokens name it.
    pub(crate) fn of<M: HasPushDevices>(model: &M) -> Self {
        Self {
            owner_type: M::META.morph.to_owned(),
            owner_id: M::META.key.get(model).to_string(),
        }
    }

    /// The owner's devices, as a query.
    pub(crate) fn devices(&self) -> db::Builder<PushDevice> {
        PushDevice::query().filter(
            PushDevice::owner_type.eq(self.owner_type.as_str())
                & PushDevice::owner_id.eq(self.owner_id.as_str()),
        )
    }
}

/// A device's registration, which [`HasPushDevices::register_push_device`] starts: await it, after
/// saying which APNs or topic the device has, if not the defaults.
///
/// ```no_run
/// use laravel_push_notifications::{Environment, HasPushDevices, PushDevice};
///
/// # async fn example(user: impl HasPushDevices, token: &str, debug_build: bool) -> laravel::Result<()> {
/// let environment = if debug_build { Environment::Sandbox } else { Environment::Production };
/// let device: PushDevice = user.register_push_device(token).environment(environment).await?;
/// # Ok(()) }
/// ```
#[derive(Debug, Clone)]
#[must_use = "a registration does nothing until it's awaited"]
pub struct PendingRegistration {
    owner: Owner,
    token: String,
    environment: Option<Environment>,
    topic: Option<String>,
}

impl PendingRegistration {
    /// The device's token is a sandbox one, from a build run from Xcode.
    ///
    /// ```no_run
    /// # use laravel_push_notifications::HasPushDevices;
    /// # async fn example(user: impl HasPushDevices, token: &str) -> laravel::Result<()> {
    /// user.register_push_device(token).sandbox().await?;
    /// # Ok(()) }
    /// ```
    pub fn sandbox(self) -> Self {
        self.environment(Environment::Sandbox)
    }

    /// The APNs the device's token belongs to, as the app reports it, or `None` for
    /// `APNS_ENVIRONMENT`, so a request's optional field goes in as it is.
    ///
    /// ```no_run
    /// # use laravel_push_notifications::{Environment, HasPushDevices};
    /// # async fn example(user: impl HasPushDevices, token: &str, environment: Option<Environment>) -> laravel::Result<()> {
    /// user.register_push_device(token).environment(Environment::Production).await?;
    /// // What the app sent, if it said.
    /// user.register_push_device(token).environment(environment).await?;
    /// # Ok(()) }
    /// ```
    pub fn environment(mut self, environment: impl Into<Option<Environment>>) -> Self {
        self.environment = environment.into();
        self
    }

    /// The bundle ID the device registered for, when it isn't `APNS_BUNDLE_ID`, such as the app's
    /// widget or watch app.
    ///
    /// ```no_run
    /// # use laravel_push_notifications::HasPushDevices;
    /// # async fn example(user: impl HasPushDevices, token: &str) -> laravel::Result<()> {
    /// user.register_push_device(token).topic("com.example.family.widget").await?;
    /// # Ok(()) }
    /// ```
    pub fn topic(mut self, topic: impl Into<String>) -> Self {
        self.topic = Some(topic.into());
        self
    }

    /// One row per token: an upsert, so servers registering one token at once leave one row.
    async fn register(self) -> laravel::Result<PushDevice> {
        let token = self.token.to_ascii_lowercase();
        if !is_device_token(&token) {
            return Err(invalid_token(self.token));
        }
        let environment = self
            .environment
            .unwrap_or_else(|| laravel::config().section::<ApnsConfig>().environment);
        let now = laravel::now().timestamp();

        db::table("push_devices")
            .upsert(
                values! {
                    owner_type: self.owner.owner_type,
                    owner_id: self.owner.owner_id,
                    token: token.as_str(),
                    environment: environment.as_str(),
                    topic: self.topic,
                    last_seen_at: now,
                    disabled_at: None::<laravel::time::Timestamp>,
                    created_at: now,
                    updated_at: now,
                },
                ["token"],
                [
                    "owner_type",
                    "owner_id",
                    "environment",
                    "topic",
                    "last_seen_at",
                    "disabled_at",
                    "updated_at",
                ],
            )
            .await?;

        PushDevice::query()
            .filter(PushDevice::token.eq(token))
            .first_or_fail()
            .await
    }
}

/// The client's token as a validation error on `token`, as the framework's own are: a JSON client
/// gets `errors.token`, and a form goes back with it. It's still an [`Error`] to downcast to.
fn invalid_token(token: String) -> laravel::Error {
    let error = Error::InvalidDeviceToken { token };
    anyhow::Error::new(InvalidInput::new().with("token", error.to_string()))
        .context(error)
        .into()
}

impl IntoFuture for PendingRegistration {
    type Output = laravel::Result<PushDevice>;
    type IntoFuture = Pin<Box<dyn Future<Output = Self::Output> + Send>>;

    fn into_future(self) -> Self::IntoFuture {
        Box::pin(self.register())
    }
}
