use laravel::db::Transaction;

/// Each device that receives pushes, owned by one of the application's models. A token is one
/// row, whoever registered it last. `owner_id` is text, as the framework's morphs are, so a model
/// keyed by an integer, a UUID or a ULID can own devices.
pub async fn migrate(tx: &mut Transaction<'_>) -> laravel::Result<()> {
    tx.schema()
        .create("push_devices", |table| {
            table.id();
            table.string("owner_type");
            table.string("owner_id");
            table.string("token").length(200).unique();
            table.string("environment").length(10);
            table.string("topic").nullable();
            table.timestamp("last_seen_at");
            table.timestamp("disabled_at").nullable();
            table.timestamps();
            table.index(["owner_type", "owner_id"]);
        })
        .await
}
