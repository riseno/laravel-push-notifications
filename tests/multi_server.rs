//! Several servers pushing to one user at once, on one database: what's shared happens once, and
//! no device gets a push twice.

mod common;

use common::{User, token, user};
use laravel::event;
use laravel::notification;
use laravel::queue;
use laravel::time::ToSpan;
use laravel_push_notifications::testing;
use laravel_push_notifications::{Apns, ApnsMessage, DeviceDisabled, HasPushDevices, RetryPush};

pub struct TaskAssigned {
    pub title: String,
}

#[notification]
impl TaskAssigned {
    #[via(Apns)]
    fn apns(&self, _user: &User) -> ApnsMessage {
        ApnsMessage::new()
            .title("Assigned to you")
            .body(&self.title)
    }
}

/// What one server saw: the tokens APNs got, the `DeviceDisabled` it dispatched, and the tokens
/// it handed to `RetryPush`.
struct Seen {
    sent: Vec<String>,
    disabled: usize,
    retried: Vec<String>,
}

/// Three servers each send Ada a notification at once. Her old phone's token is dead, and APNs
/// is rate limiting her iPad: the old phone is disabled once, by one server, and each server hands
/// the iPad alone to `RetryPush`, sending each device its push once.
#[tokio::test(flavor = "multi_thread")]
async fn servers_pushing_at_once_disable_a_dead_device_once_and_retry_only_the_busy_one() {
    let (pem, _) = common::key();
    let cluster = common::cluster(3, &common::apns(&pem)).await;
    let (dead, busy, healthy) = (token(1), token(2), token(3));
    let ada = cluster
        .on(0, async || {
            let ada = user("Ada").await;
            for device in [&dead, &busy, &healthy] {
                ada.register_push_device(device).await.unwrap();
            }
            ada
        })
        .await;
    for app in &cluster.apps {
        app.travel(1.minute());
    }

    let seen = cluster
        .race(3, |i| {
            let (ada, dead, busy) = (ada.clone(), dead.clone(), busy.clone());
            Box::pin(async move {
                let events = event::fake();
                let queue = queue::fake().only::<RetryPush>();
                let apns = testing::apns().unregistered(&dead).too_many_requests(&busy);

                notification::to(&ada)
                    .send(TaskAssigned {
                        title: format!("Task {i}"),
                    })
                    .await
                    .unwrap();

                let mut sent: Vec<String> =
                    apns.sent().into_iter().map(|push| push.token).collect();
                sent.sort();
                Seen {
                    sent,
                    disabled: events.dispatched::<DeviceDisabled>().len(),
                    retried: queue
                        .pushed::<RetryPush>()
                        .iter()
                        .map(|retry| retry.job().token().to_owned())
                        .collect(),
                }
            })
        })
        .await;

    assert_eq!(seen.iter().map(|seen| seen.disabled).sum::<usize>(), 1);
    for seen in &seen {
        // A server that reads Ada's devices after another disabled the old phone skips it.
        let expected = if seen.sent.contains(&dead) {
            vec![dead.as_str(), busy.as_str(), healthy.as_str()]
        } else {
            vec![busy.as_str(), healthy.as_str()]
        };
        assert_eq!(seen.sent, expected, "each device once");
        assert_eq!(seen.retried, [busy.as_str()]);
    }
    cluster
        .on(0, async || {
            let devices = ada.push_devices().get().await.unwrap();
            let disabled: Vec<&str> = devices
                .iter()
                .filter(|device| device.disabled())
                .map(|device| device.token.as_str())
                .collect();
            assert_eq!(disabled, [dead.as_str()]);
        })
        .await;
}
