use laravel::db::AnyTransaction;

pub async fn migrate(tx: &mut AnyTransaction<'_>) -> laravel::Result<()> {
    tx.schema()
        .create("bans", |table| {
            table.id();
            table.string("bannable_type");
            table.string("bannable_id");
            table.string("created_by_type").nullable();
            table.string("created_by_id").nullable();
            table.text("comment").nullable();
            table.timestamp("expired_at").nullable().index();
            table.timestamp("created_at");
            table.timestamp("updated_at");
            table.timestamp("deleted_at").nullable();
            table.index(["bannable_type", "bannable_id"]);
            table.index(["created_by_type", "created_by_id"]);
        })
        .await
}
