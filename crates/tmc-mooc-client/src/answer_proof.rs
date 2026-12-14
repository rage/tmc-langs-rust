//! Solving the proof-of-work challenge courses.mooc.fi requires before it stores an answer.

use crate::{MoocClientError, MoocClientResult, MoocClientUpdateData, api};
use altcha::{
    Challenge, ChallengeParameters, CreateChallengeOptions, Payload, SolveChallengeOptions,
};
use base64::Engine;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use std::time::{Duration, Instant};
use tmc_langs_util::progress_reporter;
#[cfg(feature = "ts-rs")]
use ts_rs::TS;
use uuid::Uuid;

/// Time kept after the solve for sending the answer before the challenge expires, on top of
/// the upload at [`SLOW_UPLOAD_BYTES_PER_SECOND`].
const SEND_MARGIN: Duration = Duration::from_secs(30);
/// A slow link's upload rate, so a large archive still reaches the host before the challenge
/// expires.
const SLOW_UPLOAD_BYTES_PER_SECOND: u64 = 128 * 1024;
/// The host draws the solution's counter from up to 1.5 times the expected work.
const WORST_CASE_WORK_RATIO: f64 = 1.5;
/// Key derivations timed to estimate this machine's speed.
const CALIBRATION_DERIVATIONS: u32 = 32;

/// A solved challenge, sent in [`api::ANSWER_PROOF_HEADER`] with an answer and the uploads it
/// names. The host accepts it for one stored answer.
#[derive(Debug, Clone)]
pub(crate) struct AnswerProof {
    pub(crate) header: String,
}

/// How much slower than usual an answer is to send; mirrors [`api::Slowdown`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
#[cfg_attr(feature = "ts-rs", derive(TS))]
pub enum AnswerSlowdown {
    /// Nothing beyond a busy indicator is called for.
    None,
    /// A neutral note, without a reason.
    Mild,
    /// The reason and the expected wait.
    Strong,
}

impl From<api::Slowdown> for AnswerSlowdown {
    fn from(value: api::Slowdown) -> Self {
        match value {
            api::Slowdown::None => Self::None,
            api::Slowdown::Mild => Self::Mild,
            api::Slowdown::Strong => Self::Strong,
        }
    }
}

/// Why an answer is slower than usual to send; mirrors [`api::SlowdownReason`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
#[cfg_attr(feature = "ts-rs", derive(TS))]
pub enum AnswerSlowdownReason {
    /// The user has sent many answers to this exercise service recently.
    User,
    /// Many users are sending answers to this exercise service right now.
    Surge,
}

impl From<api::SlowdownReason> for AnswerSlowdownReason {
    fn from(value: api::SlowdownReason) -> Self {
        match value {
            api::SlowdownReason::User => Self::User,
            api::SlowdownReason::Surge => Self::Surge,
        }
    }
}

/// Solves `issued` for an answer to the exercise, reporting a
/// [`MoocClientUpdateData::AnswerProof`] status update while it runs.
///
/// The deadline counts from `requested_at`, when the challenge was requested, so local clock skew
/// does not matter. `upload_bytes` is the size of the files sent under the proof.
///
/// Fails with [`MoocClientError::AnswerProofOutOfTime`] up front if the worst-case solve plus
/// sending the answer might not fit before the challenge expires.
pub(crate) fn solve(
    exercise_id: Uuid,
    issued: &api::AnswerChallenge,
    requested_at: Instant,
    upload_bytes: u64,
) -> MoocClientResult<AnswerProof> {
    let challenge: Challenge =
        serde_json::from_value(issued.challenge.clone()).map_err(invalid_challenge)?;
    let per_derivation = time_per_derivation(&challenge.parameters)?;
    let expected = per_derivation.mul_f64(f64::from(issued.expected_work));
    let worst_case = expected.mul_f64(WORST_CASE_WORK_RATIO);
    let upload = Duration::from_secs(upload_bytes.div_ceil(SLOW_UPLOAD_BYTES_PER_SECOND));
    let available = Duration::from_secs(u64::from(issued.expires_in_seconds))
        .saturating_sub(requested_at.elapsed())
        .saturating_sub(SEND_MARGIN)
        .saturating_sub(upload);
    let out_of_time = || {
        Box::new(MoocClientError::AnswerProofOutOfTime {
            expected_secs: worst_case.as_secs_f64().ceil() as u64,
            available_secs: available.as_secs(),
        })
    };
    if !fits(worst_case, available) {
        return Err(out_of_time());
    }

    let _stage = SolveStage::start(exercise_id, issued, expected);
    let mut options = SolveChallengeOptions::new(&challenge);
    // At least 1, as 0 disables the timeout.
    options.timeout_ms = u64::try_from(available.as_millis())
        .unwrap_or(u64::MAX)
        .max(1);
    let solution = altcha::solve_challenge(options)
        .map_err(invalid_challenge)?
        .ok_or_else(out_of_time)?;
    encode(challenge, solution)
}

/// Whether a solve taking up to `worst_case` finishes within `available`.
fn fits(worst_case: Duration, available: Duration) -> bool {
    !available.is_zero() && worst_case <= available
}

fn encode(challenge: Challenge, solution: altcha::Solution) -> MoocClientResult<AnswerProof> {
    let payload = serde_json::to_vec(&Payload {
        challenge,
        solution,
    })
    .map_err(invalid_challenge)?;
    Ok(AnswerProof {
        header: base64::engine::general_purpose::STANDARD.encode(payload),
    })
}

/// How long one key derivation with `parameters` takes here, timed on a throwaway challenge.
fn time_per_derivation(parameters: &ChallengeParameters) -> MoocClientResult<Duration> {
    let calibration = altcha::create_challenge(CreateChallengeOptions {
        algorithm: parameters.algorithm.clone(),
        cost: parameters.cost,
        counter: Some(CALIBRATION_DERIVATIONS - 1),
        key_length: parameters.key_length,
        memory_cost: parameters.memory_cost,
        parallelism: parameters.parallelism,
        ..Default::default()
    })
    .map_err(invalid_challenge)?;
    let mut options = SolveChallengeOptions::new(&calibration);
    options.timeout_ms = 0;
    let started = Instant::now();
    altcha::solve_challenge(options).map_err(invalid_challenge)?;
    Ok(started.elapsed() / CALIBRATION_DERIVATIONS)
}

fn invalid_challenge(error: impl std::fmt::Display) -> Box<MoocClientError> {
    Box::new(MoocClientError::InvalidAnswerChallenge {
        error: error.to_string(),
    })
}

/// The status-update stage a solve runs in; finished on drop, whatever the outcome.
struct SolveStage;

impl SolveStage {
    fn start(exercise_id: Uuid, issued: &api::AnswerChallenge, expected: Duration) -> Self {
        progress_reporter::start_stage::<MoocClientUpdateData>(
            1,
            "Preparing the answer".to_string(),
            Some(MoocClientUpdateData::AnswerProof {
                exercise_id,
                slowdown: issued.slowdown.into(),
                reason: issued.reason.map(Into::into),
                expected_work: issued.expected_work,
                expected_seconds: expected.as_secs_f64(),
            }),
        );
        Self
    }
}

impl Drop for SolveStage {
    fn drop(&mut self) {
        progress_reporter::finish_stage::<MoocClientUpdateData>(
            "Finished preparing the answer".to_string(),
            None,
        );
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
pub(crate) mod test {
    use super::*;
    use altcha::VerifySolutionOptions;
    use chrono::Utc;
    use std::collections::BTreeMap;

    pub(crate) const SECRET: &str = "test-secret";

    /// A challenge signed as the host signs one, solved at `counter`.
    pub(crate) fn issue(
        cost: u32,
        counter: u32,
        expected_work: u32,
        expires_in_seconds: u32,
    ) -> api::AnswerChallenge {
        let expires_at = Utc::now() + chrono::Duration::seconds(i64::from(expires_in_seconds));
        let data = BTreeMap::from([
            ("kind".to_string(), serde_json::json!("answer")),
            ("work".to_string(), serde_json::json!(expected_work)),
            (
                "user_id".to_string(),
                serde_json::json!("00000000-0000-0000-0000-000000000001"),
            ),
            ("is_free".to_string(), serde_json::json!(false)),
        ]);
        let challenge = altcha::create_challenge(CreateChallengeOptions {
            algorithm: "PBKDF2/SHA-256".to_string(),
            cost,
            counter: Some(counter),
            data: Some(data),
            expires_at: Some(expires_at.timestamp()),
            hmac_signature_secret: Some(SECRET.to_string()),
            hmac_key_signature_secret: Some(format!("{SECRET}:key")),
            ..Default::default()
        })
        .unwrap();
        api::AnswerChallenge {
            challenge: serde_json::to_value(challenge).unwrap(),
            expected_work,
            expires_at,
            expires_in_seconds,
            slowdown: api::Slowdown::None,
            reason: None,
        }
    }

    /// Decodes and verifies a header the way the host's `proof_of_work::decode_and_verify` does.
    fn host_accepts(header: &str) -> bool {
        let bytes = base64::engine::general_purpose::STANDARD
            .decode(header)
            .unwrap();
        let payload: Payload = serde_json::from_slice(&bytes).unwrap();
        let mut options =
            VerifySolutionOptions::new(&payload.challenge, &payload.solution, SECRET.to_string());
        options.hmac_key_signature_secret = Some(format!("{SECRET}:key"));
        altcha::verify_solution(options).unwrap().verified
    }

    const FIVE_MINUTES: u32 = 5 * 60;

    #[test]
    fn a_solved_challenge_passes_the_hosts_verification() {
        let issued = issue(100, 300, 400, FIVE_MINUTES);
        let proof = solve(Uuid::nil(), &issued, Instant::now(), 0).unwrap();
        assert!(host_accepts(&proof.header));
    }

    #[test]
    fn the_header_carries_the_counter_and_the_challenge_unchanged() {
        let issued = issue(1, 7, 2, FIVE_MINUTES);
        let proof = solve(Uuid::nil(), &issued, Instant::now(), 0).unwrap();
        let bytes = base64::engine::general_purpose::STANDARD
            .decode(&proof.header)
            .unwrap();
        let payload: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
        assert_eq!(payload["challenge"], issued.challenge);
        assert_eq!(payload["solution"]["counter"], 7);
        assert!(payload["solution"]["derivedKey"].is_string());
    }

    #[test]
    fn a_tampered_solution_fails_the_hosts_verification() {
        let issued = issue(1, 7, 2, FIVE_MINUTES);
        let challenge: Challenge = serde_json::from_value(issued.challenge.clone()).unwrap();
        let forged = encode(
            challenge,
            altcha::Solution {
                counter: 7,
                derived_key: "00".repeat(32),
                time: None,
            },
        )
        .unwrap();
        assert!(!host_accepts(&forged.header));
    }

    #[test]
    fn refuses_a_solve_expected_to_outlast_the_challenge() {
        let issued = issue(100, 1, u32::MAX, FIVE_MINUTES);
        let error = solve(Uuid::nil(), &issued, Instant::now(), 0).unwrap_err();
        assert!(matches!(
            *error,
            MoocClientError::AnswerProofOutOfTime { available_secs, .. }
                if available_secs <= 5 * 60
        ));
    }

    #[test]
    fn a_solve_must_fit_even_when_the_counter_lands_high() {
        let available = Duration::from_secs(150);
        let fits_on_average = |expected| {
            fits(
                Duration::mul_f64(expected, WORST_CASE_WORK_RATIO),
                available,
            )
        };
        assert!(fits_on_average(Duration::from_secs(100)));
        assert!(!fits_on_average(Duration::from_secs(101)));
        assert!(!fits(Duration::ZERO, Duration::ZERO));
    }

    #[test]
    fn keeps_time_to_upload_the_archive() {
        let issued = issue(1, 1, 2, FIVE_MINUTES);
        let upload_bytes = u64::from(FIVE_MINUTES) * SLOW_UPLOAD_BYTES_PER_SECOND;
        let error = solve(Uuid::nil(), &issued, Instant::now(), upload_bytes).unwrap_err();
        assert!(matches!(
            *error,
            MoocClientError::AnswerProofOutOfTime {
                available_secs: 0,
                ..
            }
        ));
    }

    #[test]
    fn refuses_a_challenge_that_expires_within_the_send_margin() {
        let issued = issue(1, 1, 2, 10);
        let error = solve(Uuid::nil(), &issued, Instant::now(), 0).unwrap_err();
        assert!(matches!(
            *error,
            MoocClientError::AnswerProofOutOfTime {
                available_secs: 0,
                ..
            }
        ));
    }

    #[test]
    fn counts_the_deadline_from_when_the_challenge_was_requested() {
        let issued = issue(1, 1, 2, FIVE_MINUTES);
        let requested_at = Instant::now() - Duration::from_secs(u64::from(FIVE_MINUTES));
        let error = solve(Uuid::nil(), &issued, requested_at, 0).unwrap_err();
        assert!(matches!(
            *error,
            MoocClientError::AnswerProofOutOfTime { .. }
        ));
    }

    #[test]
    fn a_malformed_challenge_is_reported_as_such() {
        let mut issued = issue(1, 1, 2, FIVE_MINUTES);
        issued.challenge = serde_json::json!({ "parameters": "nope" });
        let error = solve(Uuid::nil(), &issued, Instant::now(), 0).unwrap_err();
        assert!(matches!(
            *error,
            MoocClientError::InvalidAnswerChallenge { .. }
        ));
    }
}
