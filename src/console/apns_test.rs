use laravel::console::{Console, command};
use laravel::container::Inject;

use crate::transports::apns::{ApnsTransport, Device, Outcome};
use crate::{ApnsConfig, ApnsMessage, Environment};

/// Send one push to a device now and print APNs's answer, to check the key and the device.
#[command("apns:test")]
pub(crate) async fn apns_test(
    /// The device token, in hex, as the app registered it.
    token: String,
    /// The token is a sandbox one, from a build run from Xcode, whatever `APNS_ENVIRONMENT` says.
    #[arg(long)]
    sandbox: bool,
    /// The bundle ID to send to, instead of `APNS_BUNDLE_ID`.
    #[arg(long)]
    topic: Option<String>,
    /// The push's text.
    #[arg(long, default_value = "This is a test push.")]
    body: String,
    console: &mut Console,
    transport: Inject<ApnsTransport>,
) -> laravel::Result<u8> {
    let mut message = ApnsMessage::new().body(body);
    if let Some(topic) = topic {
        message = message.topic(topic);
    }
    message.check()?;
    let device = Device {
        token,
        environment: if sandbox {
            Environment::Sandbox
        } else {
            laravel::config().section::<ApnsConfig>().environment
        },
        topic: None,
    };

    match transport.send(&device, &message.to_push()).await? {
        Outcome::Sent { apns_id } => {
            console.success(format!(
                "Sent (apns-id {})",
                apns_id.as_deref().unwrap_or("none")
            ));
            return Ok(0);
        }
        Outcome::Dead { reason, .. } if reason == "BadDeviceToken" => console.error(format!(
            "APNs refused the token ({reason}): it isn't a {} token. A build run from Xcode has a \
             sandbox token (--sandbox); TestFlight and the App Store have production ones.",
            device.environment.as_str()
        )),
        Outcome::Dead { reason, .. } => console.error(format!(
            "APNs says the token is dead ({reason}): the app was removed from the device, or iOS \
             gave it a new token. Open the app to register the new one."
        )),
        Outcome::Retry { reason, .. } => console.error(format!(
            "APNs couldn't take the push ({reason}): try again in a minute."
        )),
        Outcome::Refused(error) => console.error(error.to_string()),
    }

    Ok(1)
}

#[cfg(test)]
mod tests {
    use laravel::testing::MakesConsoleRequests as _;

    use crate::common::{self, token};
    use crate::{Environment, testing};

    #[tokio::test(flavor = "multi_thread")]
    async fn it_sends_one_push_and_prints_the_answer() {
        let (pem, _) = common::key();
        let cluster = common::cluster(1, &common::apns(&pem)).await;
        let app = &cluster.apps[0];
        cluster
            .on(0, async || {
                let apns = testing::apns();
                app.command(&format!(
                    "apns:test {} --sandbox --topic com.example.family.widget --body Hi",
                    token(1)
                ))
                .await
                .assert_successful()
                .assert_error_output_contains("Sent (apns-id ");
                apns.assert_sent_to_where(token(1), |push| {
                    push.environment == Environment::Sandbox
                        && push.topic.as_deref() == Some("com.example.family.widget")
                        && push.payload["aps"]["alert"]["body"] == "Hi"
                });

                let _apns = testing::apns().bad_device_token(token(1));
                app.command(&format!("apns:test {}", token(1)))
                    .await
                    .assert_exit_code(1)
                    .assert_error_output_contains("it isn't a production token");
            })
            .await;
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn without_a_key_it_says_what_to_set() {
        let cluster = common::cluster(1, &[]).await;
        cluster.apps[0]
            .command(&format!("apns:test {}", token(1)))
            .await
            .assert_failed()
            .assert_error_output_contains("APNS_KEY_ID");
    }
}
