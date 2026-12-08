//! Contains the main error type for tmc-langs.

#[cfg(unix)]
use crate::course_refresher::ModeBits;
use std::{path::PathBuf, string::FromUtf8Error};
use thiserror::Error;
use tmc_langs_util::{JsonError, TomlError, YamlError};
use uuid::Uuid;

/// Main error type of the library.
#[derive(Error, Debug)]
pub enum LangsError {
    #[error("Failed to create temporary file")]
    TempFile(#[source] std::io::Error),
    #[error("Failed to create temporary directory")]
    TempDir(#[source] std::io::Error),
    #[error("Invalid parameter key/value: {0}")]
    InvalidParam(String, #[source] ParamError),
    #[error("Failed to aquire mutex")]
    MutexError,
    #[error("No project directory found in archive during unzip")]
    NoProjectDirInZip(PathBuf),
    #[error("Failed to parse file {0}")]
    SubmissionParse(PathBuf, #[source] Box<Self>),
    #[error(
        "Failed to deserialize credentials file at {0}. The file has been removed, please try again"
    )]
    DeserializeCredentials(PathBuf, #[source] JsonError),
    #[error("Failed to deserialize JSON from file at {0}")]
    DeserializeJson(PathBuf, #[source] JsonError),
    #[error("Failed to deserialize YAML from file at {0}")]
    DeserializeYaml(PathBuf, #[source] YamlError),
    #[error("No local data directory found")]
    NoLocalDataDir,
    #[error("No config directory found")]
    NoConfigDir,
    #[error("Expected directory at {0} to be empty")]
    NonEmptyDir(PathBuf),
    #[error("Directory {0} already exists")]
    DirectoryExists(PathBuf),
    #[error("The value for projects-dir must be a string.")]
    ProjectsDirNotString,
    #[error("Attempted to move the projects-dir to the directory it's already in")]
    MovingProjectsDirToItself,
    #[error("Attempted to move the projects-dir into a directory inside itself")]
    MovingProjectsDirIntoItself,
    #[error("No projects-dir found")]
    NoProjectsDir,
    #[error("The exercises folder {0} cannot be reached; is its drive connected?")]
    ProjectsDirUnreachable(PathBuf),
    #[error("The exercises folder is not empty ({0} is there), so nothing was brought back")]
    RestoreConflict(PathBuf),
    #[error(
        "Failed to move the contents of {} to {} ({cause}), and could not move all of them back",
        from.display(),
        to.display()
    )]
    DirEntriesSplit {
        from: PathBuf,
        to: PathBuf,
        cause: String,
    },
    #[error("Cannot read the course config {0}, so it was left unchanged")]
    UnreadableCourseConfig(PathBuf, #[source] Box<Self>),
    #[error("Exercise in project-config not found")]
    NoProjectExercise,
    #[error("Decoded password was not valid UTF-8")]
    Base64PasswordNotUtf8(#[source] FromUtf8Error),
    #[error("Failed to decode with base64")]
    Base64Decode(#[from] base64::DecodeError),
    #[error("Settings files cannot contain null values")]
    SettingsCannotContainNull,
    #[error("The number given was too high: {0}")]
    SettingNumberTooHigh(serde_json::Number),
    #[error("Failed to detect exercise language")]
    NoPlugin,
    #[error("Invalid Jupyter notebook: {0}")]
    InvalidNotebook(&'static str),
    #[error("Invalid path in zip at {zip_path}: {file_path}")]
    InvalidZipPath {
        zip_path: PathBuf,
        file_path: String,
    },
    #[error("Failed to find parent directory of {0}")]
    NoParentDir(PathBuf),

    #[error(
        "Cache path {0} was invalid. Not a valid UTF-8 string or did not contain a cache version after a dash"
    )]
    InvalidCachePath(PathBuf),
    #[error("Path {0} contained a dash '-' which is currently not allowed")]
    InvalidDirectory(PathBuf),

    #[cfg(unix)]
    #[error("Error changing permissions of {0}")]
    NixPermissionChange(PathBuf, #[source] nix::Error),
    #[cfg(unix)]
    #[error("Invalid chmod flag: {0}")]
    NixFlag(ModeBits),

    #[error("Failed to canonicalize path {0}")]
    Canonicalize(PathBuf, #[source] std::io::Error),

    #[error(transparent)]
    Tmc(#[from] tmc_langs_framework::TmcError),
    #[error(transparent)]
    Plugin(#[from] tmc_langs_plugins::PluginError),
    #[error(transparent)]
    FileError(#[from] tmc_langs_util::FileError),
    // #[error(transparent)]
    // Heim(#[from] heim::Error),
    #[error(transparent)]
    WalkDir(#[from] walkdir::Error),
    #[error(transparent)]
    Zip(#[from] zip::result::ZipError),
    #[error(transparent)]
    Yaml(#[from] serde_yaml::Error),
    #[error(transparent)]
    TomlSerialize(#[from] toml::ser::Error),
    #[error(transparent)]
    TomlDeserialize(#[from] TomlError),
    #[error(transparent)]
    Json(#[from] serde_json::Error),
    #[error(transparent)]
    Hmac(#[from] hmac::digest::InvalidLength),
    #[error(transparent)]
    TestMyCodeClient(#[from] Box<tmc_testmycode_client::TestMyCodeClientError>),
    #[error(transparent)]
    MoocClient(#[from] Box<tmc_mooc_client::MoocClientError>),
    /// Raised only for more than one file. No files at all is a legitimate outcome,
    /// reported as [`crate::data::MoocOldSubmissionRestore::NothingToDownload`].
    #[error(
        "Submission {submission_id} is made of {file_count} files, not the single project \
         archive a tmc answer is, so it cannot be restored"
    )]
    NotATmcAnswer {
        submission_id: Uuid,
        file_count: usize,
    },
    #[error(
        "Failed to replace the files of {} ({cause}), and could not put the old files back; \
         they are in {}",
        exercise_path.display(),
        kept_at.display()
    )]
    ExerciseRestoreFailed {
        exercise_path: PathBuf,
        kept_at: PathBuf,
        cause: String,
    },
    #[error("Exam {0} is not among the exams the user has started and can still answer")]
    MoocExamNotAnswerable(Uuid),
    #[error(transparent)]
    PersistTempFile(#[from] tempfile::PersistError),
    #[error(transparent)]
    Jwt(#[from] jwt_simple::Error),
}

/// Error validating TMC params values.
#[derive(Debug, Error)]
pub enum ParamError {
    #[error("Parameter key/value was empty")]
    Empty,
    #[error("Invalid character found in key/value: {0}")]
    InvalidChar(char),
}

impl LangsError {
    /// The [`TmcError`] this wraps, directly or through a plugin error. Needed because the
    /// transparent wrappers hide it from the `source` chain.
    pub fn tmc_error(&self) -> Option<&tmc_langs_framework::TmcError> {
        match self {
            Self::Tmc(e) | Self::Plugin(tmc_langs_plugins::PluginError::Tmc(e)) => Some(e),
            Self::TestMyCodeClient(e) => e.tmc_error(),
            _ => None,
        }
    }
}
