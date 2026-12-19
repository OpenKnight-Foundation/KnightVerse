use crate::puzzle_validation::{
    ChessMove, Puzzle, PuzzleRewardToken, PuzzleSubmission, PuzzleValidationResult,
    PuzzleValidationService,
};
use actix_web::{web, Error, HttpMessage, HttpRequest, HttpResponse, Result};
use security::jwt::Claims;
use serde::{Deserialize, Serialize};
use std::sync::Arc;
use uuid::Uuid;

/// Request payload for submitting a puzzle solution.
///
/// Only the puzzle and the moves come from the client. The user's identity is
/// taken from the JWT, so it can't be spoofed in the body.
#[derive(Debug, Deserialize)]
pub struct SubmitSolutionRequest {
    pub puzzle_id: Uuid,
    /// The user's proposed solution, in play order.
    pub moves: Vec<ChessMove>,
}

/// Response returned after submitting a puzzle solution.
#[derive(Debug, Serialize)]
pub struct SubmitSolutionResponse {
    /// Whether the request was processed without a validation error.
    /// A wrong answer is still `success: true`; check `result.correct`.
    pub success: bool,
    pub result: PuzzleValidationResult,
}

/// Response containing the available puzzles.
#[derive(Debug, Serialize)]
pub struct PuzzleListResponse {
    pub puzzles: Vec<Puzzle>,
}

/// Request payload for verifying a reward token.
#[derive(Debug, Deserialize)]
pub struct VerifyTokenRequest {
    pub token: String,
}

/// Response returned after reward token verification.
///
/// Exactly one of `reward_token` / `error` is populated, depending on `success`.
#[derive(Debug, Serialize)]
pub struct VerifyTokenResponse {
    pub success: bool,
    pub reward_token: Option<PuzzleRewardToken>,
    pub error: Option<String>,
}

/// Extract authenticated user claims from the request.
///
/// Relies on an upstream JWT middleware having validated the token and stored
/// `Claims` in the request extensions. If that middleware isn't applied to
/// the route, this always fails with 401.
///
/// Returns an unauthorized error when JWT claims are unavailable.
fn extract_claims(req: &HttpRequest) -> Result<Claims, Error> {
    req.extensions()
        .get::<Claims>()
        // Clone because `extensions()` returns a borrow that can't outlive this call.
        .cloned()
        .ok_or_else(|| {
            actix_web::error::ErrorUnauthorized("User not authenticated")
        })
}

/// Submit and validate a user's puzzle solution.
///
/// The authenticated user's identity is extracted from JWT claims
/// and attached to the puzzle submission.
///
/// Responses:
///   - 200: validation ran (the answer may still be wrong; see `result.correct`)
///   - 400: validation returned an error (e.g. unknown puzzle, invalid moves)
///   - 401: no authenticated user
pub async fn submit_solution(
    req: HttpRequest,
    puzzle_service: web::Data<Arc<PuzzleValidationService>>,
    solution_request: web::Json<SubmitSolutionRequest>,
) -> Result<HttpResponse, Error> {
    // Fail fast with 401 before doing any work for unauthenticated callers.
    let claims = extract_claims(&req)?;

    // Build the submission from the request body plus the trusted identity.
    let submission = PuzzleSubmission {
        puzzle_id: solution_request.puzzle_id,
        // The Json extractor only gives us a shared reference, so clone the moves.
        moves: solution_request.moves.clone(),
        user_id: claims.user_id,
        username: claims.username,
    };

    match puzzle_service.validate_puzzle_solution(submission) {
        // The service produced a verdict (correct or not, with an optional reward).
        Ok(result) => Ok(HttpResponse::Ok().json(SubmitSolutionResponse {
            success: true,
            result,
        })),

        // The service couldn't validate at all. Return a response in the same
        // shape as the success case so clients parse one format, with
        // everything marked as failed and no reward.
        Err(error) => Ok(HttpResponse::BadRequest().json(
            SubmitSolutionResponse {
                success: false,
                result: PuzzleValidationResult {
                    success: false,
                    correct: false,
                    message: format!("Validation error: {error}"),
                    reward_token: None,
                    reward_amount: None,
                },
            },
        )),
    }
}

/// Retrieve all available puzzles.
pub async fn get_puzzles(
    puzzle_service: web::Data<Arc<PuzzleValidationService>>,
) -> Result<HttpResponse, Error> {
    let puzzles = puzzle_service.get_puzzles();

    // The service lends out its list, so clone it into the owned response body.
    Ok(HttpResponse::Ok().json(PuzzleListResponse {
        puzzles: puzzles.clone(),
    }))
}

/// Retrieve a puzzle using its unique identifier.
///
/// Returns 404 when the requested puzzle does not exist.
pub async fn get_puzzle_by_id(
    puzzle_service: web::Data<Arc<PuzzleValidationService>>,
    // actix parses the path segment as a UUID; a malformed value is rejected
    // with 404/400 before this handler runs.
    path: web::Path<Uuid>,
) -> Result<HttpResponse, Error> {
    let puzzle_id = path.into_inner();

    match puzzle_service.get_puzzle_by_id(&puzzle_id) {
        Ok(puzzle) => Ok(HttpResponse::Ok().json(puzzle)),

        // Any lookup error is reported as 404.
        Err(error) => Ok(HttpResponse::NotFound().json(serde_json::json!({
            "error": format!("Puzzle not found: {error}")
        }))),
    }
}

/// Verify a puzzle reward token.
///
/// Returns the verified reward token when valid.
/// Note: unlike `submit_solution`, this handler doesn't read JWT claims;
/// the token itself is the credential being checked.
pub async fn verify_reward_token(
    puzzle_service: web::Data<Arc<PuzzleValidationService>>,
    token_request: web::Json<VerifyTokenRequest>,
) -> Result<HttpResponse, Error> {
    match puzzle_service.verify_reward_token(&token_request.token) {
        Ok(reward_token) => Ok(HttpResponse::Ok().json(VerifyTokenResponse {
            success: true,
            reward_token: Some(reward_token),
            error: None,
        })),

        // Invalid, expired, or tampered tokens all land here as 400.
        Err(error) => Ok(HttpResponse::BadRequest().json(VerifyTokenResponse {
            success: false,
            reward_token: None,
            error: Some(format!("Token verification failed: {error}")),
        })),
    }
}

/// Register all puzzle-related API routes.
///
/// Routes (all under `/v1/puzzles`):
///   - GET  `/v1/puzzles`               list puzzles
///   - GET  `/v1/puzzles/{puzzle_id}`   fetch one puzzle
///   - POST `/v1/puzzles/submit`        submit a solution (auth required)
///   - POST `/v1/puzzles/verify-token`  verify a reward token
pub fn configure_puzzle_routes(cfg: &mut web::ServiceConfig) {
    cfg.service(
        web::scope("/v1/puzzles")
            .route("", web::get().to(get_puzzles))
            .route("/{puzzle_id}", web::get().to(get_puzzle_by_id))
            .route("/submit", web::post().to(submit_solution))
            .route("/verify-token", web::post().to(verify_reward_token)),
    );
}