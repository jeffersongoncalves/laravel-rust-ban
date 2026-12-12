use std::time::Duration;

use laravel::auth::{Authenticatable, RememberToken};
use laravel::config::Env;
use laravel::hash::PasswordHash;
use laravel::model::{self, create, model};
use laravel::testing::prelude::*;
use laravel::time::Timestamp;
use laravel_rust_ban::{
    BanServiceProvider, Banned, ForbidBanned, MESSAGE, Options, Subject, Unbanned, ban,
    banned_at_column, bans, delete_expired, is_banned, only_banned, unban,
};

#[model]
#[derive(Authenticatable)]
pub struct User {
    pub id: i64,
    #[auth(username)]
    pub name: String,
    #[serde(skip)]
    pub password: Option<PasswordHash>,
    #[serde(skip)]
    pub remember_token: Option<RememberToken>,
    pub banned_at: Option<Timestamp>,
}

async fn home() -> &'static str {
    "home"
}

fn app(db: &str) -> Application {
    Application::configure()
        .replace_env(Env::from_iter([
            ("APP_ENV", "testing"),
            (
                "APP_KEY",
                "base64:AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA=",
            ),
            ("SESSION_DRIVER", "memory"),
            ("DB_CONNECTION", "primary"),
            (
                "DATABASE_URL",
                &format!("sqlite://target/ban-{db}.sqlite?mode=rwc"),
            ),
        ]))
        .with_providers(|providers| {
            providers.add(BanServiceProvider);
        })
        .with_auth(|auth, _| {
            auth.session::<model::Users<User>>();
        })
        .with_routing(|route, _| {
            route.web(|route| {
                route
                    .get("/home", home)
                    .middleware(ForbidBanned::<User>::new());
            });
        })
        .refresh_database()
        .create()
}

async fn users(app: &Application, names: &[&str]) -> laravel::Result<Vec<User>> {
    app.scope(async || {
        laravel::db::default_connection()?
            .schema()
            .create("users", |table| {
                table.id();
                table.string("name");
                table.string("password").nullable();
                table.remember_token();
                banned_at_column(table);
            })
            .await?;
        let mut out = Vec::new();
        for name in names {
            out.push(create!(User { name: *name }).await?);
        }
        Ok(out)
    })
    .await
}

#[tokio::test]
async fn ban_unban_and_middleware() -> laravel::Result<()> {
    let app = app("flow");
    let ana = users(&app, &["Ana"]).await?.remove(0);
    app.get("/home").acting_as(&ana).await.assert_ok();

    let subject = Subject::of::<User>(ana.id);
    app.scope(async || {
        let events = laravel::event::fake();
        let b = ban(
            &subject,
            Options {
                comment: Some("spam".into()),
                created_by: Some(Subject::new("admins", 9)),
                ..Options::default()
            },
        )
        .await?;
        assert!(b.is_permanent());
        assert_eq!(b.created_by_id.as_deref(), Some("9"));
        events.assert_dispatched_where::<Banned>(|e| e.subject == subject);
        assert!(is_banned(&subject).await?);
        assert_eq!(User::query().filter(only_banned()).count().await?, 1);
        Ok::<(), laravel::Error>(())
    })
    .await?;

    let response = app.get("/home").acting_as(&ana).await;
    response.assert_status(403);
    assert!(response.text().contains(MESSAGE));

    app.scope(async || {
        let events = laravel::event::fake();
        unban(&subject).await?;
        events.assert_dispatched::<Unbanned>();
        assert!(bans(&subject).await?.is_empty());
        Ok::<(), laravel::Error>(())
    })
    .await?;
    app.get("/home").acting_as(&ana).await.assert_ok();
    Ok(())
}

#[tokio::test]
async fn delete_expired_keeps_other_active_bans() -> laravel::Result<()> {
    let app = app("expired");
    let list = users(&app, &["a", "b"]).await?;
    let (a, b) = (
        Subject::of::<User>(list[0].id),
        Subject::of::<User>(list[1].id),
    );
    app.scope(async || {
        let past = Some(Timestamp::now() - Duration::from_secs(60));
        let temporary = Options {
            expired_at: past,
            ..Options::default()
        };
        ban(&a, temporary.clone()).await?;
        ban(&b, temporary).await?;
        ban(&b, Options::default()).await?; // and a permanent one

        assert_eq!(delete_expired().await?, 1);
        assert!(!is_banned(&a).await?);
        assert!(is_banned(&b).await?, "b lost its permanent ban");
        Ok(())
    })
    .await
}
