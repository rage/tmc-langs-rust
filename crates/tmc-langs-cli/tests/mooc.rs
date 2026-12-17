//! In-process dispatch tests for the `mooc` subcommand tree.
//!
//! The CLI reads its config from process-global env vars
//! (`TMC_LANGS_MOOC_ROOT_URL`, `TMC_LANGS_CONFIG_DIR`,
//! `TMC_LANGS_DEFAULT_PROJECTS_DIR`), so every test that sets them runs under a
//! shared lock.

use clap::Parser;
use std::sync::{Mutex, MutexGuard};
use tmc_langs::{
    MoocCredentials,
    mooc::{CourseAiPolicy, ExerciseStanding, PendingTeacherReview},
    progress_reporter,
};
use tmc_langs_cli::{
    app::Cli,
    output::{CliOutput, DataKind, OutputData, OutputResult, StatusUpdateData},
};
use uuid::Uuid;

static ENV_LOCK: Mutex<()> = Mutex::new(());

fn env_lock() -> MutexGuard<'static, ()> {
    ENV_LOCK.lock().unwrap_or_else(|e| e.into_inner())
}

fn output_data(output: CliOutput) -> OutputData {
    match output {
        CliOutput::OutputData(box_output) => *box_output,
        other => panic!("unexpected CLI output: {other:?}"),
    }
}

fn data_of(output: CliOutput) -> DataKind {
    match output_data(output) {
        OutputData {
            result: OutputResult::ExecutedCommand,
            data: Some(data),
            ..
        } => data,
        other => panic!("unexpected CLI output data: {other:?}"),
    }
}

/// Runs a `mooc --client-name test <args>` command in-process against `server`,
/// with the given config/projects directories. Env vars are process-global, so
/// the shared `ENV_LOCK` is held across the whole run.
fn run_mooc_in(
    server: &mockito::Server,
    args: &[&str],
    config_dir: &std::path::Path,
    projects_dir: &std::path::Path,
) -> Result<CliOutput, tmc_langs_cli::CliError> {
    run_mooc_in_with_poll(server, args, config_dir, projects_dir, 5, 5000)
}

/// Like [`run_mooc_in`] but with an explicit grading poll interval and timeout
/// (both in milliseconds), so the blocking submit / wait-for-grading loop polls
/// fast instead of sleeping the real ~2 s interval / ~180 s bound.
fn run_mooc_in_with_poll(
    server: &mockito::Server,
    args: &[&str],
    config_dir: &std::path::Path,
    projects_dir: &std::path::Path,
    poll_interval_ms: u64,
    poll_timeout_ms: u64,
) -> Result<CliOutput, tmc_langs_cli::CliError> {
    let _guard = env_lock();
    set_mooc_env(
        server,
        config_dir,
        projects_dir,
        poll_interval_ms,
        poll_timeout_ms,
    );
    let mut full = vec!["tmc-langs-cli", "mooc", "--client-name", "test"];
    full.extend_from_slice(args);
    let cli = Cli::parse_from(full);
    tmc_langs_cli::run(cli)
}

/// Callers must hold [`ENV_LOCK`].
fn set_mooc_env(
    server: &mockito::Server,
    config_dir: &std::path::Path,
    projects_dir: &std::path::Path,
    poll_interval_ms: u64,
    poll_timeout_ms: u64,
) {
    // SAFETY: all env access in these tests is serialized by ENV_LOCK.
    unsafe {
        std::env::set_var("TMC_LANGS_MOOC_ROOT_URL", server.url());
        std::env::set_var("TMC_LANGS_CONFIG_DIR", config_dir);
        std::env::set_var("TMC_LANGS_DEFAULT_PROJECTS_DIR", projects_dir);
        std::env::set_var(
            "TMC_LANGS_MOOC_POLL_INTERVAL_MS",
            poll_interval_ms.to_string(),
        );
        std::env::set_var(
            "TMC_LANGS_MOOC_POLL_TIMEOUT_MS",
            poll_timeout_ms.to_string(),
        );
    }
}

static PROGRESS_MESSAGES: Mutex<Vec<String>> = Mutex::new(Vec::new());

fn progress_messages() -> MutexGuard<'static, Vec<String>> {
    PROGRESS_MESSAGES.lock().unwrap_or_else(|e| e.into_inner())
}

/// Runs a mooc command with fresh config/projects directories, also returning
/// every progress message it emitted, in order.
///
/// The progress reporter, its subscriber and the capture buffer are all
/// process-global, so the buffer is reset and drained inside the same
/// [`ENV_LOCK`] critical section as the run itself.
fn run_mooc_capturing_progress(
    server: &mockito::Server,
    args: &[&str],
) -> (Result<CliOutput, tmc_langs_cli::CliError>, Vec<String>) {
    let config_dir = tempfile::tempdir().unwrap();
    let projects_dir = tempfile::tempdir().unwrap();
    let _guard = env_lock();
    set_mooc_env(server, config_dir.path(), projects_dir.path(), 5, 5000);
    progress_reporter::subscribe::<(), _>(|update| progress_messages().push(update.message));
    progress_messages().clear();
    let mut full = vec!["tmc-langs-cli", "mooc", "--client-name", "test"];
    full.extend_from_slice(args);
    let cli = Cli::parse_from(full);
    let result = tmc_langs_cli::run(cli);
    let messages = std::mem::take(&mut *progress_messages());
    (result, messages)
}

/// Runs a mooc command with fresh (empty) config/projects directories.
fn run_mooc(server: &mockito::Server, args: &[&str]) -> Result<CliOutput, tmc_langs_cli::CliError> {
    let config_dir = tempfile::tempdir().unwrap();
    let projects_dir = tempfile::tempdir().unwrap();
    run_mooc_in(server, args, config_dir.path(), projects_dir.path())
}

/// Runs a mooc command expecting it to fail, returning the resulting
/// [`tmc_langs_cli::CliError`] so tests can assert on the error `Kind` the CLI
/// would print to stdout.
fn run_mooc_in_expect_error(
    server: &mockito::Server,
    args: &[&str],
    config_dir: &std::path::Path,
    projects_dir: &std::path::Path,
) -> tmc_langs_cli::CliError {
    run_mooc_at_expect_error(&server.url(), args, config_dir, projects_dir)
}

/// [`run_mooc_in_expect_error`] against a root URL that need not have a server behind it.
fn run_mooc_at_expect_error(
    root_url: &str,
    args: &[&str],
    config_dir: &std::path::Path,
    projects_dir: &std::path::Path,
) -> tmc_langs_cli::CliError {
    let _guard = env_lock();
    // SAFETY: all env access in these tests is serialized by ENV_LOCK.
    unsafe {
        std::env::set_var("TMC_LANGS_MOOC_ROOT_URL", root_url);
        std::env::set_var("TMC_LANGS_CONFIG_DIR", config_dir);
        std::env::set_var("TMC_LANGS_DEFAULT_PROJECTS_DIR", projects_dir);
    }
    let mut full = vec!["tmc-langs-cli", "mooc", "--client-name", "test"];
    full.extend_from_slice(args);
    let cli = Cli::parse_from(full);
    tmc_langs_cli::run(cli).expect_err("expected the command to fail")
}

/// Writes the mooc credentials file for `--client-name test` into `config_dir`,
/// so a rejected-token path has a file to delete. The token has no refresh
/// token, so a 401 goes straight to deletion instead of a refresh.
fn write_test_credentials(config_dir: &std::path::Path) -> std::path::PathBuf {
    let dir = config_dir.join("tmc-test");
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join(MoocCredentials::credentials_file_name());
    std::fs::write(
        &path,
        serde_json::json!({
            "token": {
                "access_token": "rejected-token",
                "token_type": "bearer",
                "scope": "public"
            },
            "obtained_at": "2026-07-22T00:00:00Z"
        })
        .to_string(),
    )
    .unwrap();
    path
}

/// Writes an unexpired credentials file carrying both an access and a refresh
/// token, so output that leaks either is detectable by its sentinel value.
fn write_credentials_with_refresh_token(config_dir: &std::path::Path) -> std::path::PathBuf {
    let dir = config_dir.join("tmc-test");
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join(MoocCredentials::credentials_file_name());
    std::fs::write(
        &path,
        serde_json::json!({
            "token": {
                "access_token": "sentinel-access",
                "refresh_token": "sentinel-refresh",
                "token_type": "bearer",
                "expires_in": 3600,
                "scope": "exercise-services"
            },
            "obtained_at": "2400-01-01T00:00:00Z"
        })
        .to_string(),
    )
    .unwrap();
    path
}

/// Writes an *expired* credentials file that still carries a refresh token, so
/// loading it triggers the proactive refresh.
fn write_expired_refreshable_credentials(config_dir: &std::path::Path) -> std::path::PathBuf {
    let dir = config_dir.join("tmc-test");
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join(MoocCredentials::credentials_file_name());
    std::fs::write(
        &path,
        serde_json::json!({
            "token": {
                "access_token": "expired-access",
                "refresh_token": "stored-refresh",
                "token_type": "bearer",
                "expires_in": 3600,
                "scope": "exercise-services"
            },
            // Far past the one-hour lifetime.
            "obtained_at": "2000-01-01T00:00:00Z"
        })
        .to_string(),
    )
    .unwrap();
    path
}

/// Writes a *valid* (not expired) credentials file, so the first request uses
/// the stored token and a 401 on it triggers refresh-then-retry.
fn write_valid_refreshable_credentials(config_dir: &std::path::Path) -> std::path::PathBuf {
    let dir = config_dir.join("tmc-test");
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join(MoocCredentials::credentials_file_name());
    std::fs::write(
        &path,
        serde_json::json!({
            "token": {
                "access_token": "valid-access",
                "refresh_token": "stored-refresh",
                "token_type": "bearer",
                // ~1000 year lifetime: unexpired regardless of when the test runs.
                "expires_in": 32_503_680_000_u64,
                "scope": "exercise-services"
            },
            "obtained_at": "2020-01-01T00:00:00Z"
        })
        .to_string(),
    )
    .unwrap();
    path
}

/// Like [`run_mooc_in_expect_error`] but also trusts localhost for bearer tokens,
/// so the mock sees the `Authorization` header and can tell the pre-refresh
/// request apart from the post-refresh retry. Unsets the trust knob before
/// returning so it doesn't leak into other tests sharing the process.
fn run_mooc_trusting_localhost_expect_error(
    server: &mockito::Server,
    args: &[&str],
    config_dir: &std::path::Path,
    projects_dir: &std::path::Path,
) -> tmc_langs_cli::CliError {
    let _guard = env_lock();
    // SAFETY: all env access in these tests is serialized by ENV_LOCK.
    unsafe {
        std::env::set_var("TMC_LANGS_MOOC_ROOT_URL", server.url());
        std::env::set_var("TMC_LANGS_CONFIG_DIR", config_dir);
        std::env::set_var("TMC_LANGS_DEFAULT_PROJECTS_DIR", projects_dir);
        std::env::set_var("TMC_LANGS_MOOC_TRUST_LOCALHOST", "1");
    }
    let mut full = vec!["tmc-langs-cli", "mooc", "--client-name", "test"];
    full.extend_from_slice(args);
    let cli = Cli::parse_from(full);
    let result = tmc_langs_cli::run(cli);
    // SAFETY: still holding ENV_LOCK.
    unsafe {
        std::env::remove_var("TMC_LANGS_MOOC_TRUST_LOCALHOST");
    }
    result.expect_err("expected the command to fail")
}

#[test]
fn mooc_non_auth_retry_after_successful_refresh_keeps_credentials() {
    // Refresh succeeds, but the retry of the original request hits a transient
    // 503. That must NOT be treated as invalid-token: keep the refreshed
    // credentials and surface the 503 as-is. Regression for the retry-error gate.
    let mut server = mockito::Server::new();
    let _rejected = server
        .mock("GET", "/api/v0/exercise-services/client/courses")
        .match_header("authorization", "Bearer valid-access")
        .with_status(401)
        .with_body(r#"{"message":"invalid token"}"#)
        .expect_at_least(1)
        .create();
    // The refresh itself succeeds, rotating the access token.
    let _refresh = server
        .mock("POST", "/api/v0/main-frontend/oauth/token")
        .with_body(
            serde_json::json!({
                "access_token": "refreshed-access",
                "refresh_token": "rotated-refresh",
                "token_type": "bearer",
                "expires_in": 3600
            })
            .to_string(),
        )
        .expect_at_least(1)
        .create();
    let _retry = server
        .mock("GET", "/api/v0/exercise-services/client/courses")
        .match_header("authorization", "Bearer refreshed-access")
        .with_status(503)
        .with_body("service unavailable")
        .expect_at_least(1)
        .create();

    let config_dir = tempfile::tempdir().unwrap();
    let projects_dir = tempfile::tempdir().unwrap();
    let credentials_path = write_valid_refreshable_credentials(config_dir.path());
    assert!(credentials_path.exists());

    let error = run_mooc_trusting_localhost_expect_error(
        &server,
        &["courses"],
        config_dir.path(),
        projects_dir.path(),
    );

    assert!(
        credentials_path.exists(),
        "a non-auth failure on the post-refresh retry must NOT delete the credentials"
    );
    // Propagated as-is, not masked as an invalid-token/auth error.
    assert_error_kind(error, "server-error");
}

#[test]
fn mooc_transient_refresh_failure_keeps_credentials_and_reports_server_error() {
    // A 5xx on the proactive refresh is transient: the CLI must keep the
    // credentials (so a retry can succeed) and report `server-error`, NOT
    // delete them and force a re-login.
    let mut server = mockito::Server::new();
    let _refresh = server
        .mock("POST", "/api/v0/main-frontend/oauth/token")
        .with_status(503)
        .with_body("service unavailable")
        .expect_at_least(1)
        .create();

    let config_dir = tempfile::tempdir().unwrap();
    let projects_dir = tempfile::tempdir().unwrap();
    let credentials_path = write_expired_refreshable_credentials(config_dir.path());
    assert!(credentials_path.exists());

    let error = run_mooc_in_expect_error(
        &server,
        &["courses"],
        config_dir.path(),
        projects_dir.path(),
    );

    assert!(
        credentials_path.exists(),
        "a transient refresh failure must NOT delete the credentials file"
    );
    assert_http_status(&error, Some(503));
    assert_error_kind(error, "server-error");
}

#[test]
fn mooc_course_data_reports_the_course_error_when_every_request_fails() {
    let mut server = mockito::Server::new();
    let course_id = "df5ee6c1-57d1-43b6-b39e-5d72119edb5f";
    let base = format!("/api/v0/exercise-services/client/courses/{course_id}");
    let _course = server
        .mock("GET", base.as_str())
        .with_status(404)
        .with_body(r#"{"message":"not found","message_key":"not_found"}"#)
        .create();
    let _slides = server
        .mock("GET", format!("{base}/exercises").as_str())
        .with_status(500)
        .create();
    let _progress = server
        .mock("GET", format!("{base}/progress").as_str())
        .with_status(500)
        .create();

    let config_dir = tempfile::tempdir().unwrap();
    let projects_dir = tempfile::tempdir().unwrap();
    write_test_credentials(config_dir.path());
    let error = run_mooc_in_expect_error(
        &server,
        &["course-data", "--course-id", course_id],
        config_dir.path(),
        projects_dir.path(),
    );

    assert_http_status(&error, Some(404));
    assert_error_kind(error, "not-found");
}

#[test]
fn mooc_404_reports_not_found_with_its_status() {
    let mut server = mockito::Server::new();
    let course_id = "df5ee6c1-57d1-43b6-b39e-5d72119edb5f";
    let _missing = server
        .mock(
            "GET",
            format!("/api/v0/exercise-services/client/courses/{course_id}").as_str(),
        )
        .with_status(404)
        .with_body(r#"{"message":"not found","message_key":"not_found"}"#)
        .expect_at_least(1)
        .create();

    let config_dir = tempfile::tempdir().unwrap();
    let projects_dir = tempfile::tempdir().unwrap();
    write_test_credentials(config_dir.path());
    let error = run_mooc_in_expect_error(
        &server,
        &["course", "--course-id", course_id],
        config_dir.path(),
        projects_dir.path(),
    );

    assert_http_status(&error, Some(404));
    assert_error_kind(error, "not-found");
}

#[test]
fn mooc_404_for_an_exercise_reports_exercise_not_found() {
    let mut server = mockito::Server::new();
    let _missing = server
        .mock(
            "GET",
            format!("/api/v0/exercise-services/client/exercises/{SUBMIT_EXERCISE_ID}").as_str(),
        )
        .with_status(404)
        .with_body(r#"{"message":"not found","message_key":"not_found"}"#)
        .expect_at_least(1)
        .create();

    let config_dir = tempfile::tempdir().unwrap();
    let projects_dir = tempfile::tempdir().unwrap();
    write_test_credentials(config_dir.path());
    let error = run_mooc_in_expect_error(
        &server,
        &["exercise", "--exercise-id", SUBMIT_EXERCISE_ID],
        config_dir.path(),
        projects_dir.path(),
    );

    assert_http_status(&error, Some(404));
    assert_error_kind(error, "exercise-not-found");
}

#[test]
fn a_connection_failure_carries_no_http_status() {
    let config_dir = tempfile::tempdir().unwrap();
    let projects_dir = tempfile::tempdir().unwrap();
    write_test_credentials(config_dir.path());
    // Privileged, so no test server can be listening there: a released ephemeral port can be
    // taken by a concurrent test's mockito server before the request is made.
    let error = run_mooc_at_expect_error(
        "http://127.0.0.1:1",
        &["exercise", "--exercise-id", SUBMIT_EXERCISE_ID],
        config_dir.path(),
        projects_dir.path(),
    );

    assert_http_status(&error, None);
    assert_error_kind(error, "connection-error");
}

#[test]
fn mooc_401_deletes_credentials_and_reports_invalid_token() {
    // A rejected mooc token must delete credentials.json and surface the
    // `invalid-token` kind, mirroring the tmc path.
    let mut server = mockito::Server::new();
    let _unauthorized = server
        .mock("GET", "/api/v0/exercise-services/client/courses")
        .with_status(401)
        .with_body(r#"{"message":"invalid token"}"#)
        .expect_at_least(1)
        .create();

    let config_dir = tempfile::tempdir().unwrap();
    let projects_dir = tempfile::tempdir().unwrap();
    let credentials_path = write_test_credentials(config_dir.path());
    assert!(credentials_path.exists());

    let error = run_mooc_in_expect_error(
        &server,
        &["courses"],
        config_dir.path(),
        projects_dir.path(),
    );

    assert!(
        !credentials_path.exists(),
        "credentials.json should have been deleted after a 401"
    );

    match *error.output {
        CliOutput::OutputData(data) => match data.data {
            Some(DataKind::Error { kind, .. }) => {
                assert_eq!(
                    serde_json::to_value(&kind).unwrap(),
                    serde_json::json!("invalid-token")
                );
            }
            other => panic!("expected an Error data kind, got {other:?}"),
        },
        other => panic!("expected OutputData, got {other:?}"),
    }
}

fn assert_http_status(error: &tmc_langs_cli::CliError, expected: Option<u16>) {
    match &*error.output {
        CliOutput::OutputData(data) => match &data.data {
            Some(DataKind::Error { http_status, .. }) => assert_eq!(*http_status, expected),
            other => panic!("expected an Error data kind, got {other:?}"),
        },
        other => panic!("expected OutputData, got {other:?}"),
    }
}

fn assert_error_kind(error: tmc_langs_cli::CliError, expected: &str) {
    match *error.output {
        CliOutput::OutputData(data) => match data.data {
            Some(DataKind::Error { kind, .. }) => {
                assert_eq!(
                    serde_json::to_value(&kind).unwrap(),
                    serde_json::json!(expected)
                );
            }
            other => panic!("expected an Error data kind, got {other:?}"),
        },
        other => panic!("expected OutputData, got {other:?}"),
    }
}

#[test]
fn mooc_403_without_a_key_maps_to_forbidden_kind() {
    // Mooc errors travel the anyhow chain as `Box<MoocClientError>`; a bare-type
    // downcast misses them and collapses every HTTP error to `generic`.
    let mut server = mockito::Server::new();
    let _forbidden = server
        .mock("GET", "/api/v0/exercise-services/client/courses")
        .with_status(403)
        .with_body(r#"{"message":"forbidden"}"#)
        .expect_at_least(1)
        .create();

    let config_dir = tempfile::tempdir().unwrap();
    let projects_dir = tempfile::tempdir().unwrap();
    write_test_credentials(config_dir.path());

    let error = run_mooc_in_expect_error(
        &server,
        &["courses"],
        config_dir.path(),
        projects_dir.path(),
    );
    assert_error_kind(error, "forbidden");
}

#[test]
fn mooc_426_maps_to_obsolete_client_kind() {
    // 426 Upgrade Required sets `obsolete_client`; the CLI must surface it as the
    // `obsolete-client` kind.
    let mut server = mockito::Server::new();
    let _upgrade = server
        .mock("GET", "/api/v0/exercise-services/client/courses")
        .with_status(426)
        .with_body(r#"{"message":"obsolete client"}"#)
        .expect_at_least(1)
        .create();

    let config_dir = tempfile::tempdir().unwrap();
    let projects_dir = tempfile::tempdir().unwrap();
    write_test_credentials(config_dir.path());

    let error = run_mooc_in_expect_error(
        &server,
        &["courses"],
        config_dir.path(),
        projects_dir.path(),
    );
    assert_error_kind(error, "obsolete-client");
}

#[test]
fn mooc_422_not_enrolled_maps_to_not_enrolled_kind() {
    // A 422 with `message_key: "not_enrolled"` must surface as the `not-enrolled`
    // kind (not the opaque `generic`), so the extension can phrase a clear message.
    let mut server = mockito::Server::new();
    let exercise_id = "df5ee6c1-57d1-43b6-b39e-5d72119edb5f";
    let _not_enrolled = server
        .mock(
            "GET",
            format!("/api/v0/exercise-services/client/exercises/{exercise_id}").as_str(),
        )
        .with_status(422)
        .with_body(
            serde_json::json!({
                "errors": [],
                "message": "not enrolled to this course",
                "message_key": "not_enrolled",
                "metadata": null,
                "type": "validation_error",
            })
            .to_string(),
        )
        .expect_at_least(1)
        .create();

    let config_dir = tempfile::tempdir().unwrap();
    let projects_dir = tempfile::tempdir().unwrap();
    write_test_credentials(config_dir.path());

    let error = run_mooc_in_expect_error(
        &server,
        &["exercise", "--exercise-id", exercise_id],
        config_dir.path(),
        projects_dir.path(),
    );
    assert_error_kind(error, "not-enrolled");
}

#[test]
fn mooc_refusals_map_to_their_own_kinds() {
    let cases = [
        (422_u16, "deadline_passed", "deadline-passed"),
        (422, "out_of_tries", "out-of-tries"),
        (422, "not_enrolled", "not-enrolled"),
        (403, "chapter_not_open_yet", "chapter-not-open-yet"),
        (403, "chapter_not_unlocked_yet", "chapter-not-unlocked-yet"),
        (
            403,
            "chapter_completed_and_locked",
            "chapter-completed-and-locked",
        ),
        (403, "exercise_locked", "exercise-locked"),
        (403, "forbidden", "forbidden"),
        (403, "no_access", "forbidden"),
        (403, "insufficient_scope", "insufficient-scope"),
    ];
    for (status, message_key, kind) in cases {
        let mut server = mockito::Server::new();
        let _refused = server
            .mock(
                "GET",
                format!("/api/v0/exercise-services/client/exercises/{SUBMIT_EXERCISE_ID}").as_str(),
            )
            .with_status(status.into())
            .with_body(
                serde_json::json!({
                    "type": "validation_error",
                    "message_key": message_key,
                    "message": "refused",
                })
                .to_string(),
            )
            .expect_at_least(1)
            .create();

        let config_dir = tempfile::tempdir().unwrap();
        let projects_dir = tempfile::tempdir().unwrap();
        write_test_credentials(config_dir.path());
        let error = run_mooc_in_expect_error(
            &server,
            &["exercise", "--exercise-id", SUBMIT_EXERCISE_ID],
            config_dir.path(),
            projects_dir.path(),
        );
        assert_http_status(&error, Some(status));
        assert_error_kind(error, kind);
    }
}

#[test]
fn mooc_422_unknown_upload_maps_to_unknown_upload_kind() {
    // A submit naming a file that was never uploaded for this exercise by this
    // user is a client bug or tampering: it surfaces directly, with no retry.
    let mut server = mockito::Server::new();
    let _exercise = mock_exercise_for_submit(&mut server);
    let upload = mock_upload_for_submit(&mut server);
    let submit = server
        .mock(
            "POST",
            format!("/api/v0/exercise-services/client/exercises/{SUBMIT_EXERCISE_ID}/submit")
                .as_str(),
        )
        .with_status(422)
        .with_body(
            serde_json::json!({
                "errors": [],
                "message": "unknown upload",
                "message_key": "unknown_upload",
                "metadata": null,
                "type": "validation_error",
            })
            .to_string(),
        )
        .expect(1)
        .create();

    let config_dir = tempfile::tempdir().unwrap();
    let projects_dir = tempfile::tempdir().unwrap();
    write_test_credentials(config_dir.path());
    let project = submittable_project();

    let error = run_mooc_in_expect_error(
        &server,
        &[
            "submit",
            "--exercise-id",
            SUBMIT_EXERCISE_ID,
            "--submission-path",
            project.path().to_str().unwrap(),
        ],
        config_dir.path(),
        projects_dir.path(),
    );

    upload.assert();
    submit.assert();
    assert_error_kind(error, "unknown-upload");
}

#[test]
fn mooc_422_duplicate_upload_maps_to_invalid_request_without_a_retry() {
    // `duplicate_upload` gets no kind of its own: it means a submit named one upload id
    // twice, which no retry or user action can fix. It must also not trip the upload retry,
    // which keys on `upload_expired` alone -- re-uploading would produce the same duplicate.
    let mut server = mockito::Server::new();
    let _exercise = mock_exercise_for_submit(&mut server);
    let upload = mock_upload_for_submit(&mut server).expect(1);
    let submit = server
        .mock(
            "POST",
            format!("/api/v0/exercise-services/client/exercises/{SUBMIT_EXERCISE_ID}/submit")
                .as_str(),
        )
        .with_status(422)
        .with_body(
            serde_json::json!({
                "errors": [],
                "message": "the same upload was named more than once",
                "message_key": "duplicate_upload",
                "metadata": null,
                "type": "validation_error",
            })
            .to_string(),
        )
        .expect(1)
        .create();

    let config_dir = tempfile::tempdir().unwrap();
    let projects_dir = tempfile::tempdir().unwrap();
    write_test_credentials(config_dir.path());
    let project = submittable_project();

    let error = run_mooc_in_expect_error(
        &server,
        &[
            "submit",
            "--exercise-id",
            SUBMIT_EXERCISE_ID,
            "--submission-path",
            project.path().to_str().unwrap(),
        ],
        config_dir.path(),
        projects_dir.path(),
    );

    upload.assert();
    submit.assert();
    assert_error_kind(error, "invalid-request");
}

#[test]
fn mooc_422_upload_expired_surfaces_only_after_the_retry_fails() {
    // The upload is retried once, so the kind reaches the client only when the
    // second attempt expires too -- by then it is a genuine failure, not a race.
    let mut server = mockito::Server::new();
    let _exercise = mock_exercise_for_submit(&mut server);
    let upload = mock_upload_for_submit(&mut server).expect(2);
    let submit = server
        .mock(
            "POST",
            format!("/api/v0/exercise-services/client/exercises/{SUBMIT_EXERCISE_ID}/submit")
                .as_str(),
        )
        .with_status(422)
        .with_body(
            serde_json::json!({
                "errors": [],
                "message": "the upload expired",
                "message_key": "upload_expired",
                "metadata": null,
                "type": "validation_error",
            })
            .to_string(),
        )
        .expect(2)
        .create();

    let config_dir = tempfile::tempdir().unwrap();
    let projects_dir = tempfile::tempdir().unwrap();
    write_test_credentials(config_dir.path());
    let project = submittable_project();

    let error = run_mooc_in_expect_error(
        &server,
        &[
            "submit",
            "--exercise-id",
            SUBMIT_EXERCISE_ID,
            "--submission-path",
            project.path().to_str().unwrap(),
        ],
        config_dir.path(),
        projects_dir.path(),
    );

    upload.assert();
    submit.assert();
    assert_error_kind(error, "upload-expired");
}

/// Runs `mooc submit` of [`submittable_project`] expecting it to fail.
fn submit_expect_error(server: &mockito::Server) -> tmc_langs_cli::CliError {
    let config_dir = tempfile::tempdir().unwrap();
    let projects_dir = tempfile::tempdir().unwrap();
    write_test_credentials(config_dir.path());
    let project = submittable_project();
    run_mooc_in_expect_error(
        server,
        &[
            "submit",
            "--exercise-id",
            SUBMIT_EXERCISE_ID,
            "--submission-path",
            project.path().to_str().unwrap(),
        ],
        config_dir.path(),
        projects_dir.path(),
    )
}

#[test]
fn answer_proof_refusals_map_to_their_own_kinds() {
    let cases = [
        (409_u16, "answer_proof_stale", "answer-proof-stale"),
        (422, "answer_proof_missing", "answer-proof-missing"),
        (422, "answer_proof_invalid", "answer-proof-invalid"),
        (
            422,
            "upload_awaits_answer_proof",
            "upload-awaits-answer-proof",
        ),
    ];
    for (status, message_key, kind) in cases {
        let mut server = mockito::Server::new();
        let _exercise = mock_exercise_for_submit(&mut server);
        let _upload = mock_upload_for_submit(&mut server);
        let _refused = server
            .mock(
                "POST",
                format!("/api/v0/exercise-services/client/exercises/{SUBMIT_EXERCISE_ID}/submit")
                    .as_str(),
            )
            .with_status(status.into())
            .with_body(
                serde_json::json!({
                    "type": "validation_error",
                    "message_key": message_key,
                    "message": "refused",
                })
                .to_string(),
            )
            .expect_at_least(1)
            .create();

        let error = submit_expect_error(&server);

        assert_http_status(&error, Some(status));
        assert_error_kind(error, kind);
    }
}

#[test]
fn a_challenge_that_cannot_be_solved_in_time_maps_to_answer_proof_out_of_time() {
    let mut server = mockito::Server::new();
    let _exercise = mock_exercise_for_submit(&mut server);
    let _expired = server
        .mock(
            "GET",
            format!(
                "/api/v0/exercise-services/client/exercises/{SUBMIT_EXERCISE_ID}/answer-challenge"
            )
            .as_str(),
        )
        .match_query(mockito::Matcher::Any)
        .with_body(
            serde_json::json!({
                "challenge": serde_json::from_str::<serde_json::Value>(ANSWER_CHALLENGE).unwrap(),
                "expected_work": 2,
                "expires_at": "2000-01-01T00:00:00Z",
                "expires_in_seconds": 0,
                "slowdown": "strong",
                "reason": "user",
            })
            .to_string(),
        )
        .create();
    let upload = server
        .mock(
            "POST",
            format!("/api/v0/exercise-services/client/exercises/{SUBMIT_EXERCISE_ID}/files")
                .as_str(),
        )
        .expect(0)
        .create();

    let error = submit_expect_error(&server);

    upload.assert();
    assert_error_kind(error, "answer-proof-out-of-time");
}

static ANSWER_PROOF_UPDATES: Mutex<Vec<serde_json::Value>> = Mutex::new(Vec::new());

#[test]
fn submit_reports_the_answer_proof_slowdown_as_a_status_update() {
    let mut server = mockito::Server::new();
    let _exercise = mock_exercise_for_submit(&mut server);
    let (_upload, _submit) = mock_submit(&mut server, &Uuid::new_v4().to_string());
    progress_reporter::subscribe::<tmc_langs::mooc::MoocClientUpdateData, _>(|update| {
        let output = CliOutput::StatusUpdate(StatusUpdateData::MoocClientUpdateData(update));
        ANSWER_PROOF_UPDATES
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .push(serde_json::to_value(output).unwrap());
    });
    let project = submittable_project();

    run_mooc(
        &server,
        &[
            "submit",
            "--exercise-id",
            SUBMIT_EXERCISE_ID,
            "--submission-path",
            project.path().to_str().unwrap(),
            "--dont-block",
        ],
    )
    .unwrap();

    let updates = std::mem::take(
        &mut *ANSWER_PROOF_UPDATES
            .lock()
            .unwrap_or_else(|e| e.into_inner()),
    );
    let started = updates
        .iter()
        .find(|update| update["finished"] == false)
        .unwrap_or_else(|| panic!("no answer proof stage started: {updates:?}"));
    assert_eq!(started["output-kind"], "status-update");
    assert_eq!(started["update-data-kind"], "mooc-client-update-data");
    let data = &started["data"];
    assert_eq!(data["client-update-data-kind"], "answer-proof");
    assert_eq!(data["exercise_id"], SUBMIT_EXERCISE_ID);
    assert_eq!(data["slowdown"], "mild");
    assert_eq!(data["reason"], serde_json::Value::Null);
    assert_eq!(data["expected_work"], 2);
    assert!(data["expected_seconds"].is_number());
    assert!(
        updates.iter().any(|update| update["finished"] == true),
        "the stage must finish: {updates:?}"
    );
}

#[test]
fn course_updates_subcommand_is_removed() {
    // `CourseUpdates` duplicated `check-exercise-updates` and only panicked; clap must reject it.
    let result = Cli::try_parse_from([
        "tmc-langs-cli",
        "mooc",
        "--client-name",
        "test",
        "course-updates",
    ]);
    assert!(
        result.is_err(),
        "`mooc course-updates` should no longer be a valid subcommand"
    );

    Cli::try_parse_from([
        "tmc-langs-cli",
        "mooc",
        "--client-name",
        "test",
        "check-exercise-updates",
    ])
    .expect("check-exercise-updates should still parse");
}

#[test]
fn dispatches_courses() {
    let mut server = mockito::Server::new();
    server
        .mock("GET", "/api/v0/exercise-services/client/courses")
        .with_body(
            serde_json::json!([{
                "id": Uuid::new_v4(),
                "slug": "mockslug",
                "name": "mockname",
                "description": "mockdesc",
                "organization_name": "mockorg",
            }])
            .to_string(),
        )
        .create();
    let output = run_mooc(&server, &["courses"]).unwrap();
    match data_of(output) {
        DataKind::MoocCourses(courses) => {
            assert_eq!(courses.len(), 1);
            assert_eq!(courses[0].name, "mockname");
        }
        other => panic!("expected MoocCourses, got {other:?}"),
    }
}

#[test]
fn dispatches_course() {
    let mut server = mockito::Server::new();
    let course_id = "df5ee6c1-57d1-43b6-b39e-5d72119edb5f";
    server
        .mock(
            "GET",
            format!("/api/v0/exercise-services/client/courses/{course_id}").as_str(),
        )
        .with_body(
            serde_json::json!({
                "id": course_id,
                "slug": "mockslug",
                "name": "mockname",
                "description": null,
                "organization_name": "mockorg",
                "ai_policy": "no_ai",
            })
            .to_string(),
        )
        .create();
    let output = run_mooc(&server, &["course", "--course-id", course_id]).unwrap();
    let json = serde_json::to_value(&output).unwrap();
    assert_eq!(json["data"]["output-data"]["ai_policy"], "no_ai");
    match data_of(output) {
        DataKind::MoocCourse(course) => assert_eq!(course.name, "mockname"),
        other => panic!("expected MoocCourse, got {other:?}"),
    }
}

#[test]
fn dispatches_course_data() {
    let mut server = mockito::Server::new();
    let course_id = "df5ee6c1-57d1-43b6-b39e-5d72119edb5f";
    let exercise_id = "a1b2c3d4-0000-4000-8000-000000000001";
    server
        .mock(
            "GET",
            format!("/api/v0/exercise-services/client/courses/{course_id}").as_str(),
        )
        .with_body(
            serde_json::json!({
                "id": course_id,
                "slug": "mockslug",
                "name": "mockname",
                "description": null,
                "organization_name": "mockorg",
                "ai_policy": "full_use",
            })
            .to_string(),
        )
        .create();
    server
        .mock(
            "GET",
            format!("/api/v0/exercise-services/client/courses/{course_id}/exercises").as_str(),
        )
        .with_body(
            serde_json::json!([{
                "slide_id": Uuid::new_v4(),
                "exercise_id": exercise_id,
                "course_id": course_id,
                "exercise_name": "mockexercise",
                "exercise_order_number": 0,
                "tasks": [],
            }])
            .to_string(),
        )
        .create();
    server
        .mock(
            "GET",
            format!("/api/v0/exercise-services/client/courses/{course_id}/progress").as_str(),
        )
        .with_body(
            serde_json::json!({
                "course_id": course_id,
                "exercises": [{
                    "exercise_id": exercise_id,
                    "score_given": 1.0,
                    "score_maximum": 1,
                    "completed": true,
                    "attempted": true
                }]
            })
            .to_string(),
        )
        .create();

    let output = run_mooc(&server, &["course-data", "--course-id", course_id]).unwrap();
    match data_of(output) {
        DataKind::MoocCombinedCourseData(data) => {
            assert_eq!(data.course.name, "mockname");
            assert_eq!(data.course.ai_policy, CourseAiPolicy::FullUse);
            assert_eq!(data.slides.len(), 1);
            assert_eq!(data.slides[0].exercise_name, "mockexercise");
            assert_eq!(data.progress.exercises.len(), 1);
            assert!(data.progress.exercises[0].completed);
        }
        other => panic!("expected MoocCombinedCourseData, got {other:?}"),
    }
}

#[test]
fn dispatches_course_exercises() {
    let mut server = mockito::Server::new();
    let course_id = "df5ee6c1-57d1-43b6-b39e-5d72119edb5f";
    server
        .mock(
            "GET",
            format!("/api/v0/exercise-services/client/courses/{course_id}/exercises").as_str(),
        )
        .with_body(
            serde_json::json!([{
                "slide_id": Uuid::new_v4(),
                "exercise_id": Uuid::new_v4(),
                "course_id": Uuid::new_v4(),
                "exercise_name": "mockname",
                "exercise_order_number": 0,
                "tasks": [{
                    "task_id": Uuid::new_v4(),
                    "order_number": 0,
                    "assignment": [],
                    "public_spec": {
                        "type": "editor",
                        "archive_name": "stub.tar.zst",
                        "stub_download_url": "http://example.com/stub.tar.zst",
                        "student_file_paths": ["src/main.py"],
                        "checksum": "abcd1234"
                    },
                    "model_solution_spec": null,
                    "exercise_service_slug": "tmc"
                }],
            }])
            .to_string(),
        )
        .create();
    let output = run_mooc(&server, &["course-exercises", "--course-id", course_id]).unwrap();
    match data_of(output) {
        DataKind::MoocExerciseSlides(slides) => {
            assert_eq!(slides.len(), 1);
            assert_eq!(slides[0].exercise_name, "mockname");
            assert_eq!(slides[0].tasks.len(), 1);
        }
        other => panic!("expected MoocExerciseSlides, got {other:?}"),
    }
}

#[test]
fn dispatches_course_progress() {
    let mut server = mockito::Server::new();
    let course_id = "5f9e0a1c-3b2d-4e6f-8a9b-0c1d2e3f4a5b";
    server
        .mock(
            "GET",
            format!("/api/v0/exercise-services/client/courses/{course_id}/progress").as_str(),
        )
        .with_body(
            serde_json::json!({
                "course_id": course_id,
                "exercises": [
                    {
                        "exercise_id": "a1b2c3d4-0000-4000-8000-000000000001",
                        "score_given": 1.0,
                        "score_maximum": 1,
                        "completed": true,
                        "attempted": true,
                        "standing": "Passed"
                    },
                    {
                        "exercise_id": "a1b2c3d4-0000-4000-8000-000000000002",
                        "score_given": 0.5,
                        "score_maximum": 2,
                        "completed": true,
                        "attempted": true,
                        "standing": "OutOfTries",
                        "max_tries": 3,
                        "tries_left": 0
                    },
                    {
                        "exercise_id": "a1b2c3d4-0000-4000-8000-000000000003",
                        "score_given": 0.0,
                        "score_maximum": 3,
                        "completed": false,
                        "attempted": false
                    },
                    {
                        "exercise_id": "a1b2c3d4-0000-4000-8000-000000000005",
                        "score_given": 0.0,
                        "score_maximum": 1,
                        "completed": true,
                        "attempted": true,
                        "standing": "Attempted",
                        "pending_teacher_review": "awaits_teacher",
                        "exercise_locked": true
                    }
                ],
                "closed_chapters": [{
                    "id": "c1b2c3d4-0000-4000-8000-000000000009",
                    "name": "Later",
                    "chapter_number": 2,
                    "opens_at": "2030-01-01T00:00:00Z",
                    "exercises": [{
                        "exercise_id": "a1b2c3d4-0000-4000-8000-000000000004",
                        "score_given": 1.0,
                        "score_maximum": 1,
                        "completed": true,
                        "attempted": true,
                        "standing": "Passed"
                    }]
                }]
            })
            .to_string(),
        )
        .create();
    let output = run_mooc(&server, &["course-progress", "--course-id", course_id]).unwrap();
    match data_of(output) {
        DataKind::MoocCourseProgress(progress) => {
            assert_eq!(progress.course_id, Uuid::parse_str(course_id).unwrap());
            assert_eq!(progress.exercises.len(), 4);
            assert_eq!(progress.exercises[0].score_given, 1.0);
            assert!(progress.exercises[0].completed);
            assert_eq!(
                progress.exercises[0].standing,
                Some(ExerciseStanding::Passed)
            );
            assert_eq!(progress.exercises[1].score_given, 0.5);
            assert_eq!(
                progress.exercises[1].standing,
                Some(ExerciseStanding::OutOfTries)
            );
            assert_eq!(progress.exercises[1].max_tries, Some(3));
            assert_eq!(progress.exercises[1].tries_left, Some(0));
            assert_eq!(progress.exercises[0].max_tries, None);
            assert!(!progress.exercises[2].attempted);
            // This entry is from a host that predates `standing`.
            assert_eq!(progress.exercises[2].standing, None);
            assert_eq!(progress.exercises[2].pending_teacher_review, None);
            assert!(!progress.exercises[2].exercise_locked);
            assert_eq!(
                progress.exercises[3].pending_teacher_review,
                Some(PendingTeacherReview::AwaitsTeacher)
            );
            assert!(progress.exercises[3].exercise_locked);
            assert_eq!(progress.closed_chapters.len(), 1);
            let closed = &progress.closed_chapters[0];
            assert_eq!(closed.name, "Later");
            assert_eq!(closed.exercises[0].score_given, 1.0);
        }
        other => panic!("expected MoocCourseProgress, got {other:?}"),
    }
}

#[test]
fn exercise_carries_its_page_and_chapter() {
    let mut server = mockito::Server::new();
    let _exercise = mock_exercise_for_submit(&mut server);
    let output = run_mooc(&server, &["exercise", "--exercise-id", SUBMIT_EXERCISE_ID]).unwrap();
    match data_of(output) {
        DataKind::MoocExerciseSlide(slide) => {
            assert_eq!(slide.page_url.as_deref(), Some(SUBMIT_EXERCISE_PAGE_URL));
            let chapter = slide.chapter.expect("the mock exercise is in a chapter");
            assert_eq!(chapter.name, "Getting started");
            assert_eq!(chapter.chapter_number, 1);
            assert_eq!(
                chapter.locking_status,
                Some(tmc_langs::mooc::ChapterLockingStatus::NotUnlockedYet)
            );
            assert_eq!(
                chapter.lock,
                Some(tmc_langs::mooc::ChapterLock::ClosedByTeacher)
            );
        }
        other => panic!("expected MoocExerciseSlide, got {other:?}"),
    }
}

#[test]
fn dispatches_exercise() {
    let mut server = mockito::Server::new();
    let exercise_id = "df5ee6c1-57d1-43b6-b39e-5d72119edb5f";
    server
        .mock(
            "GET",
            format!("/api/v0/exercise-services/client/exercises/{exercise_id}").as_str(),
        )
        .with_body(
            serde_json::json!({
                "slide_id": Uuid::new_v4(),
                "exercise_id": exercise_id,
                "course_id": Uuid::new_v4(),
                "exercise_name": "mockname",
                "exercise_order_number": 0,
                "tasks": [],
            })
            .to_string(),
        )
        .create();
    let output = run_mooc(&server, &["exercise", "--exercise-id", exercise_id]).unwrap();
    match data_of(output) {
        DataKind::MoocExerciseSlide(slide) => {
            assert_eq!(slide.exercise_name, "mockname");
            // This host predates both.
            assert_eq!(slide.page_url, None);
            assert!(slide.chapter.is_none());
        }
        other => panic!("expected MoocExerciseSlide, got {other:?}"),
    }
}

/// Serves exercise `exercise_id` as an editor exercise whose stub is at `/files/stub.tar.zst`.
fn mock_editor_exercise(server: &mut mockito::Server, exercise_id: &str) -> mockito::Mock {
    let stub_download_url = format!("{}/files/stub.tar.zst", server.url());
    server
        .mock(
            "GET",
            format!("/api/v0/exercise-services/client/exercises/{exercise_id}").as_str(),
        )
        .with_body(
            serde_json::json!({
                "slide_id": Uuid::new_v4(),
                "exercise_id": exercise_id,
                "course_id": Uuid::new_v4(),
                "exercise_name": "mockname",
                "exercise_order_number": 0,
                "tasks": [{
                    "task_id": Uuid::new_v4(),
                    "order_number": 0,
                    "assignment": [],
                    "public_spec": {
                        "type": "editor",
                        "archive_name": "stub.tar.zst",
                        "stub_download_url": stub_download_url,
                        "student_file_paths": ["src/main.py"],
                        "checksum": "abcd1234"
                    },
                    "model_solution_spec": null,
                    "exercise_service_slug": "tmc"
                }],
            })
            .to_string(),
        )
        .create()
}

#[test]
fn dispatches_download_exercise() {
    let mut server = mockito::Server::new();
    let exercise_id = "df5ee6c1-57d1-43b6-b39e-5d72119edb5f";
    let _exercise = mock_editor_exercise(&mut server, exercise_id);
    server
        .mock("GET", "/files/stub.tar.zst")
        .with_body(make_tar_zst(&[("src/main.py", b"print('downloaded')")]))
        .create();

    let target = tempfile::tempdir().unwrap();
    let output = run_mooc(
        &server,
        &[
            "download-exercise",
            "--exercise-id",
            exercise_id,
            "--target",
            target.path().to_str().unwrap(),
        ],
    )
    .unwrap();
    // download-exercise carries no data payload, just a finished status
    let data = output_data(output);
    assert!(matches!(data.result, OutputResult::ExecutedCommand));
    let extracted = std::fs::read_to_string(target.path().join("src/main.py")).unwrap();
    assert_eq!(extracted, "print('downloaded')");
}

#[test]
fn a_missing_exercise_archive_reports_not_found() {
    let mut server = mockito::Server::new();
    let exercise_id = "df5ee6c1-57d1-43b6-b39e-5d72119edb5f";
    let _exercise = mock_editor_exercise(&mut server, exercise_id);
    server
        .mock("GET", "/files/stub.tar.zst")
        .with_status(404)
        .create();

    let target = tempfile::tempdir().unwrap();
    let error = run_mooc(
        &server,
        &[
            "download-exercise",
            "--exercise-id",
            exercise_id,
            "--target",
            target.path().to_str().unwrap(),
        ],
    )
    .unwrap_err();
    match &*error.output {
        CliOutput::OutputData(data) => assert!(
            data.message
                .starts_with("The exercise's files are missing on courses.mooc.fi"),
            "{}",
            data.message
        ),
        other => panic!("expected OutputData, got {other:?}"),
    }
    assert_http_status(&error, Some(404));
    assert_error_kind(error, "not-found");
}

#[test]
fn dispatches_check_exercise_updates_empty() {
    // Empty projects dir: no local exercises, so no server request; returns an
    // empty `MoocExerciseUpdates`.
    let server = mockito::Server::new();
    let output = run_mooc(&server, &["check-exercise-updates"]).unwrap();
    match data_of(output) {
        DataKind::MoocExerciseUpdates(updates) => {
            assert!(updates.updated.is_empty() && updates.removed.is_empty())
        }
        other => panic!("expected MoocExerciseUpdates, got {other:?}"),
    }
}

/// Tracks a course with one exercise of the given checksum under `projects_dir`, laid out as
/// the CLI's projects dir for `--client-name test`. Returns the exercise's id.
fn track_mooc_course(
    projects_dir: &std::path::Path,
    course_id: Uuid,
    directory: &str,
    checksum: &str,
) -> Uuid {
    let exercise_id = Uuid::new_v4();
    let course_dir = projects_dir.join("test/mooc").join(directory);
    std::fs::create_dir_all(course_dir.join("exercise")).unwrap();
    std::fs::write(
        course_dir.join("course_config.toml"),
        format!(
            r#"
course_id = "{course_id}"
instance_id = "{course_id}"
course = "{directory}"
directory = "{directory}"

[exercises."{exercise_id}"]
name = "Exercise"
task_id = "{}"
checksum = "{checksum}"
directory = "exercise"
"#,
            Uuid::new_v4()
        ),
    )
    .unwrap();
    exercise_id
}

fn mock_course_exercises(
    server: &mut mockito::Server,
    course_id: Uuid,
    status: usize,
    body: String,
) -> mockito::Mock {
    server
        .mock(
            "GET",
            format!("/api/v0/exercise-services/client/courses/{course_id}/exercises").as_str(),
        )
        .with_status(status)
        .with_body(body)
        .create()
}

#[test]
fn check_exercise_updates_reports_refused_courses_and_checks_the_rest() {
    let mut server = mockito::Server::new();
    let projects_root = tempfile::tempdir().unwrap();
    let hidden_course = Uuid::new_v4();
    let deleted_course = Uuid::new_v4();
    let open_course = Uuid::new_v4();
    track_mooc_course(projects_root.path(), hidden_course, "hidden", "old");
    track_mooc_course(projects_root.path(), deleted_course, "deleted", "old");
    let stale = track_mooc_course(projects_root.path(), open_course, "open", "old");

    let _hidden = mock_course_exercises(
        &mut server,
        hidden_course,
        403,
        r#"{"message":"forbidden","message_key":"forbidden"}"#.to_string(),
    );
    let _deleted = mock_course_exercises(
        &mut server,
        deleted_course,
        404,
        r#"{"message":"not found","message_key":"not_found"}"#.to_string(),
    );
    let stub_url = format!("{}/files/e.tar.zst", server.url());
    let _open = mock_course_exercises(
        &mut server,
        open_course,
        200,
        serde_json::json!([{
            "slide_id": Uuid::new_v4(), "exercise_id": stale, "course_id": open_course,
            "exercise_name": "Exercise", "exercise_order_number": 0,
            "tasks": [{
                "task_id": Uuid::new_v4(), "order_number": 0, "assignment": [],
                "public_spec": {
                    "type": "editor", "archive_name": "e.tar.zst",
                    "stub_download_url": stub_url,
                    "student_file_paths": ["src/main.py"], "checksum": "new"
                },
                "model_solution_spec": null, "exercise_service_slug": "tmc"
            }],
        }])
        .to_string(),
    );

    let config_dir = tempfile::tempdir().unwrap();
    let output = run_mooc_in(
        &server,
        &["check-exercise-updates"],
        config_dir.path(),
        projects_root.path(),
    )
    .unwrap();

    let output = serde_json::to_value(output_data(output)).unwrap();
    assert_eq!(output["result"], "executed-command");
    let data = &output["data"]["output-data"];
    assert_eq!(data["updated"], serde_json::json!([stale]));
    assert_eq!(data["removed"], serde_json::json!([]));
    let mut unchecked = data["unchecked_courses"].as_array().unwrap().clone();
    unchecked.sort_by_key(|course| course["kind"].as_str().unwrap().to_string());
    assert_eq!(
        unchecked,
        vec![
            serde_json::json!({ "course_id": hidden_course, "kind": "forbidden" }),
            serde_json::json!({ "course_id": deleted_course, "kind": "not-found" }),
        ]
    );

    // Clients handle a refused course like a failed single-course command with the same kind.
    for (course_id, kind) in [(hidden_course, "forbidden"), (deleted_course, "not-found")] {
        let error = run_mooc_in_expect_error(
            &server,
            &["course-exercises", "--course-id", &course_id.to_string()],
            config_dir.path(),
            projects_root.path(),
        );
        assert_error_kind(error, kind);
    }
}

#[test]
fn check_exercise_updates_fails_on_a_server_error_for_any_course() {
    let mut server = mockito::Server::new();
    let projects_root = tempfile::tempdir().unwrap();
    let refused_course = Uuid::new_v4();
    let failing_course = Uuid::new_v4();
    track_mooc_course(projects_root.path(), refused_course, "refused", "old");
    track_mooc_course(projects_root.path(), failing_course, "failing", "old");
    let _refused = mock_course_exercises(&mut server, refused_course, 404, String::new());
    let _failing = mock_course_exercises(&mut server, failing_course, 500, String::new());

    let config_dir = tempfile::tempdir().unwrap();
    let error = run_mooc_in_expect_error(
        &server,
        &["check-exercise-updates"],
        config_dir.path(),
        projects_root.path(),
    );
    assert_error_kind(error, "server-error");
}

#[test]
fn dispatches_download_or_update_course_exercises() {
    // The extension's bulk mooc download: downloaded + skipped + failed
    // (browser-only + unknown) in one dispatch.
    let mut server = mockito::Server::new();
    let course_id = Uuid::new_v4();
    let ex_skip = Uuid::new_v4();
    let task_skip = Uuid::new_v4();
    let ex_new = Uuid::new_v4();
    let task_new = Uuid::new_v4();
    let ex_browser = Uuid::new_v4();
    let ex_missing = Uuid::new_v4();

    let config_dir = tempfile::tempdir().unwrap();
    let projects_root = tempfile::tempdir().unwrap();
    // The CLI derives the projects dir as <root>/<client-name> ("test" here).
    let projects_dir = projects_root.path().join("test");
    // pre-seed the "skip" exercise with a matching checksum
    let course_config = projects_dir.join("mooc/course/course_config.toml");
    std::fs::create_dir_all(course_config.parent().unwrap()).unwrap();
    std::fs::write(
        &course_config,
        format!(
            r#"
course_id = "{course_id}"
instance_id = "{course_id}"
course = "Course"
directory = "course"

[exercises."{ex_skip}"]
name = "Skip Me"
task_id = "{task_skip}"
checksum = "same checksum"
directory = "skip-me"
"#
        ),
    )
    .unwrap();
    std::fs::create_dir_all(projects_dir.join("mooc/course/skip-me")).unwrap();

    let stub_url = format!("{}/files/new.tar.zst", server.url());
    server
        .mock("GET", "/api/v0/exercise-services/client/courses")
        .with_body(
            serde_json::json!([{
                "id": course_id, "slug": "course", "name": "Course",
                "description": null, "organization_name": "org",
            }])
            .to_string(),
        )
        .create();
    server
        .mock(
            "GET",
            format!("/api/v0/exercise-services/client/courses/{course_id}/exercises").as_str(),
        )
        .with_body(
            serde_json::json!([
                {
                    "slide_id": Uuid::new_v4(), "exercise_id": ex_skip,
                    "course_id": Uuid::new_v4(),
                    "exercise_name": "Skip Me", "exercise_order_number": 0,
                    "tasks": [{
                        "task_id": task_skip, "order_number": 0, "assignment": [],
                        "public_spec": {
                            "type": "editor", "archive_name": "s.tar.zst",
                            "stub_download_url": stub_url,
                            "student_file_paths": ["src/main.py"], "checksum": "same checksum"
                        },
                        "model_solution_spec": null, "exercise_service_slug": "tmc"
                    }],
                },
                {
                    "slide_id": Uuid::new_v4(), "exercise_id": ex_new,
                    "course_id": Uuid::new_v4(),
                    "exercise_name": "New Exercise", "exercise_order_number": 1,
                    "tasks": [{
                        "task_id": task_new, "order_number": 0, "assignment": [],
                        "public_spec": {
                            "type": "editor", "archive_name": "n.tar.zst",
                            "stub_download_url": stub_url,
                            "student_file_paths": ["src/main.py"], "checksum": "new checksum"
                        },
                        "model_solution_spec": null, "exercise_service_slug": "tmc"
                    }],
                },
                {
                    "slide_id": Uuid::new_v4(), "exercise_id": ex_browser,
                    "course_id": Uuid::new_v4(),
                    "exercise_name": "Browser Exercise", "exercise_order_number": 2,
                    "tasks": [{
                        "task_id": Uuid::new_v4(), "order_number": 0, "assignment": [],
                        "public_spec": {
                            "type": "browser", "archive_name": "b.tar.zst",
                            "stub_download_url": stub_url,
                            "student_file_paths": [], "checksum": "bsum",
                            "browser_test": { "runtime": "python", "script": "" }
                        },
                        "model_solution_spec": null, "exercise_service_slug": "tmc"
                    }],
                }
            ])
            .to_string(),
        )
        .create();
    server
        .mock("GET", "/files/new.tar.zst")
        .with_body(make_tar_zst(&[("src/main.py", b"print('new')")]))
        .create();

    let output = run_mooc_in(
        &server,
        &[
            "download-or-update-course-exercises",
            "--exercise-id",
            &ex_skip.to_string(),
            &ex_new.to_string(),
            &ex_browser.to_string(),
            &ex_missing.to_string(),
            // a repeat must not be downloaded into a second directory
            &ex_new.to_string(),
        ],
        config_dir.path(),
        projects_root.path(),
    )
    .unwrap();

    match data_of(output) {
        DataKind::MoocExerciseDownload(result) => {
            assert_eq!(result.downloaded.len(), 1, "one downloaded");
            // results are keyed by the requested exercise id, not the editor task id
            assert_eq!(result.downloaded[0].exercise_id, ex_new);
            let downloaded = &result.downloaded[0].path;
            assert!(downloaded.ends_with("new-exercise"), "{downloaded:?}");
            assert!(!downloaded.with_file_name("new-exercise-1").exists());
            assert_eq!(result.skipped.len(), 1, "one skipped");
            assert_eq!(result.skipped[0].exercise_id, ex_skip);
            assert_eq!(
                result.failed.expect("failures").len(),
                2,
                "browser + missing"
            );
        }
        other => panic!("expected MoocExerciseDownload, got {other:?}"),
    }
}

#[test]
fn dispatches_update_exercises() {
    // `update-exercises` takes no exercise ids: it scans the locally tracked
    // course configs and re-downloads any exercise whose server checksum changed.
    let mut server = mockito::Server::new();
    let course_id = Uuid::new_v4();
    let ex_stale = Uuid::new_v4();
    let task_stale = Uuid::new_v4();

    let config_dir = tempfile::tempdir().unwrap();
    let projects_root = tempfile::tempdir().unwrap();
    // The CLI derives the projects dir as <root>/<client-name> ("test" here).
    let projects_dir = projects_root.path().join("test");
    // pre-seed the tracked exercise with a stale checksum
    let course_config = projects_dir.join("mooc/course/course_config.toml");
    std::fs::create_dir_all(course_config.parent().unwrap()).unwrap();
    std::fs::write(
        &course_config,
        format!(
            r#"
course_id = "{course_id}"
instance_id = "{course_id}"
course = "Course"
directory = "course"

[exercises."{ex_stale}"]
name = "Stale Exercise"
task_id = "{task_stale}"
checksum = "old checksum"
directory = "stale-exercise"
"#
        ),
    )
    .unwrap();
    std::fs::create_dir_all(projects_dir.join("mooc/course/stale-exercise")).unwrap();

    let stub_url = format!("{}/files/updated.tar.zst", server.url());
    server
        .mock(
            "GET",
            format!("/api/v0/exercise-services/client/courses/{course_id}/exercises").as_str(),
        )
        .with_body(
            serde_json::json!([
                {
                    "slide_id": Uuid::new_v4(), "exercise_id": ex_stale,
                    "course_id": Uuid::new_v4(),
                    "exercise_name": "Stale Exercise", "exercise_order_number": 0,
                    "tasks": [{
                        "task_id": task_stale, "order_number": 0, "assignment": [],
                        "public_spec": {
                            "type": "editor", "archive_name": "u.tar.zst",
                            "stub_download_url": stub_url,
                            "student_file_paths": ["src/main.py"], "checksum": "new checksum"
                        },
                        "model_solution_spec": null, "exercise_service_slug": "tmc"
                    }],
                }
            ])
            .to_string(),
        )
        .create();
    server
        .mock("GET", "/files/updated.tar.zst")
        .with_body(make_tar_zst(&[("src/main.py", b"print('updated')")]))
        .create();

    let output = run_mooc_in(
        &server,
        &["update-exercises"],
        config_dir.path(),
        projects_root.path(),
    )
    .unwrap();

    match data_of(output) {
        DataKind::MoocExerciseDownload(result) => {
            assert_eq!(result.downloaded.len(), 1, "one downloaded");
            assert_eq!(result.downloaded[0].exercise_id, ex_stale);
            assert!(result.skipped.is_empty());
            assert!(result.failed.is_none());
        }
        other => panic!("expected MoocExerciseDownload, got {other:?}"),
    }

    let extracted =
        std::fs::read_to_string(projects_dir.join("mooc/course/stale-exercise/src/main.py"))
            .unwrap();
    assert_eq!(extracted, "print('updated')");
}

#[test]
fn download_or_update_course_exercises_rejects_download_template() {
    // mooc has no template-vs-submission concept (the stub archive is the only
    // downloadable), so the bulk command rejects `--download-template`.
    let result = Cli::try_parse_from([
        "tmc-langs-cli",
        "mooc",
        "--client-name",
        "test",
        "download-or-update-course-exercises",
        "--download-template",
        "--exercise-id",
        "df5ee6c1-57d1-43b6-b39e-5d72119edb5f",
    ]);
    assert!(
        result.is_err(),
        "mooc download-or-update-course-exercises must reject --download-template"
    );
}

#[test]
fn download_or_update_course_exercises_with_course_id_skips_scan() {
    // `--course-id` fetches only that course's slides; the all-courses scan
    // (`GET courses`) is NOT mocked, so a regression to it 501s.
    let mut server = mockito::Server::new();
    let course_id = Uuid::new_v4();
    let ex_new = Uuid::new_v4();
    let task_new = Uuid::new_v4();

    let config_dir = tempfile::tempdir().unwrap();
    let projects_root = tempfile::tempdir().unwrap();

    let stub_url = format!("{}/files/new.tar.zst", server.url());
    server
        .mock(
            "GET",
            format!("/api/v0/exercise-services/client/courses/{course_id}").as_str(),
        )
        .with_body(
            serde_json::json!({
                "id": course_id, "slug": "course", "name": "Course",
                "description": null, "organization_name": "org",
            })
            .to_string(),
        )
        .expect_at_least(1)
        .create();
    server
        .mock(
            "GET",
            format!("/api/v0/exercise-services/client/courses/{course_id}/exercises").as_str(),
        )
        .with_body(
            serde_json::json!([{
                "slide_id": Uuid::new_v4(), "exercise_id": ex_new, "course_id": course_id,
                "exercise_name": "New Exercise", "exercise_order_number": 0,
                "tasks": [{
                    "task_id": task_new, "order_number": 0, "assignment": [],
                    "public_spec": {
                        "type": "editor", "archive_name": "n.tar.zst",
                        "stub_download_url": stub_url,
                        "student_file_paths": ["src/main.py"], "checksum": "new checksum"
                    },
                    "model_solution_spec": null, "exercise_service_slug": "tmc"
                }],
            }])
            .to_string(),
        )
        .expect_at_least(1)
        .create();
    server
        .mock("GET", "/files/new.tar.zst")
        .with_body(make_tar_zst(&[("src/main.py", b"print('new')")]))
        .create();

    let output = run_mooc_in(
        &server,
        &[
            "download-or-update-course-exercises",
            "--course-id",
            &course_id.to_string(),
            "--exercise-id",
            &ex_new.to_string(),
        ],
        config_dir.path(),
        projects_root.path(),
    )
    .unwrap();

    match data_of(output) {
        DataKind::MoocExerciseDownload(result) => {
            assert_eq!(result.downloaded.len(), 1);
            assert_eq!(result.downloaded[0].exercise_id, ex_new);
        }
        other => panic!("expected MoocExerciseDownload, got {other:?}"),
    }
}

/// Mounts a `POST /api/v0/main-frontend/oauth/token` refresh endpoint that
/// returns a rotated token pair. Mirrors `mock_refresh` in
/// `mooc_credentials.rs`'s own tests.
fn mock_oauth_refresh(
    server: &mut mockito::Server,
    new_access: &str,
    new_refresh: &str,
) -> mockito::Mock {
    server
        .mock("POST", "/api/v0/main-frontend/oauth/token")
        .with_body(
            serde_json::json!({
                "access_token": new_access,
                "refresh_token": new_refresh,
                "token_type": "bearer",
                "expires_in": 3600,
            })
            .to_string(),
        )
        .create()
}

#[test]
fn download_or_update_course_exercises_transient_refresh_failure_recovers() {
    // A 401 on one item's download whose refresh fails transiently (not a
    // refresh-token rejection) must not abort the batch: `call_with_refresh`
    // retries the refresh, then the download. All five items end up downloaded
    // and the credentials survive.
    let mut server = mockito::Server::new();
    let course_id = Uuid::new_v4();
    let exercise_ids: Vec<Uuid> = (0..5).map(|_| Uuid::new_v4()).collect();
    let task_ids: Vec<Uuid> = (0..5).map(|_| Uuid::new_v4()).collect();
    let stub_urls: Vec<String> = (0..5)
        .map(|i| format!("{}/files/ex{i}.tar.zst", server.url()))
        .collect();

    let slides: Vec<serde_json::Value> = (0..5)
        .map(|i| {
            serde_json::json!({
                "slide_id": Uuid::new_v4(), "exercise_id": exercise_ids[i], "course_id": course_id,
                "exercise_name": format!("Exercise {i}"), "exercise_order_number": i,
                "tasks": [{
                    "task_id": task_ids[i], "order_number": 0, "assignment": [],
                    "public_spec": {
                        "type": "editor", "archive_name": format!("ex{i}.tar.zst"),
                        "stub_download_url": stub_urls[i],
                        "student_file_paths": ["src/main.py"], "checksum": format!("checksum-{i}")
                    },
                    "model_solution_spec": null, "exercise_service_slug": "tmc"
                }],
            })
        })
        .collect();
    server
        .mock(
            "GET",
            format!("/api/v0/exercise-services/client/courses/{course_id}").as_str(),
        )
        .with_body(
            serde_json::json!({
                "id": course_id, "slug": "course", "name": "Course",
                "description": null, "organization_name": "org",
            })
            .to_string(),
        )
        .expect_at_least(1)
        .create();
    server
        .mock(
            "GET",
            format!("/api/v0/exercise-services/client/courses/{course_id}/exercises").as_str(),
        )
        .with_body(serde_json::Value::Array(slides).to_string())
        .create();

    for (i, url) in stub_urls.iter().enumerate() {
        if i == 2 {
            continue; // item 3 is mocked separately below
        }
        let path = url.strip_prefix(&server.url()).unwrap();
        server
            .mock("GET", path)
            .with_body(make_tar_zst(&[(
                "src/main.py",
                format!("print('{i}')").as_bytes(),
            )]))
            .create();
    }
    let item3_path = stub_urls[2]
        .strip_prefix(&server.url())
        .unwrap()
        .to_string();
    // Item 3's first download attempt is rejected...
    server
        .mock("GET", item3_path.as_str())
        .with_status(401)
        .with_body(r#"{"message":"invalid token"}"#)
        .expect(1)
        .create();
    // ...and the retried download (after the refresh below) succeeds.
    server
        .mock("GET", item3_path.as_str())
        .with_body(make_tar_zst(&[("src/main.py", b"print('2')")]))
        .create();

    // The refresh triggered by item 3's 401 fails transiently once...
    server
        .mock("POST", "/api/v0/main-frontend/oauth/token")
        .with_status(503)
        .with_body("service unavailable")
        .expect(1)
        .create();
    // ...then succeeds on the retry `call_with_refresh` makes in place.
    let refresh_ok = mock_oauth_refresh(&mut server, "refreshed-access", "refreshed-refresh");

    let config_dir = tempfile::tempdir().unwrap();
    let projects_root = tempfile::tempdir().unwrap();
    let credentials_path = write_valid_refreshable_credentials(config_dir.path());

    let mut args = vec![
        "download-or-update-course-exercises".to_string(),
        "--course-id".to_string(),
        course_id.to_string(),
        "--exercise-id".to_string(),
    ];
    args.extend(exercise_ids.iter().map(Uuid::to_string));
    let args: Vec<&str> = args.iter().map(String::as_str).collect();

    let output = run_mooc_in(&server, &args, config_dir.path(), projects_root.path()).unwrap();

    match data_of(output) {
        DataKind::MoocExerciseDownload(result) => {
            assert_eq!(
                result.downloaded.len(),
                5,
                "all five exercises should end up downloaded: {result:?}"
            );
            assert!(result.failed.is_none(), "no failures expected: {result:?}");
        }
        other => panic!("expected MoocExerciseDownload, got {other:?}"),
    }
    refresh_ok.assert();
    assert!(
        credentials_path.exists(),
        "a transient refresh hiccup must not delete valid credentials"
    );
}

#[test]
fn download_or_update_course_exercises_permanent_auth_failure_stops_batch() {
    // A permanent refresh rejection (the refresh token itself is rejected) on
    // item 3 of 5 must abandon the batch there and report the same auth failure
    // any other mooc command reports -- `invalid-token`, since the rejected
    // credentials were deleted mid-call. Items 4-5 are never requested and
    // items 1-2 stay on disk.
    let mut server = mockito::Server::new();
    let course_id = Uuid::new_v4();
    let exercise_ids: Vec<Uuid> = (0..5).map(|_| Uuid::new_v4()).collect();
    let task_ids: Vec<Uuid> = (0..5).map(|_| Uuid::new_v4()).collect();
    let stub_urls: Vec<String> = (0..5)
        .map(|i| format!("{}/files/ex{i}.tar.zst", server.url()))
        .collect();

    let slides: Vec<serde_json::Value> = (0..5)
        .map(|i| {
            serde_json::json!({
                "slide_id": Uuid::new_v4(), "exercise_id": exercise_ids[i], "course_id": course_id,
                "exercise_name": format!("Exercise {i}"), "exercise_order_number": i,
                "tasks": [{
                    "task_id": task_ids[i], "order_number": 0, "assignment": [],
                    "public_spec": {
                        "type": "editor", "archive_name": format!("ex{i}.tar.zst"),
                        "stub_download_url": stub_urls[i],
                        "student_file_paths": ["src/main.py"], "checksum": format!("checksum-{i}")
                    },
                    "model_solution_spec": null, "exercise_service_slug": "tmc"
                }],
            })
        })
        .collect();
    server
        .mock(
            "GET",
            format!("/api/v0/exercise-services/client/courses/{course_id}").as_str(),
        )
        .with_body(
            serde_json::json!({
                "id": course_id, "slug": "course", "name": "Course",
                "description": null, "organization_name": "org",
            })
            .to_string(),
        )
        .expect_at_least(1)
        .create();
    server
        .mock(
            "GET",
            format!("/api/v0/exercise-services/client/courses/{course_id}/exercises").as_str(),
        )
        .with_body(serde_json::Value::Array(slides).to_string())
        .create();

    // Items 1-2 (index 0-1) download normally. Items 4-5 (index 3-4) are
    // deliberately left unmocked: the batch must stop before ever reaching
    // them, so a request there would mean a regression.
    for (i, url) in stub_urls.iter().take(2).enumerate() {
        let path = url.strip_prefix(&server.url()).unwrap();
        server
            .mock("GET", path)
            .with_body(make_tar_zst(&[(
                "src/main.py",
                format!("print('{i}')").as_bytes(),
            )]))
            .create();
    }
    // Item 3 (index 2) is rejected...
    let item3_path = stub_urls[2]
        .strip_prefix(&server.url())
        .unwrap()
        .to_string();
    server
        .mock("GET", item3_path.as_str())
        .with_status(401)
        .with_body(r#"{"message":"invalid token"}"#)
        .expect(1)
        .create();
    // ...and the refresh triggered by that rejection is permanently denied.
    let refresh_rejected = server
        .mock("POST", "/api/v0/main-frontend/oauth/token")
        .with_status(400)
        .with_body(r#"{"error":"invalid_grant"}"#)
        .expect(1)
        .create();

    let config_dir = tempfile::tempdir().unwrap();
    let projects_root = tempfile::tempdir().unwrap();
    let credentials_path = write_valid_refreshable_credentials(config_dir.path());

    let mut args = vec![
        "download-or-update-course-exercises".to_string(),
        "--course-id".to_string(),
        course_id.to_string(),
        "--exercise-id".to_string(),
    ];
    args.extend(exercise_ids.iter().map(Uuid::to_string));
    let args: Vec<&str> = args.iter().map(String::as_str).collect();

    let error = run_mooc_in(&server, &args, config_dir.path(), projects_root.path())
        .expect_err("a permanent auth failure must fail the command");
    assert_error_kind(error, "invalid-token");

    // Items 1-2 were downloaded before the failure and stay on disk, so a retry
    // after logging in again skips them.
    for (i, exercise_id) in exercise_ids.iter().take(2).enumerate() {
        let downloaded = projects_root
            .path()
            .join("test/mooc/course")
            .join(format!("exercise-{i}"))
            .join("src/main.py");
        assert!(
            downloaded.exists(),
            "exercise {exercise_id} should have been downloaded before the failure"
        );
    }

    refresh_rejected.assert();
    assert!(
        !credentials_path.exists(),
        "a permanently rejected refresh must delete the credentials"
    );
}

#[test]
fn dispatches_list_local_course_exercises() {
    // `list-local-course-exercises --course-id` reads the local config (no HTTP),
    // returning each downloaded exercise's slug (= on-disk dir), id, and path.
    let server = mockito::Server::new();
    let course_id = Uuid::new_v4();
    let exercise_id = Uuid::new_v4();
    let task_id = Uuid::new_v4();

    let config_dir = tempfile::tempdir().unwrap();
    let projects_root = tempfile::tempdir().unwrap();
    // the CLI derives the projects dir as <root>/<client-name>; client is "test".
    let projects_dir = projects_root.path().join("test");
    let course_config = projects_dir.join("mooc/my-course/course_config.toml");
    std::fs::create_dir_all(course_config.parent().unwrap()).unwrap();
    std::fs::write(
        &course_config,
        format!(
            r#"
course_id = "{course_id}"
instance_id = "{course_id}"
course = "My Course"
directory = "my-course"

[exercises."{exercise_id}"]
name = "Exercise 1"
task_id = "{task_id}"
checksum = "abcd1234"
directory = "ex-1"
"#
        ),
    )
    .unwrap();
    // the exercise dir must exist or the config loader prunes the entry
    std::fs::create_dir_all(projects_dir.join("mooc/my-course/ex-1")).unwrap();

    let output = run_mooc_in(
        &server,
        &[
            "list-local-course-exercises",
            "--course-id",
            &course_id.to_string(),
        ],
        config_dir.path(),
        projects_root.path(),
    )
    .unwrap();

    match data_of(output) {
        DataKind::LocalMoocExercises(exercises) => {
            assert_eq!(exercises.len(), 1);
            assert_eq!(exercises[0].exercise_id, exercise_id);
            assert_eq!(exercises[0].exercise_slug, "ex-1");
            assert!(exercises[0].exercise_path.ends_with("mooc/my-course/ex-1"));
        }
        other => panic!("expected LocalMoocExercises, got {other:?}"),
    }
}

/// Creates a temp directory holding a minimal submittable project. The
/// `requirements.txt` marker makes the python3 plugin recognize it, so
/// `compress_project_to` finds a matching plugin during submit.
fn submittable_project() -> tempfile::TempDir {
    let dir = tempfile::tempdir().unwrap();
    std::fs::create_dir_all(dir.path().join("src")).unwrap();
    std::fs::write(dir.path().join("src/main.py"), b"print('hi')").unwrap();
    std::fs::write(dir.path().join("requirements.txt"), b"").unwrap();
    dir
}

/// Serializes a `MoocSubmissionStatus` payload to JSON so tests can assert on the
/// `{"status":"no-grading-yet"} | {"status":"grading","grading":{...}}` wire
/// shape without depending on the enum types directly.
fn submission_status_json(output: CliOutput) -> serde_json::Value {
    match data_of(output) {
        DataKind::MoocSubmissionStatus(status) => serde_json::to_value(&status).unwrap(),
        other => panic!("expected MoocSubmissionStatus, got {other:?}"),
    }
}

/// IDs shared by the submit/grading dispatch tests.
const SUBMIT_EXERCISE_ID: &str = "df5ee6c1-57d1-43b6-b39e-5d72119edb5f";
const SUBMIT_SLIDE_ID: &str = "e7bd5a07-1b83-4c97-91f2-e48cccf66b2a";
const SUBMIT_TASK_ID: &str = "816ac03a-a713-4804-9ea6-3eb5e278ec2b";

/// Mounts the exercise-slide lookup the submit flow does to resolve the slide
/// and editor task ids from the exercise id.
fn mock_exercise_for_submit(server: &mut mockito::Server) -> mockito::Mock {
    server
        .mock(
            "GET",
            format!("/api/v0/exercise-services/client/exercises/{SUBMIT_EXERCISE_ID}").as_str(),
        )
        .with_body(
            serde_json::json!({
                "slide_id": SUBMIT_SLIDE_ID,
                "exercise_id": SUBMIT_EXERCISE_ID,
                "course_id": Uuid::new_v4(),
                "exercise_name": "Submittable",
                "exercise_order_number": 0,
                "tasks": [{
                    "task_id": SUBMIT_TASK_ID,
                    "order_number": 0,
                    "assignment": [],
                    "public_spec": {
                        "type": "editor",
                        "archive_name": "stub.tar.zst",
                        "stub_download_url": "http://example.com/stub.tar.zst",
                        "student_file_paths": ["src/main.py"],
                        "checksum": "abcd1234"
                    },
                    "model_solution_spec": null,
                    "exercise_service_slug": "tmc"
                }],
                "page_url": SUBMIT_EXERCISE_PAGE_URL,
                "chapter": {
                    "id": "4c0b3a2e-0000-4000-8000-000000000001",
                    "name": "Getting started",
                    "chapter_number": 1,
                    "locking_status": "not_unlocked_yet",
                    "lock": { "reason": "closed_by_teacher" },
                },
            })
            .to_string(),
        )
        .expect_at_least(1)
        .create()
}

const SUBMIT_EXERCISE_PAGE_URL: &str = "http://example.com/org/uh-cs/courses/java/chapter-1/page-1";

/// The host file id the mocked upload endpoint hands out.
const SUBMIT_FILE_UPLOAD_ID: &str = "cccccccc-2222-2222-2222-222222222222";

/// A cost-1 proof-of-work challenge, unsigned as the mock never verifies it, whose solution is
/// counter 1.
const ANSWER_CHALLENGE: &str = r#"{"parameters":{"algorithm":"PBKDF2/SHA-256","cost":1,"keyLength":32,"keyPrefix":"ab309a5352598796e78e48a7bddf567e","nonce":"000102030405060708090a0b0c0d0e0f","salt":"f0e0d0c0b0a090807060504030201000"},"signature":"00"}"#;

/// Mounts the answer-challenge endpoint every upload and answer fetches a challenge from first.
fn mock_answer_challenge(server: &mut mockito::Server, exercise_id: &str) -> mockito::Mock {
    server
        .mock(
            "GET",
            format!("/api/v0/exercise-services/client/exercises/{exercise_id}/answer-challenge")
                .as_str(),
        )
        .match_query(mockito::Matcher::Any)
        .with_body(
            serde_json::json!({
                "challenge": serde_json::from_str::<serde_json::Value>(ANSWER_CHALLENGE).unwrap(),
                "expected_work": 2,
                "expires_at": "2100-01-01T00:00:00Z",
                "expires_in_seconds": 300,
                "slowdown": "mild",
                "reason": null,
            })
            .to_string(),
        )
        .create()
}

/// Mounts the upload endpoint a submit posts its archive to before naming it, and the challenge
/// it is made under; returns the upload's mock.
fn mock_upload_for(server: &mut mockito::Server, exercise_id: &str) -> mockito::Mock {
    mock_answer_challenge(server, exercise_id);
    server
        .mock(
            "POST",
            format!("/api/v0/exercise-services/client/exercises/{exercise_id}/files").as_str(),
        )
        .with_body(
            serde_json::json!({
                "data_files": [{
                    "id": SUBMIT_FILE_UPLOAD_ID,
                    "name": "submission.tar.zst",
                    "mime": "application/x-zstd-compressed-tar",
                    "url": "http://example.com/archive.tar.zst",
                }]
            })
            .to_string(),
        )
        .expect_at_least(1)
        .create()
}

fn mock_upload_for_submit(server: &mut mockito::Server) -> mockito::Mock {
    mock_upload_for(server, SUBMIT_EXERCISE_ID)
}

/// Mounts the upload and submit endpoints of the two-step submit, the submit
/// returning `task_submission_id` and `slide_submission_id`. Both mocks are
/// returned; dropping either unmounts it.
fn mock_submit_steps_for(
    server: &mut mockito::Server,
    exercise_id: &str,
    task_submission_id: &str,
    slide_submission_id: &str,
) -> (mockito::Mock, mockito::Mock) {
    let upload = mock_upload_for(server, exercise_id);
    let submit = server
        .mock(
            "POST",
            format!("/api/v0/exercise-services/client/exercises/{exercise_id}/submit").as_str(),
        )
        // The submit must name the id the upload returned, never the multipart field name,
        // and must declare a file answer: the host reads an absent `answer_kind` as `json`
        // and rejects a json answer that names files.
        .match_body(mockito::Matcher::PartialJson(serde_json::json!({
            "answer_kind": "file",
            "data_files": [SUBMIT_FILE_UPLOAD_ID],
        })))
        .with_body(
            serde_json::json!({
                "task_submission_id": task_submission_id,
                "slide_submission_id": slide_submission_id,
            })
            .to_string(),
        )
        .create();
    (upload, submit)
}

fn mock_submit_steps(
    server: &mut mockito::Server,
    task_submission_id: &str,
    slide_submission_id: &str,
) -> (mockito::Mock, mockito::Mock) {
    mock_submit_steps_for(
        server,
        SUBMIT_EXERCISE_ID,
        task_submission_id,
        slide_submission_id,
    )
}

/// [`mock_submit_steps`] for a test that only cares about the task submission id
/// (the one grading is polled for).
fn mock_submit(
    server: &mut mockito::Server,
    task_submission_id: &str,
) -> (mockito::Mock, mockito::Mock) {
    mock_submit_steps(server, task_submission_id, &Uuid::new_v4().to_string())
}

/// Mounts the `?for=snapshot` upload a snapshot posts its archive to before naming it, and the
/// challenge it is made under.
fn mock_snapshot_upload_for(server: &mut mockito::Server, exercise_id: &str) -> mockito::Mock {
    mock_answer_challenge(server, exercise_id);
    server
        .mock(
            "POST",
            format!("/api/v0/exercise-services/client/exercises/{exercise_id}/files").as_str(),
        )
        .match_query(mockito::Matcher::UrlEncoded(
            "for".into(),
            "snapshot".into(),
        ))
        .with_body(
            serde_json::json!({
                "data_files": [{
                    "id": SUBMIT_FILE_UPLOAD_ID,
                    "name": "submission.tar.zst",
                    "mime": "application/x-zstd-compressed-tar",
                    "url": "http://example.com/archive.tar.zst",
                }]
            })
            .to_string(),
        )
        .expect_at_least(1)
        .create()
}

/// Mounts the snapshot upload and the `route` endpoint (`pastes` or `backups`), the latter
/// expecting exactly one call naming the uploaded file and returning `body`, plus a submit
/// endpoint expecting none: a snapshot must never be a graded submission. All three are returned
/// to keep them mounted.
fn mock_snapshot_steps_for(
    server: &mut mockito::Server,
    exercise_id: &str,
    route: &str,
    body: serde_json::Value,
) -> (mockito::Mock, mockito::Mock, mockito::Mock) {
    let upload = mock_snapshot_upload_for(server, exercise_id);
    let snapshot = server
        .mock(
            "POST",
            format!("/api/v0/exercise-services/client/exercises/{exercise_id}/{route}").as_str(),
        )
        .match_body(mockito::Matcher::PartialJson(serde_json::json!({
            "answer_kind": "file",
            "data_files": [SUBMIT_FILE_UPLOAD_ID],
        })))
        .with_body(body.to_string())
        .expect(1)
        .create();
    let submit = server
        .mock(
            "POST",
            format!("/api/v0/exercise-services/client/exercises/{exercise_id}/submit").as_str(),
        )
        .expect(0)
        .create();
    (upload, snapshot, submit)
}

fn grading_path(submission_id: &str) -> String {
    format!("/api/v0/exercise-services/client/submissions/{submission_id}/grading")
}

#[test]
fn blocking_submit_polls_until_fully_graded() {
    let mut server = mockito::Server::new();
    let submission_id = "11111111-1111-1111-1111-111111111111";
    let _exercise = mock_exercise_for_submit(&mut server);
    let (_upload, _submit) = mock_submit(&mut server, submission_id);
    // Bounded so the next mock takes over.
    let _pending = server
        .mock("GET", grading_path(submission_id).as_str())
        .with_body(serde_json::json!("NoGradingYet").to_string())
        .expect(1)
        .create();
    let _graded = server
        .mock("GET", grading_path(submission_id).as_str())
        .with_body(
            serde_json::json!({
                "Grading": {
                    "grading_progress": "FullyGraded",
                    "score_given": 1.0,
                    "grading_started_at": "2026-07-21T00:00:00Z",
                    "grading_completed_at": "2026-07-21T00:00:01Z",
                    "feedback_json": null,
                    "feedback_text": "All tests passed"
                }
            })
            .to_string(),
        )
        .expect_at_least(1)
        .create();

    let project = submittable_project();
    let output = run_mooc(
        &server,
        &[
            "submit",
            "--exercise-id",
            SUBMIT_EXERCISE_ID,
            "--submission-path",
            project.path().to_str().unwrap(),
        ],
    )
    .unwrap();

    let json = submission_status_json(output);
    assert_eq!(json["grading"]["grading_progress"], "FullyGraded");
    assert_eq!(json["grading"]["score_given"], 1.0);
    assert_eq!(json["grading"]["feedback_text"], "All tests passed");
    // This host predates `exercise_progress`.
    assert_eq!(
        json["grading"]["exercise_progress"],
        serde_json::Value::Null
    );
}

#[test]
fn blocking_submit_reports_an_unchanged_grading_status_once() {
    let mut server = mockito::Server::new();
    let submission_id = "55555555-5555-5555-5555-555555555555";
    let _exercise = mock_exercise_for_submit(&mut server);
    let (_upload, _submit) = mock_submit(&mut server, submission_id);
    // Three polls return the same non-terminal status (bounded so the next mock
    // takes over).
    let pending = server
        .mock("GET", grading_path(submission_id).as_str())
        .with_body(serde_json::json!("NoGradingYet").to_string())
        .expect(3)
        .create();
    let _graded = server
        .mock("GET", grading_path(submission_id).as_str())
        .with_body(
            serde_json::json!({
                "Grading": {
                    "grading_progress": "FullyGraded",
                    "score_given": 1.0,
                    "grading_started_at": "2026-07-21T00:00:00Z",
                    "grading_completed_at": "2026-07-21T00:00:01Z",
                    "feedback_json": null,
                    "feedback_text": "All tests passed"
                }
            })
            .to_string(),
        )
        .expect_at_least(1)
        .create();

    let project = submittable_project();
    let (output, messages) = run_mooc_capturing_progress(
        &server,
        &[
            "submit",
            "--exercise-id",
            SUBMIT_EXERCISE_ID,
            "--submission-path",
            project.path().to_str().unwrap(),
        ],
    );

    let json = submission_status_json(output.unwrap());
    assert_eq!(json["grading"]["grading_progress"], "FullyGraded");
    pending.assert();
    assert_eq!(
        messages
            .iter()
            .filter(|m| m.as_str() == "Grading has not started yet")
            .count(),
        1,
        "three identical polls should report once, got {messages:?}"
    );
    assert!(
        messages.iter().any(|m| m == "Fully graded"),
        "the terminal status should still be reported, got {messages:?}"
    );
}

#[test]
fn blocking_submit_tolerates_transient_grading_errors() {
    // A transient poll error (two 500s) must not abort the blocking submit; it
    // keeps polling until the terminal status.
    let mut server = mockito::Server::new();
    let submission_id = "44444444-4444-4444-4444-444444444444";
    let _exercise = mock_exercise_for_submit(&mut server);
    let (_upload, _submit) = mock_submit(&mut server, submission_id);
    // Bounded so the next mock takes over.
    let _errors = server
        .mock("GET", grading_path(submission_id).as_str())
        .with_status(500)
        .expect(2)
        .create();
    let _graded = server
        .mock("GET", grading_path(submission_id).as_str())
        .with_body(
            serde_json::json!({
                "Grading": {
                    "grading_progress": "FullyGraded",
                    "score_given": 1.0,
                    "grading_started_at": "2026-07-21T00:00:00Z",
                    "grading_completed_at": "2026-07-21T00:00:01Z",
                    "feedback_json": null,
                    "feedback_text": "All tests passed"
                }
            })
            .to_string(),
        )
        .expect_at_least(1)
        .create();

    let project = submittable_project();
    let output = run_mooc(
        &server,
        &[
            "submit",
            "--exercise-id",
            SUBMIT_EXERCISE_ID,
            "--submission-path",
            project.path().to_str().unwrap(),
        ],
    )
    .unwrap();

    let json = submission_status_json(output);
    assert_eq!(json["grading"]["grading_progress"], "FullyGraded");
    assert_eq!(json["grading"]["feedback_text"], "All tests passed");
}

#[test]
fn blocking_submit_errors_when_grading_fails_until_timeout() {
    let mut server = mockito::Server::new();
    let submission_id = "55555555-5555-5555-5555-555555555555";
    let _exercise = mock_exercise_for_submit(&mut server);
    let (_upload, _submit) = mock_submit(&mut server, submission_id);
    let _errors = server
        .mock("GET", grading_path(submission_id).as_str())
        .with_status(500)
        .expect_at_least(1)
        .create();

    let project = submittable_project();
    let config_dir = tempfile::tempdir().unwrap();
    let projects_dir = tempfile::tempdir().unwrap();
    let result = run_mooc_in_with_poll(
        &server,
        &[
            "submit",
            "--exercise-id",
            SUBMIT_EXERCISE_ID,
            "--submission-path",
            project.path().to_str().unwrap(),
        ],
        config_dir.path(),
        projects_dir.path(),
        5,
        40,
    );
    assert!(result.is_err(), "expected the blocking submit to fail");
}

/// Like [`run_mooc_in_expect_error`] but with an explicit grading poll
/// interval and timeout, so a test proving a fast failure isn't defeated by
/// the (real, minutes-long) default poll timeout.
fn run_mooc_in_expect_error_with_poll(
    server: &mockito::Server,
    args: &[&str],
    config_dir: &std::path::Path,
    projects_dir: &std::path::Path,
    poll_interval_ms: u64,
    poll_timeout_ms: u64,
) -> tmc_langs_cli::CliError {
    let _guard = env_lock();
    // SAFETY: all env access in these tests is serialized by ENV_LOCK.
    unsafe {
        std::env::set_var("TMC_LANGS_MOOC_ROOT_URL", server.url());
        std::env::set_var("TMC_LANGS_CONFIG_DIR", config_dir);
        std::env::set_var("TMC_LANGS_DEFAULT_PROJECTS_DIR", projects_dir);
        std::env::set_var(
            "TMC_LANGS_MOOC_POLL_INTERVAL_MS",
            poll_interval_ms.to_string(),
        );
        std::env::set_var(
            "TMC_LANGS_MOOC_POLL_TIMEOUT_MS",
            poll_timeout_ms.to_string(),
        );
    }
    let mut full = vec!["tmc-langs-cli", "mooc", "--client-name", "test"];
    full.extend_from_slice(args);
    let cli = Cli::parse_from(full);
    tmc_langs_cli::run(cli).expect_err("expected the command to fail")
}

#[test]
fn blocking_submit_transient_401_during_grading_poll_does_not_resubmit() {
    // A 401 mid-poll (not on the initial submit) must be refreshed and
    // retried in place by `call_with_refresh`: the poll resumes on the same
    // submission id, and the backend must see exactly one create-submission
    // POST, never a second one from replaying the whole `Submit` dispatch.
    let mut server = mockito::Server::new();
    let submission_id = "66666666-6666-6666-6666-666666666666";
    let _exercise = mock_exercise_for_submit(&mut server);
    let (_upload, submit) = mock_submit(&mut server, submission_id);

    let _rejected = server
        .mock("GET", grading_path(submission_id).as_str())
        .with_status(401)
        .with_body(r#"{"message":"invalid token"}"#)
        .expect(1)
        .create();
    let refresh = mock_oauth_refresh(&mut server, "refreshed-access", "refreshed-refresh");
    // The retry inside the same `call_with_refresh` call: not graded yet.
    let _pending = server
        .mock("GET", grading_path(submission_id).as_str())
        .with_body(serde_json::json!("NoGradingYet").to_string())
        .expect(1)
        .create();
    let _graded = server
        .mock("GET", grading_path(submission_id).as_str())
        .with_body(
            serde_json::json!({
                "Grading": {
                    "grading_progress": "FullyGraded",
                    "score_given": 1.0,
                    "grading_started_at": "2026-07-21T00:00:00Z",
                    "grading_completed_at": "2026-07-21T00:00:01Z",
                    "feedback_json": null,
                    "feedback_text": "All tests passed"
                }
            })
            .to_string(),
        )
        .expect_at_least(1)
        .create();

    let config_dir = tempfile::tempdir().unwrap();
    let projects_dir = tempfile::tempdir().unwrap();
    let credentials_path = write_valid_refreshable_credentials(config_dir.path());

    let project = submittable_project();
    let output = run_mooc_in(
        &server,
        &[
            "submit",
            "--exercise-id",
            SUBMIT_EXERCISE_ID,
            "--submission-path",
            project.path().to_str().unwrap(),
        ],
        config_dir.path(),
        projects_dir.path(),
    )
    .unwrap();

    let json = submission_status_json(output);
    assert_eq!(json["grading"]["grading_progress"], "FullyGraded");

    // Exactly one submission was ever created, despite the 401 mid-poll.
    submit.assert();
    refresh.assert();
    assert!(
        credentials_path.exists(),
        "a transient auth hiccup mid-poll must not delete valid credentials"
    );
}

#[test]
fn blocking_submit_permanent_refresh_rejection_during_grading_poll_fails_fast() {
    // A permanent refresh rejection mid-poll must abort the wait immediately
    // -- not burn through the rest of the (potentially very long) poll
    // timeout -- and must not have caused a second submission to be created.
    let mut server = mockito::Server::new();
    let submission_id = "77777777-7777-7777-7777-777777777777";
    let _exercise = mock_exercise_for_submit(&mut server);
    let (_upload, submit) = mock_submit(&mut server, submission_id);

    let _rejected = server
        .mock("GET", grading_path(submission_id).as_str())
        .with_status(401)
        .with_body(r#"{"message":"invalid token"}"#)
        .expect(1)
        .create();
    let refresh_rejected = server
        .mock("POST", "/api/v0/main-frontend/oauth/token")
        .with_status(400)
        .with_body(r#"{"error":"invalid_grant"}"#)
        .expect(1)
        .create();

    let config_dir = tempfile::tempdir().unwrap();
    let projects_dir = tempfile::tempdir().unwrap();
    let credentials_path = write_valid_refreshable_credentials(config_dir.path());

    let project = submittable_project();
    let start = std::time::Instant::now();
    let error = run_mooc_in_expect_error_with_poll(
        &server,
        &[
            "submit",
            "--exercise-id",
            SUBMIT_EXERCISE_ID,
            "--submission-path",
            project.path().to_str().unwrap(),
        ],
        config_dir.path(),
        projects_dir.path(),
        50,
        // Long enough that a regression to waiting it out is visibly slow and
        // ends in a plain timeout error instead of invalid-token.
        60_000,
    );
    let elapsed = start.elapsed();

    assert!(
        elapsed < std::time::Duration::from_secs(5),
        "a permanent auth failure must fail fast, not wait out the poll timeout \
         (took {elapsed:?})"
    );
    assert_error_kind(error, "invalid-token");
    submit.assert();
    refresh_rejected.assert();
    assert!(
        !credentials_path.exists(),
        "a permanently rejected refresh must delete the credentials"
    );
}

#[test]
fn submit_dont_block_returns_both_submission_ids_without_polling() {
    // `--dont-block` returns the submission ids without polling: no grading mock is
    // mounted, so any poll would hit an unmocked route and fail. Both ids are
    // reported so a client never has to derive one from the other.
    let mut server = mockito::Server::new();
    let task_submission_id = "22222222-2222-2222-2222-222222222222";
    let slide_submission_id = "33333333-4444-4444-4444-444444444444";
    let _exercise = mock_exercise_for_submit(&mut server);
    let (_upload, _submit) =
        mock_submit_steps(&mut server, task_submission_id, slide_submission_id);

    let project = submittable_project();
    let output = run_mooc(
        &server,
        &[
            "submit",
            "--exercise-id",
            SUBMIT_EXERCISE_ID,
            "--submission-path",
            project.path().to_str().unwrap(),
            "--dont-block",
        ],
    )
    .unwrap();

    match data_of(output) {
        DataKind::MoocSubmissionFinished(result) => {
            assert_eq!(result.task_submission_id.to_string(), task_submission_id);
            assert_eq!(result.slide_submission_id.to_string(), slide_submission_id);
            assert_eq!(
                result.exercise_page_url.as_deref(),
                Some(SUBMIT_EXERCISE_PAGE_URL)
            );
        }
        other => panic!("expected MoocSubmissionFinished, got {other:?}"),
    }
}

const BROWSER_EXERCISE_ID: &str = "55555555-5555-4555-8555-555555555555";
const BROWSER_TASK_ID: &str = "66666666-6666-4666-8666-666666666666";

/// Mounts `GET exercises/{id}` for a slide whose only task is a browser task.
fn mock_browser_only_exercise(server: &mut mockito::Server) -> mockito::Mock {
    let stub_url = format!("{}/files/browser.tar.zst", server.url());
    server
        .mock(
            "GET",
            format!("/api/v0/exercise-services/client/exercises/{BROWSER_EXERCISE_ID}").as_str(),
        )
        .with_body(
            serde_json::json!({
                "slide_id": SUBMIT_SLIDE_ID,
                "exercise_id": BROWSER_EXERCISE_ID,
                "course_id": Uuid::new_v4(),
                "exercise_name": "Browser",
                "exercise_order_number": 0,
                "tasks": [{
                    "task_id": BROWSER_TASK_ID,
                    "order_number": 0,
                    "assignment": [],
                    "public_spec": {
                        "type": "browser",
                        "archive_name": "browser.tar.zst",
                        "stub_download_url": stub_url,
                        "student_file_paths": ["src/main.py"],
                        "checksum": "browser checksum",
                        "browser_test": { "runtime": "python", "script": "" }
                    },
                    "model_solution_spec": null,
                    "exercise_service_slug": "tmc"
                }],
            })
            .to_string(),
        )
        .create()
}

#[test]
fn submit_refuses_a_browser_only_exercise_without_allow_browser_exercises() {
    let mut server = mockito::Server::new();
    let _exercise = mock_browser_only_exercise(&mut server);
    let project = submittable_project();
    let config_dir = tempfile::tempdir().unwrap();
    let projects_dir = tempfile::tempdir().unwrap();
    let error = run_mooc_in_expect_error(
        &server,
        &[
            "submit",
            "--exercise-id",
            BROWSER_EXERCISE_ID,
            "--submission-path",
            project.path().to_str().unwrap(),
            "--dont-block",
        ],
        config_dir.path(),
        projects_dir.path(),
    );
    assert_error_kind(error, "unsupported-exercise");
}

#[test]
fn submit_answers_the_browser_task_with_allow_browser_exercises() {
    let mut server = mockito::Server::new();
    let _exercise = mock_browser_only_exercise(&mut server);
    let task_submission_id = "77777777-7777-4777-8777-777777777777";
    let _upload = mock_upload_for(&mut server, BROWSER_EXERCISE_ID);
    let submit = server
        .mock(
            "POST",
            format!("/api/v0/exercise-services/client/exercises/{BROWSER_EXERCISE_ID}/submit")
                .as_str(),
        )
        .match_body(mockito::Matcher::PartialJson(serde_json::json!({
            "exercise_slide_id": SUBMIT_SLIDE_ID,
            "exercise_task_id": BROWSER_TASK_ID,
            "answer_kind": "file",
            "data_files": [SUBMIT_FILE_UPLOAD_ID],
        })))
        .with_body(
            serde_json::json!({
                "task_submission_id": task_submission_id,
                "slide_submission_id": Uuid::new_v4(),
            })
            .to_string(),
        )
        .create();

    let project = submittable_project();
    let output = run_mooc(
        &server,
        &[
            "submit",
            "--exercise-id",
            BROWSER_EXERCISE_ID,
            "--submission-path",
            project.path().to_str().unwrap(),
            "--dont-block",
            "--allow-browser-exercises",
        ],
    )
    .unwrap();

    submit.assert();
    match data_of(output) {
        DataKind::MoocSubmissionFinished(result) => {
            assert_eq!(result.task_submission_id.to_string(), task_submission_id);
        }
        other => panic!("expected MoocSubmissionFinished, got {other:?}"),
    }
}

#[test]
fn download_or_update_downloads_a_browser_only_exercise_with_allow_browser_exercises() {
    let mut server = mockito::Server::new();
    let course_id = Uuid::new_v4();
    let stub_url = format!("{}/files/browser.tar.zst", server.url());
    server
        .mock(
            "GET",
            format!("/api/v0/exercise-services/client/courses/{course_id}").as_str(),
        )
        .with_body(
            serde_json::json!({
                "id": course_id, "slug": "course", "name": "Course",
                "description": null, "organization_name": "org",
            })
            .to_string(),
        )
        .create();
    server
        .mock(
            "GET",
            format!("/api/v0/exercise-services/client/courses/{course_id}/exercises").as_str(),
        )
        .with_body(
            serde_json::json!([{
                "slide_id": SUBMIT_SLIDE_ID, "exercise_id": BROWSER_EXERCISE_ID,
                "course_id": course_id,
                "exercise_name": "Browser", "exercise_order_number": 0,
                "tasks": [{
                    "task_id": BROWSER_TASK_ID, "order_number": 0, "assignment": [],
                    "public_spec": {
                        "type": "browser", "archive_name": "browser.tar.zst",
                        "stub_download_url": stub_url,
                        "student_file_paths": ["src/main.py"], "checksum": "browser checksum",
                        "browser_test": { "runtime": "python", "script": "" }
                    },
                    "model_solution_spec": null, "exercise_service_slug": "tmc"
                }],
            }])
            .to_string(),
        )
        .create();
    server
        .mock("GET", "/files/browser.tar.zst")
        .with_body(make_tar_zst(&[("src/main.py", b"print('browser')")]))
        .create();
    let download = |extra: &[&str]| {
        let config_dir = tempfile::tempdir().unwrap();
        let projects_root = tempfile::tempdir().unwrap();
        let course_id = course_id.to_string();
        let mut args = vec![
            "download-or-update-course-exercises",
            "--course-id",
            &course_id,
            "--exercise-id",
            BROWSER_EXERCISE_ID,
        ];
        args.extend_from_slice(extra);
        let output = run_mooc_in(&server, &args, config_dir.path(), projects_root.path());
        match data_of(output.unwrap()) {
            DataKind::MoocExerciseDownload(result) => (result, projects_root),
            other => panic!("expected MoocExerciseDownload, got {other:?}"),
        }
    };

    let (refused, _projects_root) = download(&[]);
    assert!(refused.downloaded.is_empty());
    let failed = refused.failed.expect("the browser exercise fails");
    assert_eq!(failed[0].2, tmc_langs::MoocDownloadFailure::BrowserOnly);

    let (allowed, projects_root) = download(&["--allow-browser-exercises"]);
    assert!(allowed.failed.is_none(), "{:?}", allowed.failed);
    assert_eq!(allowed.downloaded.len(), 1);
    assert_eq!(
        std::fs::read_to_string(allowed.downloaded[0].path.join("src/main.py")).unwrap(),
        "print('browser')"
    );
    let config = std::fs::read_to_string(
        projects_root
            .path()
            .join("test/mooc/course/course_config.toml"),
    )
    .unwrap();
    assert!(config.contains(BROWSER_TASK_ID), "{config}");
    assert!(config.contains("browser checksum"), "{config}");
}

#[test]
fn dispatches_wait_for_grading() {
    // `wait-for-grading` polls grading for an existing submission, without submitting.
    let mut server = mockito::Server::new();
    let submission_id = "33333333-3333-3333-3333-333333333333";
    let _graded = server
        .mock("GET", grading_path(submission_id).as_str())
        .with_body(
            serde_json::json!({
                "Grading": {
                    "grading_progress": "Failed",
                    "score_given": 0.0,
                    "grading_started_at": null,
                    "grading_completed_at": null,
                    "feedback_json": {
                        "status": "COMPILE_FAILED",
                        "testResults": [],
                        "logs": { "stdout": "Main.java:3: error: ';' expected" }
                    },
                    "feedback_text": "Compilation error",
                    "exercise_progress": {
                        "exercise_id": SUBMIT_EXERCISE_ID,
                        "score_given": 0.0,
                        "score_maximum": 1,
                        "completed": true,
                        "attempted": true
                    }
                }
            })
            .to_string(),
        )
        .expect_at_least(1)
        .create();

    let output = run_mooc(
        &server,
        &["wait-for-grading", "--submission-id", submission_id],
    )
    .unwrap();

    let json = submission_status_json(output);
    assert_eq!(json["grading"]["grading_progress"], "Failed");
    assert_eq!(json["grading"]["feedback_text"], "Compilation error");
    assert_eq!(json["grading"]["exercise_progress"]["completed"], true);
    assert_eq!(
        json["grading"]["test_results"],
        serde_json::json!({
            "status": "COMPILE_FAILED",
            "test_results": [],
            "logs": { "stdout": "Main.java:3: error: ';' expected" }
        })
    );
}

#[test]
fn wait_for_grading_treats_pending_manual_as_terminal() {
    // `PendingManual` is terminal-for-student: the loop stops and returns it (with
    // any partial score) rather than waiting for a human.
    let mut server = mockito::Server::new();
    let submission_id = "44444444-4444-4444-4444-444444444444";
    let _pending_manual = server
        .mock("GET", grading_path(submission_id).as_str())
        .with_body(
            serde_json::json!({
                "Grading": {
                    "grading_progress": "PendingManual",
                    "score_given": 0.5,
                    "grading_started_at": null,
                    "grading_completed_at": null,
                    "feedback_json": null,
                    "feedback_text": null
                }
            })
            .to_string(),
        )
        .expect_at_least(1)
        .create();

    let output = run_mooc(
        &server,
        &["wait-for-grading", "--submission-id", submission_id],
    )
    .unwrap();

    let json = submission_status_json(output);
    assert_eq!(json["grading"]["grading_progress"], "PendingManual");
    assert_eq!(json["grading"]["score_given"], 0.5);
}

#[test]
fn wait_for_grading_times_out_returning_latest_status() {
    // A never-terminal grading times out and returns the latest status as data,
    // not an error.
    let mut server = mockito::Server::new();
    let submission_id = "55555555-5555-5555-5555-555555555555";
    let _never_terminal = server
        .mock("GET", grading_path(submission_id).as_str())
        .with_body(
            serde_json::json!({
                "Grading": {
                    "grading_progress": "Pending",
                    "score_given": null,
                    "grading_started_at": null,
                    "grading_completed_at": null,
                    "feedback_json": null,
                    "feedback_text": null
                }
            })
            .to_string(),
        )
        .expect_at_least(1)
        .create();

    let config_dir = tempfile::tempdir().unwrap();
    let projects_dir = tempfile::tempdir().unwrap();
    let output = run_mooc_in_with_poll(
        &server,
        &["wait-for-grading", "--submission-id", submission_id],
        config_dir.path(),
        projects_dir.path(),
        5,
        40,
    )
    .unwrap();

    let json = submission_status_json(output);
    assert_eq!(json["grading"]["grading_progress"], "Pending");
}

#[test]
fn dispatches_get_exercise_submissions() {
    // `get-exercise-submissions --exercise-id` returns the user's past
    // submissions (slide-submission ids), newest first, as `MoocSubmissions`.
    let mut server = mockito::Server::new();
    let exercise_id = "df5ee6c1-57d1-43b6-b39e-5d72119edb5f";
    let newest = Uuid::new_v4();
    let oldest = Uuid::new_v4();
    server
        .mock(
            "GET",
            format!("/api/v0/exercise-services/client/exercises/{exercise_id}/submissions")
                .as_str(),
        )
        .with_body(
            serde_json::json!([
                {
                    "id": newest, "exercise_id": exercise_id,
                    "created_at": "2026-07-21T12:00:00Z",
                    "score_given": null, "grading_progress": null,
                    "kind": "backup", "is_shared": false
                },
                {
                    "id": oldest, "exercise_id": exercise_id,
                    "created_at": "2026-07-21T10:00:00Z",
                    "score_given": 0.0, "grading_progress": "Failed"
                }
            ])
            .to_string(),
        )
        .create();

    let output = run_mooc(
        &server,
        &["get-exercise-submissions", "--exercise-id", exercise_id],
    )
    .unwrap();

    match data_of(output) {
        DataKind::MoocSubmissions(subs) => {
            assert_eq!(subs.len(), 2);
            // preserved server order (newest first)
            assert_eq!(subs[0].id, newest);
            assert_eq!(subs[0].score_given, None);
            assert_eq!(subs[1].id, oldest);
            assert_eq!(subs[1].score_given, Some(0.0));
            let json = serde_json::to_value(&subs).unwrap();
            assert_eq!(json[0]["kind"], "backup");
            // A server that predates `kind` and `is_shared` omits them.
            assert_eq!(json[1]["kind"], "submission");
            assert_eq!(json[1]["is_shared"], false);
        }
        other => panic!("expected MoocSubmissions, got {other:?}"),
    }
}

/// An exercise slide fixture with a single editor task whose stub archive lives
/// at `stub_url`.
fn editor_slide_with_stub(
    exercise_id: &str,
    slide_id: &str,
    task_id: &str,
    stub_url: &str,
) -> String {
    serde_json::json!({
        "slide_id": slide_id,
        "exercise_id": exercise_id,
        "course_id": Uuid::new_v4(),
        "exercise_name": "Old Submission Exercise",
        "exercise_order_number": 0,
        "tasks": [{
            "task_id": task_id,
            "order_number": 0,
            "assignment": [],
            "public_spec": {
                "type": "editor",
                "archive_name": "stub.tar.zst",
                "stub_download_url": stub_url,
                "student_file_paths": ["src/main.py"],
                "checksum": "abcd1234"
            },
            "model_solution_spec": null,
            "exercise_service_slug": "tmc"
        }],
    })
    .to_string()
}

#[test]
fn download_old_submission_restores_student_files_over_fresh_stub() {
    // Overlays only the submission's STUDENT files on a fresh stub: student source
    // comes from the submission, non-student files (a `test/` file) from the stub.
    // The whole output path is replaced, dropping stale local files.
    let mut server = mockito::Server::new();
    let exercise_id = "df5ee6c1-57d1-43b6-b39e-5d72119edb5f";
    let slide_id = "e7bd5a07-1b83-4c97-91f2-e48cccf66b2a";
    let task_id = "816ac03a-a713-4804-9ea6-3eb5e278ec2b";
    let submission_id = "99999999-9999-9999-9999-999999999999";
    let stub_url = format!("{}/files/stub.tar.zst", server.url());
    let old_url = format!("{}/files/old.tar.zst", server.url());

    server
        .mock(
            "GET",
            format!("/api/v0/exercise-services/client/exercises/{exercise_id}").as_str(),
        )
        .with_body(editor_slide_with_stub(
            exercise_id,
            slide_id,
            task_id,
            &stub_url,
        ))
        .expect_at_least(1)
        .create();
    // Fresh stub: requirements marker (python3), template source, real test file.
    server
        .mock("GET", "/files/stub.tar.zst")
        .with_body(make_tar_zst(&[
            ("requirements.txt", b""),
            ("src/main.py", b"# TODO: implement"),
            ("test/test_main.py", b"# real tests"),
        ]))
        .create();
    server
        .mock(
            "GET",
            format!("/api/v0/exercise-services/client/submissions/{submission_id}/download")
                .as_str(),
        )
        .with_body(
            serde_json::json!({
                "data_files": [{
                    "id": Uuid::new_v4(),
                    "name": "submission.tar.zst",
                    "mime": "application/x-zstd-compressed-tar",
                    "url": old_url,
                }]
            })
            .to_string(),
        )
        .create();
    // Old submission: student solution + a tampered test file that must NOT win.
    server
        .mock("GET", "/files/old.tar.zst")
        .with_body(make_tar_zst(&[
            ("requirements.txt", b""),
            ("src/main.py", b"print('my old solution')"),
            ("test/test_main.py", b"# HACKED"),
        ]))
        .create();

    let output_dir = tempfile::tempdir().unwrap();
    // Seed a "current" state that must be fully replaced.
    std::fs::create_dir_all(output_dir.path().join("src")).unwrap();
    std::fs::write(
        output_dir.path().join("src/main.py"),
        b"print('current work')",
    )
    .unwrap();
    std::fs::write(output_dir.path().join("stale.txt"), b"stale").unwrap();

    let output = run_mooc(
        &server,
        &[
            "download-old-submission",
            "--submission-id",
            submission_id,
            "--exercise-id",
            exercise_id,
            "--output-path",
            output_dir.path().to_str().unwrap(),
        ],
    )
    .unwrap();
    assert!(matches!(
        output_data(output).result,
        OutputResult::ExecutedCommand
    ));

    assert_eq!(
        std::fs::read_to_string(output_dir.path().join("src/main.py")).unwrap(),
        "print('my old solution')"
    );
    // non-student file (under test/) preserved from the fresh stub, not tampered
    assert_eq!(
        std::fs::read_to_string(output_dir.path().join("test/test_main.py")).unwrap(),
        "# real tests"
    );
    // stale current-state file is gone: the output path was fully replaced
    assert!(!output_dir.path().join("stale.txt").exists());
}

#[test]
fn download_old_submission_save_old_state_backs_up_first() {
    // `--save-old-state` stores the current state as a backup snapshot before
    // overwriting, so nothing the student wrote is lost; then the old submission is restored.
    let mut server = mockito::Server::new();
    let exercise_id = "df5ee6c1-57d1-43b6-b39e-5d72119edb5f";
    let slide_id = "e7bd5a07-1b83-4c97-91f2-e48cccf66b2a";
    let task_id = "816ac03a-a713-4804-9ea6-3eb5e278ec2b";
    let submission_id = "99999999-9999-9999-9999-999999999999";
    let stub_url = format!("{}/files/stub.tar.zst", server.url());
    let old_url = format!("{}/files/old.tar.zst", server.url());

    server
        .mock(
            "GET",
            format!("/api/v0/exercise-services/client/exercises/{exercise_id}").as_str(),
        )
        .with_body(editor_slide_with_stub(
            exercise_id,
            slide_id,
            task_id,
            &stub_url,
        ))
        .expect_at_least(1)
        .create();
    let (_upload, snapshot, submit) = mock_snapshot_steps_for(
        &mut server,
        exercise_id,
        "backups",
        serde_json::json!({ "backup_id": Uuid::new_v4() }),
    );
    server
        .mock("GET", "/files/stub.tar.zst")
        .with_body(make_tar_zst(&[
            ("requirements.txt", b""),
            ("src/main.py", b"# TODO: implement"),
        ]))
        .create();
    server
        .mock(
            "GET",
            format!("/api/v0/exercise-services/client/submissions/{submission_id}/download")
                .as_str(),
        )
        .with_body(
            serde_json::json!({
                "data_files": [{
                    "id": Uuid::new_v4(),
                    "name": "submission.tar.zst",
                    "mime": "application/x-zstd-compressed-tar",
                    "url": old_url,
                }]
            })
            .to_string(),
        )
        .create();
    server
        .mock("GET", "/files/old.tar.zst")
        .with_body(make_tar_zst(&[
            ("requirements.txt", b""),
            ("src/main.py", b"print('restored')"),
        ]))
        .create();

    // The output path must be a valid, compressible project (python3 marker) so
    // the backup can package it.
    let output_dir = tempfile::tempdir().unwrap();
    std::fs::create_dir_all(output_dir.path().join("src")).unwrap();
    std::fs::write(output_dir.path().join("requirements.txt"), b"").unwrap();
    std::fs::write(
        output_dir.path().join("src/main.py"),
        b"print('current work')",
    )
    .unwrap();

    let output = run_mooc(
        &server,
        &[
            "download-old-submission",
            "--submission-id",
            submission_id,
            "--exercise-id",
            exercise_id,
            "--output-path",
            output_dir.path().to_str().unwrap(),
            "--save-old-state",
        ],
    )
    .unwrap();
    assert!(matches!(
        output_data(output).result,
        OutputResult::ExecutedCommand
    ));

    snapshot.assert();
    submit.assert();
    assert_eq!(
        std::fs::read_to_string(output_dir.path().join("src/main.py")).unwrap(),
        "print('restored')"
    );
}

#[test]
fn download_old_submission_refuses_a_submission_of_several_files() {
    // A tmc answer is one project archive. Several files means the answer came from
    // something else, and picking one would silently restore the wrong project — so it
    // fails, and fails before the save-old-state submit, leaving both disk and server
    // untouched.
    let mut server = mockito::Server::new();
    let exercise_id = "df5ee6c1-57d1-43b6-b39e-5d72119edb5f";
    let slide_id = "e7bd5a07-1b83-4c97-91f2-e48cccf66b2a";
    let task_id = "816ac03a-a713-4804-9ea6-3eb5e278ec2b";
    let submission_id = "99999999-9999-9999-9999-999999999999";
    let stub_url = format!("{}/files/stub.tar.zst", server.url());

    let slide = server
        .mock(
            "GET",
            format!("/api/v0/exercise-services/client/exercises/{exercise_id}").as_str(),
        )
        .with_body(editor_slide_with_stub(
            exercise_id,
            slide_id,
            task_id,
            &stub_url,
        ))
        .expect(0)
        .create();
    server
        .mock(
            "GET",
            format!("/api/v0/exercise-services/client/submissions/{submission_id}/download")
                .as_str(),
        )
        .with_body(
            serde_json::json!({
                "data_files": [
                    {
                        "id": Uuid::new_v4(),
                        "name": "a.tar.zst",
                        "mime": "application/x-zstd-compressed-tar",
                        "url": "http://example.com/a.tar.zst",
                    },
                    {
                        "id": Uuid::new_v4(),
                        "name": "b.tar.zst",
                        "mime": "application/x-zstd-compressed-tar",
                        "url": "http://example.com/b.tar.zst",
                    },
                ]
            })
            .to_string(),
        )
        .create();

    let config_dir = tempfile::tempdir().unwrap();
    let projects_dir = tempfile::tempdir().unwrap();
    let output_dir = tempfile::tempdir().unwrap();
    std::fs::create_dir_all(output_dir.path().join("src")).unwrap();
    std::fs::write(
        output_dir.path().join("src/main.py"),
        b"print('current work')",
    )
    .unwrap();

    let error = run_mooc_in_expect_error(
        &server,
        &[
            "download-old-submission",
            "--submission-id",
            submission_id,
            "--exercise-id",
            exercise_id,
            "--output-path",
            output_dir.path().to_str().unwrap(),
            "--save-old-state",
        ],
        config_dir.path(),
        projects_dir.path(),
    );

    // Neither the stub download nor the save-old-state submit was reached: both go
    // through the slide endpoint.
    slide.assert();
    assert_eq!(
        std::fs::read_to_string(output_dir.path().join("src/main.py")).unwrap(),
        "print('current work')"
    );
    let printed = serde_json::to_string(&*error.output).unwrap();
    assert!(
        printed.contains("is made of 2 files"),
        "expected the several-files refusal, got: {printed}"
    );
    assert_error_kind(error, "generic");
}

/// Binds and releases an ephemeral port, so a request to it is refused rather than
/// answered or left to time out.
fn unused_port() -> u16 {
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    listener.local_addr().unwrap().port()
}

#[test]
fn download_old_submission_keeps_the_download_claim_out_of_its_error_output() {
    // A file URL's query string is a one-hour bearer-equivalent capability for that file,
    // and the CLI prints every link of the anyhow chain. Redacting `MoocClientError`'s own
    // format strings is not enough: reqwest's `Display` appends the URL it was handed, and
    // reaches the output through the `#[source]` link.
    let mut server = mockito::Server::new();
    let exercise_id = "df5ee6c1-57d1-43b6-b39e-5d72119edb5f";
    let slide_id = "e7bd5a07-1b83-4c97-91f2-e48cccf66b2a";
    let task_id = "816ac03a-a713-4804-9ea6-3eb5e278ec2b";
    let submission_id = "99999999-9999-9999-9999-999999999999";
    let stub_url = format!("{}/files/stub.tar.zst", server.url());
    let claim = "eyJhbGciOiJIUzI1NiJ9.CLAIM-THAT-MUST-NOT-BE-PRINTED.sig";
    // Unreachable, so the download fails at the transport layer with the claim in hand.
    let archive_url = format!(
        "http://127.0.0.1:{}/api/v0/files/claimed/{}?download-claim={claim}",
        unused_port(),
        Uuid::new_v4()
    );

    server
        .mock(
            "GET",
            format!("/api/v0/exercise-services/client/exercises/{exercise_id}").as_str(),
        )
        .with_body(editor_slide_with_stub(
            exercise_id,
            slide_id,
            task_id,
            &stub_url,
        ))
        .expect_at_least(1)
        .create();
    server
        .mock("GET", "/files/stub.tar.zst")
        .with_body(make_tar_zst(&[
            ("requirements.txt", b""),
            ("src/main.py", b"# TODO: implement"),
        ]))
        .create();
    server
        .mock(
            "GET",
            format!("/api/v0/exercise-services/client/submissions/{submission_id}/download")
                .as_str(),
        )
        .with_body(
            serde_json::json!({
                "data_files": [{
                    "id": Uuid::new_v4(),
                    "name": "submission.tar.zst",
                    "mime": "application/x-zstd-compressed-tar",
                    "url": archive_url,
                }]
            })
            .to_string(),
        )
        .create();

    let config_dir = tempfile::tempdir().unwrap();
    let projects_dir = tempfile::tempdir().unwrap();
    let output_dir = tempfile::tempdir().unwrap();
    let error = run_mooc_in_expect_error(
        &server,
        &[
            "download-old-submission",
            "--submission-id",
            submission_id,
            "--exercise-id",
            exercise_id,
            "--output-path",
            output_dir.path().to_str().unwrap(),
        ],
        config_dir.path(),
        projects_dir.path(),
    );

    let printed = serde_json::to_string(&*error.output).unwrap();
    assert!(
        !printed.contains(claim),
        "the download claim reached the CLI's output: {printed}"
    );
    // The redaction has to leave something recognizable, or a passing assertion above
    // could just mean the URL never got near the error at all.
    assert!(
        printed.contains("download-claim=<redacted>"),
        "expected a redacted claim parameter in: {printed}"
    );
}

#[test]
fn download_old_submission_reports_a_submission_with_no_files() {
    // The host serves `{"data_files": []}` for a submission it has no files for, which
    // only an exercise type with no files can be. That is a reported outcome, not an
    // error, and must leave the local exercise alone -- and skip the save-old-state
    // submit, since nothing is being overwritten.
    let mut server = mockito::Server::new();
    let exercise_id = "df5ee6c1-57d1-43b6-b39e-5d72119edb5f";
    let slide_id = "e7bd5a07-1b83-4c97-91f2-e48cccf66b2a";
    let task_id = "816ac03a-a713-4804-9ea6-3eb5e278ec2b";
    let submission_id = "99999999-9999-9999-9999-999999999999";
    let stub_url = format!("{}/files/stub.tar.zst", server.url());

    let slide = server
        .mock(
            "GET",
            format!("/api/v0/exercise-services/client/exercises/{exercise_id}").as_str(),
        )
        .with_body(editor_slide_with_stub(
            exercise_id,
            slide_id,
            task_id,
            &stub_url,
        ))
        .expect(0)
        .create();
    server
        .mock(
            "GET",
            format!("/api/v0/exercise-services/client/submissions/{submission_id}/download")
                .as_str(),
        )
        .with_body(serde_json::json!({ "data_files": [] }).to_string())
        .create();

    let output_dir = tempfile::tempdir().unwrap();
    std::fs::create_dir_all(output_dir.path().join("src")).unwrap();
    std::fs::write(output_dir.path().join("requirements.txt"), b"").unwrap();
    std::fs::write(
        output_dir.path().join("src/main.py"),
        b"print('current work')",
    )
    .unwrap();

    let output = run_mooc(
        &server,
        &[
            "download-old-submission",
            "--submission-id",
            submission_id,
            "--exercise-id",
            exercise_id,
            "--output-path",
            output_dir.path().to_str().unwrap(),
            "--save-old-state",
        ],
    )
    .unwrap();
    assert!(matches!(
        data_of(output),
        DataKind::MoocOldSubmissionRestore(tmc_langs::MoocOldSubmissionRestore::NothingToDownload)
    ));

    // Nothing was fetched or submitted: no stub download, no submit.
    slide.assert();
    assert_eq!(
        std::fs::read_to_string(output_dir.path().join("src/main.py")).unwrap(),
        "print('current work')"
    );
}

#[test]
fn reset_exercise_401_between_backup_and_download_does_not_back_up_twice() {
    // `--save-old-state` stores a backup snapshot, then downloads a fresh stub to
    // reset with. A 401 on the download step (after the backup already succeeded)
    // must be refreshed and retried in place: the backup must never be repeated.
    let mut server = mockito::Server::new();
    let exercise_id = "df5ee6c1-57d1-43b6-b39e-5d72119edb5f";
    let slide_id = "e7bd5a07-1b83-4c97-91f2-e48cccf66b2a";
    let task_id = "816ac03a-a713-4804-9ea6-3eb5e278ec2b";
    let stub_url = format!("{}/files/stub.tar.zst", server.url());

    let _slide = server
        .mock(
            "GET",
            format!("/api/v0/exercise-services/client/exercises/{exercise_id}").as_str(),
        )
        .with_body(editor_slide_with_stub(
            exercise_id,
            slide_id,
            task_id,
            &stub_url,
        ))
        .expect_at_least(1)
        .create();
    let (_upload, snapshot, submit) = mock_snapshot_steps_for(
        &mut server,
        exercise_id,
        "backups",
        serde_json::json!({ "backup_id": Uuid::new_v4() }),
    );
    // The first download attempt (after the backup) is rejected...
    let _rejected = server
        .mock("GET", "/files/stub.tar.zst")
        .with_status(401)
        .with_body(r#"{"message":"invalid token"}"#)
        .expect(1)
        .create();
    // ...the refresh it triggers succeeds...
    let refresh = mock_oauth_refresh(&mut server, "refreshed-access", "refreshed-refresh");
    // ...and the retried download succeeds.
    server
        .mock("GET", "/files/stub.tar.zst")
        .with_body(make_tar_zst(&[("src/main.py", b"print('fresh stub')")]))
        .create();

    let config_dir = tempfile::tempdir().unwrap();
    let projects_dir = tempfile::tempdir().unwrap();
    let credentials_path = write_valid_refreshable_credentials(config_dir.path());

    // A valid, compressible project (python3 marker) so the backup can package it.
    let exercise_dir = tempfile::tempdir().unwrap();
    std::fs::create_dir_all(exercise_dir.path().join("src")).unwrap();
    std::fs::write(exercise_dir.path().join("requirements.txt"), b"").unwrap();
    std::fs::write(
        exercise_dir.path().join("src/main.py"),
        b"print('current work')",
    )
    .unwrap();

    let output = run_mooc_in(
        &server,
        &[
            "reset-exercise",
            "--exercise-id",
            exercise_id,
            "--exercise-path",
            exercise_dir.path().to_str().unwrap(),
            "--save-old-state",
        ],
        config_dir.path(),
        projects_dir.path(),
    )
    .unwrap();

    assert!(matches!(
        output_data(output).result,
        OutputResult::ExecutedCommand
    ));
    // Exactly one backup, despite the retried download.
    snapshot.assert();
    submit.assert();
    refresh.assert();
    assert_eq!(
        std::fs::read_to_string(exercise_dir.path().join("src/main.py")).unwrap(),
        "print('fresh stub')"
    );
    assert!(
        credentials_path.exists(),
        "a transient 401 recovered by a refresh must not delete credentials"
    );
}

#[test]
fn paste_creates_a_paste_in_one_request() {
    // `mooc paste` stores an ungraded paste and gets its link in one request: no graded
    // submission, no separate share call, no submissions list.
    let mut server = mockito::Server::new();

    let _exercise = mock_exercise_for_submit(&mut server);
    let (_upload, paste, submit) = mock_snapshot_steps_for(
        &mut server,
        SUBMIT_EXERCISE_ID,
        "pastes",
        serde_json::json!({ "paste_url": "http://example.com/shared-submissions/tok123" }),
    );
    let share = server
        .mock("POST", mockito::Matcher::Regex(r"/share$".to_string()))
        .expect(0)
        .create();

    let project = submittable_project();
    let output = run_mooc(
        &server,
        &[
            "paste",
            "--exercise-id",
            SUBMIT_EXERCISE_ID,
            "--submission-path",
            project.path().to_str().unwrap(),
        ],
    )
    .unwrap();

    paste.assert();
    submit.assert();
    share.assert();
    match data_of(output) {
        DataKind::MoocPaste(paste) => {
            assert_eq!(
                paste.paste_url,
                "http://example.com/shared-submissions/tok123"
            );
        }
        other => panic!("expected MoocPaste, got {other:?}"),
    }
}

/// Runs `mooc paste` against a `pastes` endpoint that answers 429 with `message_key`.
fn paste_refused_with(message_key: &str, retry_after: Option<&str>) -> tmc_langs_cli::CliError {
    let mut server = mockito::Server::new();
    let _exercise = mock_exercise_for_submit(&mut server);
    let _upload = mock_snapshot_upload_for(&mut server, SUBMIT_EXERCISE_ID);
    let mut limited = server
        .mock(
            "POST",
            format!("/api/v0/exercise-services/client/exercises/{SUBMIT_EXERCISE_ID}/pastes")
                .as_str(),
        )
        .with_status(429);
    if let Some(retry_after) = retry_after {
        limited = limited.with_header("retry-after", retry_after);
    }
    let _limited = limited
        .with_body(
            serde_json::json!({
                "errors": [],
                "message": "Too many pastes of this exercise.",
                "message_key": message_key,
                "metadata": null,
                "type": "rate_limit",
            })
            .to_string(),
        )
        .create();

    let config_dir = tempfile::tempdir().unwrap();
    let projects_dir = tempfile::tempdir().unwrap();
    write_test_credentials(config_dir.path());
    let project = submittable_project();

    run_mooc_in_expect_error(
        &server,
        &[
            "paste",
            "--exercise-id",
            SUBMIT_EXERCISE_ID,
            "--submission-path",
            project.path().to_str().unwrap(),
        ],
        config_dir.path(),
        projects_dir.path(),
    )
}

#[test]
fn paste_rate_limit_maps_to_paste_rate_limited_kind() {
    let error = paste_refused_with("paste_rate_limited", Some("30"));
    assert_eq!(error_data(&error)["retry_after_secs"], 30);
    assert_error_kind(error, "paste-rate-limited");
}

#[test]
fn paste_limit_maps_to_paste_limit_reached_kind() {
    let error = paste_refused_with("paste_limit_reached", None);
    assert!(error_data(&error)["retry_after_secs"].is_null());
    assert_error_kind(error, "paste-limit-reached");
}

#[test]
fn share_rate_limit_maps_to_share_rate_limited_kind() {
    let error = paste_refused_with("share_rate_limited", Some("60"));
    assert_error_kind(error, "share-rate-limited");
}

/// Runs a `mooc login`-family command in-process, returning the raw result so
/// tests can assert on either the success output or the error `Kind`. Sets a
/// tiny device poll interval so the login poll loop does not sleep the real
/// multi-second interval.
fn run_mooc_auth(
    server: &mockito::Server,
    args: &[&str],
    config_dir: &std::path::Path,
) -> Result<CliOutput, tmc_langs_cli::CliError> {
    let _guard = env_lock();
    // SAFETY: all env access in these tests is serialized by ENV_LOCK.
    unsafe {
        std::env::set_var("TMC_LANGS_MOOC_ROOT_URL", server.url());
        std::env::set_var("TMC_LANGS_CONFIG_DIR", config_dir);
        std::env::set_var("TMC_LANGS_MOOC_DEVICE_POLL_INTERVAL_MS", "5");
    }
    let mut full = vec!["tmc-langs-cli", "mooc", "--client-name", "test"];
    full.extend_from_slice(args);
    let cli = Cli::parse_from(full);
    tmc_langs_cli::run(cli)
}

/// Runs `mooc logged-in` with localhost trusted, so the mock sees the bearer `me` is fetched with.
fn run_mooc_logged_in(
    server: &mockito::Server,
    config_dir: &std::path::Path,
) -> Result<CliOutput, tmc_langs_cli::CliError> {
    let _guard = env_lock();
    // SAFETY: all env access in these tests is serialized by ENV_LOCK.
    unsafe {
        std::env::set_var("TMC_LANGS_MOOC_ROOT_URL", server.url());
        std::env::set_var("TMC_LANGS_CONFIG_DIR", config_dir);
        std::env::set_var("TMC_LANGS_MOOC_TRUST_LOCALHOST", "1");
    }
    let cli = Cli::parse_from([
        "tmc-langs-cli",
        "mooc",
        "--client-name",
        "test",
        "logged-in",
    ]);
    let result = tmc_langs_cli::run(cli);
    // SAFETY: still holding ENV_LOCK.
    unsafe {
        std::env::remove_var("TMC_LANGS_MOOC_TRUST_LOCALHOST");
    }
    result
}

/// Mounts the device-authorization endpoint returning a fixed device/user code.
fn mock_device_authorization(server: &mut mockito::Server) -> mockito::Mock {
    server
        .mock("POST", "/api/v0/main-frontend/oauth/device_authorization")
        .with_body(
            serde_json::json!({
                "device_code": "dev-code",
                "user_code": "WXYZ-1234",
                "verification_uri": "https://courses.mooc.fi/oauth_device",
                "verification_uri_complete":
                    "https://courses.mooc.fi/oauth_device?user_code=WXYZ-1234",
                "expires_in": 900,
                "interval": 1
            })
            .to_string(),
        )
        .expect_at_least(1)
        .create()
}

fn token_endpoint() -> &'static str {
    "/api/v0/main-frontend/oauth/token"
}

#[test]
fn mooc_login_pending_slow_down_then_success() {
    // The poll loop tolerates `authorization_pending` then `slow_down` before
    // the grant is approved, then saves the issued token.
    let mut server = mockito::Server::new();
    let _device = mock_device_authorization(&mut server);
    let _pending = server
        .mock("POST", token_endpoint())
        .with_status(400)
        .with_body(r#"{"error":"authorization_pending"}"#)
        .expect(1)
        .create();
    let _slow_down = server
        .mock("POST", token_endpoint())
        .with_status(400)
        .with_body(r#"{"error":"slow_down"}"#)
        .expect(1)
        .create();
    let _authorized = server
        .mock("POST", token_endpoint())
        .with_body(
            serde_json::json!({
                "access_token": "at",
                "refresh_token": "rt",
                "token_type": "bearer",
                "expires_in": 3600
            })
            .to_string(),
        )
        .expect_at_least(1)
        .create();

    let config_dir = tempfile::tempdir().unwrap();
    let output = run_mooc_auth(&server, &["login"], config_dir.path()).unwrap();
    assert!(matches!(output_data(output).result, OutputResult::LoggedIn));

    let creds_path = config_dir
        .path()
        .join("tmc-test")
        .join(MoocCredentials::credentials_file_name());
    assert!(
        creds_path.exists(),
        "login should save this machine's credentials file"
    );
    let stored: serde_json::Value =
        serde_json::from_str(&std::fs::read_to_string(&creds_path).unwrap()).unwrap();
    assert_eq!(stored["token"]["access_token"], "at");
    assert_eq!(stored["token"]["refresh_token"], "rt");
    assert!(stored.get("obtained_at").is_some());
}

#[test]
fn mooc_login_denied_has_its_own_kind() {
    let mut server = mockito::Server::new();
    let _device = mock_device_authorization(&mut server);
    let _denied = server
        .mock("POST", token_endpoint())
        .with_status(400)
        .with_body(r#"{"error":"access_denied"}"#)
        .expect_at_least(1)
        .create();

    let config_dir = tempfile::tempdir().unwrap();
    let error = run_mooc_auth(&server, &["login"], config_dir.path())
        .expect_err("a denied device login should fail");
    assert_error_kind(error, "device-login-denied");
    assert!(
        !config_dir
            .path()
            .join("tmc-test")
            .join(MoocCredentials::credentials_file_name())
            .exists(),
        "a failed login must not persist credentials"
    );
}

#[test]
fn mooc_login_expired_has_its_own_kind() {
    let mut server = mockito::Server::new();
    let _device = mock_device_authorization(&mut server);
    let _expired = server
        .mock("POST", token_endpoint())
        .with_status(400)
        .with_body(r#"{"error":"expired_token"}"#)
        .expect_at_least(1)
        .create();

    let config_dir = tempfile::tempdir().unwrap();
    let error = run_mooc_auth(&server, &["login"], config_dir.path())
        .expect_err("an expired device code should fail");
    assert_error_kind(error, "device-login-expired");
}

const CURRENT_USER_ID: &str = "4a1f3c1e-8f0e-4c55-9d1b-6f7b1c2d3e4f";

fn mock_current_user(server: &mut mockito::Server, access_token: &str) -> mockito::Mock {
    server
        .mock("GET", "/api/v0/exercise-services/client/me")
        .match_header("authorization", format!("Bearer {access_token}").as_str())
        .with_body(serde_json::json!({ "id": CURRENT_USER_ID }).to_string())
        .create()
}

#[test]
fn mooc_logged_in_reports_the_account_id() {
    let mut server = mockito::Server::new();
    let me = mock_current_user(&mut server, "sentinel-access");
    let config_dir = tempfile::tempdir().unwrap();
    write_credentials_with_refresh_token(config_dir.path());

    let output = run_mooc_logged_in(&server, config_dir.path()).unwrap();
    me.assert();
    let data = output_data(output);
    assert!(matches!(data.result, OutputResult::LoggedIn));
    match data.data {
        Some(DataKind::MoocCurrentUser(user)) => {
            assert_eq!(user.id.to_string(), CURRENT_USER_ID);
        }
        other => panic!("expected the current user, got {other:?}"),
    }
}

/// Offline, or against a host without `me`, the stored credentials still count.
#[test]
fn mooc_logged_in_without_an_answering_host_still_reports_logged_in() {
    let mut server = mockito::Server::new();
    let _me = server
        .mock("GET", "/api/v0/exercise-services/client/me")
        .with_status(503)
        .create();
    let config_dir = tempfile::tempdir().unwrap();
    write_credentials_with_refresh_token(config_dir.path());

    let output = run_mooc_logged_in(&server, config_dir.path()).unwrap();
    let data = output_data(output);
    assert!(matches!(data.result, OutputResult::LoggedIn));
    assert!(data.data.is_none());
}

#[test]
fn mooc_logged_in_with_rejected_credentials_reports_not_logged_in() {
    let mut server = mockito::Server::new();
    let _me = server
        .mock("GET", "/api/v0/exercise-services/client/me")
        .with_status(401)
        .with_body(r#"{"message":"invalid token"}"#)
        .create();
    let config_dir = tempfile::tempdir().unwrap();
    let credentials = write_test_credentials(config_dir.path());

    let output = run_mooc_logged_in(&server, config_dir.path()).unwrap();
    let data = output_data(output);
    assert!(matches!(data.result, OutputResult::NotLoggedIn));
    assert!(data.data.is_none());
    assert!(!credentials.exists(), "rejected credentials were kept");
}

#[test]
fn mooc_logged_in_refreshes_an_expired_token_before_asking_who_it_is() {
    let mut server = mockito::Server::new();
    let refresh = server
        .mock("POST", "/api/v0/main-frontend/oauth/token")
        .with_body(
            serde_json::json!({
                "access_token": "fresh-access", "refresh_token": "fresh-refresh",
                "token_type": "bearer", "expires_in": 3600, "scope": "exercise-services"
            })
            .to_string(),
        )
        .expect(1)
        .create();
    let me = mock_current_user(&mut server, "fresh-access");
    let config_dir = tempfile::tempdir().unwrap();
    write_expired_refreshable_credentials(config_dir.path());

    let output = run_mooc_logged_in(&server, config_dir.path()).unwrap();
    refresh.assert();
    me.assert();
    assert!(matches!(output_data(output).result, OutputResult::LoggedIn));
}

#[test]
fn mooc_logged_in_with_a_transient_refresh_failure_still_reports_logged_in() {
    let mut server = mockito::Server::new();
    let _refresh = server
        .mock("POST", "/api/v0/main-frontend/oauth/token")
        .with_status(503)
        .expect_at_least(1)
        .create();
    let _me = server
        .mock("GET", "/api/v0/exercise-services/client/me")
        .with_status(503)
        .create();
    let config_dir = tempfile::tempdir().unwrap();
    let credentials = write_expired_refreshable_credentials(config_dir.path());

    let output = run_mooc_logged_in(&server, config_dir.path()).unwrap();
    assert!(matches!(output_data(output).result, OutputResult::LoggedIn));
    assert!(
        credentials.exists(),
        "a transient failure removed the login"
    );
}

#[test]
fn mooc_logged_in_with_a_rejected_refresh_token_reports_not_logged_in() {
    let mut server = mockito::Server::new();
    let _refresh = server
        .mock("POST", "/api/v0/main-frontend/oauth/token")
        .with_status(400)
        .with_body(r#"{"error":"invalid_grant"}"#)
        .expect(1)
        .create();
    let config_dir = tempfile::tempdir().unwrap();
    let credentials = write_expired_refreshable_credentials(config_dir.path());

    let output = run_mooc_logged_in(&server, config_dir.path()).unwrap();
    assert!(matches!(
        output_data(output).result,
        OutputResult::NotLoggedIn
    ));
    assert!(!credentials.exists());
}

/// `logged-in` answers a boolean question, so the credential must not ride
/// along in the payload: it would reach the client's heap and its logs, and the
/// refresh token there is the long-lived one.
#[test]
fn mooc_logged_in_never_emits_the_token() {
    let mut server = mockito::Server::new();
    let _me = mock_current_user(&mut server, "sentinel-access");
    let config_dir = tempfile::tempdir().unwrap();
    write_credentials_with_refresh_token(config_dir.path());

    let output = run_mooc_logged_in(&server, config_dir.path()).unwrap();
    let serialized = serde_json::to_string(&output).unwrap();
    assert!(matches!(output_data(output).result, OutputResult::LoggedIn));
    assert!(
        !serialized.contains("sentinel-access") && !serialized.contains("sentinel-refresh"),
        "logged-in output leaked a token: {serialized}"
    );
}

#[test]
fn mooc_logged_in_without_credentials_reports_not_logged_in() {
    let server = mockito::Server::new();
    let config_dir = tempfile::tempdir().unwrap();

    let output = run_mooc_auth(&server, &["logged-in"], config_dir.path()).unwrap();
    let data = output_data(output);
    assert!(matches!(data.result, OutputResult::NotLoggedIn));
    assert!(data.data.is_none());
}

#[test]
fn mooc_logout_removes_credentials() {
    let server = mockito::Server::new();
    let config_dir = tempfile::tempdir().unwrap();
    let creds_path = write_test_credentials(config_dir.path());
    assert!(creds_path.exists());

    let output = run_mooc_auth(&server, &["logout"], config_dir.path()).unwrap();
    assert!(matches!(
        output_data(output).result,
        OutputResult::LoggedOut
    ));
    assert!(
        !creds_path.exists(),
        "logout should delete the credentials file"
    );
}

#[test]
fn mooc_logout_revokes_the_refresh_token_and_still_logs_out_when_that_fails() {
    for revoke_status in [200, 503] {
        let mut server = mockito::Server::new();
        let revoke = server
            .mock("POST", "/api/v0/main-frontend/oauth/revoke")
            .match_body(mockito::Matcher::UrlEncoded(
                "token_type_hint".into(),
                "refresh_token".into(),
            ))
            .with_status(revoke_status)
            .expect(1)
            .create();
        let config_dir = tempfile::tempdir().unwrap();
        let creds_path = write_credentials_with_refresh_token(config_dir.path());

        let output = run_mooc_auth(&server, &["logout"], config_dir.path()).unwrap();
        assert!(matches!(
            output_data(output).result,
            OutputResult::LoggedOut
        ));
        assert!(!creds_path.exists());
        revoke.assert();
    }
}

#[test]
fn mooc_login_drops_a_legacy_tmc_login() {
    let mut server = mockito::Server::new();
    let _device = mock_device_authorization(&mut server);
    let _authorized = server
        .mock("POST", token_endpoint())
        .with_body(
            serde_json::json!({
                "access_token": "at", "refresh_token": "rt",
                "token_type": "bearer", "expires_in": 3600
            })
            .to_string(),
        )
        .create();
    let config_dir = tempfile::tempdir().unwrap();
    let legacy = config_dir.path().join("tmc-test").join("credentials.json");
    std::fs::create_dir_all(legacy.parent().unwrap()).unwrap();
    std::fs::write(
        &legacy,
        r#"{"access_token":"legacy","token_type":"bearer","scope":"public"}"#,
    )
    .unwrap();

    run_mooc_auth(&server, &["login"], config_dir.path()).unwrap();
    assert!(
        !legacy.exists(),
        "the legacy login must not outrank the new one"
    );
}

/// Builds a `.tar.zst` archive from (relative path, contents) pairs.
fn make_tar_zst(files: &[(&str, &[u8])]) -> Vec<u8> {
    let mut tar_buf = Vec::new();
    {
        let mut builder = tar::Builder::new(&mut tar_buf);
        for (path, contents) in files {
            let mut header = tar::Header::new_gnu();
            header.set_size(contents.len() as u64);
            header.set_mode(0o644);
            header.set_cksum();
            builder.append_data(&mut header, path, *contents).unwrap();
        }
        builder.finish().unwrap();
    }
    zstd::encode_all(std::io::Cursor::new(tar_buf), 0).unwrap()
}

#[test]
fn exam_exercises_download_under_the_exam_and_are_checked_against_it() {
    let mut server = mockito::Server::new();
    let exam_id = Uuid::new_v4();
    let exercise_id = Uuid::new_v4();
    let config_dir = tempfile::tempdir().unwrap();
    let projects_root = tempfile::tempdir().unwrap();
    write_test_credentials(config_dir.path());

    let stub_url = format!("{}/files/exam.tar.zst", server.url());
    let _exams = server
        .mock("GET", "/api/v0/exercise-services/client/exams")
        .with_body(
            serde_json::json!([{
                "id": exam_id, "name": "Final exam",
                "started_at": "2026-11-24T10:00:00Z",
                "answerable_until": "2026-11-24T13:00:00Z",
            }])
            .to_string(),
        )
        .create();
    let exam_exercises = server
        .mock(
            "GET",
            format!("/api/v0/exercise-services/client/exams/{exam_id}/exercises").as_str(),
        )
        .with_body(
            serde_json::json!([{
                "slide_id": Uuid::new_v4(), "exercise_id": exercise_id, "course_id": Uuid::nil(),
                "exam_id": exam_id, "exercise_name": "Exam task", "exercise_order_number": 0,
                "tasks": [{
                    "task_id": Uuid::new_v4(), "order_number": 0, "assignment": [],
                    "public_spec": {
                        "type": "editor", "archive_name": "e.tar.zst",
                        "stub_download_url": stub_url,
                        "student_file_paths": ["src/main.py"], "checksum": "exam checksum"
                    },
                    "model_solution_spec": null, "exercise_service_slug": "tmc"
                }],
            }])
            .to_string(),
        )
        .expect(2)
        .create();
    server
        .mock("GET", "/files/exam.tar.zst")
        .with_body(make_tar_zst(&[("src/main.py", b"print('exam')")]))
        .create();

    match data_of(
        run_mooc_in(&server, &["exams"], config_dir.path(), projects_root.path()).unwrap(),
    ) {
        DataKind::MoocExams(exams) => assert_eq!(exams[0].id, exam_id),
        other => panic!("expected MoocExams, got {other:?}"),
    }

    let output = run_mooc_in(
        &server,
        &[
            "download-or-update-course-exercises",
            "--exam-id",
            &exam_id.to_string(),
            "--exercise-id",
            &exercise_id.to_string(),
        ],
        config_dir.path(),
        projects_root.path(),
    )
    .unwrap();
    match data_of(output) {
        DataKind::MoocExerciseDownload(result) => {
            assert_eq!(result.downloaded.len(), 1, "{result:?}");
        }
        other => panic!("expected MoocExerciseDownload, got {other:?}"),
    }

    let output = run_mooc_in(
        &server,
        &["check-exercise-updates"],
        config_dir.path(),
        projects_root.path(),
    )
    .unwrap();
    let output = serde_json::to_value(output_data(output)).unwrap();
    assert_eq!(
        output["data"]["output-data"]["updated"],
        serde_json::json!([])
    );
    assert_eq!(
        output["data"]["output-data"]["removed"],
        serde_json::json!([])
    );
    exam_exercises.assert();
}

#[test]
fn wait_for_grading_stops_at_a_hidden_exam_grading() {
    let mut server = mockito::Server::new();
    let submission_id = "55555555-5555-5555-5555-555555555555";
    let _hidden = server
        .mock("GET", grading_path(submission_id).as_str())
        .with_body(r#""GradingHidden""#)
        .expect(1)
        .create();

    let output = run_mooc(
        &server,
        &["wait-for-grading", "--submission-id", submission_id],
    )
    .unwrap();
    assert_eq!(submission_status_json(output)["status"], "grading-hidden");
}

fn error_data(error: &tmc_langs_cli::CliError) -> serde_json::Value {
    match &*error.output {
        CliOutput::OutputData(data) => {
            serde_json::to_value(&data.data).unwrap()["output-data"].clone()
        }
        other => panic!("expected OutputData, got {other:?}"),
    }
}

#[test]
fn a_refusal_carries_the_request_id_and_retry_after() {
    let mut server = mockito::Server::new();
    let _limited = server
        .mock("GET", "/api/v0/exercise-services/client/courses")
        .with_status(429)
        .with_header("request-id", "7f1c0a2e-0000-4000-8000-000000000001")
        .with_header("retry-after", "42")
        .with_body(r#"{"message_key":"rate_limited","message":"slow down"}"#)
        .create();
    let config_dir = tempfile::tempdir().unwrap();
    let projects_dir = tempfile::tempdir().unwrap();
    write_test_credentials(config_dir.path());

    let error = run_mooc_in_expect_error(
        &server,
        &["courses"],
        config_dir.path(),
        projects_dir.path(),
    );
    let data = error_data(&error);
    assert_eq!(data["kind"], "rate-limited");
    assert_eq!(data["request_id"], "7f1c0a2e-0000-4000-8000-000000000001");
    assert_eq!(data["retry_after_secs"], 42);
}

#[test]
fn a_get_is_retried_once_after_a_gateway_error() {
    let mut server = mockito::Server::new();
    let _failing = server
        .mock("GET", "/api/v0/exercise-services/client/courses")
        .with_status(502)
        .expect(1)
        .create();
    let _working = server
        .mock("GET", "/api/v0/exercise-services/client/courses")
        .with_body("[]")
        .expect(1)
        .create();
    let config_dir = tempfile::tempdir().unwrap();
    let projects_dir = tempfile::tempdir().unwrap();
    write_test_credentials(config_dir.path());

    let output = run_mooc_in(
        &server,
        &["courses"],
        config_dir.path(),
        projects_dir.path(),
    );
    assert!(matches!(data_of(output.unwrap()), DataKind::MoocCourses(_)));
}

#[test]
fn a_4xx_without_a_key_is_an_invalid_request_and_a_bad_body_unexpected() {
    let mut server = mockito::Server::new();
    let _bad = server
        .mock("GET", "/api/v0/exercise-services/client/courses")
        .with_status(400)
        .create();
    let _portal = server
        .mock("GET", "/api/v0/exercise-services/client/exams")
        .with_body("<html>log in to the wifi</html>")
        .create();
    let config_dir = tempfile::tempdir().unwrap();
    let projects_dir = tempfile::tempdir().unwrap();
    write_test_credentials(config_dir.path());

    let error = run_mooc_in_expect_error(
        &server,
        &["courses"],
        config_dir.path(),
        projects_dir.path(),
    );
    assert_error_kind(error, "invalid-request");
    let error =
        run_mooc_in_expect_error(&server, &["exams"], config_dir.path(), projects_dir.path());
    assert_error_kind(error, "unexpected-response");
}

#[test]
fn a_login_service_refusing_the_client_is_not_a_logout() {
    let mut server = mockito::Server::new();
    let _refused = server
        .mock("POST", "/api/v0/main-frontend/oauth/device_authorization")
        .with_status(401)
        .with_body(r#"{"error":"invalid_client"}"#)
        .create();
    let config_dir = tempfile::tempdir().unwrap();
    let error = run_mooc_auth(&server, &["login"], config_dir.path()).unwrap_err();
    assert_error_kind(error, "login-client-rejected");
}

#[test]
fn wait_for_grading_stops_at_a_definitive_refusal() {
    let mut server = mockito::Server::new();
    let submission_id = "66666666-6666-6666-6666-666666666666";
    let _gone = server
        .mock("GET", grading_path(submission_id).as_str())
        .with_status(404)
        .expect(1)
        .create();
    let config_dir = tempfile::tempdir().unwrap();
    let projects_dir = tempfile::tempdir().unwrap();
    write_test_credentials(config_dir.path());

    let error = run_mooc_in_expect_error(
        &server,
        &["wait-for-grading", "--submission-id", submission_id],
        config_dir.path(),
        projects_dir.path(),
    );
    assert_error_kind(error, "not-found");
}

#[test]
fn requests_name_the_frontend_and_its_version() {
    let mut server = mockito::Server::new();
    let courses = server
        .mock("GET", "/api/v0/exercise-services/client/courses")
        .match_header(
            "user-agent",
            mockito::Matcher::Regex(r"^test/4\.0\.0 tmc-langs/\S+$".to_string()),
        )
        .with_body("[]")
        .create();
    let config_dir = tempfile::tempdir().unwrap();
    let projects_dir = tempfile::tempdir().unwrap();
    write_test_credentials(config_dir.path());

    run_mooc_in(
        &server,
        &["--client-version", "4.0.0", "courses"],
        config_dir.path(),
        projects_dir.path(),
    )
    .unwrap();
    courses.assert();
}
