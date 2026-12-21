//! The provider token: the ES256 JSON Web Token every APNs request carries, signed with the `.p8`
//! key and shared by every server through the cache.

use std::fmt;
use std::sync::{Mutex, PoisonError};

use aws_lc_rs::digest::{SHA256, digest};
use aws_lc_rs::rand::SystemRandom;
use aws_lc_rs::signature::{ECDSA_P256_SHA256_FIXED_SIGNING, EcdsaKeyPair, KeyPair as _};
use base64::Engine as _;
use base64::engine::general_purpose::{STANDARD, URL_SAFE_NO_PAD};
use laravel::time::ToSpan;
use laravel::{cache, crypt};
use serde::{Deserialize, Serialize};

use crate::Error;

/// How long a token is used, in seconds. APNs refuses a token over an hour old, and a provider
/// that changes tokens more often than every 20 minutes (`TooManyProviderTokenUpdates`).
const LIFETIME: i64 = 50 * 60;

/// How far ahead of this server's clock another server's may have been when it signed a token,
/// in seconds.
const SKEW: i64 = 60;

/// Signs provider tokens and shares them: one token at a time for every server whose cache store
/// is shared, and one each for servers whose cache isn't.
pub(crate) struct ProviderToken {
    key_id: String,
    team_id: String,
    key: EcdsaKeyPair,
    /// Where the cache keeps the token: under the team, the key ID and the key's own fingerprint,
    /// so a deploy that replaced the key behind a key ID never sends the old key's token.
    cache_key: String,
    /// This server's copy, so a push needn't read the cache.
    current: Mutex<Option<Signed>>,
}

/// A token and when it was signed, in Unix seconds, as the cache keeps it.
#[derive(Clone, Serialize, Deserialize)]
struct Signed {
    token: String,
    issued_at: i64,
}

impl Signed {
    fn fresh(&self, now: i64) -> bool {
        (-SKEW..LIFETIME).contains(&(now - self.issued_at))
    }
}

impl ProviderToken {
    /// A signer for the key in `pem`, the `.p8` file's text.
    pub(crate) fn new(key_id: String, team_id: String, pem: &str) -> Result<Self, Error> {
        let key = EcdsaKeyPair::from_pkcs8(&ECDSA_P256_SHA256_FIXED_SIGNING, &pkcs8(pem)?)
            .map_err(|_| Error::InvalidKey {
                reason: "isn't an elliptic curve P-256 key".into(),
            })?;
        let fingerprint = digest(&SHA256, key.public_key().as_ref());
        let cache_key = format!(
            "laravel-push-notifications:apns-token:{team_id}:{key_id}:{}",
            URL_SAFE_NO_PAD.encode(&fingerprint.as_ref()[..12])
        );

        Ok(Self {
            key_id,
            team_id,
            key,
            cache_key,
            current: Mutex::new(None),
        })
    }

    /// The token to send now: this server's while it's fresh, else the one in the cache, else a
    /// new one, which becomes the cache's unless another server stored one first.
    ///
    /// A cache that can't be read or written doesn't stop the push: this server then signs and
    /// uses a token of its own.
    pub(crate) async fn get(&self) -> laravel::Result<String> {
        let now = laravel::now().timestamp().as_second();
        if let Some(signed) = self.lock().clone().filter(|signed| signed.fresh(now)) {
            return Ok(signed.token);
        }

        let signed = match self.shared(now).await {
            Ok(signed) => signed,
            Err(error) => {
                tracing::warn!(%error, "The APNs provider token couldn't be shared through the cache, so this server signs its own");
                self.sign(now)?
            }
        };
        *self.lock() = Some(signed.clone());

        Ok(signed.token)
    }

    /// Stop using `token`, here and in the cache, after APNs answered that it expired. Another
    /// server's newer token in the cache stays.
    pub(crate) async fn forget(&self, token: &str) {
        self.lock().take_if(|signed| signed.token == token);
        let forgotten = async {
            if self
                .cached()
                .await?
                .is_some_and(|cached| cached.token == token)
            {
                cache::forget(&self.cache_key).await?;
            }
            Ok::<_, laravel::Error>(())
        };
        if let Err(error) = forgotten.await {
            tracing::warn!(%error, "The expired APNs provider token couldn't be removed from the cache");
        }
    }

    /// The cache's fresh token, or a new one stored with `cache::add`, so that when several
    /// servers find none at once, one token wins and all of them use it.
    async fn shared(&self, now: i64) -> laravel::Result<Signed> {
        if let Some(cached) = self.cached().await?.filter(|cached| cached.fresh(now)) {
            return Ok(cached);
        }

        self.store(self.sign(now)?, now).await
    }

    /// Store `signed` unless another server stored a token first, and return the one stored.
    async fn store(&self, signed: Signed, now: i64) -> laravel::Result<Signed> {
        let stored = cache::add(
            &self.cache_key,
            crypt::encrypt(&signed)?,
            LIFETIME.seconds(),
        )
        .await?;
        if stored {
            return Ok(signed);
        }

        Ok(self
            .cached()
            .await?
            .filter(|theirs| theirs.fresh(now))
            .unwrap_or(signed))
    }

    /// The token in the cache, which keeps it encrypted with `APP_KEY`: it lets anyone who has it
    /// push to the app's users for up to an hour.
    async fn cached(&self) -> laravel::Result<Option<Signed>> {
        cache::get::<String>(&self.cache_key)
            .await?
            .map(|payload| crypt::decrypt(&payload))
            .transpose()
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, Option<Signed>> {
        self.current.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// A token issued at `issued_at`: the header names the key, and the claims the team.
    fn sign(&self, issued_at: i64) -> laravel::Result<Signed> {
        let header = serde_json::json!({ "alg": "ES256", "kid": self.key_id });
        let claims = serde_json::json!({ "iss": self.team_id, "iat": issued_at });
        let message = format!(
            "{}.{}",
            URL_SAFE_NO_PAD.encode(header.to_string()),
            URL_SAFE_NO_PAD.encode(claims.to_string())
        );
        let signature = self
            .key
            .sign(&SystemRandom::new(), message.as_bytes())
            .map_err(|_| laravel::Error::msg("the APNs provider token couldn't be signed"))?;

        Ok(Signed {
            token: format!("{message}.{}", URL_SAFE_NO_PAD.encode(signature)),
            issued_at,
        })
    }
}

/// The key is never printed.
impl fmt::Debug for ProviderToken {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ProviderToken")
            .field("key_id", &self.key_id)
            .field("team_id", &self.team_id)
            .finish_non_exhaustive()
    }
}

/// The PKCS#8 bytes in the `.p8` file's PEM text, whose line breaks may be written `\n`.
fn pkcs8(pem: &str) -> Result<Vec<u8>, Error> {
    let pem = pem.replace("\\n", "\n");
    if pem.contains("-----BEGIN EC PRIVATE KEY-----") {
        return Err(Error::InvalidKey {
            reason: "is an EC key, not PKCS#8 as Apple issues it: convert it with `openssl pkcs8 -topk8 -nocrypt -in key.pem`".into(),
        });
    }
    let body = pem
        .split_once("-----BEGIN PRIVATE KEY-----")
        .and_then(|(_, rest)| rest.split_once("-----END PRIVATE KEY-----"))
        .map(|(body, _)| body)
        .ok_or_else(|| Error::InvalidKey {
            reason: "isn't PEM".into(),
        })?;
    let encoded: String = body.chars().filter(|c| !c.is_whitespace()).collect();

    STANDARD.decode(encoded).map_err(|_| Error::InvalidKey {
        reason: "isn't base64 between its PEM lines".into(),
    })
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use aws_lc_rs::signature::{ECDSA_P256_SHA256_FIXED, UnparsedPublicKey};
    use laravel::testing::prelude::*;
    use serde_json::Value;

    use super::*;
    use crate::common::{self, key};

    fn part(token: &str, index: usize) -> Value {
        let bytes = URL_SAFE_NO_PAD
            .decode(token.split('.').nth(index).unwrap())
            .unwrap();
        serde_json::from_slice(&bytes).unwrap()
    }

    fn signer(pem: &str) -> ProviderToken {
        ProviderToken::new("ABC123DEFG".into(), "DEF123GHIJ".into(), pem).unwrap()
    }

    /// Whether the key whose public half is `public` signed `token`, as Apple checks.
    fn signed_by(token: &str, public: &[u8]) -> bool {
        let (message, signature) = token.rsplit_once('.').unwrap();
        UnparsedPublicKey::new(&ECDSA_P256_SHA256_FIXED, public)
            .verify(
                message.as_bytes(),
                &URL_SAFE_NO_PAD.decode(signature).unwrap(),
            )
            .is_ok()
    }

    fn app() -> Application {
        Application::configure()
            .for_testing(env!("CARGO_MANIFEST_DIR"))
            .create()
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn the_token_is_an_es256_jwt_apple_can_verify() {
        let (pem, public) = key();
        app()
            .scope(async || {
                let token = signer(&pem).get().await.unwrap();

                assert_eq!(
                    part(&token, 0),
                    serde_json::json!({ "alg": "ES256", "kid": "ABC123DEFG" })
                );
                let claims = part(&token, 1);
                assert_eq!(claims["iss"], "DEF123GHIJ");
                assert_eq!(
                    claims["iat"],
                    laravel::now().timestamp().as_second(),
                    "issued now"
                );

                assert!(
                    signed_by(&token, &public),
                    "the key's public half verifies the signature"
                );
            })
            .await;
    }

    /// A deploy replaced the key behind a key ID, as when a wrong `.p8` file is fixed: the new
    /// key's servers don't send the old key's token from the cache, which Apple refuses.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_new_key_under_the_same_key_id_doesnt_send_the_old_keys_token() {
        let ((old, _), (new, public)) = (key(), key());
        let cluster = common::cluster(2, &[]).await;
        cluster
            .on(0, async || signer(&old).get().await.unwrap())
            .await;

        let token = cluster
            .on(1, async || signer(&new).get().await.unwrap())
            .await;

        assert!(signed_by(&token, &public), "the old key's token was sent");
    }

    /// What the cache holds under the token's key, but this server can't decrypt, such as another
    /// application's on a shared store, or garbage, is never sent.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_token_the_cache_cant_vouch_for_isnt_sent() {
        let (pem, public) = key();
        app()
            .scope(async || {
                let signer = signer(&pem);
                cache::put(&signer.cache_key, "eyJhbGciOi.forged.token", 50.minutes())
                    .await
                    .unwrap();

                let token = signer.get().await.unwrap();

                assert!(signed_by(&token, &public), "{token}");
            })
            .await;
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn a_token_is_used_for_50_minutes_then_replaced() {
        let (pem, _) = key();
        let app = app();
        let signer = signer(&pem);
        let first = app.scope(async || signer.get().await.unwrap()).await;

        app.travel(49.minutes());
        assert_eq!(app.scope(async || signer.get().await.unwrap()).await, first);

        app.travel(2.minutes());
        let second = app.scope(async || signer.get().await.unwrap()).await;
        assert_ne!(second, first);
        assert_eq!(
            app.scope(async || signer.get().await.unwrap()).await,
            second
        );
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn an_expired_token_is_forgotten_everywhere() {
        let (pem, _) = key();
        let app = app();
        let signer = signer(&pem);
        app.scope(async || {
            let expired = signer.get().await.unwrap();
            signer.forget(&expired).await;

            assert!(signer.lock().is_none());
            assert!(signer.cached().await.unwrap().is_none());
            assert_ne!(signer.get().await.unwrap(), expired, "signed again");
        })
        .await;
    }

    /// Every server finds no token at once, and all of them end up sending the same one. Their
    /// clocks are a second apart, as real servers' are, so each would sign a token of its own:
    /// signing is deterministic, and two tokens signed in the same second are the same.
    #[tokio::test(flavor = "multi_thread")]
    async fn servers_that_find_no_token_at_once_share_one() {
        let (pem, _) = key();
        let cluster = common::cluster(3, &[]).await;
        for (i, app) in cluster.apps.iter().enumerate() {
            app.travel(i64::try_from(i).unwrap().seconds());
        }
        let servers: Vec<Arc<ProviderToken>> = (0..3).map(|_| Arc::new(signer(&pem))).collect();

        let tokens = cluster
            .race(30, |i| {
                let server = Arc::clone(&servers[i % 3]);
                Box::pin(async move { server.get().await.unwrap() })
            })
            .await;

        assert!(
            tokens.iter().all(|token| *token == tokens[0]),
            "one token, not {:?}",
            tokens
                .iter()
                .collect::<std::collections::HashSet<_>>()
                .len()
        );
        assert_eq!(
            cluster
                .on(0, async || servers[0].cached().await.unwrap())
                .await
                .map(|cached| cached.token),
            Some(tokens[0].clone())
        );
    }

    /// A server that signed a token while another stored one sends the other's.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_server_that_loses_the_race_sends_the_winners_token() {
        let (pem, _) = key();
        let cluster = common::cluster(2, &[]).await;
        cluster.apps[1].travel(1.seconds());
        let (loser, winner) = (signer(&pem), signer(&pem));

        let now = cluster
            .on(0, async || laravel::now().timestamp().as_second())
            .await;
        let lost = loser.sign(now).unwrap();
        let won = cluster.on(1, async || winner.get().await.unwrap()).await;
        assert_ne!(lost.token, won, "two tokens to tell apart");

        let sent = cluster
            .on(0, async || loser.store(lost, now).await.unwrap())
            .await;
        assert_eq!(sent.token, won);
    }

    #[test]
    fn keys_apple_doesnt_issue_say_how_to_fix_them() {
        let (pem, _) = key();
        let one_line = pem.replace('\n', "\\n");
        assert!(ProviderToken::new("K".into(), "T".into(), &one_line).is_ok());

        for (pem, says) in [
            ("ABC123", "isn't PEM"),
            (
                "-----BEGIN PRIVATE KEY-----\n%%%\n-----END PRIVATE KEY-----",
                "isn't base64",
            ),
            (
                "-----BEGIN PRIVATE KEY-----\nAAAA\n-----END PRIVATE KEY-----",
                "isn't an elliptic curve P-256 key",
            ),
            (
                "-----BEGIN EC PRIVATE KEY-----\nAAAA\n-----END EC PRIVATE KEY-----",
                "openssl pkcs8",
            ),
        ] {
            let error = ProviderToken::new("K".into(), "T".into(), pem).unwrap_err();
            assert!(error.to_string().contains(says), "{error}");
        }
    }

    #[test]
    fn the_key_is_never_printed() {
        let (pem, _) = key();
        let printed = format!("{:?}", signer(&pem));

        assert_eq!(
            printed,
            r#"ProviderToken { key_id: "ABC123DEFG", team_id: "DEF123GHIJ", .. }"#
        );
    }
}
