#![deny(clippy::print_stdout, clippy::print_stderr, clippy::unwrap_used)]

//! CLI client for TMC.

pub mod app;
pub mod error;
pub mod output;

use self::{
    error::{InvalidTokenError, SandboxTestError, TmcLoginNotAcceptedError},
    output::{CliOutput, DataKind, Kind, OutputData, OutputResult, Status},
};
use crate::app::{Cli, Locale};
use anyhow::{Context, Result};
use app::{Command, Mooc, MoocCommand, Settings, SettingsCommand, TestMyCode, TestMyCodeCommand};
use base64::Engine;
use clap::{CommandFactory, error::ErrorKind};
use serde::Serialize;
use serde_json::Value;
use std::{
    collections::HashMap,
    env,
    io::{self, Cursor, Read},
    path::{Path, PathBuf},
    thread,
    time::{Duration, Instant},
};
use tmc_langs::{
    CombinedMoocCourseData, CommandError, Compression, DownloadOrUpdateTmcCourseExercisesResult,
    LangsError, Language, StyleValidationResult, TmcConfig, TmcDownloadResult, TmcProjectYml,
    file_util::{self, Lock, LockOptions},
    mooc::{self, MoocClient, MoocClientError},
    progress_reporter,
    tmc::{TestMyCodeClient, TestMyCodeClientError, request::FeedbackAnswer},
};
use tmc_langs_util::deserialize;
use url::Url;
use uuid::Uuid;

pub enum ParsingResult {
    Ok(Cli),
    Help(clap::Error),
    Version(clap::Error),
    Err(CliOutput),
}

pub fn map_parsing_result(result: Result<Cli, clap::Error>) -> ParsingResult {
    match result {
        Ok(cli) => ParsingResult::Ok(cli),
        Err(e) if e.kind() == clap::error::ErrorKind::DisplayHelp => ParsingResult::Help(e),
        Err(e) if e.kind() == clap::error::ErrorKind::DisplayVersion => ParsingResult::Version(e),
        Err(e) => {
            // CLI was called incorrectly
            let e = anyhow::Error::from(e).context("Failed to parse arguments");
            let causes: Vec<String> = e.chain().map(|e| format!("Caused by: {e}")).collect();
            let output = CliOutput::OutputData(Box::new(OutputData {
                status: Status::Finished,
                message: format!("{e:?}"), // debug formatting to print backtrace from anyhow
                result: OutputResult::Error,
                data: Some(DataKind::Error {
                    kind: Kind::Generic,
                    trace: causes,
                    http_status: None,
                    request_id: None,
                    retry_after_secs: None,
                    limit_bytes: None,
                    actual_bytes: None,
                    path: None,
                }),
            }));
            ParsingResult::Err(output)
        }
    }
}

#[derive(Debug)]
pub struct CliError {
    pub output: Box<CliOutput>,
    pub sandbox_path: Option<PathBuf>,
}

pub fn run(cli: Cli) -> Result<CliOutput, CliError> {
    match run_app(cli) {
        Ok(output) => Ok(output),
        Err(e) => {
            // error handling
            let causes: Vec<String> = e.chain().map(|e| format!("Caused by: {e}")).collect();
            let message = error_message_special_casing(&e);
            let kind = solve_error_kind(&e);
            let http_status = find_http_status(&e);
            let mooc_error = e.chain().find_map(as_mooc_client_error);
            let request_id = mooc_error.and_then(|err| err.request_id().map(str::to_string));
            let retry_after_secs = mooc_error.and_then(MoocClientError::retry_after_secs);
            let path = find_file_error_path(&e);
            let (limit_bytes, actual_bytes) = find_submission_size_limit(&e).unzip();
            let sandbox_path = check_sandbox_err(&e);
            let output = CliOutput::OutputData(Box::new(OutputData {
                status: Status::Finished,
                message,
                result: OutputResult::Error,
                data: Some(DataKind::Error {
                    kind,
                    trace: causes,
                    http_status,
                    request_id,
                    retry_after_secs,
                    path,
                    limit_bytes,
                    actual_bytes,
                }),
            }));
            Err(CliError {
                output: Box::new(output),
                sandbox_path,
            })
        }
    }
}

/// Downcasts one link of an error chain to `E`, looking through a `Box<E>`.
///
/// Both backend client crates alias their `Result` with a boxed error, and
/// `Box<E>`'s `Error::source` forwards past `E` itself, so `E` only ever reaches
/// the chain as `Box<E>` and a plain `downcast_ref::<E>()` silently never
/// matches.
fn downcast_through_box<'a, E: std::error::Error + 'static>(
    cause: &'a (dyn std::error::Error + 'static),
) -> Option<&'a E> {
    cause
        .downcast_ref::<E>()
        .or_else(|| cause.downcast_ref::<Box<E>>().map(Box::as_ref))
}

fn tmc_error_in<'a>(
    cause: &'a (dyn std::error::Error + 'static),
) -> Option<&'a tmc_langs::TmcError> {
    cause
        .downcast_ref::<tmc_langs::TmcError>()
        .or_else(|| {
            cause
                .downcast_ref::<LangsError>()
                .and_then(LangsError::tmc_error)
        })
        .or_else(|| {
            downcast_through_box::<TestMyCodeClientError>(cause)
                .and_then(TestMyCodeClientError::tmc_error)
        })
}

/// The limit and the size of a submission rejected for being too large, in bytes.
fn find_submission_size_limit(e: &anyhow::Error) -> Option<(u64, u64)> {
    e.chain().find_map(|cause| match tmc_error_in(cause) {
        Some(tmc_langs::TmcError::ArchiveSizeLimitExceeded {
            limit,
            actual_bytes,
        }) => Some((u64::from(*limit) * 1000 * 1000, *actual_bytes)),
        _ => None,
    })
}

/// Goes through the error chain and checks for special error types that should be indicated by the Kind.
fn solve_error_kind(e: &anyhow::Error) -> Kind {
    for cause in e.chain() {
        // check for invalid token
        if cause.downcast_ref::<InvalidTokenError>().is_some() {
            return Kind::InvalidToken;
        }
        if cause.downcast_ref::<TmcLoginNotAcceptedError>().is_some() {
            return Kind::TmcLoginNotAccepted;
        }

        // check for tmc client errors
        match downcast_through_box::<TestMyCodeClientError>(cause) {
            Some(TestMyCodeClientError::HttpError {
                url,
                status,
                error,
                obsolete_client,
            }) => {
                if *obsolete_client {
                    return Kind::ObsoleteClient;
                }
                if status.as_u16() == 403 {
                    return Kind::Forbidden;
                }
                if status.as_u16() == 401 {
                    return Kind::NotLoggedIn;
                }
                if status.as_u16() == 503 && error.contains(TMC_INTROSPECTION_UNAVAILABLE_TEXT) {
                    return Kind::TmcLoginUnconfirmed;
                }
                if let Some(kind) = http_status_kind(status.as_u16(), url) {
                    return kind;
                }
            }
            Some(TestMyCodeClientError::NotAuthenticated) => {
                return Kind::NotLoggedIn;
            }
            Some(TestMyCodeClientError::ConnectionError(_, _, error)) => {
                return connection_failure_kind(mooc::ConnectionFailure::of(error));
            }
            _ => {}
        }

        if let Some(kind) = as_mooc_client_error(cause).and_then(mooc_error_kind) {
            return kind;
        }
        if let Some(kind) = local_error_kind(cause) {
            return kind;
        }
    }

    Kind::Generic
}

/// The start of what tmc.mooc.fi answers with a 503 when courses.mooc.fi cannot vouch for the
/// login (`Api::V8::BaseController`'s `CoursesMoocFiTokenIntrospector::Unavailable` rescue).
/// tmc-server sends no error key for it, so its wording is matched; keep the two in step.
const TMC_INTROSPECTION_UNAVAILABLE_TEXT: &str = "courses.mooc.fi could not verify your login";

fn connection_failure_kind(failure: mooc::ConnectionFailure) -> Kind {
    match failure {
        mooc::ConnectionFailure::Timeout => Kind::ConnectionTimeout,
        mooc::ConnectionFailure::Certificate => Kind::CertificateError,
        mooc::ConnectionFailure::Proxy => Kind::ProxyError,
        mooc::ConnectionFailure::Unreachable => Kind::ConnectionError,
    }
}

/// The kind of a failure on this computer rather than at a server.
fn local_error_kind(cause: &(dyn std::error::Error + 'static)) -> Option<Kind> {
    let command_error_kind = |err: &CommandError| match err {
        CommandError::NotFound { .. } => Some(Kind::ToolchainMissing),
        CommandError::ExecutableBlocked { .. } => Some(Kind::ExecutableBlocked),
        _ => None,
    };
    if let Some(kind) = cause
        .downcast_ref::<CommandError>()
        .and_then(command_error_kind)
    {
        return Some(kind);
    }
    if let Some(err) = tmc_error_in(cause) {
        match err {
            tmc_langs::TmcError::ArchiveSizeLimitExceeded { .. } => {
                return Some(Kind::SubmissionTooLarge);
            }
            tmc_langs::TmcError::ArchiveExtractionLimitExceeded { .. } => {
                return Some(Kind::ArchiveTooLarge);
            }
            tmc_langs::TmcError::Command(err) => {
                if let Some(kind) = command_error_kind(err) {
                    return Some(kind);
                }
            }
            _ => {}
        }
    }
    if let Some(err) = cause.downcast_ref::<LangsError>() {
        match err {
            LangsError::DeserializeCredentials(..)
            | LangsError::DeserializeJson(..)
            | LangsError::DeserializeYaml(..)
            | LangsError::TomlDeserialize(..) => return Some(Kind::LocalConfigCorrupt),
            LangsError::ProjectsDirUnreachable(_) => return Some(Kind::ProjectsDirUnreachable),
            LangsError::RestoreConflict(_) => return Some(Kind::ProjectsRestoreConflict),
            LangsError::DirEntriesSplit { .. } => return Some(Kind::ProjectsSplit),
            LangsError::MovingProjectsDirToItself => return Some(Kind::ProjectsDirMoveToItself),
            LangsError::MovingProjectsDirIntoItself => {
                return Some(Kind::ProjectsDirMoveIntoItself);
            }
            _ => {}
        }
    }
    cause.downcast_ref::<io::Error>().and_then(io_error_kind)
}

/// The kind of a file-system failure the user can act on; `None` for the rest.
fn io_error_kind(err: &io::Error) -> Option<Kind> {
    // Windows codes: sharing and lock violations, filename too long, disk full.
    #[cfg(windows)]
    match err.raw_os_error() {
        Some(32 | 33) => return Some(Kind::FileInUse),
        Some(206) => return Some(Kind::PathTooLong),
        Some(112) => return Some(Kind::DiskFull),
        _ => {}
    }
    match err.kind() {
        io::ErrorKind::PermissionDenied => Some(Kind::PermissionDenied),
        io::ErrorKind::StorageFull
        | io::ErrorKind::QuotaExceeded
        | io::ErrorKind::ReadOnlyFilesystem => Some(Kind::DiskFull),
        // Only ENAMETOOLONG elsewhere; Windows also reports reserved characters with this kind.
        io::ErrorKind::InvalidFilename if cfg!(not(windows)) => Some(Kind::PathTooLong),
        _ => None,
    }
}

/// The path of the first file-system error in the chain.
fn find_file_error_path(e: &anyhow::Error) -> Option<PathBuf> {
    e.chain().find_map(|cause| {
        if let Some(
            LangsError::ProjectsDirUnreachable(path)
            | LangsError::RestoreConflict(path)
            | LangsError::DirEntriesSplit { to: path, .. },
        ) = cause.downcast_ref::<LangsError>()
        {
            return Some(path.clone());
        }
        let file_error = cause
            .downcast_ref::<tmc_langs::FileError>()
            .or_else(|| match cause.downcast_ref::<LangsError>() {
                Some(LangsError::FileError(err)) => Some(err),
                _ => None,
            })?;
        file_error.path().map(Path::to_path_buf)
    })
}

/// The `MoocClientError` one link of an error chain carries, however it is wrapped.
fn as_mooc_client_error<'a>(
    cause: &'a (dyn std::error::Error + 'static),
) -> Option<&'a MoocClientError> {
    if let Some(mooc_err) = downcast_through_box::<MoocClientError>(cause) {
        return Some(mooc_err);
    }
    // `LangsError::MoocClient` is `#[error(transparent)]`, so its `source()` skips
    // the `MoocClientError` and the downcast above misses it.
    if let Some(LangsError::MoocClient(mooc_err)) = cause.downcast_ref::<LangsError>() {
        return Some(mooc_err);
    }
    // `MoocAuth::call` surfaces failures as `MoocAuthFailure`; unwrap it explicitly
    // rather than depend on how its `#[source]` shapes the chain.
    match cause.downcast_ref::<tmc_langs::MoocAuthFailure>() {
        Some(
            tmc_langs::MoocAuthFailure::Permanent(mooc_err)
            | tmc_langs::MoocAuthFailure::Other(mooc_err),
        ) => Some(mooc_err),
        None => None,
    }
}

/// The HTTP status a backend answered with, for an error that is one.
fn find_http_status(e: &anyhow::Error) -> Option<u16> {
    e.chain().find_map(|cause| {
        if let Some(TestMyCodeClientError::HttpError { status, .. }) =
            downcast_through_box::<TestMyCodeClientError>(cause)
        {
            return Some(status.as_u16());
        }
        match as_mooc_client_error(cause) {
            Some(MoocClientError::HttpError { status, .. }) => Some(status.as_u16()),
            Some(MoocClientError::FileNotFound { .. }) => Some(404),
            _ => None,
        }
    })
}

/// The kind of a status no more specific rule claimed, for a request to `url`.
fn http_status_kind(status: u16, url: &Url) -> Option<Kind> {
    match status {
        404 if names_one_exercise(url) => Some(Kind::ExerciseNotFound),
        404 => Some(Kind::NotFound),
        400 | 405 | 409 | 410 | 411 | 413 | 414 | 415 | 422 => Some(Kind::InvalidRequest),
        500..=599 => Some(Kind::ServerError),
        _ => None,
    }
}

/// Whether `url` addresses a single exercise by id on either backend: courses.mooc.fi's
/// `…/client/exercises/{id}…`, tmc.mooc.fi's `/api/v8/core/exercises/{id}…` and
/// `/api/v8/exercises/{id}…`. Excludes tmc's by-name `courses/{id}/exercises/{name}` paths,
/// where a 404 may be the course's.
fn names_one_exercise(url: &Url) -> bool {
    let Some(segments) = url.path_segments() else {
        return false;
    };
    segments.collect::<Vec<_>>().windows(3).any(|window| {
        matches!(window[0], "client" | "core" | "v8")
            && window[1] == "exercises"
            && !matches!(window[2], "" | "details")
    })
}

/// Maps a [`MoocClientError`] to the CLI error [`Kind`] it should surface, if any.
/// Shared by every way the error can reach the chain: bare, boxed, or wrapped in
/// `LangsError::MoocClient` or `MoocAuthFailure`.
fn mooc_error_kind(err: &MoocClientError) -> Option<Kind> {
    match err {
        MoocClientError::HttpError {
            url,
            status,
            obsolete_client,
            message_key,
            ..
        } => {
            // `message_key` is the backend's stable error identifier; prefer it over the status.
            let key_kind = match message_key.as_deref() {
                Some("obsolete_client") => Some(Kind::ObsoleteClient),
                Some(mooc::NOT_ENROLLED_MESSAGE_KEY) => Some(Kind::NotEnrolled),
                Some(mooc::DEADLINE_PASSED_MESSAGE_KEY) => Some(Kind::DeadlinePassed),
                Some(mooc::OUT_OF_TRIES_MESSAGE_KEY) => Some(Kind::OutOfTries),
                Some(mooc::CHAPTER_NOT_OPEN_YET_MESSAGE_KEY) => Some(Kind::ChapterNotOpenYet),
                Some(mooc::CHAPTER_NOT_UNLOCKED_YET_MESSAGE_KEY) => {
                    Some(Kind::ChapterNotUnlockedYet)
                }
                Some(mooc::CHAPTER_COMPLETED_AND_LOCKED_MESSAGE_KEY) => {
                    Some(Kind::ChapterCompletedAndLocked)
                }
                Some(mooc::EXERCISE_LOCKED_MESSAGE_KEY) => Some(Kind::ExerciseLocked),
                Some(mooc::UPLOAD_EXPIRED_MESSAGE_KEY) => Some(Kind::UploadExpired),
                Some(mooc::UNKNOWN_UPLOAD_MESSAGE_KEY) => Some(Kind::UnknownUpload),
                Some(mooc::RATE_LIMITED_MESSAGE_KEY) => Some(Kind::RateLimited),
                Some(mooc::PASTE_LIMIT_REACHED_MESSAGE_KEY) => Some(Kind::PasteLimitReached),
                Some(mooc::PASTE_RATE_LIMITED_MESSAGE_KEY) => Some(Kind::PasteRateLimited),
                Some(mooc::SHARE_RATE_LIMITED_MESSAGE_KEY) => Some(Kind::ShareRateLimited),
                Some(mooc::INSUFFICIENT_SCOPE_MESSAGE_KEY) => Some(Kind::InsufficientScope),
                Some(mooc::NO_ACCESS_MESSAGE_KEY) => Some(Kind::Forbidden),
                Some(mooc::ANSWER_PROOF_STALE_MESSAGE_KEY) => Some(Kind::AnswerProofStale),
                Some(mooc::ANSWER_PROOF_MISSING_MESSAGE_KEY) => Some(Kind::AnswerProofMissing),
                Some(mooc::ANSWER_PROOF_INVALID_MESSAGE_KEY) => Some(Kind::AnswerProofInvalid),
                Some(mooc::UPLOAD_AWAITS_ANSWER_PROOF_MESSAGE_KEY) => {
                    Some(Kind::UploadAwaitsAnswerProof)
                }
                // `duplicate_upload` is left unmapped: only a buggy client triggers it.
                _ => None,
            };
            let is_login_service = url.path().contains("/oauth/");
            if *obsolete_client {
                Some(Kind::ObsoleteClient)
            } else if key_kind.is_some() {
                key_kind
            } else if is_login_service && matches!(status.as_u16(), 400 | 401) {
                Some(Kind::LoginClientRejected)
            } else if status.as_u16() == 429 {
                Some(Kind::RateLimited)
            } else if status.as_u16() == 403 {
                Some(Kind::Forbidden)
            } else if status.as_u16() == 401 {
                Some(Kind::NotLoggedIn)
            } else {
                http_status_kind(status.as_u16(), url)
            }
        }
        MoocClientError::NotAuthenticated { .. } => Some(Kind::NotLoggedIn),
        MoocClientError::DeserializingResponse { .. }
        | MoocClientError::InvalidAnswerChallenge { .. } => Some(Kind::UnexpectedResponse),
        MoocClientError::AnswerProofOutOfTime { .. } => Some(Kind::AnswerProofOutOfTime),
        MoocClientError::NoDownloadableExerciseTask { .. }
        | MoocClientError::NoSubmittableExerciseTask { .. }
        | MoocClientError::SeveralEditorTasks { .. } => Some(Kind::UnsupportedExercise),
        MoocClientError::FileNotFound { .. } => Some(Kind::NotFound),
        MoocClientError::DeviceAccessDenied => Some(Kind::DeviceLoginDenied),
        MoocClientError::DeviceCodeExpired => Some(Kind::DeviceLoginExpired),
        // Stored credentials are gone; the user must log in again.
        MoocClientError::RefreshTokenRejected { .. } => Some(Kind::NotLoggedIn),
        MoocClientError::ConnectionError(_, _, error) => {
            Some(connection_failure_kind(mooc::ConnectionFailure::of(error)))
        }
        _ => None,
    }
}

/// Goes through the error chain and returns the specialized error message, if any.
fn error_message_special_casing(e: &anyhow::Error) -> String {
    for cause in e.chain() {
        // command not found errors are special cased to notify the user that they may need to install additional software
        if let Some(cnf) = cause.downcast_ref::<CommandError>() {
            return cnf.to_string();
        }
    }
    e.to_string()
}

/// Goes through the error chain and returns the error output file path if a sandbox test error is found
fn check_sandbox_err(e: &anyhow::Error) -> Option<PathBuf> {
    for cause in e.chain() {
        if let Some(SandboxTestError {
            path: Some(path), ..
        }) = cause.downcast_ref::<SandboxTestError>()
        {
            return Some(path.clone());
        }
    }
    None
}

fn run_app(cli: Cli) -> Result<CliOutput> {
    let output = match cli.command {
        Command::Checkstyle {
            exercise_path,
            locale: Locale(locale),
            output_path,
        } => {
            let mut lock = Lock::dir(&exercise_path, LockOptions::Read)?;
            let _guard = lock.lock()?;

            let check_result =
                run_checkstyle_write_results(&exercise_path, output_path.as_deref(), locale)?;
            CliOutput::finished_with_data("ran checkstyle", DataKind::Validation(check_result))
        }

        Command::Clean { exercise_path } => {
            let mut lock = Lock::dir(&exercise_path, LockOptions::Write)?;
            let _guard = lock.lock()?;

            tmc_langs::clean(&exercise_path)?;
            CliOutput::finished(format!("cleaned exercise at {}", exercise_path.display()))
        }

        Command::CompressProject {
            exercise_path,
            output_path,
            compression,
            deterministic,
            naive,
        } => {
            let mut lock = Lock::dir(&exercise_path, LockOptions::Read)?;
            let _guard = lock.lock()?;

            let hash = tmc_langs::compress_project_to_with_hash(
                &exercise_path,
                &output_path,
                compression,
                deterministic,
                naive,
            )?;
            CliOutput::finished_with_data(
                format!(
                    "compressed project from {} to {}",
                    exercise_path.display(),
                    output_path.display()
                ),
                DataKind::CompressedProjectHash(hash),
            )
        }

        Command::SubmissionSize { exercise_path } => {
            let mut lock = Lock::dir(&exercise_path, LockOptions::Read)?;
            let _guard = lock.lock()?;

            let size = tmc_langs::submission_size(&exercise_path)?;
            CliOutput::finished_with_data(
                format!("measured submission at {}", exercise_path.display()),
                DataKind::SubmissionSize(size),
            )
        }

        Command::Tmc(tmc) => run_tmc(tmc)?,

        Command::Mooc(mooc) => run_mooc(mooc)?,

        Command::ExtractProject {
            archive_path,
            output_path,
            compression,
            naive,
        } => {
            let mut archive_lock = Lock::file(&archive_path, LockOptions::Read)?;
            let mut archive_guard = archive_lock.lock()?;

            let mut data = vec![];
            archive_guard.get_file_mut().read_to_end(&mut data)?;

            let mut output_lock = Lock::dir(&output_path, LockOptions::WriteCreate)?;
            let _output_guard = output_lock.lock()?;

            tmc_langs::extract_project(Cursor::new(data), &output_path, compression, true, naive)?;

            CliOutput::finished(format!(
                "extracted project from {} to {}",
                archive_path.display(),
                output_path.display()
            ))
        }

        Command::FastAvailablePoints { exercise_path } => {
            let mut lock = Lock::dir(&exercise_path, LockOptions::Read)?;
            let _guard = lock.lock()?;

            let points = tmc_langs::get_available_points(&exercise_path)?;
            CliOutput::finished_with_data(
                format!("found {} available points", points.len()),
                DataKind::AvailablePoints(points),
            )
        }

        Command::FindExercises {
            search_path,
            output_path,
        } => {
            let mut lock = Lock::dir(&search_path, LockOptions::Read)?;
            let _guard = lock.lock()?;

            let exercises =
                tmc_langs::find_exercise_directories(&search_path).with_context(|| {
                    format!(
                        "Failed to find exercise directories in {}",
                        search_path.display(),
                    )
                })?;
            if let Some(output_path) = output_path {
                write_result_to_file_as_json(&exercises, &output_path, cli.pretty, None)?;
            }
            CliOutput::finished_with_data(
                format!("found exercises at {}", search_path.display()),
                DataKind::Exercises(exercises),
            )
        }

        Command::GetExercisePackagingConfiguration {
            exercise_path,
            output_path,
        } => {
            let mut lock = Lock::dir(&exercise_path, LockOptions::Read)?;
            let _guard = lock.lock()?;

            let config = tmc_langs::get_exercise_packaging_configuration(&exercise_path)
                .with_context(|| {
                    format!(
                        "Failed to get exercise packaging configuration for exercise at {}",
                        exercise_path.display(),
                    )
                })?;
            if let Some(output_path) = output_path {
                write_result_to_file_as_json(&config, &output_path, cli.pretty, None)?;
            }
            CliOutput::finished_with_data(
                format!(
                    "created exercise packaging config from {}",
                    exercise_path.display(),
                ),
                DataKind::ExercisePackagingConfiguration(config),
            )
        }

        Command::ListLocalExercises { client_name } => {
            let local_exercises = tmc_langs::list_local_exercises(&client_name)?;

            CliOutput::finished_with_data(
                "listed local exercises",
                DataKind::LocalExercises(local_exercises),
            )
        }

        Command::ListLocalTmcCourseExercises {
            client_name,
            course_slug,
        } => {
            let local_exercises =
                tmc_langs::list_local_tmc_course_exercises(&client_name, &course_slug)?;

            CliOutput::finished_with_data(
                format!("listed local exercises for {course_slug}"),
                DataKind::LocalTmcExercises(local_exercises),
            )
        }

        Command::PrepareSolution {
            exercise_path,
            output_path,
        } => {
            let mut lock = Lock::dir(&exercise_path, LockOptions::Read)?;
            let _guard = lock.lock()?;

            tmc_langs::prepare_solution(&exercise_path, &output_path).with_context(|| {
                format!(
                    "Failed to prepare solutions for exercise at {}",
                    exercise_path.display(),
                )
            })?;
            CliOutput::finished(format!(
                "prepared solutions for {} at {}",
                exercise_path.display(),
                output_path.display()
            ))
        }

        Command::PrepareStub {
            exercise_path,
            output_path,
        } => {
            let mut lock = Lock::dir(&exercise_path, LockOptions::Read)?;
            let _guard = lock.lock()?;

            tmc_langs::prepare_stub(&exercise_path, &output_path).with_context(|| {
                format!(
                    "Failed to prepare stubs for exercise at {}",
                    exercise_path.display(),
                )
            })?;
            CliOutput::finished(format!(
                "prepared stubs for {} at {}",
                exercise_path.display(),
                output_path.display()
            ))
        }

        Command::PrepareSubmission {
            clone_path,
            output_format,
            output_path,
            stub_archive_path,
            stub_compression,
            submission_path,
            submission_compression,
            extract_submission_naively,
            tmc_param,
            no_archive_prefix,
        } => {
            let mut clone_lock = Lock::dir(&clone_path, file_util::LockOptions::Read)?;
            let _clone_guard = clone_lock.lock()?;

            // will contain for each key all the values with that key in a list
            let mut tmc_params_grouped = HashMap::new();
            for value in &tmc_param {
                let params: Vec<_> = value.split('=').collect();
                if params.len() != 2 {
                    app::Cli::command()
                        .error(
                            ErrorKind::ValueValidation,
                            "tmc-param values should contain a single '=' as a delimiter.",
                        )
                        .exit();
                }
                let key = params[0];
                let value = params[1];
                let entry = tmc_params_grouped.entry(key).or_insert_with(Vec::new);
                entry.push(value);
            }
            let mut tmc_params = tmc_langs::TmcParams::new();
            for (key, values) in tmc_params_grouped {
                if values.len() == 1 {
                    // 1-length lists are inserted as a string
                    tmc_params
                        .insert_string(key, values[0])
                        .context("invalid tmc-param key-value pair")?;
                } else {
                    tmc_params
                        .insert_array(key, values)
                        .context("invalid tmc-param key-value pair")?;
                }
            }

            let sandbox = tmc_langs::prepare_submission(
                tmc_langs::PrepareSubmission {
                    archive: &submission_path,
                    compression: submission_compression,
                    extract_naively: extract_submission_naively,
                },
                &output_path,
                no_archive_prefix,
                tmc_params,
                &clone_path,
                stub_archive_path.as_deref().map(|p| (p, stub_compression)),
                output_format,
            )?;
            CliOutput::finished_with_data(
                format!(
                    "prepared submission for {} at {}",
                    submission_path.display(),
                    output_path.display()
                ),
                DataKind::SubmissionSandbox(sandbox),
            )
        }

        Command::PrepareExerciseRepository { repository_path } => {
            let mut lock = Lock::dir(&repository_path, LockOptions::Write)?;
            let _guard = lock.lock()?;

            let exercises =
                tmc_langs::prepare_exercise_repository(&repository_path).with_context(|| {
                    format!(
                        "Failed to prepare the exercise repository at {}",
                        repository_path.display()
                    )
                })?;
            CliOutput::finished_with_data(
                format!("prepared {} exercises", exercises.len()),
                DataKind::RepositoryExercises(exercises),
            )
        }

        Command::RefreshCourse {
            cache_path,
            cache_root,
            course_name,
            git_branch,
            source_url,
        } => {
            let refresh_result = tmc_langs::refresh_course(
                course_name.clone(),
                cache_path,
                source_url,
                git_branch,
                cache_root,
            )
            .with_context(|| format!("Failed to refresh course {course_name}"))?;
            CliOutput::finished_with_data(
                format!("refreshed course {course_name}"),
                DataKind::RefreshResult(refresh_result),
            )
        }

        Command::RunTests {
            checkstyle_output_path,
            exercise_path,
            locale,
            output_path,
            wait_for_secret,
        } => {
            let mut lock = Lock::dir(&exercise_path, LockOptions::Read)?;
            let _guard = lock.lock()?;

            let secret = if wait_for_secret {
                let mut s = String::new();
                io::stdin().read_line(&mut s)?;
                Some(s.trim().to_string())
            } else {
                None
            };

            let test_result = tmc_langs::run_tests(&exercise_path).with_context(|| {
                format!(
                    "Failed to run tests for exercise at {}",
                    exercise_path.display()
                )
            });

            let test_result = if env::var("TMC_SANDBOX").is_ok() {
                // in sandbox, wrap error to signal we want to write the output into a file
                test_result.map_err(|e| SandboxTestError {
                    path: output_path.clone(),
                    source: e,
                })?
            } else {
                // not in sandbox, just unwrap
                test_result?
            };

            if let Some(output_path) = output_path {
                write_result_to_file_as_json(&test_result, &output_path, cli.pretty, secret)?;
            }

            // todo: checkstyle results in stdout?
            if let Some(checkstyle_output_path) = checkstyle_output_path {
                let locale = locale
                    .expect("locale is required if checkstyle output path is given")
                    .0;

                run_checkstyle_write_results(
                    &exercise_path,
                    Some(&checkstyle_output_path),
                    locale,
                )?;
            }

            CliOutput::finished_with_data(
                format!("ran tests for {}", exercise_path.display()),
                DataKind::TestResult(test_result),
            )
        }

        Command::Settings(settings) => run_settings(settings)?,

        Command::ScanExercise {
            exercise_path,
            output_path,
        } => {
            let mut lock = Lock::dir(&exercise_path, LockOptions::Read)?;
            let _guard = lock.lock()?;

            let exercise_name = exercise_path.file_name().with_context(|| {
                format!(
                    "No file name found in exercise path {}",
                    exercise_path.display()
                )
            })?;

            let exercise_name = exercise_name.to_str().with_context(|| {
                format!("Exercise path's file name '{exercise_name:?}' was not valid UTF8")
            })?;

            let scan_result = tmc_langs::scan_exercise(&exercise_path, exercise_name.to_string())
                .with_context(|| {
                format!("Failed to scan exercise at {}", exercise_path.display())
            })?;

            if let Some(output_path) = output_path {
                write_result_to_file_as_json(&scan_result, &output_path, cli.pretty, None)?;
            }

            CliOutput::finished_with_data(
                format!("scanned exercise at {}", exercise_path.display()),
                DataKind::ExerciseDesc(scan_result),
            )
        }

        // `main.rs` intercepts `Command::Schema`, since printing the raw schema needs
        // stdout the library must not assume.
        Command::Schema => {
            anyhow::bail!(
                "the `schema` subcommand is handled by the CLI binary, not the library `run()`"
            )
        }
    };
    Ok(output)
}

/// Removes the stored tmc.mooc.fi credentials, never the mooc ones: `mooc logout` owns those.
fn tmc_logout(client_name: &str) -> Result<CliOutput> {
    if let Some(credentials) = tmc_langs::Credentials::load(client_name)? {
        credentials.remove()?;
    }
    Ok(CliOutput::logged_out())
}

fn run_tmc(tmc: TestMyCode) -> Result<CliOutput> {
    let client_name = tmc.client_name.clone();
    let client_version = &tmc.client_version;
    mooc::set_frontend(&client_name, Some(client_version));
    let root_url = env::var("TMC_LANGS_TMC_ROOT_URL")
        .unwrap_or_else(|_| "https://tmc.mooc.fi/".to_string())
        .parse()
        .context("Invalid TMC root url")?;
    if matches!(tmc.command, TestMyCodeCommand::Logout) {
        // Building the client could refresh the mooc token over the network, which an
        // offline logout must not depend on.
        return tmc_logout(&client_name);
    }
    let mooc_root_url = mooc_root_url()?;
    let mooc_client_id = mooc_client_id();
    let (mut client, mut auth) = tmc_langs::init_testmycode_client_with_credentials(
        root_url,
        &client_name,
        client_version,
        &mooc_root_url,
        &mooc_client_id,
    )?;

    match run_tmc_inner(tmc, &mut client, &mut auth) {
        Err(error) => {
            for cause in error.chain() {
                // check if the token was rejected and delete it if so
                if let Some(TestMyCodeClientError::HttpError { status, .. }) =
                    downcast_through_box::<TestMyCodeClientError>(cause)
                {
                    if status.as_u16() == 401 {
                        if let Some(credentials) = auth.take_stored_tmc() {
                            log::error!("Received HTTP 401 error, deleting TMC credentials");
                            credentials.remove()?;
                            return Err(InvalidTokenError { source: error }.into());
                        }
                        // An unexpired mooc token may still have been revoked; only when
                        // courses.mooc.fi accepts it is the login intact. Otherwise this is
                        // the plain 401 mapping (`not-logged-in`).
                        if matches!(auth, tmc_langs::TestMyCodeAuth::Mooc(_))
                            && mooc_login_is_accepted(&client_name, &mooc_root_url, &mooc_client_id)
                        {
                            return Err(TmcLoginNotAcceptedError { source: error }.into());
                        }
                    }
                }
            }
            Err(error)
        }
        output => output,
    }
}

fn mooc_login_is_accepted(client_name: &str, mooc_root_url: &url::Url, client_id: &str) -> bool {
    match tmc_langs::init_mooc_client_with_credentials(
        mooc_root_url.clone(),
        client_name,
        client_id,
    ) {
        Ok((client, Some(_))) => client.current_user().is_ok(),
        _ => false,
    }
}

fn run_tmc_inner(
    tmc: TestMyCode,
    client: &mut TestMyCodeClient,
    auth: &mut tmc_langs::TestMyCodeAuth,
) -> Result<CliOutput> {
    let client_name = &tmc.client_name;
    let output = match tmc.command {
        TestMyCodeCommand::CheckExerciseUpdates => {
            let projects_dir = tmc_langs::get_projects_dir(client_name)?;
            let updates = tmc_langs::check_tmc_exercise_updates(client, &projects_dir)
                .context("Failed to check exercise updates")?;
            CliOutput::finished_with_data("updated exercises", DataKind::ExerciseUpdates(updates))
        }

        TestMyCodeCommand::DownloadModelSolution {
            exercise_id,
            target,
        } => {
            let mut output_lock = Lock::dir(&target, file_util::LockOptions::WriteTruncate)?;
            let _output_guard = output_lock.lock()?;

            client
                .download_model_solution(exercise_id, &target)
                .context("Failed to download model solution")?;
            CliOutput::finished("downloaded model solution")
        }

        TestMyCodeCommand::DownloadOldSubmission {
            submission_id,
            save_old_state,
            exercise_id,
            output_path,
        } => {
            let mut output_lock = Lock::dir(&output_path, file_util::LockOptions::Write)?;
            let _output_guard = output_lock.lock()?;

            tmc_langs::download_old_submission(
                client,
                exercise_id,
                &output_path,
                submission_id,
                save_old_state,
            )?;
            CliOutput::finished("extracted project")
        }

        TestMyCodeCommand::DownloadOrUpdateCourseExercises {
            download_template,
            exercise_id: exercise_ids,
        } => {
            let projects_dir = tmc_langs::get_projects_dir(client_name)?;
            let data = match tmc_langs::download_or_update_course_exercises(
                client,
                &projects_dir,
                &exercise_ids,
                download_template,
            )? {
                TmcDownloadResult::Success {
                    downloaded,
                    skipped,
                } => DownloadOrUpdateTmcCourseExercisesResult {
                    downloaded,
                    skipped,
                    failed: None,
                },
                TmcDownloadResult::Failure {
                    downloaded,
                    skipped,
                    failed,
                } => DownloadOrUpdateTmcCourseExercisesResult {
                    downloaded,
                    skipped,
                    failed: Some(failed),
                },
            };
            CliOutput::finished_with_data(
                "downloaded or updated exercises",
                DataKind::TmcExerciseDownload(data),
            )
        }

        TestMyCodeCommand::GetCourseData { course_id } => {
            let data = tmc_langs::get_course_data(client, course_id)
                .context("Failed to get course data")?;
            CliOutput::finished_with_data(
                "fetched course data",
                DataKind::CombinedCourseData(Box::new(data)),
            )
        }

        TestMyCodeCommand::GetCourseDetails { course_id } => {
            let details = client
                .get_course_details(course_id)
                .context("Failed to get course details")?;
            CliOutput::finished_with_data(
                "fetched course details",
                DataKind::CourseDetails(details),
            )
        }

        TestMyCodeCommand::GetCourseExercises { course_id } => {
            let exercises = client
                .get_course_exercises(course_id)
                .context("Failed to get course")?;
            CliOutput::finished_with_data(
                "fetched course exercises",
                DataKind::CourseExercises(exercises),
            )
        }

        TestMyCodeCommand::GetCourseSettings { course_id } => {
            let settings = client
                .get_course(course_id)
                .context("Failed to get course")?;
            CliOutput::finished_with_data("fetched course settings", DataKind::CourseData(settings))
        }

        TestMyCodeCommand::GetCourses { organization } => {
            let courses = client
                .list_courses(&organization)
                .context("Failed to get courses")?;
            CliOutput::finished_with_data("fetched courses", DataKind::Courses(courses))
        }

        TestMyCodeCommand::GetExerciseDetails { exercise_id } => {
            let course = client
                .get_exercise_details(exercise_id)
                .context("Failed to get course")?;
            CliOutput::finished_with_data(
                "fetched exercise details",
                DataKind::ExerciseDetails(course),
            )
        }

        TestMyCodeCommand::GetExerciseSubmissions { exercise_id } => {
            let submissions = client
                .get_exercise_submissions_for_current_user(exercise_id)
                .context("Failed to get submissions")?;
            CliOutput::finished_with_data(
                "fetched exercise submissions",
                DataKind::Submissions(submissions),
            )
        }

        TestMyCodeCommand::GetExerciseUpdates {
            course_id,
            exercise,
        } => {
            // collects exercise checksums into an {id: checksum} map
            let mut exercise_checksums = exercise.into_iter();
            let mut checksums = HashMap::new();
            while let Some(exercise_id) = exercise_checksums.next() {
                let exercise_id = exercise_id.parse().map_err(|err| {
                    anyhow::anyhow!("Failed to parse exercise id '{exercise_id}': {err}")
                })?;
                let checksum = exercise_checksums
                    .next()
                    .expect("the argument takes two values");
                checksums.insert(exercise_id, checksum.to_string());
            }

            let update_result = client
                .get_exercise_updates(course_id, checksums)
                .context("Failed to get exercise updates")?;
            CliOutput::finished_with_data(
                "fetched exercise updates",
                DataKind::UpdateResult(update_result),
            )
        }

        TestMyCodeCommand::GetOrganization { organization } => {
            let org = client
                .get_organization(&organization)
                .context("Failed to get organization")?;
            CliOutput::finished_with_data("fetched organization", DataKind::Organization(org))
        }

        TestMyCodeCommand::GetOrganizations => {
            let orgs = client
                .get_organizations()
                .context("Failed to get organizations")?;
            CliOutput::finished_with_data("fetched organizations", DataKind::Organizations(orgs))
        }

        TestMyCodeCommand::GetUnreadReviews { course_id } => {
            let reviews = client
                .get_unread_reviews(course_id)
                .context("Failed to get unread reviews")?;
            CliOutput::finished_with_data("fetched unread reviews", DataKind::Reviews(reviews))
        }

        TestMyCodeCommand::LoggedIn => {
            // The token is deliberately kept out of the output so it never reaches client logs.
            if auth.token().is_some() {
                CliOutput::OutputData(Box::new(OutputData {
                    status: Status::Finished,
                    message: "currently logged in".to_string(),
                    result: OutputResult::LoggedIn,
                    data: None,
                }))
            } else {
                CliOutput::OutputData(Box::new(OutputData {
                    status: Status::Finished,
                    message: "currently not logged in".to_string(),
                    result: OutputResult::NotLoggedIn,
                    data: None,
                }))
            }
        }

        TestMyCodeCommand::Logout => unreachable!("handled before the client is built"),

        TestMyCodeCommand::MarkReviewAsRead {
            course_id,
            review_id,
        } => {
            client
                .mark_review_as_read(course_id, review_id)
                .context("Failed to mark review as read")?;
            CliOutput::finished("marked review as read")
        }

        TestMyCodeCommand::Paste {
            exercise_id,
            locale,
            paste_message,
            submission_path,
        } => {
            let mut lock = Lock::dir(&submission_path, LockOptions::Read)?;
            let _guard = lock.lock()?;

            let tmc_project_yml = TmcProjectYml::load_or_default(&submission_path)?;
            let locale = locale.map(|l| l.0);
            let new_submission = client
                .paste(
                    exercise_id,
                    &submission_path,
                    paste_message,
                    locale,
                    tmc_project_yml.get_submission_size_limit_mb(),
                )
                .context("Failed to get paste with comment")?;
            CliOutput::finished_with_data("sent paste", DataKind::NewSubmission(new_submission))
        }

        TestMyCodeCommand::RequestCodeReview {
            exercise_id,
            locale: Locale(locale),
            message_for_reviewer,
            submission_path,
        } => {
            let mut lock = Lock::dir(&submission_path, LockOptions::Read)?;
            let _guard = lock.lock()?;

            let tmc_project_yml = TmcProjectYml::load_or_default(&submission_path)?;
            let new_submission = client
                .request_code_review(
                    exercise_id,
                    &submission_path,
                    message_for_reviewer,
                    Some(locale),
                    tmc_project_yml.get_submission_size_limit_mb(),
                )
                .context("Failed to request code review")?;
            CliOutput::finished_with_data(
                "requested code review",
                DataKind::NewSubmission(new_submission),
            )
        }

        TestMyCodeCommand::ResetExercise {
            exercise_id,
            save_old_state,
            exercise_path,
        } => {
            let mut lock = Lock::dir(&exercise_path, LockOptions::Write)?;
            let _guard = lock.lock()?;

            if save_old_state {
                // submit current state
                let tmc_project_yml = TmcProjectYml::load_or_default(&exercise_path)?;
                client.submit(
                    exercise_id,
                    &exercise_path,
                    tmc_project_yml.get_submission_size_limit_mb(),
                    None,
                )?;
            }
            tmc_langs::reset(client, exercise_id, &exercise_path)?;
            CliOutput::finished("reset exercise")
        }

        TestMyCodeCommand::SendFeedback {
            submission_id,
            feedback_url,
            feedback,
        } => {
            let mut feedback_answers = feedback.into_iter();
            let mut feedback = vec![];
            while let Some(feedback_id) = feedback_answers.next() {
                let question_id = feedback_id.parse().map_err(|err| {
                    anyhow::anyhow!("Failed to parse feedback id '{feedback_id}': {err}")
                })?;
                let answer = feedback_answers
                    .next()
                    .expect("validation error")
                    .to_string();
                feedback.push(FeedbackAnswer {
                    question_id,
                    answer,
                });
            }

            let response = if let Some(submission_id) = submission_id {
                client
                    .send_feedback(submission_id, feedback)
                    .context("Failed to send feedback")?
            } else if let Some(feedback_url) = feedback_url {
                let feedback_url = feedback_url.parse()?;
                client.send_feedback_to_url(feedback_url, feedback)?
            } else {
                panic!("validation error")
            };
            CliOutput::finished_with_data(
                "sent feedback",
                DataKind::SubmissionFeedbackResponse(response),
            )
        }

        TestMyCodeCommand::Submit {
            dont_block,
            locale,
            submission_path,
            exercise_id,
        } => {
            let mut lock = Lock::dir(&submission_path, LockOptions::Read)?;
            let _guard = lock.lock()?;

            let locale = locale.map(|l| l.0);
            let tmc_project_yml = TmcProjectYml::load_or_default(&submission_path)?;
            let new_submission = client
                .submit(
                    exercise_id,
                    &submission_path,
                    tmc_project_yml.get_submission_size_limit_mb(),
                    locale,
                )
                .context("Failed to submit")?;

            if dont_block {
                CliOutput::finished_with_data(
                    "submitted exercise",
                    DataKind::NewSubmission(new_submission),
                )
            } else {
                // same as wait-for-submission
                let submission_url = new_submission.submission_url.parse()?;
                let submission_finished = client
                    .wait_for_submission_at(submission_url)
                    .context("Failed while waiting for submissions")?;
                CliOutput::finished_with_data(
                    "submitted exercise",
                    DataKind::SubmissionFinished(submission_finished),
                )
            }
        }

        TestMyCodeCommand::UpdateExercises => {
            let projects_dir = tmc_langs::get_projects_dir(client_name)?;
            let data = tmc_langs::update_tmc_exercises(client, &projects_dir)?;
            CliOutput::finished_with_data(
                "downloaded or updated exercises",
                DataKind::TmcExerciseDownload(data),
            )
        }

        TestMyCodeCommand::WaitForSubmission { submission_id } => {
            let submission_finished = client
                .wait_for_submission(submission_id)
                .context("Failed while waiting for submissions")?;
            CliOutput::finished_with_data(
                "finished waiting for submission",
                DataKind::SubmissionFinished(submission_finished),
            )
        }
    };
    Ok(output)
}

/// The OAuth2 client id of the mooc flows; `TMC_LANGS_MOOC_CLIENT_ID` overrides it
/// for tests and local development.
fn mooc_client_id() -> String {
    env::var("TMC_LANGS_MOOC_CLIENT_ID").unwrap_or_else(|_| mooc::DEFAULT_CLIENT_ID.to_string())
}

fn mooc_root_url() -> Result<url::Url> {
    env::var("TMC_LANGS_MOOC_ROOT_URL")
        .unwrap_or_else(|_| "https://courses.mooc.fi/".to_string())
        .parse()
        .context("Invalid Courses MOOC root url")
}

fn run_mooc(mooc: Mooc) -> Result<CliOutput> {
    mooc::set_frontend(&mooc.client_name, mooc.client_version.as_deref());
    let root_url = mooc_root_url()?;
    let client_id = mooc_client_id();
    let client_name = mooc.client_name.clone();

    // Auth commands are handled before initializing the client: there is no
    // token yet, so the auth-failure handling below must not apply to them.
    match &mooc.command {
        MoocCommand::Login => return run_mooc_login(&client_name, &root_url, &client_id),
        MoocCommand::LoggedIn => return mooc_logged_in(&client_name, &root_url, &client_id),
        MoocCommand::Logout => return mooc_logout(&client_name, &root_url, &client_id),
        _ => {}
    }

    let (client, credentials) =
        tmc_langs::init_mooc_client_with_credentials(root_url.clone(), &client_name, &client_id)?;
    let had_credentials = credentials.is_some();
    let auth = tmc_langs::MoocAuth::new(client_name.clone(), root_url.clone(), client_id.clone());

    match run_mooc_inner(mooc, &client, &auth) {
        Ok(output) => Ok(output),
        Err(error) => {
            // Calls retry themselves on a 401 (see `MoocCredentials::call_with_refresh`), so
            // credentials vanish mid-call only on permanent rejection. Check that instead of
            // the error's shape, which gets rewrapped.
            if had_credentials && tmc_langs::MoocCredentials::load(&client_name)?.is_none() {
                log::error!(
                    "mooc credentials were deleted during the call, reporting invalid token"
                );
                return Err(InvalidTokenError { source: error }.into());
            }
            Err(error)
        }
    }
}

/// Logs in to the mooc backend via the OAuth2 device authorization grant.
///
/// Emits `mooc-device-login` before polling so the client can show the verification
/// URL. Nothing is persisted until approval, so killing the process cancels cleanly.
fn run_mooc_login(client_name: &str, root_url: &url::Url, client_id: &str) -> Result<CliOutput> {
    let device = mooc::device_authorization(root_url, client_id)?;

    progress_reporter::start_stage::<output::MoocDeviceLogin>(
        1,
        "Waiting for device authorization".to_string(),
        Some(output::MoocDeviceLogin {
            verification_uri: device.verification_uri.clone(),
            verification_uri_complete: device.verification_uri_complete.clone(),
            user_code: device.user_code.clone(),
            expires_in: device.expires_in,
            interval: device.interval,
        }),
    );

    let token = poll_mooc_device_login(root_url, client_id, &device)?;
    tmc_langs::MoocCredentials::save(client_name, token)?;
    // A legacy tmc.mooc.fi login would otherwise keep sending TMC work to whatever account it
    // belongs to, which need not be the one just logged in.
    if let Ok(Some(legacy)) = tmc_langs::Credentials::load(client_name) {
        if let Err(err) = legacy.remove() {
            log::warn!("could not remove the legacy tmc.mooc.fi login: {err}");
        }
    }

    Ok(CliOutput::OutputData(Box::new(OutputData {
        status: Status::Finished,
        message: "logged in".to_string(),
        result: OutputResult::LoggedIn,
        data: None,
    })))
}

/// The env var overriding the device-login poll period. See
/// [`device_poll_delay`].
const MOOC_DEVICE_POLL_INTERVAL_VAR: &str = "TMC_LANGS_MOOC_DEVICE_POLL_INTERVAL_MS";

/// Decides how long to wait before the next device-login poll.
///
/// The base is the server interval plus 5s per `slow_down` seen (RFC 8628 §3.5).
/// `TMC_LANGS_MOOC_DEVICE_POLL_INTERVAL_MS` is a test knob that replaces the whole
/// computation, backoff included.
fn device_poll_delay(
    server_interval_secs: u64,
    slow_down_count: u64,
    env_override: Option<String>,
) -> Duration {
    let base_secs = server_interval_secs.saturating_add(5u64.saturating_mul(slow_down_count));
    let base_ms = base_secs.saturating_mul(1000);
    let ms = parse_poll_millis(MOOC_DEVICE_POLL_INTERVAL_VAR, env_override, base_ms, 10);
    Duration::from_millis(ms)
}

/// Polls the token endpoint until the device login is approved or expires; the
/// wait between polls comes from [`device_poll_delay`].
fn poll_mooc_device_login(
    root_url: &url::Url,
    client_id: &str,
    device: &mooc::DeviceAuthorizationResponse,
) -> Result<mooc::api::Token> {
    let server_interval_secs = device.interval as u64;
    let mut slow_down_count: u64 = 0;
    let deadline = Instant::now() + Duration::from_secs(device.expires_in as u64);

    loop {
        let delay = device_poll_delay(
            server_interval_secs,
            slow_down_count,
            env::var(MOOC_DEVICE_POLL_INTERVAL_VAR).ok(),
        );
        thread::sleep(delay);

        if Instant::now() >= deadline {
            // Locally bound the wait; the CLI maps this to `device-login-expired`.
            return Err(Box::new(mooc::MoocClientError::DeviceCodeExpired).into());
        }

        match mooc::poll_device_token(root_url, client_id, &device.device_code)? {
            mooc::DeviceTokenPoll::Pending => {}
            mooc::DeviceTokenPoll::SlowDown => {
                slow_down_count = slow_down_count.saturating_add(1);
            }
            mooc::DeviceTokenPoll::Authorized(token) => return Ok(*token),
        }
    }
}

/// Reports whether mooc credentials are stored and, when the host answers, the account they
/// belong to. Credentials the host rejects for good are deleted and reported as logged out.
/// The token itself is kept out of the output so it never reaches client logs.
fn mooc_logged_in(client_name: &str, root_url: &url::Url, client_id: &str) -> Result<CliOutput> {
    let not_logged_in = || {
        CliOutput::OutputData(Box::new(OutputData {
            status: Status::Finished,
            message: "currently not logged in".to_string(),
            result: OutputResult::NotLoggedIn,
            data: None,
        }))
    };
    // Refreshing up front spares `me` a 401 and a retry once the access token has expired.
    let credentials = match tmc_langs::MoocCredentials::load_valid(client_name, root_url, client_id)
    {
        Ok(credentials) => credentials,
        // A transient refresh failure must not read as logged out.
        Err(e) if !matches!(e, tmc_langs::LangsError::DeserializeCredentials(..)) => {
            log::warn!("could not refresh the mooc token: {e}");
            tmc_langs::MoocCredentials::load(client_name)?
        }
        Err(e) => return Err(e.into()),
    };
    let Some(credentials) = credentials else {
        return Ok(not_logged_in());
    };

    let mut client = tmc_langs::mooc::MoocClient::new(root_url.clone())?;
    client.set_token(credentials.token());
    let auth = tmc_langs::MoocAuth::new(
        client_name.to_string(),
        root_url.clone(),
        client_id.to_string(),
    );
    // An unreachable or older host must not read as logged out: the credentials are still
    // good, only the account id is unknown.
    let current_user = match auth.call(&client, |c| c.current_user()) {
        Ok(user) => Some(user),
        Err(failure) if failure.is_permanent() => return Ok(not_logged_in()),
        Err(failure) => {
            log::warn!("could not fetch the logged-in account: {failure}");
            None
        }
    };
    Ok(CliOutput::OutputData(Box::new(OutputData {
        status: Status::Finished,
        message: "currently logged in".to_string(),
        result: OutputResult::LoggedIn,
        data: current_user.map(DataKind::MoocCurrentUser),
    })))
}

/// Revokes this device's login at courses.mooc.fi when it can and removes the stored mooc
/// credentials whether or not it could.
fn mooc_logout(client_name: &str, root_url: &url::Url, client_id: &str) -> Result<CliOutput> {
    if let Some(credentials) = tmc_langs::MoocCredentials::load(client_name)? {
        if let Some(refresh_token) = credentials.refresh_token() {
            if let Err(err) = mooc::revoke_refresh_token(root_url, client_id, &refresh_token) {
                log::warn!("could not revoke the login at courses.mooc.fi: {err}");
            }
        }
        credentials.remove()?;
    }
    Ok(CliOutput::logged_out())
}

/// Packs the exercise at `path` into a temporary archive to send to courses.mooc.fi. Holds the
/// exercise's lock only while packing, as sending may solve a proof of work for minutes.
fn compress_mooc_answer(path: &Path) -> Result<tempfile::NamedTempFile> {
    let temp = file_util::named_temp_file()?;
    let mut lock = Lock::dir(path, LockOptions::Read)?;
    let _guard = lock.lock()?;
    tmc_langs::compress_project_to(path, temp.path(), Compression::TarZstd, false, false)?;
    Ok(temp)
}

fn run_mooc_inner(
    mooc: Mooc,
    client: &MoocClient,
    auth: &tmc_langs::MoocAuth,
) -> Result<CliOutput> {
    let client_name = &mooc.client_name;
    let browser_exercises = mooc::BrowserExercises::from(mooc.allow_browser_exercises);

    let output = match mooc.command {
        MoocCommand::Login | MoocCommand::LoggedIn | MoocCommand::Logout => {
            unreachable!("auth commands are dispatched before client initialization")
        }
        MoocCommand::CheckExerciseUpdates => {
            let projects_dir = tmc_langs::get_projects_dir(client_name)?;
            let updates = tmc_langs::check_mooc_exercise_updates(
                client,
                auth,
                &projects_dir,
                browser_exercises,
            )?;
            CliOutput::finished_with_data(
                "checked exercise updates",
                DataKind::MoocExerciseUpdates(updates),
            )
        }
        MoocCommand::Course { course_id } => {
            let course = auth.call(client, |c| c.course(course_id))?;
            CliOutput::finished_with_data("fetched course", DataKind::MoocCourse(course))
        }
        MoocCommand::CourseData { course_id } => {
            let (course, slides, progress) = std::thread::scope(|scope| {
                let slides = scope.spawn(|| auth.call(client, |c| c.course_exercises(course_id)));
                let progress = scope.spawn(|| auth.call(client, |c| c.course_progress(course_id)));
                let course = auth.call(client, |c| c.course(course_id));
                (
                    course,
                    slides
                        .join()
                        .unwrap_or_else(|p| std::panic::resume_unwind(p)),
                    progress
                        .join()
                        .unwrap_or_else(|p| std::panic::resume_unwind(p)),
                )
            });
            // Reported in request order, as the serial calls would have.
            let (course, slides, progress) = (course?, slides?, progress?);
            CliOutput::finished_with_data(
                "fetched course data",
                DataKind::MoocCombinedCourseData(Box::new(CombinedMoocCourseData {
                    course,
                    slides,
                    progress,
                })),
            )
        }
        MoocCommand::Courses => {
            let course = auth.call(client, |c| c.courses())?;
            CliOutput::finished_with_data("fetched course", DataKind::MoocCourses(course))
        }
        MoocCommand::CourseExercises { course_id } => {
            let course_exercises = auth.call(client, |c| c.course_exercises(course_id))?;
            CliOutput::finished_with_data(
                "fetched course exercises",
                DataKind::MoocExerciseSlides(course_exercises),
            )
        }
        MoocCommand::CourseProgress { course_id } => {
            let progress = auth.call(client, |c| c.course_progress(course_id))?;
            CliOutput::finished_with_data(
                "fetched course progress",
                DataKind::MoocCourseProgress(progress),
            )
        }
        MoocCommand::Exams => {
            let exams = auth.call(client, |c| c.exams())?;
            CliOutput::finished_with_data("fetched exams", DataKind::MoocExams(exams))
        }
        MoocCommand::ExamExercises { exam_id } => {
            let exercises = auth.call(client, |c| c.exam_exercises(exam_id))?;
            CliOutput::finished_with_data(
                "fetched exam exercises",
                DataKind::MoocExerciseSlides(exercises),
            )
        }
        MoocCommand::Exercise { exercise_id } => {
            let exercise = auth.call(client, |c| c.exercise(exercise_id))?;
            CliOutput::finished_with_data("fetched exercise", DataKind::MoocExerciseSlide(exercise))
        }
        MoocCommand::DownloadExercise {
            exercise_id,
            target,
        } => {
            let exercise = auth.call(client, |c| {
                c.download_exercise(exercise_id, browser_exercises)
            })?;
            tmc_langs::extract_project(
                Cursor::new(exercise),
                &target,
                Compression::TarZstd,
                false,
                false,
            )?;
            CliOutput::finished("downloaded exercise")
        }
        MoocCommand::DownloadOrUpdateCourseExercises {
            exercise_id: exercise_ids,
            course_id,
            exam_id,
        } => {
            let projects_dir = tmc_langs::get_projects_dir(client_name)?;
            let source = match (course_id, exam_id) {
                (_, Some(exam_id)) => tmc_langs::MoocExerciseSource::Exam(exam_id),
                (Some(course_id), None) => tmc_langs::MoocExerciseSource::Course(course_id),
                (None, None) => tmc_langs::MoocExerciseSource::EnrolledCourses,
            };
            let data = tmc_langs::download_or_update_mooc_course_exercises(
                client,
                auth,
                &projects_dir,
                &exercise_ids,
                source,
                browser_exercises,
            )?;
            CliOutput::finished_with_data(
                "downloaded or updated exercises",
                DataKind::MoocExerciseDownload(data),
            )
        }
        MoocCommand::ListLocalCourseExercises { course_id } => {
            let local_exercises =
                tmc_langs::list_local_mooc_course_exercises(client_name, course_id)?;
            CliOutput::finished_with_data(
                format!("listed local exercises for {course_id}"),
                DataKind::LocalMoocExercises(local_exercises),
            )
        }
        MoocCommand::Submit {
            exercise_id,
            submission_path,
            dont_block,
        } => {
            let temp = compress_mooc_answer(&submission_path)?;

            let result = auth.call(client, |c| {
                c.submit_exercise(exercise_id, temp.path(), browser_exercises)
            })?;
            if dont_block {
                CliOutput::finished_with_data(
                    "submitted exercise",
                    DataKind::MoocSubmissionFinished(result),
                )
            } else {
                let status = wait_for_mooc_grading(client, auth, result.task_submission_id)?;
                CliOutput::finished_with_data(
                    "submitted exercise",
                    DataKind::MoocSubmissionStatus(status),
                )
            }
        }
        MoocCommand::WaitForGrading { submission_id } => {
            let status = wait_for_mooc_grading(client, auth, submission_id)?;
            CliOutput::finished_with_data(
                "waited for grading",
                DataKind::MoocSubmissionStatus(status),
            )
        }
        MoocCommand::Paste {
            exercise_id,
            submission_path,
        } => {
            let temp = compress_mooc_answer(&submission_path)?;

            let paste = auth.call(client, |c| {
                c.create_paste(exercise_id, temp.path(), browser_exercises)
            })?;
            CliOutput::finished_with_data("pasted exercise", DataKind::MoocPaste(paste))
        }
        MoocCommand::GetExerciseSubmissions { exercise_id } => {
            let submissions = auth.call(client, |c| c.get_exercise_submissions(exercise_id))?;
            CliOutput::finished_with_data(
                "fetched exercise submissions",
                DataKind::MoocSubmissions(submissions),
            )
        }
        MoocCommand::DownloadOldSubmission {
            submission_id,
            exercise_id,
            output_path,
            save_old_state,
        } => {
            let mut output_lock = Lock::dir(&output_path, LockOptions::Write)?;
            let output_guard = output_lock.lock()?;

            let restore = tmc_langs::download_mooc_old_submission(
                client,
                auth,
                exercise_id,
                &output_path,
                submission_id,
                save_old_state,
                browser_exercises,
            )?;
            drop(output_guard);
            let message = match restore {
                tmc_langs::MoocOldSubmissionRestore::Restored => "extracted project",
                tmc_langs::MoocOldSubmissionRestore::NothingToDownload => {
                    "submission has no downloadable files"
                }
            };
            CliOutput::finished_with_data(message, DataKind::MoocOldSubmissionRestore(restore))
        }
        MoocCommand::ResetExercise {
            save_old_state,
            exercise_id,
            exercise_path,
        } => {
            let mut lock = Lock::dir(&exercise_path, LockOptions::Write)?;
            let _guard = lock.lock()?;

            tmc_langs::reset_mooc_exercise(
                client,
                auth,
                exercise_id,
                &exercise_path,
                save_old_state,
                browser_exercises,
            )?;
            CliOutput::finished("reset exercise")
        }
        MoocCommand::UpdateExercises => {
            let projects_dir = tmc_langs::get_projects_dir(client_name)?;
            let res =
                tmc_langs::update_mooc_exercises(client, auth, &projects_dir, browser_exercises)?;
            CliOutput::finished_with_data("updated exercises", DataKind::MoocExerciseDownload(res))
        }
    };
    Ok(output)
}

/// Grading-poll interval override and overall wait bound, overridable via env vars so
/// tests need not sleep real seconds. The bound keeps a blocking submit from waiting forever.
/// `None` interval means the default backoff schedule.
fn mooc_poll_config() -> (Option<Duration>, Duration) {
    fn millis(var: &str, default: u64, min: u64) -> Duration {
        Duration::from_millis(parse_poll_millis(var, env::var(var).ok(), default, min))
    }
    const INTERVAL_VAR: &str = "TMC_LANGS_MOOC_POLL_INTERVAL_MS";
    (
        // Floored so a `0` can't busy-loop.
        env::var_os(INTERVAL_VAR).map(|_| millis(INTERVAL_VAR, 2000, 10)),
        millis("TMC_LANGS_MOOC_POLL_TIMEOUT_MS", 180_000, 0),
    )
}

/// Delay before the next grading poll: grading usually finishes within a few seconds, so
/// poll fast at first and back off to the ceiling. `fixed` (the user's interval) wins as is.
fn grading_poll_delay(elapsed: Duration, fixed: Option<Duration>) -> Duration {
    if let Some(fixed) = fixed {
        return fixed;
    }
    match elapsed.as_secs() {
        0..=4 => Duration::from_millis(500),
        5..=14 => Duration::from_secs(1),
        _ => Duration::from_secs(2),
    }
}

/// Parses a poll-knob millisecond value. `None` yields `default`; a valid value
/// yields `value.max(min)` (so it can be floored); an invalid one logs a warning
/// and falls back to `default`.
fn parse_poll_millis(var: &str, raw: Option<String>, default: u64, min: u64) -> u64 {
    match raw {
        None => default,
        Some(s) => match s.parse::<u64>() {
            Ok(value) => value.max(min),
            Err(_) => {
                log::warn!("ignoring unparseable {var}={s:?}, falling back to default {default}ms");
                default
            }
        },
    }
}

/// Whether a grading status is terminal from the student's point of view.
///
/// `PendingManual` counts as terminal: the automated part is done and the result
/// won't change synchronously. So do a hidden exam grading, which shows only after the exam,
/// and values newer than this client, which polling cannot make sense of either.
/// `Pending`, `NotReady` and `NoGradingYet` keep polling.
fn mooc_grading_is_terminal(status: &mooc::ExerciseTaskSubmissionStatus) -> bool {
    use mooc::{ExerciseTaskSubmissionStatus as Status, GradingProgress as Progress};
    match status {
        Status::NoGradingYet => false,
        Status::GradingHidden | Status::Unrecognized => true,
        Status::Grading { grading } => matches!(
            grading.grading_progress,
            Progress::FullyGraded
                | Progress::Failed
                | Progress::PendingManual
                | Progress::Unrecognized
        ),
    }
}

/// A human-readable progress message for the current grading status.
fn mooc_grading_message(status: &mooc::ExerciseTaskSubmissionStatus) -> String {
    use mooc::{ExerciseTaskSubmissionStatus as Status, GradingProgress as Progress};
    match status {
        Status::NoGradingYet => "Grading has not started yet".to_string(),
        Status::GradingHidden => "Graded; the result shows after the exam".to_string(),
        Status::Unrecognized => "Grading status unknown to this version".to_string(),
        Status::Grading { grading } => match grading.grading_progress {
            Progress::NotReady => "Grading not ready".to_string(),
            Progress::Pending => "Grading in progress".to_string(),
            Progress::PendingManual => "Awaiting manual grading".to_string(),
            Progress::FullyGraded => "Fully graded".to_string(),
            Progress::Failed => "Grading failed".to_string(),
            Progress::Unrecognized => "Grading status unknown to this version".to_string(),
        },
    }
}

/// Emits a grading progress update unless it repeats `last_message`, which it
/// updates to the message it emitted.
///
/// A grading stuck in one state would otherwise emit a line per poll, ~90 at the default interval.
fn report_grading_progress(last_message: &mut Option<String>, message: String) {
    if last_message.as_deref() == Some(message.as_str()) {
        return;
    }
    progress_reporter::progress_stage::<()>(message.clone(), None);
    *last_message = Some(message);
}

/// Polls a submission's grading until it is terminal (see
/// [`mooc_grading_is_terminal`]) or the timeout elapses, emitting progress updates.
/// On timeout the latest non-terminal status is returned, not an error, so the
/// caller can show "still grading".
///
/// Only a *permanent* auth failure aborts the wait early; other errors are
/// treated as transient and retried until the deadline.
fn wait_for_mooc_grading(
    client: &MoocClient,
    auth: &tmc_langs::MoocAuth,
    submission_id: Uuid,
) -> Result<mooc::ExerciseTaskSubmissionStatus> {
    let (fixed_interval, timeout) = mooc_poll_config();
    let started = Instant::now();
    progress_reporter::start_stage::<()>(1, "Waiting for grading".to_string(), None);
    let deadline = Instant::now() + timeout;
    let mut last_message: Option<String> = None;
    loop {
        match auth.call(client, |c| c.get_submission_grading(submission_id)) {
            Ok(status) => {
                if mooc_grading_is_terminal(&status) {
                    progress_reporter::finish_stage::<()>(mooc_grading_message(&status), None);
                    return Ok(status);
                }
                if Instant::now() >= deadline {
                    progress_reporter::finish_stage::<()>(
                        "Grading still in progress, stopped waiting".to_string(),
                        None,
                    );
                    return Ok(status);
                }
                report_grading_progress(&mut last_message, mooc_grading_message(&status));
            }
            // No session left to poll with, or a refusal polling cannot change; fail fast.
            Err(e) if e.is_permanent() || is_definitive_refusal(&e) => {
                progress_reporter::finish_stage::<()>(
                    "Grading status unavailable, stopped waiting".to_string(),
                    None,
                );
                return Err(e.into());
            }
            // The backend has already recorded the submit, so a transient error must
            // not abort the wait; surface it only if it persists to the deadline.
            Err(e) => {
                if Instant::now() >= deadline {
                    progress_reporter::finish_stage::<()>(
                        "Grading status unavailable, stopped waiting".to_string(),
                        None,
                    );
                    return Err(e.into());
                }
                log::warn!("transient error while polling grading, retrying: {e}");
                report_grading_progress(
                    &mut last_message,
                    "Grading status temporarily unavailable, retrying".to_string(),
                );
            }
        }
        thread::sleep(grading_poll_delay(started.elapsed(), fixed_interval));
    }
}

/// Whether a failed grading poll would fail the same way however long it is repeated: a 4xx
/// other than the ones that clear with time, or a body this version cannot read.
fn is_definitive_refusal(failure: &tmc_langs::MoocAuthFailure) -> bool {
    let (tmc_langs::MoocAuthFailure::Permanent(err) | tmc_langs::MoocAuthFailure::Other(err)) =
        failure;
    match err.as_ref() {
        MoocClientError::HttpError { status, .. } => {
            status.is_client_error() && !matches!(status.as_u16(), 401 | 408 | 429)
        }
        MoocClientError::DeserializingResponse { .. } => true,
        _ => false,
    }
}

fn run_settings(settings: Settings) -> Result<CliOutput> {
    let client_name = &settings.client_name;
    let output = match settings.command {
        SettingsCommand::Get { setting } => {
            let value = tmc_langs::get_setting(client_name, &setting)?;
            CliOutput::finished_with_data("retrieved value", DataKind::ConfigValue(value))
        }

        SettingsCommand::List => {
            let tmc_config = tmc_langs::get_settings(client_name)?;
            CliOutput::finished_with_data("retrieved settings", DataKind::TmcConfig(tmc_config))
        }

        SettingsCommand::Migrate {
            exercise_path,
            course_slug,
            exercise_id,
            exercise_slug,
            exercise_checksum,
        } => {
            let tmc_config = TmcConfig::load(client_name)?;
            tmc_langs::migrate_exercise(
                tmc_config,
                &course_slug,
                &exercise_slug,
                exercise_id,
                &exercise_checksum,
                &exercise_path,
            )?;
            CliOutput::finished("migrated exercise")
        }

        SettingsCommand::MoveProjectsDir { dir, check } => {
            let tmc_config = TmcConfig::load(client_name)?;
            if check {
                tmc_langs::check_move_projects_dir(&tmc_config, &dir)?;
                CliOutput::finished("the projects directory can be moved")
            } else {
                tmc_langs::move_projects_dir(tmc_config, dir)?;
                CliOutput::finished("moved project directory")
            }
        }

        SettingsCommand::SetProjectsAside { dir } => {
            tmc_langs::set_projects_aside(&TmcConfig::load(client_name)?, &dir)?;
            CliOutput::finished("set the projects aside")
        }

        SettingsCommand::RestoreProjects { dir } => {
            tmc_langs::restore_projects(&TmcConfig::load(client_name)?, &dir)?;
            CliOutput::finished("restored the projects")
        }

        SettingsCommand::Reset => {
            tmc_langs::reset_settings(client_name)?;
            CliOutput::finished("reset settings")
        }

        SettingsCommand::Set { key, json, base64 } => {
            let json: Value = if base64 {
                let json = base64::engine::general_purpose::STANDARD.decode(&json)?;
                deserialize::json_from_slice(&json)?
            } else {
                deserialize::json_from_str(&json)?
            };
            tmc_langs::set_setting(client_name, &key, json)?;
            CliOutput::finished("set setting")
        }

        SettingsCommand::Unset { setting } => {
            tmc_langs::unset_setting(client_name, &setting)?;
            CliOutput::finished("unset setting")
        }
    };
    Ok(output)
}

fn write_result_to_file_as_json<T: Serialize>(
    result: &T,
    output_path: &Path,
    pretty: bool,
    secret: Option<String>,
) -> Result<()> {
    let mut output_lock =
        Lock::file(output_path, LockOptions::WriteTruncate).with_context(|| {
            format!(
                "Failed to create results JSON file at {}",
                output_path.display()
            )
        })?;
    let mut output_guard = output_lock.lock()?;

    if let Some(secret) = secret {
        let token = tmc_langs::sign_with_jwt(result, secret.as_bytes())?;
        file_util::write_to_writer(token, output_guard.get_file_mut())
            .with_context(|| format!("Failed to write result to {}", output_path.display()))?;
    } else if pretty {
        serde_json::to_writer_pretty(output_guard.get_file_mut(), result).with_context(|| {
            format!(
                "Failed to write result as JSON to {}",
                output_path.display()
            )
        })?;
    } else {
        serde_json::to_writer(output_guard.get_file_mut(), result).with_context(|| {
            format!(
                "Failed to write result as JSON to {}",
                output_path.display()
            )
        })?;
    }

    Ok(())
}

// if output_path is Some, the checkstyle results are written to that path
fn run_checkstyle_write_results(
    exercise_path: &Path,
    output_path: Option<&Path>,
    locale: Language,
) -> Result<Option<StyleValidationResult>> {
    let check_result = tmc_langs::checkstyle(exercise_path, locale).with_context(|| {
        format!(
            "Failed to check code style for project at {}",
            exercise_path.display()
        )
    })?;
    if let Some(output_path) = output_path {
        let mut output_lock =
            Lock::file(output_path, LockOptions::WriteTruncate).with_context(|| {
                format!(
                    "Failed to create code style check results file at {}",
                    output_path.display()
                )
            })?;
        let mut output_guard = output_lock.lock()?;

        serde_json::to_writer(output_guard.get_file_mut(), &check_result).with_context(|| {
            format!(
                "Failed to write code style check results as JSON to {}",
                output_path.display()
            )
        })?;
    }
    Ok(check_result)
}

#[cfg(test)]
mod test {
    use super::*;
    use clap::Parser;

    #[test]
    fn parses_display_help() {
        let cli = Cli::try_parse_from(["tmc-langs-cli", "--help"]);
        if let ParsingResult::Help(err) = map_parsing_result(cli) {
            assert!(err.to_string().contains("Usage:"));
        } else {
            panic!()
        }
    }

    #[test]
    fn parses_version() {
        let cli = Cli::try_parse_from(["tmc-langs-cli", "--version"]);
        if let ParsingResult::Version(err) = map_parsing_result(cli) {
            assert!(err.to_string().starts_with("tmc-langs-cli"));
        } else {
            panic!()
        }
    }

    #[test]
    fn names_one_exercise_matches_only_exercise_addressed_urls() {
        for (url, expected) in [
            (
                "https://courses.mooc.fi/api/v0/exercise-services/client/exercises/df5ee6c1-57d1-43b6-b39e-5d72119edb5f/submit",
                true,
            ),
            (
                "https://tmc.mooc.fi/api/v8/core/exercises/12/download",
                true,
            ),
            (
                "https://tmc.mooc.fi/api/v8/exercises/12/users/current/submissions",
                true,
            ),
            (
                "https://tmc.mooc.fi/api/v8/core/exercises/details?ids=1,2",
                false,
            ),
            (
                "https://tmc.mooc.fi/api/v8/courses/1/exercises/part01-01/points",
                false,
            ),
            (
                "https://courses.mooc.fi/api/v0/exercise-services/client/courses/df5ee6c1-57d1-43b6-b39e-5d72119edb5f/exercises",
                false,
            ),
            (
                "https://courses.mooc.fi/api/v0/exercise-services/client/submissions/1/download",
                false,
            ),
        ] {
            assert_eq!(names_one_exercise(&url.parse().unwrap()), expected, "{url}");
        }
    }

    #[test]
    fn moving_the_projects_dir_onto_itself_has_its_own_kinds() {
        for (error, kind) in [
            (
                LangsError::MovingProjectsDirToItself,
                "projects-dir-move-to-itself",
            ),
            (
                LangsError::MovingProjectsDirIntoItself,
                "projects-dir-move-into-itself",
            ),
        ] {
            let kind_of_error = solve_error_kind(&anyhow::Error::from(error));
            assert_eq!(serde_json::to_value(kind_of_error).unwrap(), kind);
        }
    }

    #[test]
    fn tmc_client_errors_wrapping_a_tmc_error_keep_their_kind() {
        use tmc_langs::TmcError;
        let plugin_error = || {
            TestMyCodeClientError::Plugin(tmc_langs_plugins::PluginError::Tmc(
                TmcError::ArchiveSizeLimitExceeded {
                    limit: 5,
                    actual_bytes: 6_000_000,
                },
            ))
        };
        let boxed = anyhow::Error::from(Box::new(plugin_error()));
        let unboxed = anyhow::Error::from(plugin_error());
        let in_langs_error = anyhow::Error::from(LangsError::from(Box::new(plugin_error())));
        let mooc_path = anyhow::Error::from(LangsError::from(TmcError::ArchiveSizeLimitExceeded {
            limit: 5,
            actual_bytes: 6_000_000,
        }));
        for error in [boxed, unboxed, in_langs_error, mooc_path] {
            assert_eq!(
                serde_json::to_value(solve_error_kind(&error)).unwrap(),
                "submission-too-large"
            );
            assert_eq!(
                find_submission_size_limit(&error),
                Some((5_000_000, 6_000_000))
            );
        }
    }

    #[test]
    fn tmc_client_errors_without_a_tmc_error_are_not_size_errors() {
        let error = anyhow::Error::from(Box::new(TestMyCodeClientError::NotAuthenticated));
        assert_ne!(
            serde_json::to_value(solve_error_kind(&error)).unwrap(),
            "submission-too-large"
        );
        assert_eq!(find_submission_size_limit(&error), None);
    }

    #[test]
    fn grading_poll_delay_backs_off() {
        let delay = |secs| grading_poll_delay(Duration::from_secs(secs), None);
        assert_eq!(delay(0), Duration::from_millis(500));
        assert_eq!(delay(4), Duration::from_millis(500));
        assert_eq!(delay(5), Duration::from_secs(1));
        assert_eq!(delay(14), Duration::from_secs(1));
        assert_eq!(delay(15), Duration::from_secs(2));
        assert_eq!(delay(120), Duration::from_secs(2));
    }

    #[test]
    fn grading_poll_delay_honors_fixed_interval() {
        let fixed = Some(Duration::from_millis(30));
        assert_eq!(
            grading_poll_delay(Duration::from_secs(100), fixed),
            Duration::from_millis(30)
        );
    }

    #[test]
    fn parse_poll_millis_uses_default_when_unset() {
        assert_eq!(parse_poll_millis("VAR", None, 2000, 10), 2000);
    }

    #[test]
    fn parse_poll_millis_floors_to_min() {
        assert_eq!(
            parse_poll_millis("VAR", Some("0".to_string()), 2000, 10),
            10
        );
    }

    #[test]
    fn parse_poll_millis_passes_through_valid_value() {
        assert_eq!(
            parse_poll_millis("VAR", Some("500".to_string()), 2000, 10),
            500
        );
    }

    #[test]
    fn parse_poll_millis_falls_back_on_unparseable() {
        assert_eq!(
            parse_poll_millis("VAR", Some("abc".to_string()), 2000, 10),
            2000
        );
    }

    #[test]
    fn device_poll_backoff_grows_by_5s_per_slow_down() {
        // Server interval plus 5s per `slow_down` (RFC 8628 §3.5).
        assert_eq!(device_poll_delay(5, 0, None), Duration::from_secs(5));
        assert_eq!(device_poll_delay(5, 1, None), Duration::from_secs(10));
        assert_eq!(device_poll_delay(5, 2, None), Duration::from_secs(15));
        assert_eq!(device_poll_delay(3, 2, None), Duration::from_secs(13));
    }

    #[test]
    fn device_poll_env_override_bypasses_backoff() {
        // The override ignores the `slow_down` count.
        assert_eq!(
            device_poll_delay(5, 0, Some("50".to_string())),
            Duration::from_millis(50)
        );
        assert_eq!(
            device_poll_delay(5, 3, Some("50".to_string())),
            Duration::from_millis(50)
        );
        // Floored to 10ms.
        assert_eq!(
            device_poll_delay(5, 3, Some("0".to_string())),
            Duration::from_millis(10)
        );
    }
}
