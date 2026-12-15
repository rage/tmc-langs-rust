//! Contains the type definition for the output format of the CLI.

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use std::path::PathBuf;
#[cfg(test)]
use tmc_langs::TmcExerciseDownload;
use tmc_langs::{
    CombinedCourseData, CombinedMoocCourseData, ConfigValue,
    DownloadOrUpdateMoocCourseExercisesResult, DownloadOrUpdateTmcCourseExercisesResult,
    ExerciseDesc, ExercisePackagingConfiguration, ExerciseUpdates, LocalExercise,
    LocalMoocExercise, LocalTmcExercise, MoocExerciseUpdates, MoocOldSubmissionRestore, RunResult,
    StyleValidationResult, TmcConfig, mooc,
    notification_reporter::Notification,
    tmc::{
        ClientUpdateData, Token, UpdateResult,
        response::{
            Course, CourseData, CourseDetails, CourseExercise, ExerciseDetails, NewSubmission,
            Organization, Review, Submission, SubmissionFeedbackResponse, SubmissionFinished,
        },
    },
};
use tmc_langs_util::progress_reporter::StatusUpdate;

/// The format for all messages written to stdout by the CLI
#[derive(Debug, Serialize, JsonSchema)]
#[serde(rename_all = "kebab-case")]
#[serde(tag = "output-kind")]
#[cfg_attr(feature = "ts-rs", derive(ts_rs::TS))]
pub enum CliOutput {
    /// Data that is output at the end of a command.
    OutputData(Box<OutputData>),
    /// Status update output as a command progresses.
    StatusUpdate(StatusUpdateData),
    /// Additional warnings, such as for an outdated Python dependency.
    Notification(Notification),
}

impl CliOutput {
    pub fn finished_with_data(message: impl Into<String>, data: DataKind) -> Self {
        Self::OutputData(Box::new(OutputData {
            status: Status::Finished,
            message: message.into(),
            result: OutputResult::ExecutedCommand,
            data: data.into(),
        }))
    }

    pub fn finished(message: impl Into<String>) -> Self {
        Self::OutputData(Box::new(OutputData {
            status: Status::Finished,
            message: message.into(),
            result: OutputResult::ExecutedCommand,
            data: None,
        }))
    }

    pub fn logged_out() -> Self {
        Self::OutputData(Box::new(OutputData {
            status: Status::Finished,
            message: "logged out".to_string(),
            result: OutputResult::LoggedOut,
            data: None,
        }))
    }
}

#[derive(Debug, Serialize, JsonSchema)]
#[serde(rename_all = "kebab-case")]
#[cfg_attr(feature = "ts-rs", derive(ts_rs::TS))]
pub struct OutputData {
    pub status: Status,
    pub message: String,
    pub result: OutputResult,
    pub data: Option<DataKind>,
}

#[derive(Debug, Serialize, JsonSchema)]
#[serde(rename_all = "kebab-case")]
#[serde(tag = "output-data-kind", content = "output-data")]
#[cfg_attr(feature = "ts-rs", derive(ts_rs::TS))]
pub enum DataKind {
    Error {
        kind: Kind,
        trace: Vec<String>,
        /// The HTTP status a server answered with, when the error is one.
        #[serde(skip_serializing_if = "Option::is_none")]
        http_status: Option<u16>,
        /// The id courses.mooc.fi logged the failed request under, for support.
        #[serde(skip_serializing_if = "Option::is_none")]
        request_id: Option<String>,
        /// How long the server asked to wait before trying again, in seconds.
        #[serde(skip_serializing_if = "Option::is_none")]
        retry_after_secs: Option<u64>,
        /// The file or folder a file-system error concerns.
        #[serde(skip_serializing_if = "Option::is_none")]
        path: Option<PathBuf>,
        /// The limit a `submission-too-large` error broke, in bytes.
        #[serde(skip_serializing_if = "Option::is_none")]
        limit_bytes: Option<u64>,
        /// The raw size of the files a `submission-too-large` error rejected, in bytes.
        #[serde(skip_serializing_if = "Option::is_none")]
        actual_bytes: Option<u64>,
    },
    Validation(Option<StyleValidationResult>),
    /// megabytes
    // FreeDiskSpace(u64),
    AvailablePoints(Vec<String>),
    Exercises(Vec<PathBuf>),
    ExercisePackagingConfiguration(ExercisePackagingConfiguration),
    RefreshResult(tmc_langs::RefreshData),
    RepositoryExercises(Vec<tmc_langs::RepositoryExercise>),
    TestResult(RunResult),
    ExerciseDesc(ExerciseDesc),
    ExerciseUpdates(ExerciseUpdates),
    MoocExerciseDownload(DownloadOrUpdateMoocCourseExercisesResult),
    CombinedCourseData(Box<CombinedCourseData>),
    CourseDetails(CourseDetails),
    CourseExercises(Vec<CourseExercise>),
    CourseData(CourseData),
    Courses(Vec<Course>),
    ExerciseDetails(ExerciseDetails),
    Submissions(Vec<Submission>),
    UpdateResult(UpdateResult),
    Organization(Organization),
    Organizations(Vec<Organization>),
    Reviews(Vec<Review>),
    Token(
        #[cfg_attr(feature = "ts-rs", ts(type = "unknown"))]
        #[schemars(with = "serde_json::Value")]
        Token,
    ),
    NewSubmission(NewSubmission),
    SubmissionFeedbackResponse(SubmissionFeedbackResponse),
    SubmissionFinished(SubmissionFinished),
    ConfigValue(ConfigValue),
    CompressedProjectHash(String),
    SubmissionSize(tmc_langs::SubmissionSize),
    SubmissionSandbox(String),
    LocalExercises(Vec<LocalExercise>),

    // tmc
    LocalTmcExercises(Vec<LocalTmcExercise>),
    TmcExerciseDownload(DownloadOrUpdateTmcCourseExercisesResult),
    TmcConfig(TmcConfig),

    // mooc
    MoocExerciseUpdates(MoocExerciseUpdates),
    LocalMoocExercises(Vec<LocalMoocExercise>),
    MoocCurrentUser(mooc::CurrentUser),
    MoocCourse(mooc::Course),
    MoocCourses(Vec<mooc::Course>),
    MoocExams(Vec<mooc::Exam>),
    MoocExerciseSlides(Vec<mooc::TmcExerciseSlide>),
    MoocExerciseSlide(mooc::TmcExerciseSlide),
    MoocSubmissionFinished(mooc::ExerciseTaskSubmissionResult),
    MoocSubmissionStatus(mooc::ExerciseTaskSubmissionStatus),
    MoocSubmissions(Vec<mooc::ExerciseSlideSubmissionListItem>),
    MoocPaste(mooc::PasteResult),
    MoocCourseProgress(mooc::CourseProgress),
    MoocCombinedCourseData(Box<CombinedMoocCourseData>),
    MoocOldSubmissionRestore(MoocOldSubmissionRestore),
}

#[derive(Debug, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "kebab-case")]
#[serde(tag = "update-data-kind")]
#[cfg_attr(feature = "ts-rs", derive(ts_rs::TS))]
pub enum StatusUpdateData {
    ClientUpdateData(StatusUpdate<ClientUpdateData>),
    /// Per-exercise download progress for mooc's UUID-keyed exercises.
    MoocClientUpdateData(StatusUpdate<mooc::MoocClientUpdateData>),
    /// Emitted once at the start of `mooc login`, before the CLI blocks polling;
    /// carries the URL and code the client shows the user.
    MoocDeviceLogin(StatusUpdate<MoocDeviceLogin>),
    None(StatusUpdate<()>),
}

/// Payload of a `mooc-device-login` status update; a subset of the RFC 8628
/// device authorization response.
#[derive(Debug, Serialize, Deserialize, JsonSchema)]
#[cfg_attr(feature = "ts-rs", derive(ts_rs::TS))]
pub struct MoocDeviceLogin {
    /// URL the user opens to enter the `user_code`.
    pub verification_uri: String,
    /// URL that already includes the `user_code`, if the server provided one.
    pub verification_uri_complete: Option<String>,
    /// The code the user enters (or confirms) on the verification page.
    pub user_code: String,
    /// Seconds until the device/user codes expire.
    pub expires_in: u32,
    /// Minimum seconds between token-endpoint polls.
    pub interval: u32,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "kebab-case")]
#[cfg_attr(feature = "ts-rs", derive(ts_rs::TS))]
pub enum Status {
    /// The command was ran without fatal errors
    Finished,
    /// An unexpected issue occurred during the command
    Crashed,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "kebab-case")]
#[cfg_attr(feature = "ts-rs", derive(ts_rs::TS))]
pub enum OutputResult {
    LoggedIn,
    LoggedOut,
    NotLoggedIn,
    Error,
    ExecutedCommand,
}

#[derive(Debug, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "kebab-case")]
#[cfg_attr(feature = "ts-rs", derive(ts_rs::TS))]
pub enum Kind {
    /// For all other errors
    Generic,
    /// The server answered 403: the user may not see what was asked for, such as a draft
    /// course (courses.mooc.fi's `no_access`, or a 403 without a more specific key).
    Forbidden,
    /// Not logged in, detected either by no token or 401 from server
    NotLoggedIn,
    /// Failed to connect to the TMC server, likely due to no internet connection
    ConnectionError,
    /// Client out of date
    ObsoleteClient,
    /// Invalid token
    InvalidToken,
    /// The user is not enrolled on the course this exercise belongs to
    /// (backend `message_key: "not_enrolled"`, HTTP 422)
    NotEnrolled,
    /// A submitted file expired before the submission naming it was accepted
    /// (backend `message_key: "upload_expired"`, HTTP 422), even after one retry.
    UploadExpired,
    /// A submission named a file this user never uploaded for the exercise
    /// (backend `message_key: "unknown_upload"`, HTTP 422). A client bug or tampering.
    UnknownUpload,
    /// The user denied a device login in the browser.
    DeviceLoginDenied,
    /// A device login was not approved before its code expired.
    DeviceLoginExpired,
    /// The server answered 404: what was asked for does not exist, or not for this user. Also
    /// a file courses.mooc.fi handed out a download URL for (an exercise's or submission's
    /// files) that is missing from its file store.
    /// A 404 for a request addressing one exercise is `ExerciseNotFound` instead.
    NotFound,
    /// The server answered with a 5xx status. Transient, so stored credentials are kept.
    ServerError,
    /// courses.mooc.fi answered 403 `insufficient_scope`: the access token lacks the
    /// `exercise-services` scope. Says nothing about the course.
    InsufficientScope,
    /// The server answered 404 to a request addressing one exercise: the exercise does not
    /// exist, or not for this user.
    ExerciseNotFound,
    /// courses.mooc.fi answered 429 (backend `message_key: "rate_limited"`): the user made too
    /// many requests recently and should try again later.
    RateLimited,
    /// courses.mooc.fi answered 429 (backend `message_key: "paste_rate_limited"`): the user
    /// pasted this exercise too often recently. Comes with `Retry-After`.
    PasteRateLimited,
    /// courses.mooc.fi answered 429 (backend `message_key: "paste_limit_reached"`): the user
    /// already holds the maximum number of pastes of this exercise. Retrying does not help until one
    /// is removed, so there is no `Retry-After`.
    PasteLimitReached,
    /// courses.mooc.fi answered 429 (backend `message_key: "share_rate_limited"`): the user made
    /// too many share links recently. Comes with `Retry-After`.
    ShareRateLimited,
    /// A submission came after the exercise's deadline (its own, else its chapter's)
    /// (backend `message_key: "deadline_passed"`, HTTP 422).
    DeadlinePassed,
    /// A submission came when the exercise had no tries left
    /// (backend `message_key: "out_of_tries"`, HTTP 422).
    OutOfTries,
    /// The exercise's chapter has not opened yet
    /// (backend `message_key: "chapter_not_open_yet"`, HTTP 403).
    ChapterNotOpenYet,
    /// Chapter locking keeps the exercise's chapter closed until the previous chapters are
    /// completed (backend `message_key: "chapter_not_unlocked_yet"`, HTTP 403).
    ChapterNotUnlockedYet,
    /// The user completed and locked the exercise's chapter, which takes no more submissions
    /// (backend `message_key: "chapter_completed_and_locked"`, HTTP 403).
    ChapterCompletedAndLocked,
    /// The exercise takes no more submissions from the user, whatever its chapter's locking
    /// status says (backend `message_key: "exercise_locked"`, HTTP 403).
    ExerciseLocked,
    /// Sending the answer takes more proof-of-work than this machine is expected to finish
    /// before courses.mooc.fi's challenge expires. The work drops as the user sends fewer answers,
    /// so waiting and trying again later helps.
    AnswerProofOutOfTime,
    /// The proof-of-work challenge went stale twice: sending answers got harder after each was
    /// issued (backend `message_key: "answer_proof_stale"`, HTTP 409).
    AnswerProofStale,
    /// courses.mooc.fi got no proof of work with the answer
    /// (backend `message_key: "answer_proof_missing"`, HTTP 422). A client bug.
    AnswerProofMissing,
    /// courses.mooc.fi rejected the answer's proof of work: wrong, expired, for another exercise
    /// or user, or already used (backend `message_key: "answer_proof_invalid"`, HTTP 422).
    AnswerProofInvalid,
    /// The answer named an upload bound to another proof-of-work challenge that no answer has
    /// used (backend `message_key: "upload_awaits_answer_proof"`, HTTP 422). A client bug.
    UploadAwaitsAnswerProof,
    /// The server refused the request as invalid (a 4xx with no more specific kind); retrying
    /// the same request cannot help.
    InvalidRequest,
    /// The server answered with something this version cannot read, e.g. a captive portal's
    /// login page.
    UnexpectedResponse,
    /// No answer before the timeout; the server may be slow rather than unreachable.
    ConnectionTimeout,
    /// TLS failed, typically an untrusted certificate from a network security product or a
    /// wrong system clock.
    CertificateError,
    /// A proxy refused the connection or asked for credentials.
    ProxyError,
    /// courses.mooc.fi's login service refused this client itself (e.g. `invalid_client`); the
    /// user logging in again cannot fix it.
    LoginClientRejected,
    /// tmc.mooc.fi answered 401 to the courses.mooc.fi login, which courses.mooc.fi still
    /// accepts.
    TmcLoginNotAccepted,
    /// tmc.mooc.fi could not confirm the courses.mooc.fi login with courses.mooc.fi right now.
    TmcLoginUnconfirmed,
    /// A local settings, course or credentials file could not be read.
    LocalConfigCorrupt,
    /// An archive is over a size or entry limit.
    ArchiveTooLarge,
    /// The files to submit are over the exercise's submission size limit; the error carries
    /// `limit_bytes` and `actual_bytes`.
    SubmissionTooLarge,
    /// The exercise cannot be worked on in the editor: it has no editor task, several, or one of
    /// another exercise service.
    UnsupportedExercise,
    /// Another program holds a file the command needs (`path`).
    FileInUse,
    /// The OS denied access to `path`.
    PermissionDenied,
    /// `path` is longer than the file system allows.
    PathTooLong,
    /// The disk or the user's quota is full, or the file system is read-only.
    DiskFull,
    /// A program needed to build or test the exercise is not installed or not found.
    ToolchainMissing,
    /// A freshly built program was blocked or removed, typically by antivirus software.
    ExecutableBlocked,
    /// The exercises folder (`path`) is missing, e.g. on a drive that is not connected; it was
    /// not recreated.
    ProjectsDirUnreachable,
    /// The folder given to move the exercises folder, or its contents, to or from is the
    /// exercises folder itself.
    ProjectsDirMoveToItself,
    /// The folder given to move the exercises folder, or its contents, to or from is inside the
    /// exercises folder, or contains it.
    ProjectsDirMoveIntoItself,
    /// `settings restore-projects` found the exercises folder holding something other than OS
    /// metadata files, such as `path`; nothing was moved.
    ProjectsRestoreConflict,
    /// Setting the projects aside or restoring them failed part way and could not be undone:
    /// some entries are still in the folder they were being moved to (`path`), the rest where
    /// they were.
    ProjectsSplit,
}

pub use tmc_langs::ProjectsDirTmcExercise;

#[derive(Debug, Serialize, Deserialize)]
pub struct DownloadTarget {
    pub id: u32,
    pub path: PathBuf,
}

/// JSON Schema for everything the CLI writes to stdout, rooted at [`CliOutput`].
/// The single source of truth clients (e.g. tmc-vscode) validate against.
pub fn cli_output_schema() -> schemars::Schema {
    // Serialize side, not deserialize: `#[serde(from = ...)]` types (e.g.
    // `CourseDetails`) and `Option` omitted-vs-null differ between the two,
    // and clients see the serialized form.
    let settings = schemars::generate::SchemaSettings::draft2020_12().for_serialize();
    schemars::SchemaGenerator::new(settings).into_root_schema_for::<CliOutput>()
}

/// [`cli_output_schema`] as pretty-printed, newline-terminated JSON: the exact bytes
/// of the committed `bindings.schema.json` and of `tmc-langs-cli schema` stdout.
pub fn cli_output_json_schema() -> String {
    let mut json = serde_json::to_string_pretty(&cli_output_schema())
        .expect("serializing a JSON schema should never fail");
    json.push('\n');
    json
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod test {
    use super::*;
    use tmc_langs::{CourseRefusalKind, UncheckedMoocCourse};
    use uuid::Uuid;

    fn read_api_file(filename: &str) -> String {
        std::fs::read_to_string(std::path::Path::new("api").join(filename)).unwrap()
    }

    #[test]
    fn output_data_none() {
        let output_data = CliOutput::OutputData(Box::new(OutputData {
            status: Status::Finished,
            message: "output with no data".to_string(),
            result: OutputResult::ExecutedCommand,
            data: None,
        }));
        let actual = serde_json::to_string_pretty(&output_data).unwrap();
        let expected = read_api_file("output-data-none.json");
        assert_eq!(actual, expected);
    }

    #[test]
    fn output_data_error() {
        let output_data = CliOutput::OutputData(Box::new(OutputData {
            status: Status::Finished,
            message: "errored!".to_string(),
            result: OutputResult::Error,
            data: Some(DataKind::Error {
                kind: Kind::Generic,
                trace: vec!["trace 1".to_string(), "trace 2".to_string()],
                http_status: None,
                request_id: None,
                retry_after_secs: None,
                limit_bytes: None,
                actual_bytes: None,
                path: None,
            }),
        }));
        let actual = serde_json::to_string_pretty(&output_data).unwrap();
        let expected = read_api_file("output-data-error.json");
        assert_eq!(actual, expected);
    }

    #[test]
    fn output_data_dl() {
        let output_data = CliOutput::OutputData(Box::new(OutputData {
            status: Status::Finished,
            message: "downloaded things".to_string(),
            result: OutputResult::ExecutedCommand,
            data: Some(DataKind::TmcExerciseDownload(
                DownloadOrUpdateTmcCourseExercisesResult {
                    downloaded: vec![
                        TmcExerciseDownload {
                            id: 1,
                            course_slug: "some course".to_string(),
                            exercise_slug: "some exercise".to_string(),
                            path: PathBuf::from("some path"),
                        },
                        TmcExerciseDownload {
                            id: 2,
                            course_slug: "some course".to_string(),
                            exercise_slug: "another exercise".to_string(),
                            path: PathBuf::from("another path"),
                        },
                    ],
                    skipped: vec![TmcExerciseDownload {
                        id: 3,
                        course_slug: "another course".to_string(),
                        exercise_slug: "some skipped exercise".to_string(),
                        path: PathBuf::from("third path"),
                    }],
                    failed: None,
                },
            )),
        }));
        let actual = serde_json::to_string_pretty(&output_data).unwrap();
        let expected = read_api_file("output-data-download-or-update.json");
        assert_eq!(actual, expected);
    }

    #[test]
    fn status_update() {
        let status_update =
            CliOutput::StatusUpdate(StatusUpdateData::ClientUpdateData(StatusUpdate {
                data: Some(ClientUpdateData::ExerciseDownload {
                    id: 1234,
                    path: PathBuf::from("some path"),
                }),
                finished: false,
                message: "doing things...".to_string(),
                percent_done: 33.3333,
                time: 2000,
            }));
        let actual = serde_json::to_string_pretty(&status_update).unwrap();
        let expected = read_api_file("status-update.json");
        assert_eq!(actual, expected);
    }

    #[test]
    fn notification() {
        let status_update = CliOutput::Notification(Notification::warning("some warning"));
        let actual = serde_json::to_string_pretty(&status_update).unwrap();
        let expected = read_api_file("warnings.json");
        assert_eq!(actual, expected);
    }

    /// Clients share one parser for both backends' update checks; only the id type differs, and
    /// mooc also names the courses it could not check.
    #[test]
    fn both_backends_report_exercise_updates_in_one_shape() {
        let tmc = serde_json::to_value(DataKind::ExerciseUpdates(ExerciseUpdates {
            updated: vec![1],
            removed: vec![2],
        }))
        .unwrap();
        let updated = Uuid::parse_str("df5ee6c1-57d1-43b6-b39e-5d72119edb5f").unwrap();
        let removed = Uuid::parse_str("0b9e2d5c-3f4a-4b8e-9c1d-2e3f4a5b6c7d").unwrap();
        let unchecked = Uuid::parse_str("7c1f0e4a-2b3d-4e5f-8a9b-0c1d2e3f4a5b").unwrap();
        let mooc = serde_json::to_value(DataKind::MoocExerciseUpdates(MoocExerciseUpdates {
            updated: vec![updated],
            removed: vec![removed],
            unchecked_courses: vec![UncheckedMoocCourse {
                course_id: unchecked,
                kind: CourseRefusalKind::NotFound,
            }],
        }))
        .unwrap();

        assert_eq!(tmc["output-data-kind"], "exercise-updates");
        assert_eq!(
            tmc["output-data"],
            serde_json::json!({ "updated": [1], "removed": [2] })
        );
        assert_eq!(mooc["output-data-kind"], "mooc-exercise-updates");
        assert_eq!(
            mooc["output-data"],
            serde_json::json!({
                "updated": [updated.to_string()],
                "removed": [removed.to_string()],
                "unchecked_courses": [{ "course_id": unchecked.to_string(), "kind": "not-found" }],
            })
        );
    }

    #[test]
    fn mooc_client_update_data_status_update_shape() {
        // Locks the wire shape the VSCode side parses for mooc download progress:
        // outer `update-data-kind` = `mooc-client-update-data`, inner
        // `client-update-data-kind` = `exercise-download` with a UUID `id`.
        let id = Uuid::parse_str("df5ee6c1-57d1-43b6-b39e-5d72119edb5f").unwrap();
        let status_update =
            CliOutput::StatusUpdate(StatusUpdateData::MoocClientUpdateData(StatusUpdate {
                data: Some(mooc::MoocClientUpdateData::ExerciseDownload {
                    id,
                    path: PathBuf::from("some/path"),
                }),
                finished: false,
                message: "downloading...".to_string(),
                percent_done: 50.0,
                time: 1000,
            }));
        let actual = serde_json::to_value(&status_update).unwrap();
        assert_eq!(actual["output-kind"], "status-update");
        assert_eq!(actual["update-data-kind"], "mooc-client-update-data");
        assert_eq!(
            actual["data"]["client-update-data-kind"],
            "exercise-download"
        );
        assert_eq!(actual["data"]["id"], "df5ee6c1-57d1-43b6-b39e-5d72119edb5f");
        assert_eq!(actual["data"]["path"], "some/path");
    }
}
