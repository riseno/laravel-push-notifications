//! A cluster of application instances in one process, sharing one database the way separate
//! servers do: each `Application` has its own connection pool, container and APNs connection, and
//! the database, which also holds the cache, is the only thing they share. Every cluster gets a
//! database of its own, migrated for real: SQLite in a file, or one on the server
//! `TEST_DATABASE_URL` names, as CI's PostgreSQL and MySQL jobs do, created for the cluster and
//! dropped afterwards. The unit tests use it too. No test reaches Apple: `client::fake()` answers
//! for APNs, except the ignored test that checks a token against Apple's sandbox.
//!
//! Tests run on tokio's multi-thread runtime: dropping a cluster blocks its thread while the
//! database is dropped, and the framework's background work, such as the database cache's first
//! prune, has to go on elsewhere meanwhile. Otherwise PostgreSQL's `DROP DATABASE .. WITH (FORCE)`
//! waits out `authentication_timeout`, a minute, for the connection that work had half opened.

#![allow(dead_code, reason = "each test file uses some of these")]

use std::pin::Pin;
use std::sync::atomic::{AtomicU64, Ordering};

use aws_lc_rs::rand::SystemRandom;
use aws_lc_rs::signature::{ECDSA_P256_SHA256_FIXED_SIGNING, EcdsaKeyPair, KeyPair as _};
use base64::Engine as _;
use base64::engine::general_purpose::STANDARD;
use laravel::db;
use laravel::http::Created;
use laravel::model::model;
use laravel::notification::Receives;
use laravel::str::Uuid;
use laravel::testing::prelude::*;
use laravel::validation::Valid;
use laravel_push_notifications::{
    Apns, Devices, Environment, HasPushDevices, PushDevice, PushNotificationsServiceProvider,
};

laravel::db::migrations!(fn migrations = "tests/migrations");

/// A user keyed by an integer, as `laravel new` makes them.
#[model]
pub struct User {
    pub id: u64,
    pub name: String,
}

impl HasPushDevices for User {}

impl Receives<Apns> for User {
    fn route(&self) -> Option<Devices> {
        Some(Devices::of(self))
    }
}

/// A new user named `name`.
pub async fn user(name: &str) -> User {
    laravel::model::create!(User { name: name }).await.unwrap()
}

/// A model keyed by a UUID, as some applications' users are.
#[model]
pub struct Member {
    pub id: Uuid,
    pub name: String,
}

impl HasPushDevices for Member {}

/// What an app's device route takes: the token, and the APNs if the app says.
#[laravel::input]
#[validate(anyone)]
pub struct RegisterDevice {
    #[validate(required)]
    pub token: String,
    pub environment: Option<Environment>,
}

/// `POST /api/devices` as an app writes it, for the first user, standing in for the signed-in one.
async fn register_device(
    Valid(form): Valid<RegisterDevice>,
) -> laravel::Result<Created<PushDevice>> {
    let user = User::query().first_or_fail().await?;
    let device = user
        .register_push_device(form.token)
        .environment(form.environment)
        .await?;

    Ok(Created(device))
}

/// A device token as iOS gives it, `n` making each one different.
pub fn token(n: u8) -> String {
    format!("{n:02x}").repeat(32)
}

/// Several instances of one application on one database.
pub struct Cluster {
    pub apps: Vec<Application>,
    database: Database,
}

/// Where a cluster's database lives, to delete it afterwards.
enum Database {
    File(String),
    /// The server's URL and the database's name.
    Server(String, String),
}

impl Cluster {
    /// Run `work` on instance `i`, as a request to that server would.
    pub async fn on<T>(&self, i: usize, work: impl AsyncFnOnce() -> T) -> T {
        self.apps[i % self.apps.len()].scope(work).await
    }

    /// Every result of `work`, run once for each of `n` requests spread over the servers, all at
    /// once.
    pub async fn race<T: Send + 'static>(
        &self,
        n: usize,
        work: impl Fn(usize) -> Pin<Box<dyn Future<Output = T> + Send>>,
    ) -> Vec<T> {
        let tasks: Vec<_> = (0..n)
            .map(|i| {
                let app = self.apps[i % self.apps.len()].clone();
                let job = work(i);
                tokio::spawn(async move { app.scope(async || job.await).await })
            })
            .collect();
        let mut results = Vec::with_capacity(n);
        for task in tasks {
            results.push(task.await.expect("a request panicked"));
        }
        results
    }
}

impl Drop for Cluster {
    fn drop(&mut self) {
        match &self.database {
            Database::File(file) => {
                for suffix in ["", "-wal", "-shm"] {
                    let _ = std::fs::remove_file(format!("{file}{suffix}"));
                }
            }
            // A runtime of its own, as `Drop` can't await, connected to the server's own
            // database, as a database can't be dropped from inside it.
            Database::Server(server, name) => {
                let (server, name) = (server.clone(), name.clone());
                let dropped = std::thread::spawn(move || {
                    let (maintenance, sql) = if server.starts_with("postgres") {
                        (
                            "postgres",
                            format!("DROP DATABASE IF EXISTS \"{name}\" WITH (FORCE)"),
                        )
                    } else {
                        ("mysql", format!("DROP DATABASE IF EXISTS `{name}`"))
                    };
                    let app = Application::configure()
                        .for_testing(env!("CARGO_MANIFEST_DIR"))
                        .with_env("DATABASE_URL", format!("{server}/{maintenance}"))
                        .create();
                    let runtime = tokio::runtime::Builder::new_current_thread()
                        .enable_all()
                        .build()
                        .expect("a runtime to drop the database");
                    runtime.block_on(app.scope(async || {
                        db::default_connection()?
                            .query(db::AssertSqlSafe(sql))
                            .statement()
                            .await
                    }))
                });
                if let Ok(Err(error)) = dropped.join() {
                    eprintln!("couldn't drop the test database: {error}");
                }
            }
        }
    }
}

static DATABASES: AtomicU64 = AtomicU64::new(0);

/// A new database's URL: a file for SQLite, or a database on `TEST_DATABASE_URL`'s server.
fn new_database() -> (String, Database) {
    let name = format!(
        "push_{}_{}",
        std::process::id(),
        DATABASES.fetch_add(1, Ordering::Relaxed)
    );
    match std::env::var("TEST_DATABASE_URL") {
        Ok(url) => {
            let (server, _) = url
                .rsplit_once('/')
                .expect("TEST_DATABASE_URL names a database");
            (
                format!("{server}/{name}"),
                Database::Server(server.to_owned(), name),
            )
        }
        Err(_) => {
            let file = std::env::temp_dir().join(format!("{name}.sqlite"));
            let file = file.to_string_lossy().into_owned();
            (
                format!("sqlite://{file}?mode=rwc&journal_mode=wal&busy_timeout=20000"),
                Database::File(file),
            )
        }
    }
}

/// `n` instances on a new, migrated database, with the package's provider and `env` on top of the
/// tests' variables. The cache is the database store, so the instances share it as servers do.
pub async fn cluster(n: usize, env: &[(&str, &str)]) -> Cluster {
    let (url, database) = new_database();
    let apps: Vec<Application> = (0..n)
        .map(|_| {
            Application::configure()
                .for_testing(env!("CARGO_MANIFEST_DIR"))
                .with_envs([
                    ("DATABASE_URL", url.as_str()),
                    ("DB_MAX_CONNECTIONS", "4"),
                    ("CACHE_STORE", "database"),
                    // One key for every server, as a deployment has.
                    (
                        "APP_KEY",
                        "base64:a2tra2tra2tra2tra2tra2tra2tra2tra2tra2tra2s=",
                    ),
                ])
                .with_envs(env.iter().copied())
                .with_migrations(migrations())
                .with_providers(|providers| {
                    providers.add(PushNotificationsServiceProvider::new());
                })
                .with_routing(|routing, _| {
                    routing.api(|route| {
                        route.post("/devices", register_device);
                    });
                })
                .create()
        })
        .collect();
    apps[0]
        .command("migrate:fresh --force")
        .await
        .assert_successful();
    Cluster { apps, database }
}

/// The settings of an application that pushes, with `pem` as its key.
pub fn apns(pem: &str) -> [(&'static str, &str); 4] {
    [
        ("APNS_KEY_ID", "ABC123DEFG"),
        ("APNS_TEAM_ID", "DEF123GHIJ"),
        ("APNS_BUNDLE_ID", "com.example.family"),
        ("APNS_PRIVATE_KEY", pem),
    ]
}

/// A new APNs auth key as Apple issues it, PKCS#8 in PEM, and its public half.
pub fn key() -> (String, Vec<u8>) {
    let document =
        EcdsaKeyPair::generate_pkcs8(&ECDSA_P256_SHA256_FIXED_SIGNING, &SystemRandom::new())
            .unwrap();
    let public = EcdsaKeyPair::from_pkcs8(&ECDSA_P256_SHA256_FIXED_SIGNING, document.as_ref())
        .unwrap()
        .public_key()
        .as_ref()
        .to_vec();
    let encoded = STANDARD.encode(document.as_ref());
    let lines: Vec<&str> = encoded
        .as_bytes()
        .chunks(64)
        .map(|line| std::str::from_utf8(line).unwrap())
        .collect();
    let pem = format!(
        "-----BEGIN PRIVATE KEY-----\n{}\n-----END PRIVATE KEY-----\n",
        lines.join("\n")
    );

    (pem, public)
}
