use chrono::{DateTime, Utc};
use jsonwebtoken::{encode, EncodingKey, Header};
use security::jwt::JwtService;
use serde::{Deserialize, Serialize};
use thiserror::Error;
use uuid::Uuid;

/// Error types for puzzle validation.
///
/// Note: only `PuzzleNotFound`, `InvalidFormat`, and `TokenGenerationFailed`
/// are currently produced by this module. The other variants are reserved for
/// stricter validation (FEN parsing, move legality) that isn't implemented yet.
#[derive(Error, Debug)]
pub enum PuzzleValidationError {
    #[error("Invalid puzzle format: {0}")]
    InvalidFormat(String),
    #[error("Invalid FEN: {0}")]
    InvalidFen(String),
    #[error("Invalid move: {0}")]
    InvalidMove(String),
    #[error("Puzzle not found")]
    PuzzleNotFound,
    #[error("Incorrect solution")]
    IncorrectSolution,
    #[error("Move validation failed: {0}")]
    MoveValidationFailed(String),
    #[error("Token generation failed")]
    TokenGenerationFailed,
}

/// Puzzle data structure.
///
/// Serializable, so it is returned directly by the API. That includes
/// `solution` and `hint`, so clients can currently see the answers.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Puzzle {
    pub id: Uuid,
    /// Starting position in FEN notation (not validated anywhere).
    pub fen: String,
    pub title: String,
    pub difficulty: PuzzleDifficulty,
    pub description: String,
    /// The expected moves, in play order. Compared exactly against submissions.
    pub solution: Vec<ChessMove>,
    pub hint: Option<String>,
    pub created_at: DateTime<Utc>,
}

/// Puzzle difficulty levels.
///
/// Serialized as lowercase strings ("easy", "medium", "hard").
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum PuzzleDifficulty {
    Easy,
    Medium,
    Hard,
}

/// Chess move representation, using square names like "f3" and "g5".
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ChessMove {
    pub from: String,
    pub to: String,
    /// Promotion piece (e.g. "q") for pawn promotions, otherwise `None`.
    pub promotion: Option<String>,
}

/// Puzzle solution submission.
///
/// Built server-side by the handler: `puzzle_id` and `moves` come from the
/// client, while `user_id` and `username` come from the verified JWT.
#[derive(Debug, Deserialize)]
pub struct PuzzleSubmission {
    pub puzzle_id: Uuid,
    pub moves: Vec<ChessMove>,
    pub user_id: i32,
    pub username: String,
}

/// Puzzle validation result.
#[derive(Debug, Serialize)]
pub struct PuzzleValidationResult {
    /// Whether validation ran. A wrong answer is still `success: true`.
    pub success: bool,
    /// Whether the submitted moves matched the stored solution.
    pub correct: bool,
    pub message: String,
    /// Signed JWT proving completion; only present when `correct` is true.
    pub reward_token: Option<String>,
    /// Reward in XLM; only present when `correct` is true.
    pub reward_amount: Option<f64>,
}

/// Puzzle reward token.
///
/// This struct is the payload (claims) of the signed reward JWT.
#[derive(Debug, Serialize, Deserialize)]
pub struct PuzzleRewardToken {
    pub puzzle_id: Uuid,
    pub user_id: i32,
    pub username: String,
    pub completed_at: DateTime<Utc>,
    pub reward_amount: f64,
    /// Random per-token ID, intended to make each token unique.
    pub token_id: String,
}

/// Puzzle validation service.
///
/// Holds the puzzle set in memory and signs/verifies reward tokens with the
/// shared JWT secret. It has no mutable state after construction, so it can be
/// shared across requests behind an `Arc` without locking.
pub struct PuzzleValidationService {
    jwt_service: JwtService,
    puzzles: Vec<Puzzle>,
}

impl PuzzleValidationService {
    /// Create a new puzzle validation service.
    ///
    /// The `3600` is the JWT service's expiry in seconds. Reward tokens are
    /// signed directly in `generate_reward_token` and don't use it.
    pub fn new(jwt_secret: String) -> Self {
        let jwt_service = JwtService::new(jwt_secret, 3600);
        let puzzles = Self::create_default_puzzles();

        Self {
            jwt_service,
            puzzles,
        }
    }

    /// Create default puzzle set.
    ///
    /// Hard-coded for now. The `unwrap()`s on `Uuid::parse_str` are safe
    /// because the IDs are string literals. `created_at` is set to "now" on
    /// each startup, so it is not a stable creation date.
    fn create_default_puzzles() -> Vec<Puzzle> {
        vec![
            Puzzle {
                id: Uuid::parse_str("550e8400-e29b-41d4-a716-446655440001").unwrap(),
                fen: "r1bqkbnr/pppp1ppp/2n5/1B2p3/4P3/5N2/PPPP1PPP/RNBQK2R w KQkq - 0 4"
                    .to_string(),
                title: "Fork Attack".to_string(),
                difficulty: PuzzleDifficulty::Easy,
                description: "Find the knight fork that wins material".to_string(),
                solution: vec![ChessMove {
                    from: "f3".to_string(),
                    to: "g5".to_string(),
                    promotion: None,
                }],
                hint: Some("Look for a knight move that attacks two pieces".to_string()),
                created_at: Utc::now(),
            },
            Puzzle {
                id: Uuid::parse_str("550e8400-e29b-41d4-a716-446655440002").unwrap(),
                fen: "rnbqkb1r/pppp1ppp/5n2/2B1p3/4P3/5N2/PPPP1PPP/RNBQK2R w KQkq - 0 4"
                    .to_string(),
                title: "Pin and Win".to_string(),
                difficulty: PuzzleDifficulty::Medium,
                description: "Use a pin to create a winning advantage".to_string(),
                solution: vec![ChessMove {
                    from: "c4".to_string(),
                    to: "f7".to_string(),
                    promotion: None,
                }],
                hint: Some("The bishop can pin the knight to the king".to_string()),
                created_at: Utc::now(),
            },
            Puzzle {
                id: Uuid::parse_str("550e8400-e29b-41d4-a716-446655440003").unwrap(),
                fen: "r1bqk2r/pppp1ppp/2n2n2/2B1p3/4P3/3N1N2/PPPP1PPP/R1BQK2R w KQkq - 0 6"
                    .to_string(),
                title: "Discovered Attack".to_string(),
                difficulty: PuzzleDifficulty::Hard,
                description: "Execute a discovered attack for checkmate".to_string(),
                // Multi-move solution: moves must be submitted in this exact order.
                solution: vec![
                    ChessMove {
                        from: "d3".to_string(),
                        to: "e5".to_string(),
                        promotion: None,
                    },
                    ChessMove {
                        from: "c4".to_string(),
                        to: "f7".to_string(),
                        promotion: None,
                    },
                ],
                hint: Some("Move the knight first to reveal the bishop's attack".to_string()),
                created_at: Utc::now(),
            },
            Puzzle {
                id: Uuid::parse_str("550e8400-e29b-41d4-a716-446655440004").unwrap(),
                fen: "rnbqkbnr/pp1ppppp/2p5/3p4/3PP3/2N5/PP1PPPPP/R1BQKBNR w KQkq - 0 3"
                    .to_string(),
                title: "Center Control".to_string(),
                difficulty: PuzzleDifficulty::Easy,
                description: "Control the center with your knight".to_string(),
                solution: vec![ChessMove {
                    from: "c3".to_string(),
                    to: "d5".to_string(),
                    promotion: None,
                }],
                hint: Some("Knights are excellent in the center".to_string()),
                created_at: Utc::now(),
            },
            Puzzle {
                id: Uuid::parse_str("550e8400-e29b-41d4-a716-446655440005").unwrap(),
                fen: "rnbqk2r/pppp1ppp/5n2/2B1p3/3PP3/5N2/PPP2PPP/RNBQK2R w KQkq - 0 5".to_string(),
                title: "Double Attack".to_string(),
                difficulty: PuzzleDifficulty::Medium,
                description: "Create a double attack with your bishop".to_string(),
                solution: vec![ChessMove {
                    from: "c4".to_string(),
                    to: "e6".to_string(),
                    promotion: None,
                }],
                hint: Some("Look for squares that attack multiple pieces".to_string()),
                created_at: Utc::now(),
            },
        ]
    }

    /// Get all available puzzles.
    ///
    /// Returns a borrowed slice of the in-memory list (no copy).
    pub fn get_puzzles(&self) -> &Vec<Puzzle> {
        &self.puzzles
    }

    /// Get puzzle by ID.
    ///
    /// Linear scan, which is fine for a handful of puzzles. Returns
    /// `PuzzleNotFound` when no puzzle has that ID.
    pub fn get_puzzle_by_id(&self, puzzle_id: &Uuid) -> Result<&Puzzle, PuzzleValidationError> {
        self.puzzles
            .iter()
            .find(|p| &p.id == puzzle_id)
            .ok_or(PuzzleValidationError::PuzzleNotFound)
    }

    /// Validate puzzle submission.
    ///
    /// Flow: look up the puzzle, compare the moves, and if they match, sign a
    /// reward token. A wrong answer is an `Ok` result with `correct: false`;
    /// `Err` is reserved for an unknown puzzle or a token signing failure.
    pub fn validate_puzzle_solution(
        &self,
        submission: PuzzleSubmission,
    ) -> Result<PuzzleValidationResult, PuzzleValidationError> {
        // Find the puzzle (propagates `PuzzleNotFound`).
        let puzzle = self.get_puzzle_by_id(&submission.puzzle_id)?;

        // Validate the solution
        let is_correct = self.validate_solution_moves(puzzle, &submission.moves)?;

        if is_correct {
            // Generate reward token
            let reward_token = self.generate_reward_token(puzzle, &submission)?;

            Ok(PuzzleValidationResult {
                success: true,
                correct: true,
                message: "Puzzle solved correctly! Reward token generated.".to_string(),
                reward_token: Some(reward_token),
                // Duplicates the amount in `generate_reward_token`; keep in sync.
                reward_amount: Some(0.01), // 0.01 XLM reward
            })
        } else {
            Ok(PuzzleValidationResult {
                success: true,
                correct: false,
                message: "Incorrect solution. Please try again.".to_string(),
                reward_token: None,
                reward_amount: None,
            })
        }
    }

    /// Validate solution moves using basic move comparison.
    ///
    /// This is a literal comparison against the stored solution. It does not
    /// check that moves are legal or that they apply to the puzzle's FEN, and
    /// it accepts only the single stored line (not alternative winning moves).
    fn validate_solution_moves(
        &self,
        puzzle: &Puzzle,
        submitted_moves: &[ChessMove],
    ) -> Result<bool, PuzzleValidationError> {
        // Check if the number of moves matches
        if submitted_moves.len() != puzzle.solution.len() {
            return Ok(false);
        }

        // Validate each move in sequence
        for (submitted_move, expected_move) in submitted_moves.iter().zip(puzzle.solution.iter()) {
            // Compare moves directly
            if !self.moves_equivalent_simple(submitted_move, expected_move) {
                return Ok(false);
            }
        }

        Ok(true)
    }

    /// Check if two moves are equivalent (simple comparison).
    ///
    /// Case-sensitive string comparison, so "G5" does not equal "g5".
    fn moves_equivalent_simple(&self, move1: &ChessMove, move2: &ChessMove) -> bool {
        move1.from == move2.from && move1.to == move2.to && move1.promotion == move2.promotion
    }

    /// Generate reward token for completed puzzle.
    ///
    /// Produces an HS256-signed JWT whose claims are a `PuzzleRewardToken`.
    /// Every call yields a new `token_id`, so repeated solves give distinct tokens.
    fn generate_reward_token(
        &self,
        puzzle: &Puzzle,
        submission: &PuzzleSubmission,
    ) -> Result<String, PuzzleValidationError> {
        let reward_data = PuzzleRewardToken {
            puzzle_id: puzzle.id,
            user_id: submission.user_id,
            username: submission.username.clone(),
            completed_at: Utc::now(),
            reward_amount: 0.01,
            token_id: Uuid::new_v4().to_string(),
        };

        // Convert to a JSON value so it can be used as arbitrary JWT claims.
        // Errors are collapsed into one variant so internals don't leak to callers.
        let token_claims = serde_json::to_value(reward_data)
            .map_err(|_| PuzzleValidationError::TokenGenerationFailed)?;

        // `Header::default()` is HS256, matching the algorithm used to verify.
        let token = encode(
            &Header::default(),
            &token_claims,
            &EncodingKey::from_secret(self.get_jwt_secret().as_ref()),
        )
        .map_err(|_| PuzzleValidationError::TokenGenerationFailed)?;

        Ok(token)
    }

    /// Get JWT secret key.
    ///
    /// Reuses the secret held by `JwtService` so reward tokens and auth tokens
    /// share one signing key.
    fn get_jwt_secret(&self) -> &str {
        &self.jwt_service.secret_key
    }

    /// Verify reward token.
    ///
    /// Checks the signature (HS256) and decodes the claims back into a
    /// `PuzzleRewardToken`. Failure details are deliberately collapsed into
    /// generic `InvalidFormat` errors so callers can't probe why it failed.
    pub fn verify_reward_token(
        &self,
        token: &str,
    ) -> Result<PuzzleRewardToken, PuzzleValidationError> {
        // `Validation::new` enables expiry checking by default, and the
        // jsonwebtoken defaults also require an `exp` claim to be present.
        let token_data = jsonwebtoken::decode::<serde_json::Value>(
            token,
            &jsonwebtoken::DecodingKey::from_secret(self.get_jwt_secret().as_ref()),
            &jsonwebtoken::Validation::new(jsonwebtoken::Algorithm::HS256),
        )
        .map_err(|_| PuzzleValidationError::InvalidFormat("Invalid token".to_string()))?;

        // Signature was fine; now make sure the claims have the expected shape.
        let reward_token: PuzzleRewardToken =
            serde_json::from_value(token_data.claims).map_err(|_| {
                PuzzleValidationError::InvalidFormat("Invalid token format".to_string())
            })?;

        Ok(reward_token)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Builds a service with a throwaway secret for tests.
    fn create_test_service() -> PuzzleValidationService {
        PuzzleValidationService::new("test_secret_key".to_string())
    }

    // Guards against puzzles being added or removed without updating the tests.
    #[test]
    fn test_get_puzzles() {
        let service = create_test_service();
        assert_eq!(service.get_puzzles().len(), 5);
    }

    // Looks up the first puzzle by its fixed ID.
    #[test]
    fn test_get_puzzle_by_id() {
        let service = create_test_service();
        let puzzle_id = Uuid::parse_str("550e8400-e29b-41d4-a716-446655440001").unwrap();
        let puzzle = service.get_puzzle_by_id(&puzzle_id).unwrap();
        assert_eq!(puzzle.title, "Fork Attack");
    }

    // Happy path: the exact stored solution yields a reward token and amount.
    #[test]
    fn test_validate_correct_solution() {
        let service = create_test_service();
        let puzzle_id = Uuid::parse_str("550e8400-e29b-41d4-a716-446655440001").unwrap();

        let submission = PuzzleSubmission {
            puzzle_id,
            moves: vec![ChessMove {
                from: "f3".to_string(),
                to: "g5".to_string(),
                promotion: None,
            }],
            user_id: 1,
            username: "testuser".to_string(),
        };

        let result = service.validate_puzzle_solution(submission).unwrap();
        assert!(result.correct);
        assert!(result.reward_token.is_some());
        assert_eq!(result.reward_amount, Some(0.01));
    }

    // A wrong move is a normal `Ok` result: not correct, and no reward.
    #[test]
    fn test_validate_incorrect_solution() {
        let service = create_test_service();
        let puzzle_id = Uuid::parse_str("550e8400-e29b-41d4-a716-446655440001").unwrap();

        let submission = PuzzleSubmission {
            puzzle_id,
            moves: vec![ChessMove {
                from: "f3".to_string(),
                to: "f4".to_string(),
                promotion: None,
            }],
            user_id: 1,
            username: "testuser".to_string(),
        };

        let result = service.validate_puzzle_solution(submission).unwrap();
        assert!(!result.correct);
        assert!(result.reward_token.is_none());
    }
}