![Laravel Rust Ban](banners/laravel-rust-ban.png)

# Laravel Rust Ban

[![Release](https://img.shields.io/github/v/release/jeffersongoncalves/laravel-rust-ban?style=flat-square)](https://github.com/jeffersongoncalves/laravel-rust-ban/releases)
[![Tests](https://img.shields.io/github/actions/workflow/status/jeffersongoncalves/laravel-rust-ban/tests.yml?branch=main&label=tests&style=flat-square)](https://github.com/jeffersongoncalves/laravel-rust-ban/actions/workflows/tests.yml)
[![License](https://img.shields.io/github/license/jeffersongoncalves/laravel-rust-ban?style=flat-square)](LICENSE.md)

Ban and unban any model of a [Laravel for Rust](https://laravel.com/rust/docs) app: a ban row per ban (who, why, until when) in a `bans` table, a `banned_at` column on the model's own table, middleware that keeps banned users out, and the `ban:delete-expired` command, scheduled every minute, that lifts expired bans.

A Rust take on [cybercog/laravel-ban](https://github.com/cybercog/laravel-ban), the base of [filament-ban](https://github.com/jeffersongoncalves/filament-ban). Same design as [laravel-go-ban](https://github.com/jeffersongoncalves/laravel-go-ban).

> Laravel for Rust is in beta (0.x). This crate follows it and may break with it until 1.0.

## Installation

```toml
[dependencies]
jeffersongoncalves-laravel-rust-ban = "0.1"
```

```rust
use laravel_rust_ban::BanServiceProvider;

providers.add(BanServiceProvider); // the bans migration, ban:delete-expired + its schedule
```

Each bannable table needs a nullable `banned_at` timestamp. The package never alters your tables: add it in your own migration.

```rust
tx.schema().create("users", |table| {
    table.id();
    // ...
    laravel_rust_ban::banned_at_column(table);
}).await?;
```

## Usage

A model is a `Subject`: its table (stored as `bans.bannable_type`) and its id.

```rust
use laravel_rust_ban::{Options, Subject, ban, bans, delete_expired, is_banned, only_banned, unban};

let user = Subject::of::<User>(user.id);            // or Subject::new("users", 42)

ban(&user, Options {
    comment: Some("spam".into()),
    expired_at: Some(Timestamp::now() + Duration::from_secs(7 * 86_400)), // None = permanent
    created_by: Some(Subject::of::<Admin>(admin.id)),
}).await?;                                           // dispatches Banned

is_banned(&user).await?;                             // banned_at is set
bans(&user).await?;                                  // active bans, newest first
unban(&user).await?;                                 // lifts them all, dispatches Unbanned

User::query().filter(only_banned()).get().await?;    // without_banned() for the others
delete_expired().await?;                             // what ban:delete-expired runs
```

### Middleware

```rust
route.get("/dashboard", dashboard).middleware(ForbidBanned::<User>::new()); // 403 "This account is blocked."
route.get("/dashboard", dashboard).middleware(LogOutBanned::<User>::new()); // logs out, redirects back
```

Both take the app's user type (`Authenticatable` + `#[model]`) and check its table.

## Differences from the PHP package

- No model trait: functions take a `Subject`.
- `banned_at` is added by your migration, not the package's.
- Errors come back as `Err`.

## Testing

```bash
cargo test
```

## License

MIT. See [LICENSE.md](LICENSE.md).
