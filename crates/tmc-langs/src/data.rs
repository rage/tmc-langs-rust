//! Various data types.

use crate::error::{LangsError, ParamError};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use std::{
    collections::HashMap,
    fmt::{Display, Formatter, Result as FmtResult},
    path::PathBuf,
};
use tmc_mooc_client::{self as mooc, MoocDownloadFailure};
use tmc_testmycode_client::response::{CourseData, CourseDetails, CourseExercise};
use uuid::Uuid;

/// An exercise in the projects directory, tagged with the backend it came from.
#[derive(Debug, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "backend", rename_all = "snake_case")]
#[cfg_attr(feature = "ts-rs", derive(ts_rs::TS))]
pub enum LocalExercise {
    Tmc(LocalTmcExercise),
    Mooc(LocalMoocExercise),
}

/// TMC exercise inside the projects directory.
#[derive(Debug, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "kebab-case")]
#[cfg_attr(feature = "ts-rs", derive(ts_rs::TS))]
pub struct LocalTmcExercise {
    /// The course's on-disk directory name, which is also its TMC slug.
    pub course_slug: String,
    /// `None` for a course downloaded before course ids were recorded.
    pub course_id: Option<u32>,
    pub exercise_slug: String,
    pub exercise_id: u32,
    pub exercise_path: PathBuf,
}

/// MOOC exercise inside the projects directory.
#[derive(Debug, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "kebab-case")]
#[cfg_attr(feature = "ts-rs", derive(ts_rs::TS))]
pub struct LocalMoocExercise {
    /// The course's on-disk directory name, derived from the course name and unique among the
    /// local courses. Not the course's server-side `slug`.
    pub course_slug: String,
    pub course_id: Uuid,
    /// The exercise's on-disk directory name, used as its slug (mirrors the TMC
    /// slug); stable since names are unique per course.
    pub exercise_slug: String,
    pub exercise_id: Uuid,
    pub exercise_path: PathBuf,
}

/// TmcParams is used to safely construct data for a .tmcparams file, which contains lines in the form of
/// export A=B
/// export C=(D, E, F)
/// the keys and values of the inner hashmap are validated to make sure they are valid as bash variables
#[derive(Debug, Default)]
pub struct TmcParams(pub HashMap<ShellString, TmcParam>);

impl TmcParams {
    pub fn new() -> Self {
        Self(HashMap::new())
    }

    pub fn insert_string<S: AsRef<str>, T: AsRef<str>>(
        &mut self,
        key: S,
        value: T,
    ) -> Result<(), LangsError> {
        // validate key
        let key = {
            let key = key.as_ref();
            match Self::is_valid_key(key) {
                Ok(()) => ShellString(key.to_string()),
                Err(e) => return Err(LangsError::InvalidParam(key.to_string(), e)),
            }
        };

        // validate value
        let value = {
            let value = value.as_ref();
            match Self::is_valid_value(value) {
                Ok(()) => ShellString(value.to_string()),
                Err(e) => return Err(LangsError::InvalidParam(value.to_string(), e)),
            }
        };

        self.0.insert(key, TmcParam::String(value));
        Ok(())
    }

    pub fn insert_array<S: AsRef<str>, T: AsRef<str>>(
        &mut self,
        key: S,
        values: Vec<T>,
    ) -> Result<(), LangsError> {
        let key = {
            let key = key.as_ref();
            match Self::is_valid_key(key) {
                Ok(()) => ShellString(key.to_string()),
                Err(e) => return Err(LangsError::InvalidParam(key.to_string(), e)),
            }
        };

        let values = values
            .into_iter()
            .map(|s| {
                let s = s.as_ref();
                match Self::is_valid_value(s) {
                    Ok(()) => Ok(ShellString(s.to_string())),
                    Err(e) => Err(LangsError::InvalidParam(s.to_string(), e)),
                }
            })
            .collect::<Result<Vec<_>, _>>()?;

        self.0.insert(key, TmcParam::Array(values));
        Ok(())
    }

    fn is_valid_key<S: AsRef<str>>(string: S) -> Result<(), ParamError> {
        if string.as_ref().is_empty() {
            return Err(ParamError::Empty);
        }

        for c in string.as_ref().chars() {
            if !c.is_ascii_alphabetic() && c != '_' {
                return Err(ParamError::InvalidChar(c));
            }
        }
        Ok(())
    }

    fn is_valid_value<S: AsRef<str>>(string: S) -> Result<(), ParamError> {
        if string.as_ref().is_empty() {
            return Err(ParamError::Empty);
        }

        for c in string.as_ref().chars() {
            if !c.is_ascii_alphabetic() && c != '_' && c != '-' {
                return Err(ParamError::InvalidChar(c));
            }
        }
        Ok(())
    }
}

// string checked to be a valid shell string
#[derive(Debug, PartialEq, Eq, Hash)]
pub struct ShellString(String);

/// .tmcparams variables can be strings or arrays
#[derive(Debug)]
pub enum TmcParam {
    String(ShellString),
    Array(Vec<ShellString>),
}

// the Display impl escapes the inner strings with shellwords
impl Display for TmcParam {
    fn fmt(&self, f: &mut Formatter<'_>) -> FmtResult {
        match self {
            Self::String(s) => s.fmt(f),
            Self::Array(v) => write!(
                f,
                "( {} )",
                v.iter()
                    .map(|s| s.to_string())
                    .collect::<Vec<_>>()
                    .join(" ")
            ),
        }
    }
}

// the Display impl escapes the inner string with shellwords
impl Display for ShellString {
    fn fmt(&self, f: &mut Formatter<'_>) -> FmtResult {
        write!(f, "{}", shellwords::escape(&self.0))
    }
}

#[derive(Debug)]
pub enum TmcDownloadResult {
    Success {
        downloaded: Vec<TmcExerciseDownload>,
        skipped: Vec<TmcExerciseDownload>,
    },
    Failure {
        downloaded: Vec<TmcExerciseDownload>,
        skipped: Vec<TmcExerciseDownload>,
        failed: Vec<(TmcExerciseDownload, Vec<String>, TmcDownloadFailure)>,
    },
}

pub struct DownloadTarget {
    pub target: TmcExerciseDownload,
    pub checksum: String,
    pub kind: DownloadTargetKind,
}

pub enum DownloadTargetKind {
    Template,
    Submission { submission_id: u32 },
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "kebab-case")]
#[cfg_attr(feature = "ts-rs", derive(ts_rs::TS))]
pub struct TmcExerciseDownload {
    pub id: u32,
    pub course_slug: String,
    pub exercise_slug: String,
    pub path: PathBuf,
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "kebab-case")]
#[cfg_attr(feature = "ts-rs", derive(ts_rs::TS))]
pub struct MoocExerciseDownload {
    /// The requested exercise's id (not the internal editor task id), so callers
    /// can match each download/skip/failure to the exercise.
    pub exercise_id: Uuid,
    pub path: PathBuf,
}

#[derive(Debug, Serialize, Deserialize, JsonSchema)]
#[cfg_attr(feature = "ts-rs", derive(ts_rs::TS))]
pub struct CombinedCourseData {
    pub details: CourseDetails,
    pub exercises: Vec<CourseExercise>,
    pub settings: CourseData,
}

/// A mooc course, its exercise slides and the current user's progress in it,
/// fetched together. The mooc counterpart of [`CombinedCourseData`].
#[derive(Debug, Serialize, Deserialize, JsonSchema)]
#[cfg_attr(feature = "ts-rs", derive(ts_rs::TS))]
pub struct CombinedMoocCourseData {
    pub course: mooc::Course,
    pub slides: Vec<mooc::TmcExerciseSlide>,
    pub progress: mooc::CourseProgress,
}

#[derive(Debug, Serialize, Deserialize, JsonSchema)]
#[cfg_attr(feature = "ts-rs", derive(ts_rs::TS))]
pub struct DownloadOrUpdateTmcCourseExercisesResult {
    pub downloaded: Vec<TmcExerciseDownload>,
    pub skipped: Vec<TmcExerciseDownload>,
    /// Each failure with its error chain, outermost first, and why it failed.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub failed: Option<Vec<(TmcExerciseDownload, Vec<String>, TmcDownloadFailure)>>,
}

/// Why a TMC exercise could not be downloaded.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "kebab-case")]
#[cfg_attr(feature = "ts-rs", derive(ts_rs::TS))]
pub enum TmcDownloadFailure {
    /// tmc.mooc.fi has no such exercise, or not for this user.
    NotFound,
    ServerError,
    ConnectionError,
    /// The download could not be unpacked or written into the exercise folder.
    ExtractFailed,
    Other,
}

/// A setting in a TmcConfig file.
#[derive(Debug, Serialize, Deserialize, Clone, JsonSchema)]
#[serde(untagged)]
#[cfg_attr(feature = "ts-rs", derive(ts_rs::TS))]
pub enum ConfigValue {
    // `toml::Value` does not implement `JsonSchema`; represent it as an
    // arbitrary JSON value, matching the `unknown` ts-rs renders it as.
    Value(#[schemars(with = "Option<serde_json::Value>")] Option<toml::Value>),
    Path(PathBuf),
}

#[derive(Debug, Serialize, Deserialize, JsonSchema)]
#[cfg_attr(feature = "ts-rs", derive(ts_rs::TS))]
pub struct DownloadOrUpdateMoocCourseExercisesResult {
    pub downloaded: Vec<MoocExerciseDownload>,
    pub skipped: Vec<MoocExerciseDownload>,
    /// Each failure with its error chain, outermost first, and why it failed.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub failed: Option<Vec<(MoocExerciseDownload, Vec<String>, MoocDownloadFailure)>>,
    /// The chapter of each `failed` entry whose failure is `closed-chapter`.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub closed_chapters: Vec<MoocExerciseClosedChapter>,
}

/// The chapter that has not opened yet and holds a requested mooc exercise.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "kebab-case")]
#[cfg_attr(feature = "ts-rs", derive(ts_rs::TS))]
pub struct MoocExerciseClosedChapter {
    pub exercise_id: Uuid,
    pub chapter_name: String,
    /// The chapter's position in the course, from 1.
    pub chapter_number: i32,
    pub opens_at: chrono::DateTime<chrono::Utc>,
}

/// Outcome of restoring a past mooc submission.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "kebab-case")]
#[cfg_attr(feature = "ts-rs", derive(ts_rs::TS))]
pub enum MoocOldSubmissionRestore {
    /// The submission's archive was overlaid on a fresh stub.
    Restored,
    /// The host has no files for the submission, so nothing on disk was touched.
    /// Only an exercise type with no files at all reaches this; a tmc submission
    /// always has its archive, wherever it was made.
    NothingToDownload,
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod test {
    use super::*;

    #[test]
    fn combined_mooc_course_data_round_trips() {
        let json = serde_json::json!({
            "course": {
                "id": "3fa85f64-5717-4562-b3fc-2c963f66afa6",
                "slug": "intro",
                "name": "Intro",
                "description": null,
                "organization_name": "mooc.fi",
                "ai_policy": "full_use",
                "url": "https://courses.mooc.fi/org/uh-cs/courses/python",
                "language_code": "fi-FI",
                "language_group_id": "0e1a9e5c-4c1b-4b8e-9c3a-1b0c6a2f5d06",
                "moved_to_course_id": null,
                "closed_at": null,
                "successor_course_id": null,
                "is_enrolled": true,
                "is_staff": false,
                "exercise_numbering": "per_chapter",
            },
            "slides": [{
                "slide_id": "0e1a9e5c-4c1b-4b8e-9c3a-1b0c6a2f5d01",
                "exercise_id": "0e1a9e5c-4c1b-4b8e-9c3a-1b0c6a2f5d02",
                "course_id": "3fa85f64-5717-4562-b3fc-2c963f66afa6",
                "exam_id": null,
                "exercise_name": "part01-01",
                "exercise_order_number": 1,
                "deadline": "2026-10-01T12:00:00Z",
                "tasks": [{
                    "task_id": "0e1a9e5c-4c1b-4b8e-9c3a-1b0c6a2f5d03",
                    "order_number": 0,
                    "assignment": [],
                    "public_spec": {
                        "type": "editor",
                        "archive_name": "part01-01",
                        "stub_download_url": "https://courses.mooc.fi/stub.tar.zst",
                        "student_file_paths": ["src/main.py"],
                        "checksum": "abc",
                        "browser_test": null,
                    },
                    "model_solution_spec": null,
                    "checksum": "abc",
                    "exercise_service_slug": "tmc",
                }],
                "page_url": "https://courses.mooc.fi/org/uh-cs/courses/python/chapter-1/page-1",
                "chapter": {
                    "id": "0e1a9e5c-4c1b-4b8e-9c3a-1b0c6a2f5d04",
                    "name": "Getting started",
                    "chapter_number": 1,
                    "locking_status": "Unlocked",
                    "unserved_exercise_count": 2,
                },
                "model_solution_revealed": true,
                "exercise_number": 3,
            }],
            "progress": {
                "course_id": "3fa85f64-5717-4562-b3fc-2c963f66afa6",
                "exercises": [{
                    "exercise_id": "0e1a9e5c-4c1b-4b8e-9c3a-1b0c6a2f5d02",
                    "score_given": 0.5,
                    "score_maximum": 1,
                    "completed": false,
                    "attempted": true,
                    "standing": "Attempted",
                    "max_tries": 3,
                    "tries_left": 2,
                    "pending_teacher_review": "awaits_teacher",
                    "exercise_locked": true,
                    "reviewing_stage": "waiting_for_teacher",
                    "teacher_review": null,
                    "exercise_number": 3,
                }],
                "closed_chapters": [{
                    "id": "0e1a9e5c-4c1b-4b8e-9c3a-1b0c6a2f5d05",
                    "name": "Later",
                    "chapter_number": 2,
                    "opens_at": "2030-01-01T00:00:00Z",
                    "exercises": [],
                }],
            },
        });

        let data: CombinedMoocCourseData = serde_json::from_value(json.clone()).unwrap();
        assert_eq!(serde_json::to_value(&data).unwrap(), json);
    }
}
