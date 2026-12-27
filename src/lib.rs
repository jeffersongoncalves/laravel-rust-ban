//! Ban and unban any model of a Laravel for Rust app.
//!
//! A ban row per ban (who, why, until when) in the `bans` table and a `banned_at` column on the
//! model's own table, plus middleware that keeps banned users out and the `ban:delete-expired`
//! command, scheduled every minute, that lifts expired bans.
//!
//! A take on cybercog/laravel-ban. A model is a [`Subject`]: its table (also the morph type stored
//! in `bans.bannable_type`) and its id.

use std::fmt::Display;
use std::marker::PhantomData;

use laravel::auth::{Auth, Authenticatable};
use laravel::console::clap;
use laravel::container::Registrar;
use laravel::db::schema::Blueprint;
use laravel::db::{Condition, Values, col};
use laravel::foundation::ServiceProvider;
use laravel::http::{IntoResponse, Middleware, Next, Redirect, Request, Response};
use laravel::model::{Model, create, model};
use laravel::time::Timestamp;

/// A bannable model: its table (`users`) and its id.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct Subject {
    pub table: String,
    pub id: String,
}

impl Subject {
    /// `Subject::new("users", 1)`: any id that displays (integer, UUID, ULID).
    pub fn new(table: impl Into<String>, id: impl Display) -> Self {
        Self {
            table: table.into(),
            id: id.to_string(),
        }
    }

    /// The subject of a model instance's key, its table taken from the model.
    pub fn of<M: Model>(id: impl Display) -> Self {
        Self::new(M::META.table, id)
    }

    fn key(&self) -> Condition {
        // ponytail: integer ids bind as integers so Postgres compares bigint to bigint.
        match self.id.parse::<i64>() {
            Ok(id) => col("id").eq(id),
            Err(_) => col("id").eq(self.id.clone()),
        }
    }
}

/// One ban of a model. `expired_at` `None` = permanent. Lifting it soft-deletes the row.
#[model(table = "bans")]
pub struct Ban {
    pub id: i64,
    pub bannable_type: String,
    pub bannable_id: String,
    pub created_by_type: Option<String>,
    pub created_by_id: Option<String>,
    pub comment: Option<String>,
    pub expired_at: Option<Timestamp>,
    pub deleted_at: Option<Timestamp>,
    pub created_at: Timestamp,
    pub updated_at: Timestamp,
}

impl Ban {
    #[must_use]
    pub const fn is_permanent(&self) -> bool {
        self.expired_at.is_none()
    }

    #[must_use]
    pub const fn is_temporary(&self) -> bool {
        self.expired_at.is_some()
    }
}

/// The optional fields of a ban.
#[derive(Debug, Clone, Default)]
pub struct Options {
    pub comment: Option<String>,
    /// `None` = permanent.
    pub expired_at: Option<Timestamp>,
    /// Who banned (an admin); `None` = the system.
    pub created_by: Option<Subject>,
}

/// Dispatched after a model is banned.
#[derive(Debug, Clone)]
pub struct Banned {
    pub subject: Subject,
    pub ban: Ban,
}

/// Dispatched after a model's bans are lifted.
#[derive(Debug, Clone)]
pub struct Unbanned {
    pub subject: Subject,
}

/// Adds the nullable `banned_at` timestamp every bannable table needs: call it in your own
/// migration (`ban::banned_at_column(table)`). The package never alters app tables itself.
pub fn banned_at_column(table: &mut Blueprint) {
    table.timestamp("banned_at").nullable();
}

fn active(subject: &Subject) -> Condition {
    Ban::bannable_type.eq(subject.table.clone())
        & Ban::bannable_id.eq(subject.id.clone())
        & Ban::deleted_at.is_null()
}

/// Bans a model: a ban row, `banned_at` set on its table, and [`Banned`] dispatched.
///
/// # Errors
///
/// Fails when the database fails (nothing is written then).
pub async fn ban(subject: &Subject, options: Options) -> laravel::Result<Ban> {
    let ban = laravel::db::transaction(async |_| {
        let (created_by_type, created_by_id) = options
            .created_by
            .map_or((None, None), |by| (Some(by.table), Some(by.id)));
        let ban = create!(Ban {
            bannable_type: subject.table.clone(),
            bannable_id: subject.id.clone(),
            created_by_type,
            created_by_id,
            comment: options.comment.clone(),
            expired_at: options.expired_at,
        })
        .await?;
        laravel::db::table(subject.table.as_str())
            .filter(subject.key())
            .update(Values::new().set("banned_at", Timestamp::now()))
            .await?;
        Ok(ban)
    })
    .await?;
    laravel::event::dispatch(Banned {
        subject: subject.clone(),
        ban: ban.clone(),
    })
    .await?;
    Ok(ban)
}

/// Lifts every active ban of a model (soft delete), clears `banned_at` and dispatches
/// [`Unbanned`].
///
/// # Errors
///
/// Fails when the database fails.
pub async fn unban(subject: &Subject) -> laravel::Result<()> {
    laravel::db::transaction(async |_| {
        Ban::query()
            .filter(active(subject))
            .update()
            .deleted_at(Some(Timestamp::now()))
            .await?;
        laravel::db::table(subject.table.as_str())
            .filter(subject.key())
            .update(Values::new().set("banned_at", None::<Timestamp>))
            .await?;
        Ok(())
    })
    .await?;
    laravel::event::dispatch(Unbanned {
        subject: subject.clone(),
    })
    .await
}

/// Whether the model's `banned_at` is set.
///
/// # Errors
///
/// Fails when the query fails (a table without `banned_at` too).
pub async fn is_banned(subject: &Subject) -> laravel::Result<bool> {
    laravel::db::table(subject.table.as_str())
        .filter(subject.key() & col("banned_at").is_not_null())
        .exists()
        .await
}

/// A model's active bans, newest first.
///
/// # Errors
///
/// Fails when the query fails.
pub async fn bans(subject: &Subject) -> laravel::Result<Vec<Ban>> {
    Ban::query()
        .filter(active(subject))
        .order_by(Ban::id.desc())
        .get()
        .await
}

/// The condition narrowing a bannable table to banned rows: `User::query().filter(only_banned())`.
#[must_use]
pub fn only_banned() -> Condition {
    col("banned_at").is_not_null()
}

/// The condition narrowing a bannable table to rows that aren't banned.
#[must_use]
pub fn without_banned() -> Condition {
    col("banned_at").is_null()
}

/// Lifts every ban whose `expired_at` has passed, then unbans the models left with no active ban.
/// Returns how many models were unbanned.
///
/// # Errors
///
/// Fails when the database fails.
pub async fn delete_expired() -> laravel::Result<usize> {
    let now = Timestamp::now();
    let expired = Ban::query()
        .filter(Ban::deleted_at.is_null() & Ban::expired_at.le(Some(now)))
        .get()
        .await?;
    if expired.is_empty() {
        return Ok(0);
    }
    Ban::query()
        .filter(Ban::id.is_in(expired.iter().map(|b| b.id).collect::<Vec<_>>()))
        .update()
        .deleted_at(Some(now))
        .await?;
    let mut subjects: Vec<Subject> = expired
        .into_iter()
        .map(|b| Subject::new(b.bannable_type, b.bannable_id))
        .collect();
    subjects.sort_by(|a, b| (&a.table, &a.id).cmp(&(&b.table, &b.id)));
    subjects.dedup();
    let mut unbanned = 0;
    for subject in subjects {
        if Ban::query().filter(active(&subject)).exists().await? {
            continue;
        }
        unban(&subject).await?;
        unbanned += 1;
    }
    Ok(unbanned)
}

/// `ban:delete-expired`.
#[derive(clap::Parser)]
#[command(
    name = "ban:delete-expired",
    about = "Lift the bans whose expiry has passed"
)]
pub struct DeleteExpiredCommand;

#[laravel::console::command]
impl DeleteExpiredCommand {
    async fn handle(self) -> laravel::Result<()> {
        let count = delete_expired().await?;
        println!("Unbanned {count} model(s).");
        Ok(())
    }
}

/// What a banned user is told.
pub const MESSAGE: &str = "This account is blocked.";

async fn current_subject<U: Authenticatable + Model>(
    request: &Request,
) -> laravel::Result<Option<Subject>> {
    let Some(user) = request.user::<U>().await? else {
        return Ok(None);
    };
    let id = match serde_json::to_value(user.auth_id())? {
        serde_json::Value::String(id) => id,
        other => other.to_string(),
    };
    Ok(Some(Subject::of::<U>(id)))
}

/// Answers `403` to a signed-in user of type `U` whose row is banned.
pub struct ForbidBanned<U>(PhantomData<fn() -> U>);

impl<U> ForbidBanned<U> {
    #[must_use]
    pub const fn new() -> Self {
        Self(PhantomData)
    }
}

impl<U> Default for ForbidBanned<U> {
    fn default() -> Self {
        Self::new()
    }
}

impl<U> Clone for ForbidBanned<U> {
    fn clone(&self) -> Self {
        Self::new()
    }
}

impl<U: Authenticatable + Model> Middleware for ForbidBanned<U> {
    async fn handle(&self, request: Request, next: Next) -> laravel::Result<Response> {
        if let Some(subject) = current_subject::<U>(&request).await?
            && is_banned(&subject).await?
        {
            return Err(laravel::abort_with(403, MESSAGE));
        }
        Ok(next.run(request).await)
    }
}

/// Logs a banned signed-in user of type `U` out and redirects back (or to `/`).
pub struct LogOutBanned<U>(PhantomData<fn() -> U>);

impl<U> LogOutBanned<U> {
    #[must_use]
    pub const fn new() -> Self {
        Self(PhantomData)
    }
}

impl<U> Default for LogOutBanned<U> {
    fn default() -> Self {
        Self::new()
    }
}

impl<U> Clone for LogOutBanned<U> {
    fn clone(&self) -> Self {
        Self::new()
    }
}

impl<U: Authenticatable + Model> Middleware for LogOutBanned<U> {
    async fn handle(&self, request: Request, next: Next) -> laravel::Result<Response> {
        let Some(subject) = current_subject::<U>(&request).await? else {
            return Ok(next.run(request).await);
        };
        if !is_banned(&subject).await? {
            return Ok(next.run(request).await);
        }
        let back = request.header("referer").unwrap_or("/").to_owned();
        let (mut parts, _) = request.into_http().into_parts();
        // 0.4: Auth::of is crate-private; the extractor is the public way in
        <Auth<U> as laravel::axum::extract::FromRequestParts<()>>::from_request_parts(
            &mut parts,
            &(),
        )
        .await?
        .logout()
        .await?;
        Ok(Redirect::to(back).into_response())
    }
}

/// Registers the `bans` migration, `ban:delete-expired` and its every-minute schedule.
pub struct BanServiceProvider;

impl ServiceProvider for BanServiceProvider {
    fn register(&self, app: &mut Registrar) {
        app.migrations().add(migrations());
        app.commands().add::<DeleteExpiredCommand>();
        app.schedule()
            .call(async || {
                delete_expired().await?;
                Ok(())
            })
            .name("ban:delete-expired")
            .every_minute();
    }
}

laravel::db::migrations!(fn migrations = "database/migrations");
