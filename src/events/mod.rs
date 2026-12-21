//! What became of each push, for the application's listeners.

pub(crate) mod device_disabled;
pub(crate) mod push_failed;
pub(crate) mod push_sent;

/// Dispatch `event`. A listener that fails is reported and doesn't fail the push: it went out.
pub(crate) async fn announce<E: Send + Sync + 'static>(event: E) {
    if let Err(error) = laravel::event::dispatch(event).await {
        laravel::report(error);
    }
}
