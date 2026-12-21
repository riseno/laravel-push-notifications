use serde::{Deserialize, Serialize};

use crate::ApnsConfig;
#[cfg(feature = "devices")]
use crate::HasPushDevices;
use crate::transports::apns::Device;

/// Where a notifiable's pushes go: the [`Apns`](crate::Apns) channel's route, which a notifiable's
/// `Receives<Apns>` returns.
///
/// ```no_run
/// use laravel::model::model;
/// use laravel::notification::Receives;
/// use laravel_push_notifications::{Apns, Devices, HasPushDevices};
///
/// #[model]
/// pub struct User {
///     pub id: u64,
///     pub name: String,
/// }
///
/// impl HasPushDevices for User {}
///
/// impl Receives<Apns> for User {
///     fn route(&self) -> Option<Devices> {
///         Some(Devices::of(self))
///     }
/// }
/// ```
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Devices(Recipients);

/// The queue stores the route, so a queued push reads the registry when it goes out.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
enum Recipients {
    #[cfg(feature = "devices")]
    Owner(Owner),
    Tokens(Vec<String>),
}

impl Devices {
    /// The model's registered devices that APNs hasn't said are dead, read when the push goes out:
    /// a queued push skips a device disabled in the meantime and reaches one registered since.
    ///
    /// ```no_run
    /// # use laravel_push_notifications::{Devices, HasPushDevices};
    /// # fn example(user: &impl HasPushDevices) {
    /// let devices = Devices::of(user);
    /// # }
    /// ```
    #[cfg(feature = "devices")]
    #[must_use]
    pub fn of<M: HasPushDevices>(model: &M) -> Self {
        Self(Recipients::Owner(Owner::of(model)))
    }

    /// These device tokens, for an application that keeps them itself. They go to
    /// `APNS_ENVIRONMENT` with `APNS_BUNDLE_ID`, and a dead one is only reported, by
    /// [`DeviceDisabled`](crate::DeviceDisabled), for the application to delete.
    ///
    /// ```no_run
    /// # use laravel_push_notifications::Devices;
    /// # fn example(apns_tokens: Vec<String>) {
    /// let devices = Devices::tokens(apns_tokens);
    /// # }
    /// ```
    #[must_use]
    pub fn tokens(tokens: impl IntoIterator<Item = impl Into<String>>) -> Self {
        Self(Recipients::Tokens(
            tokens.into_iter().map(Into::into).collect(),
        ))
    }

    /// The devices to send to now, and whose they are.
    pub(crate) async fn resolve(self) -> laravel::Result<(Vec<Device>, Option<Owner>)> {
        match self.0 {
            #[cfg(feature = "devices")]
            Recipients::Owner(owner) => {
                let devices = crate::models::push_device::devices_of(&owner).await?;
                Ok((devices, Some(owner)))
            }
            Recipients::Tokens(tokens) => {
                let environment = laravel::config().section::<ApnsConfig>().environment;
                let devices = tokens
                    .into_iter()
                    .map(|token| Device {
                        token,
                        environment,
                        topic: None,
                    })
                    .collect();
                Ok((devices, None))
            }
        }
    }
}

/// Whose devices: the owning model's morph name and its key as text, as `push_devices` keeps them,
/// and as the events name them. The morph name is the one the framework's polymorphic relations
/// and laravel-sanctum's tokens store: the struct's name in snake case, or what
/// `#[model(morph = "..")]` says.
///
/// ```
/// use laravel_push_notifications::Owner;
///
/// let owner = Owner { owner_type: "user".into(), owner_id: "42".into() };
/// ```
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct Owner {
    /// The model's morph name, such as `user`.
    pub owner_type: String,
    /// The model's key, as text.
    pub owner_id: String,
}
