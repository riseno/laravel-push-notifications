use laravel::db::Transaction;

/// The models that own devices in the tests: users keyed by integers, as `laravel new` makes them,
/// and members keyed by UUIDs.
pub async fn migrate(tx: &mut Transaction<'_>) -> laravel::Result<()> {
    tx.schema()
        .create("users", |table| {
            table.id();
            table.string("name");
        })
        .await?;
    tx.schema()
        .create("members", |table| {
            table.uuid("id").primary();
            table.string("name");
        })
        .await
}
