use std::time::Duration;

use laravel::config::queue::ConnectionConfig;
use laravel::container::Inject;
use laravel::queue::{Attempt, Job as _, job};
use laravel::time::ExactDuration;

use crate::channels::apns::push_to;
use crate::events::announce;
use crate::transports::apns::{ApnsTransport, Device, Push};
use crate::{Error, Owner, PushFailed};

/// A push to one device that APNs couldn't take yet (a 429, a 5xx, or no answer), tried again on
/// the queue: 5 tries, 10 seconds, a minute, 5 minutes and then 30 minutes apart, each wait up to
/// half as long again at random, so the retries of a broadcast don't all come back at once, and
/// none after the message's `expires_at`. [`PushFailed`] when it gives up.
///
/// The [`Apns`](crate::Apns) channel dispatches it, for that device alone, so the user's other
/// devices never get a second copy. A test can fake the queue and look for it:
///
/// ```no_run
/// use laravel::queue;
/// use laravel_push_notifications::RetryPush;
///
/// # fn example(token: &str) {
/// let queue = queue::fake();
/// // Send a notification while APNs answers 429 for `token`...
/// queue.assert_pushed_where::<RetryPush>(|retry| retry.token() == token);
/// # }
/// ```
#[derive(Debug, laravel::queue::Queueable)]
pub struct RetryPush {
    pub(crate) device: Device,
    pub(crate) push: Push,
    pub(crate) owner: Option<Owner>,
}

impl RetryPush {
    /// The device token the push goes to.
    ///
    /// ```no_run
    /// # fn example(retry: laravel_push_notifications::RetryPush) {
    /// let token: &str = retry.token();
    /// # }
    /// ```
    #[must_use]
    pub fn token(&self) -> &str {
        &self.device.token
    }

    /// The device as its owner has it registered now: since the push first went out, the owner
    /// may have signed out on it, someone else signed in, or it registered again with another
    /// APNs. `None` when it isn't the owner's any more, or APNs said it's dead. A token of
    /// [`Devices::tokens`](crate::Devices::tokens) goes as it was.
    async fn device_now(&self) -> laravel::Result<Option<Device>> {
        #[cfg(feature = "devices")]
        if let Some(owner) = &self.owner {
            return Ok(crate::models::push_device::devices_of(owner)
                .await?
                .into_iter()
                .find(|device| device.token == self.device.token));
        }

        Ok(Some(self.device.clone()))
    }
}

#[job(
    name = "laravel-push-notifications.retry-push",
    tries = 5,
    backoff = [10.seconds(), 1.minutes(), 5.minutes(), 30.minutes()],
)]
impl RetryPush {
    async fn handle(
        self,
        transport: Inject<ApnsTransport>,
        attempt: &Attempt,
    ) -> laravel::Result<()> {
        let now = laravel::now().timestamp().as_second();
        if self
            .push
            .expiration
            .is_some_and(|expiration| now > expiration)
        {
            attempt.fail(laravel::Error::msg("the push expired before APNs took it"));
            return Ok(());
        }

        let Some(device) = self.device_now().await? else {
            return Ok(());
        };
        match push_to(&transport, &device, &self.push, self.owner.as_ref()).await {
            // A refusal, or a setting to fix: another try can't change it.
            Err(error) if error.is::<Error>() => {
                attempt.fail(error);
                Ok(())
            }
            Err(error) if error.is::<Unanswered>() && tries_again(attempt) => {
                attempt.release(backoff(attempt.number()));
                Ok(())
            }
            result => result,
        }
    }

    async fn failed(self, error: &laravel::Error) {
        announce(PushFailed::new(&self.device, self.owner, error)).await;
    }
}

/// Whether the job runs again after `attempt`: it has tries left, on a connection that keeps jobs.
/// `sync` runs it once, as it's dispatched, so its last try's error goes to `failed`.
fn tries_again(attempt: &Attempt) -> bool {
    let sync = matches!(
        laravel::config()
            .queue
            .connections
            .get(attempt.connection()),
        Some(ConnectionConfig::Sync)
    );

    !sync && attempt.number() < RetryPush::options().tries.unwrap_or(1)
}

/// How long to wait after try `number`, or after the channel's push for `0`: the job's backoff,
/// and up to half of it again at random.
pub(crate) fn backoff(number: u32) -> ExactDuration {
    let delays = RetryPush::options().backoff;
    let index = (number.max(1) as usize - 1).min(delays.len() - 1);

    Duration::from(delays[index])
        .mul_f64(1.0 + random() / 2.0)
        .into()
}

/// A number from 0 to 1, at random, or 0 when the system has no randomness to give.
fn random() -> f64 {
    let mut bytes = [0; 4];
    if aws_lc_rs::rand::fill(&mut bytes).is_err() {
        return 0.0;
    }

    f64::from(u32::from_le_bytes(bytes)) / f64::from(u32::MAX)
}

/// APNs's answer to a try worth another (a 429 or a 5xx, or `None` with no answer), as the error
/// that has the queue try again.
#[derive(Debug, thiserror::Error)]
#[error("APNs couldn't take the push yet: {reason}")]
pub(crate) struct Unanswered {
    pub(crate) status: Option<u16>,
    pub(crate) reason: String,
}

#[cfg(test)]
mod tests {
    use laravel::testing::RunsJobs as _;
    use laravel::time::ToSpan;

    use super::*;
    use crate::common::{self, token, user};
    use crate::{ApnsMessage, Environment, HasPushDevices, testing};

    fn retry(message: ApnsMessage) -> RetryPush {
        RetryPush {
            device: Device {
                token: token(1),
                environment: Environment::Production,
                topic: None,
            },
            push: message.to_push(),
            owner: None,
        }
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn each_answer_ends_the_try_as_the_queue_needs() {
        let (pem, _) = common::key();
        let cluster = common::cluster(1, &common::apns(&pem)).await;
        let app = &cluster.apps[0];
        cluster
            .on(0, async || {
                {
                    let _apns = testing::apns();
                    app.job(retry("Buy milk".into())).await.assert_succeeded();
                }
                {
                    let _apns = testing::apns().unavailable();
                    app.job(retry("Buy milk".into()))
                        .await
                        .assert_failed_with::<Unanswered>();
                }
                {
                    let _apns = testing::apns().refuse("BadTopic", 400);
                    let outcome = app.job(retry("Buy milk".into())).await;
                    outcome.assert_failed_with::<Error>();
                }
            })
            .await;
    }

    /// On a queue that keeps jobs, a try APNs couldn't take puts the job back for the next, and
    /// the last one fails it, for `failed` to say why.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_try_apns_couldnt_take_waits_for_the_next() {
        let (pem, _) = common::key();
        let cluster = common::cluster(
            1,
            &[&common::apns(&pem)[..], &[("QUEUE_CONNECTION", "database")]].concat(),
        )
        .await;
        let app = &cluster.apps[0];
        cluster
            .on(0, async || {
                let _apns = testing::apns().unavailable();

                app.job(retry("Buy milk".into())).await.assert_released();
                app.job(retry("Buy milk".into()))
                    .attempt(5)
                    .await
                    .assert_failed_with::<Unanswered>();
            })
            .await;
    }

    /// A broadcast's retries don't all come back at once: each waits its backoff and up to half
    /// of it again.
    #[test]
    fn each_wait_is_the_backoff_and_up_to_half_again_at_random() {
        for (number, base) in [(0, 10), (1, 10), (2, 60), (3, 300), (4, 1800), (9, 1800)] {
            let base = Duration::from_secs(base);
            let waits: Vec<Duration> = (0..20).map(|_| backoff(number).into()).collect();

            assert!(
                waits
                    .iter()
                    .all(|wait| (base..=base.mul_f64(1.5)).contains(wait)),
                "{number}: {waits:?}"
            );
            assert!(
                waits.iter().any(|wait| *wait != waits[0]),
                "{number}: {waits:?}"
            );
        }
    }

    /// Ada's pushes waited for a retry while, on other servers, she signed out on her phone,
    /// Grace signed in on Ada's old iPad, and Ada's watch registered again as a sandbox build: the
    /// retries go only to the devices that are still hers, as they're registered now.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_retry_goes_only_to_the_owners_devices_as_registered_now() {
        let (pem, _) = common::key();
        let cluster = common::cluster(2, &common::apns(&pem)).await;
        let (ada, grace) = cluster
            .on(0, async || {
                let (ada, grace) = (user("Ada").await, user("Grace").await);
                for n in 1..=3 {
                    ada.register_push_device(token(n)).await.unwrap();
                }
                (ada, grace)
            })
            .await;
        let retries: Vec<RetryPush> = (1..=3)
            .map(|n| {
                let mut retry = retry("Buy milk".into());
                retry.device.token = token(n);
                retry.owner = Some(Owner::of(&ada));
                retry
            })
            .collect();

        cluster
            .on(1, async || {
                ada.forget_push_device(token(1)).await.unwrap();
                grace.register_push_device(token(2)).await.unwrap();
                ada.register_push_device(token(3)).sandbox().await.unwrap();
            })
            .await;
        let app = &cluster.apps[0];
        let sent = cluster
            .on(0, async || {
                let apns = testing::apns();
                for retry in retries {
                    app.job(retry).await.assert_succeeded();
                }
                apns.sent()
            })
            .await;

        let sent: Vec<_> = sent
            .iter()
            .map(|push| (push.token.clone(), push.environment))
            .collect();
        assert_eq!(sent, [(token(3), Environment::Sandbox)]);
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn an_expired_push_isnt_tried_again() {
        let (pem, _) = common::key();
        let cluster = common::cluster(1, &common::apns(&pem)).await;
        let app = &cluster.apps[0];
        cluster
            .on(0, async || {
                let apns = testing::apns();
                let message = ApnsMessage::from("Buy milk").expires_at(laravel::now() + 1.hour());
                app.travel(61.minutes());

                let outcome = app.job(retry(message)).await;

                outcome.assert_failed();
                assert_eq!(
                    outcome.error().unwrap().to_string(),
                    "the push expired before APNs took it"
                );
                apns.assert_nothing_sent();
            })
            .await;
    }
}
