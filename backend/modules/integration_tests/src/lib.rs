//! Backend integration tests (BE-134).
///
/// This crate used to be a `[[sbin]]` whose `main()` hand-ran a sequence of
/// assertions against `Tournament::new`, `BracketConfig`, a `validation` crate
/// that was deleted as dead code, and private `archiving` helpers. It had not
/// compiled since the bracket/Swiss refactor and was dropped from the
/// `backend` workspace, which left the backend with no end-to-end coverage at
/// all.
///
/// It is now a proper test crate built on `#[actix_web::test]`, driving the
/// real handlers, the real service layer and a real migrated PostgreSQL
/// instance. Tests skip cleanly when `TEST_DATABASE_URL` is not set.
///
/// - [`auth_lifecycle`] -- register → verify → login → refresh → authenticated
///   endpoint → logout → refresh rejected (BE-217).
/// - [`support`] -- fixtures: database, migrations, players, tokens.
/// - [`game_lifecycle`] -- register → login → create → join → move → complete.
/// - [`password_reset`] -- request reset → reset → old creds/token/sessions
///   invalidated (BE-218).
/// - [`leaderboard`] -- repeated requests hit the Redis cache, and an
///   unreachable Redis falls back to the database (BE-216).

pub mod auth_lifecycle;
pub mod game_lifecycle;
pub mod leaderboard;
pub mod password_reset;
pub mod support;
