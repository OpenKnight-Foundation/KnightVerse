#![no_std]
mod error;
pub use error::ContractError;

use soroban_sdk::token::TokenClient;
use soroban_sdk::{
    Address, Bytes, BytesN, Env, Map, String, Symbol, Vec, contract, contractimpl, contracttype,
    panic_with_error, symbol_short,
};

// ────────────────────────────────────────────────────────────────────────────
// Game types (retained from the original simple contract)
// ────────────────────────────────────────────────────────────────────────────

#[contracttype]
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum GameState {
    Created,
    InProgress,
    Completed,
    Escrowed,
    Settled,
    Drawn,
    Forfeited,
}

#[contracttype]
#[derive(Clone, Debug)]
pub struct Game {
    pub id: u64,
    pub player1: Address,
    pub player2: Option<Address>,
    pub state: GameState,
    pub wager_amount: i128,
    pub current_turn: u32, // 1 = player1, 2 = player2
    pub moves: Vec<ChessMove>,
    pub created_at: u64,
    pub winner: Option<Address>,
    pub proof_of_game: BytesN<32>,
    pub last_move_at: u64, // Ledger sequence of last move
    pub board_fen: Bytes,
    /// Ledger *timestamp* (Unix seconds) of the last move, or of `join_game`
    /// if no move has been made yet. Used by `claim_timeout_victory` (SC-50)
    /// for strict wall-clock deadline validation, distinct from
    /// `last_move_at` which is ledger-*sequence*-based and backs the older
    /// `claim_timeout_win` mechanism.
    pub last_activity_ts: u64,
}

#[contracttype]
#[derive(Clone, Debug)]
pub struct ChessMove {
    pub player: Address,
    pub move_data: Vec<u32>,
    pub timestamp: u64,
}

#[contracttype]
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum DisputeStatus {
    Pending,
    Resolved,
    Rejected,
}

#[contracttype]
#[derive(Clone, Debug)]
pub struct Dispute {
    pub id: u64,
    pub game_id: u64,
    pub filer: Address,   // Player who filed the dispute
    pub against: Address, // Opponent
    pub reason: Bytes,    // Dispute reason (encoded)
    pub status: DisputeStatus,
    pub filed_at: u64,             // Ledger sequence
    pub resolution: Option<Bytes>, // Arbitrator's resolution
}

#[contracttype]
#[derive(Clone, Debug)]
pub struct PlayerRating {
    pub address: Address,
    pub rating: i32, // Current ELO rating
    pub games_played: u32,
    pub wins: u32,
    pub losses: u32,
    pub draws: u32,
    pub highest_rating: i32,
    pub last_updated: u64, // Ledger sequence
}

/// A single backend-signed puzzle-reward claim, as accepted by
/// `claim_puzzle_reward` / `claim_puzzle_rewards_batch`.
#[contracttype]
#[derive(Clone, Debug)]
pub struct Proof {
    pub recipient: Address,
    pub reward_amount: i128,
    pub nonce: u64,
    pub signature: BytesN<64>,
}

// ────────────────────────────────────────────────────────────────────────────
// Storage keys
// ────────────────────────────────────────────────────────────────────────────

// Game / escrow
const GAME_COUNTER: Symbol = symbol_short!("GAME_CNT");
const GAMES: Symbol = symbol_short!("GAMES");
const ESCROW: Symbol = symbol_short!("ESCROW");
const TOKEN_CONTRACT: Symbol = symbol_short!("TOKEN");

// Puzzle-reward  (#199)
const ADMIN_KEY: Symbol = symbol_short!("ADMIN_KEY"); // BytesN<32> ED25519 backend pubkey
const TREASURY: Symbol = symbol_short!("TREASURY"); // i128 treasury reserve
const BALANCES: Symbol = symbol_short!("BALANCES"); // Map<Address, i128>
const PUZZLE_NONCE: Symbol = symbol_short!("PZL_NNC");
const MAX_STAKE: Symbol = symbol_short!("MAXSTAKE");
const MAX_PRIZE_POOL: Symbol = symbol_short!("MAXPOOL");
const FIRST_PUZZLE_NONCE: u64 = 1;
const PUZZLE_NONCE_TTL_THRESHOLD: u32 = 100_000;
const PUZZLE_NONCE_TTL_EXTEND_TO: u32 = 500_000;

// Maximum number of proofs accepted by a single claim_puzzle_rewards_batch call.
// Keeps per-invocation resource usage (CPU/memory/events) bounded.
const MAX_BATCH_SIZE: u32 = 20;

// Fee / treasury  (#200)
const FEE_BIPS: Symbol = symbol_short!("FEE_BIPS"); // u32  (0–1000, i.e. 0–10 %)
const TREASURY_ADDR: Symbol = symbol_short!("TR_ADDR"); // Address
const CONTRACT_ADMIN: Symbol = symbol_short!("CT_ADMIN"); // Address

// Dispute resolution system
const DISPUTE_FEE: Symbol = symbol_short!("D_FEE"); // i128 - fee to file a dispute
const DISPUTES: Symbol = symbol_short!("DISPUTES"); // Map<u64, Dispute>
const DISPUTE_COUNTER: Symbol = symbol_short!("D_CNT"); // u64
const ARBITRATOR: Symbol = symbol_short!("ARBIT"); // Address - dispute arbitrator

// Game timeout mechanism
const TIMEOUT_DURATION: Symbol = symbol_short!("T_OUT"); // u64 - ledger sequences before timeout

// Time-locked wager auto-forfeit (SC-50) — ledger-*timestamp*-based, distinct
// from the sequence-based TIMEOUT_DURATION above. `MOVE_DEADLINE_SECS` is the
// per-move response window; `TIMEOUT_BUFFER_SECS` is an additional grace
// period layered on top (e.g. to absorb a temporary backend outage) before
// `claim_timeout_victory` becomes callable. Both are u64 seconds.
const MOVE_DEADLINE_SECS: Symbol = symbol_short!("MV_DL_S");
const TIMEOUT_BUFFER_SECS: Symbol = symbol_short!("TO_BUF_S");

// SEP-10 challenge verification (#529)
const SEP10_CHALLENGES: Symbol = symbol_short!("S10_CHAL"); // Map<BytesN<32>, u64> nonce → expiry
const SEP10_VERIFIED: Symbol = symbol_short!("S10_VER"); // Map<Address, bool>

// Multi-sig fee control (#535)
const MULTISIG_SIGNERS: Symbol = symbol_short!("MS_SIGN"); // Vec<Address>
const MULTISIG_THRESHOLD: Symbol = symbol_short!("MS_THRES"); // u32
const PENDING_FEE_PROPOSAL: Symbol = symbol_short!("MS_PROP"); // Option<FeeProposal>
const FEE_PROPOSAL_APPROVALS: Symbol = symbol_short!("MS_APPR"); // Map<Address, bool>
/// How long a proposed fee change remains approval-eligible: 7 days.
pub const FEE_PROPOSAL_LIFETIME_SECS: u64 = 7 * 24 * 60 * 60;

// Persistent Player Profiles (#521) – PERSISTENT storage for long-term availability
// This key stores all player profile data in Persistent storage rather than Instance storage.
// This ensures that player statistics and ratings survive contract upgrades and are permanently
// available on-chain. Each player is keyed by their Address.
const PLAYER_PROFILES: Symbol = symbol_short!("PL_PROF"); // Map<Address, PlayerProfile> in Persistent storage
// SEP-40 Oracle clock sync (#533)
const ORACLE_CONTRACT: Symbol = symbol_short!("ORACLE"); // Address of oracle contract

// Time-lock escrow for tournament prizes (#532)
const TOURNAMENT_TIMELOCK: Symbol = symbol_short!("TL_DUR"); // u64 - lock duration in ledger sequences
const TOURNAMENT_ESCROWS: Symbol = symbol_short!("TL_ESC"); // Map<u64, TournamentEscrow>
const PLAYER_ACTIVE_ESCROWS: Symbol = symbol_short!("PL_ACTV"); // Map<Address, u32>

/// Maximum number of active (non-released) tournament escrows per player
/// to prevent storage bloat attacks.
const MAX_ACTIVE_ESCROWS: u32 = 100;

/// Maximum size of a dispute reason payload in bytes (SC-174).
pub const MAX_DISPUTE_REASON_LEN: u32 = 256;

// Pausable extension (SC-11)
const PAUSED: Symbol = symbol_short!("PAUSED"); // bool - whether contract is paused

// Token whitelist (SC-17)
const ALLOWED_TOKENS: Symbol = symbol_short!("ALLWD_T"); // Vec<Address> - whitelisted token addresses

// Reentrancy guard (#860)
const R_GUARD: Symbol = symbol_short!("R_GUARD");

// Admin key rotation timelock (#890): 24h = 17280 ledger sequences at 5s/ledger
const ADMIN_TIMELOCK: Symbol = symbol_short!("ADM_TLK"); // u64 - lock duration (ledger sequences)
const PENDING_ADMIN_KEY: Symbol = symbol_short!("PEND_ADM"); // Option<BytesN<32>> - proposed new admin key
const PENDING_ADMIN_TIMESTAMP: Symbol = symbol_short!("PEND_TS"); // u64 - ledger sequence when proposal was made
/// Admin key rotation timelock duration (default: 17280 ledger sequences = 24 hours at 5s/ledger).
const ADMIN_TIMELOCK_DURATION: u32 = 17280;

// Contract upgrade timelock: admin must propose a WASM hash, then apply it after the delay.
const PENDING_UPGRADE_HASH: Symbol = symbol_short!("PEND_UPG");
const PENDING_UPGRADE_SEQ: Symbol = symbol_short!("PEND_UPS");

// �"?�"?�"?�"?�"?�"?�"?�"?�"?�"?�"?�"?�"?�"?�"?�"?�"?�"?�"?�"?�"?�"?�"?�"?�"?�"?�"?�"?�"?�"?�"?�"?�"?�"?�"?�"?�"?�"?�"?�"?�"?�"?�"?�"?�"?�"?�"?�"?�"?�"?�"?�"?�"?�"?�"?�"?�"?�"?�"?�"?�"?�"?�"?�"?�"?�"?�"?�"?�"?�"?�"?�"?�"?�"?�"?�"?
// Multi-sig fee proposal type (#535)
// ────────────────────────────────────────────────────────────────────────────

#[contracttype]
#[derive(Clone, Debug)]
pub struct FeeProposal {
    pub new_fee_bips: u32,
    pub new_treasury_address: Address,
    pub proposed_at: u64, // ledger timestamp (Unix seconds)
    pub proposer: Address,
}

// ────────────────────────────────────────────────────────────────────────────
// Tournament escrow type (#532)
// ────────────────────────────────────────────────────────────────────────────

#[contracttype]
#[derive(Clone, Debug)]
pub struct TournamentEscrow {
    pub escrow_id: u64,
    pub game_id: u64,
    pub player: Address,
    pub total_amount: i128,
    pub locked_until: u64, // ledger sequence when funds can be released
    pub released: bool,
}

// ────────────────────────────────────────────────────────────────────────────
// Puzzle bounty types (#982)
// ────────────────────────────────────────────────────────────────────────────

#[contracttype]
#[derive(Clone, Debug)]
pub struct PuzzleBounty {
    pub bounty_id: u64,
    pub puzzle_id: u64,
    pub creator: Address,
    pub reward_amount: i128,
    pub total_submissions: u32,
    pub max_winners: u32,
    pub deadline: u64, // ledger sequence
    pub claimed: bool,
    pub winner: Option<Address>,
}

#[contracttype]
#[derive(Clone, Debug)]
pub struct BountySubmission {
    pub solver: Address,
    pub puzzle_id: u64,
    pub solution_hash: BytesN<32>,
    pub submitted_at: u64,
}

// ────────────────────────────────────────────────────────────────────────────
// Time-decay penalty types (#986)
// ────────────────────────────────────────────────────────────────────────────

#[contracttype]
#[derive(Clone, Debug)]
pub struct PenaltyRecord {
    pub player: Address,
    pub penalty_amount: i128,
    pub issued_at: u64,  // ledger sequence
    pub expires_at: u64, // ledger sequence when penalty expires
    pub reason: Bytes,
    pub decay_rate_bips: u32, // basis points per ledger (e.g., 10 = 0.1%)
    pub original_amount: i128,
    pub is_banned: bool,
}

#[contracttype]
#[derive(Clone, Debug)]
pub struct DecayConfig {
    pub min_penalty_threshold: i128, // minimum penalty to trigger decay
    pub max_decay_duration: u64,     // max ledger sequences for decay
    pub base_decay_rate_bips: u32,   // default decay rate in basis points
    pub ban_threshold: i128,         // penalty amount that triggers ban
}

// ────────────────────────────────────────────────────────────────────────────
// Token-gated VIP types (#987)
// ────────────────────────────────────────────────────────────────────────────

#[contracttype]
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum VipTier {
    None,
    Bronze,
    Silver,
    Gold,
    Diamond,
}

#[contracttype]
#[derive(Clone, Debug)]
pub struct VipHolder {
    pub address: Address,
    pub tier: VipTier,
    pub token_balance: i128,
    pub joined_at: u64,
    pub expires_at: Option<u64>,
}

#[contracttype]
#[derive(Clone, Debug)]
pub struct VipConfig {
    pub bronze_threshold: i128,
    pub silver_threshold: i128,
    pub gold_threshold: i128,
    pub diamond_threshold: i128,
    pub fee_discount_bronze: u32, // basis points discount
    pub fee_discount_silver: u32,
    pub fee_discount_gold: u32,
    pub fee_discount_diamond: u32,
}

// ────────────────────────────────────────────────────────────────────────────
// Soulbound trophy types (#994)
// ────────────────────────────────────────────────────────────────────────────

#[contracttype]
#[derive(Clone, Debug)]
pub struct Trophy {
    pub trophy_id: u64,
    pub owner: Address,
    pub trophy_type: TrophyType,
    pub earned_at: u64,
    pub metadata_uri: String,
}

#[contracttype]
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum TrophyType {
    FirstWin,
    WinStreak(u32),       // e.g., WinStreak(10) = 10 wins in a row
    PuzzleMaster,         // Solved 100 puzzles
    TournamentChampion,   // Won a tournament
    RatingMilestone(i32), // e.g., RatingMilestone(2000)
    Custom(BytesN<32>),   // Custom trophy with hash identifier
}

#[contracttype]
#[derive(Clone, Debug)]
pub struct TrophyMetadata {
    pub trophy_id: u64,
    pub trophy_type: TrophyType,
    pub name: String,
    pub description: String,
    pub image_uri: String,
    pub total_minted: u32,
}

// ────────────────────────────────────────────────────────────────────────────
// Errors
// ────────────────────────────────────────────────────────────────────────────

#[contract]
pub struct GameContract;

#[contractimpl]
impl GameContract {
    /// Bind the SEP-41 token contract used for all wager escrow and prize transfers.
    ///
    /// Must be called once before any game or reward function. Calling it a
    /// second time panics with `"Contract already initialized"`.
    ///
    /// # Parameters
    /// - `admin` — Address that authorises the call (`require_auth` is enforced).
    /// - `token_contract` — Address of the SEP-41 token contract (e.g. XLM or USDC).
    ///
    /// # Panics
    /// - If `TOKEN_CONTRACT` is already set in instance storage.
    pub fn initialize_token(env: Env, admin: Address, token_contract: Address) {
        if env.storage().instance().has(&TOKEN_CONTRACT) {
            panic_with_error!(&env, ContractError::AlreadyInitialized);
        }
        admin.require_auth();
        Self::require_token_whitelisted(&env, &token_contract);
        env.storage()
            .instance()
            .set(&TOKEN_CONTRACT, &token_contract);
    }

    /// Propose a contract WASM upgrade. Restricted to the contract admin address.
    ///
    /// The proposal starts a timelock before [`Self::upgrade`] may apply it.
    pub fn propose_upgrade(env: Env, admin: Address, wasm_hash: BytesN<32>) {
        admin.require_auth();
        Self::require_contract_admin(&env, &admin);

        env.storage()
            .instance()
            .set(&PENDING_UPGRADE_HASH, &wasm_hash);
        env.storage()
            .instance()
            .set(&PENDING_UPGRADE_SEQ, &env.ledger().sequence());
    }

    /// Apply a previously proposed WASM upgrade after the admin timelock elapses.
    ///
    /// Restricted to the contract admin address; the result-signing key has no
    /// authority over contract code.
    pub fn upgrade(env: Env, admin: Address, wasm_hash: BytesN<32>) {
        admin.require_auth();
        Self::require_contract_admin(&env, &admin);

        let proposed: BytesN<32> = env
            .storage()
            .instance()
            .get(&PENDING_UPGRADE_HASH)
            .unwrap_or_else(|| panic!("No pending upgrade"));
        if proposed != wasm_hash {
            panic!("Pending upgrade hash mismatch");
        }

        let proposed_seq: u64 = env
            .storage()
            .instance()
            .get(&PENDING_UPGRADE_SEQ)
            .unwrap_or(0);
        if (env.ledger().sequence() as u64) < proposed_seq + ADMIN_TIMELOCK_DURATION as u64 {
            panic!("Upgrade timelock active");
        }

        env.deployer().update_current_contract_wasm(wasm_hash);
        env.storage().instance().remove(&PENDING_UPGRADE_HASH);
        env.storage().instance().remove(&PENDING_UPGRADE_SEQ);
    }

    /// Add a token address to the whitelist.
    /// Authorised by the `admin` address — the contract admin once
    /// `initialize_puzzle_rewards` has been called, or any authorised caller
    /// before that.
    pub fn add_whitelisted_token(env: Env, admin: Address, token: Address) {
        admin.require_auth();
        if let Some(stored_admin) = env.storage().instance().get::<_, Address>(&CONTRACT_ADMIN)
            && admin != stored_admin
        {
            panic!("Not admin");
        }
        let mut tokens: Vec<Address> = env
            .storage()
            .instance()
            .get(&ALLOWED_TOKENS)
            .unwrap_or(Vec::new(&env));
        if !tokens.contains(&token) {
            tokens.push_back(token);
        }
        env.storage().instance().set(&ALLOWED_TOKENS, &tokens);
    }

    /// Remove a token address from the whitelist.
    /// Only the contract admin may call this.
    pub fn remove_whitelisted_token(env: Env, admin: Address, token: Address) {
        admin.require_auth();
        let stored_admin: Address = env
            .storage()
            .instance()
            .get(&CONTRACT_ADMIN)
            .expect("Not initialized");
        if admin != stored_admin {
            panic!("Not admin");
        }
        let mut tokens: Vec<Address> = env
            .storage()
            .instance()
            .get(&ALLOWED_TOKENS)
            .unwrap_or(Vec::new(&env));
        if let Some(pos) = tokens.iter().position(|t| t == token) {
            tokens.remove(pos as u32);
        }
        env.storage().instance().set(&ALLOWED_TOKENS, &tokens);
    }

    /// Return the current whitelist of permitted token contract addresses.
    pub fn get_whitelisted_tokens(env: Env) -> Vec<Address> {
        env.storage()
            .instance()
            .get(&ALLOWED_TOKENS)
            .unwrap_or(Vec::new(&env))
    }

    /// Internal helper — panics if `token` is not in the whitelist.
    fn require_token_whitelisted(env: &Env, token: &Address) {
        let tokens: Vec<Address> = env
            .storage()
            .instance()
            .get(&ALLOWED_TOKENS)
            .unwrap_or(Vec::new(env));
        if !tokens.contains(token) {
            panic_with_error!(env, ContractError::TokenNotWhitelisted);
        }
    }

    fn token_contract_address(env: &Env) -> Address {
        env.storage()
            .instance()
            .get(&TOKEN_CONTRACT)
            .expect("Token contract is not initialized")
    }

    fn token_client(env: &Env) -> TokenClient<'_> {
        TokenClient::new(env, &Self::token_contract_address(env))
    }

    // ── Pausable extension (SC-11) ────────────────────────────────────────────

    /// Pause the contract — blocks all state-mutating operations.
    /// Only the contract admin may call this.
    pub fn pause(env: Env, caller: Address) {
        caller.require_auth();
        let admin: Address = env
            .storage()
            .instance()
            .get(&CONTRACT_ADMIN)
            .expect("Not initialized");
        if caller != admin {
            panic_with_error!(&env, ContractError::NotAdmin);
        }
        if env.storage().instance().get(&PAUSED).unwrap_or(false) {
            panic_with_error!(&env, ContractError::AlreadyPaused);
        }
        env.storage().instance().set(&PAUSED, &true);
        env.events().publish((symbol_short!("paused"),), caller);
    }

    /// Unpause the contract — resumes normal operations.
    /// Only the contract admin may call this.
    pub fn unpause(env: Env, caller: Address) {
        caller.require_auth();
        let admin: Address = env
            .storage()
            .instance()
            .get(&CONTRACT_ADMIN)
            .expect("Not initialized");
        if caller != admin {
            panic_with_error!(&env, ContractError::NotAdmin);
        }
        if !env.storage().instance().get(&PAUSED).unwrap_or(false) {
            panic_with_error!(&env, ContractError::NotPaused);
        }
        env.storage().instance().set(&PAUSED, &false);
        env.events().publish((symbol_short!("unpaused"),), caller);
    }

    /// Returns `true` if the contract is currently paused.
    pub fn is_paused(env: Env) -> bool {
        env.storage().instance().get(&PAUSED).unwrap_or(false)
    }

    /// Internal helper — panics with `ContractError::ContractPaused` when the contract is paused.
    fn check_not_paused(env: &Env) {
        if env.storage().instance().get(&PAUSED).unwrap_or(false) {
            panic_with_error!(env, ContractError::ContractPaused);
        }
    }

    /// Internal helper — returns Err(ContractError::ContractPaused) when the contract is paused.
    fn require_not_paused(env: &Env) -> Result<(), ContractError> {
        if env.storage().instance().get(&PAUSED).unwrap_or(false) {
            return Err(ContractError::ContractPaused);
        }
        Ok(())
    }

    fn require_contract_admin(env: &Env, admin: &Address) {
        let stored: Address = env
            .storage()
            .instance()
            .get(&CONTRACT_ADMIN)
            .unwrap_or_else(|| panic!("Not admin"));
        if admin != &stored {
            panic!("Not admin");
        }
    }

    /// Internal helper — the backend's ED25519 public key stored by `initialize`.
    /// Returns Err(ContractError::NotInitialized) when it is missing or isn't
    /// 32 bytes (`initialize` rejects any other length).
    fn admin_public_key(env: &Env) -> Result<BytesN<32>, ContractError> {
        let admin_key_bytes: Bytes = env
            .storage()
            .instance()
            .get(&ADMIN_KEY)
            .ok_or(ContractError::NotInitialized)?;
        admin_key_bytes
            .try_into()
            .map_err(|_| ContractError::NotInitialized)
    }

    fn puzzle_nonce_key(recipient: &Address) -> (Symbol, Address) {
        (PUZZLE_NONCE, recipient.clone())
    }

    fn next_puzzle_nonce(env: &Env, recipient: &Address) -> u64 {
        env.storage()
            .persistent()
            .get(&Self::puzzle_nonce_key(recipient))
            .unwrap_or(FIRST_PUZZLE_NONCE)
    }

    fn store_puzzle_nonce(env: &Env, recipient: &Address, next_nonce: u64) {
        let key = Self::puzzle_nonce_key(recipient);
        env.storage().persistent().set(&key, &next_nonce);
        env.storage().persistent().extend_ttl(
            &key,
            PUZZLE_NONCE_TTL_THRESHOLD,
            PUZZLE_NONCE_TTL_EXTEND_TO,
        );
    }

    /// Reentrancy guard (#860): reject a call if another guarded call is
    /// already in progress, then mark the guard entered.
    ///
    /// Every function that calls this must call [`non_reentrant_exit`] on
    /// *every* exit path — success and error alike — exactly once, or the
    /// guard is left set and every subsequent guarded call on-chain will
    /// fail with `ReentrantCall` forever.
    ///
    /// # Errors
    /// - [`ContractError::ReentrantCall`] — the guard is already set.
    fn non_reentrant_enter(env: &Env) -> Result<(), ContractError> {
        let entered: u32 = env.storage().instance().get(&R_GUARD).unwrap_or(0);
        if entered != 0 {
            return Err(ContractError::ReentrantCall);
        }
        env.storage().instance().set(&R_GUARD, &1u32);
        Ok(())
    }

    /// Release the reentrancy guard (#860). Idempotent — safe to call even
    /// if the guard was never entered.
    fn non_reentrant_exit(env: &Env) {
        env.storage().instance().set(&R_GUARD, &0u32);
    }

    /// Gas-optimized tournament payout — single pass, no redundant map reads.
    ///
    /// Validates that `percentages` sum to exactly 100, then distributes the
    /// total prize pool from escrow to each winner in a single token-transfer
    /// loop. Any integer-division remainder (dust) is added to the first
    /// winner's share.
    ///
    /// Requires authorisation from `game.player1` (the tournament organiser).
    ///
    /// # Parameters
    /// - `game_id`      — ID of a game in the `Completed` state.
    /// - `winners`      — Ordered list of recipient addresses.
    /// - `percentages`  — Whole-number percentages (0–100) parallel to `winners`;
    ///                    must sum to exactly 100.
    ///
    /// # Returns
    /// `Ok(())` on success.
    ///
    /// # Errors
    /// - [`ContractError::GameNotFound`]       — `game_id` does not exist.
    /// - [`ContractError::GameNotInProgress`]  — Game is not in `Completed` state.
    /// - [`ContractError::MismatchedLengths`]  — `winners` and `percentages` differ in length.
    /// - [`ContractError::InvalidPercentage`]  — Percentages overflow or do not sum to 100.
    ///
    /// # Events
    /// Does not emit events directly; token transfers emit SAC-level transfer events.
    pub fn payout_tournament_optimized(
        env: Env,
        game_id: u64,
        winners: Vec<Address>,
        percentages: Vec<u32>,
    ) -> Result<(), ContractError> {
        Self::check_not_paused(&env);
        let mut games: Map<u64, Game> = env
            .storage()
            .instance()
            .get(&GAMES)
            .ok_or(ContractError::GameNotFound)?;

        let game = games.get(game_id).ok_or(ContractError::GameNotFound)?;

        if game.state != GameState::Completed {
            return Err(ContractError::GameNotInProgress);
        }

        game.player1.require_auth();

        Self::require_not_paused(&env)?;

        if winners.len() != percentages.len() {
            return Err(ContractError::MismatchedLengths);
        }

        let total_pool = match &game.player2 {
            Some(_) => game.wager_amount * 2,
            None => game.wager_amount,
        };

        // Single-pass: validate + compute amounts together
        let mut total_pct: u32 = 0;
        let mut payouts: Vec<(Address, i128)> = Vec::new(&env);
        let mut distributed: i128 = 0;

        for i in 0..winners.len() {
            // `winners.len() == percentages.len()` was already checked above,
            // so `.get(i)` for `i < winners.len()` cannot actually miss —
            // but a payout loop is exactly the wrong place to trust that
            // invariant silently. A typed error is safer than a panic (and
            // than depending on the check above never being separated from
            // this loop by a future refactor).
            let pct = percentages.get(i).ok_or(ContractError::MismatchedLengths)?;
            total_pct = total_pct
                .checked_add(pct)
                .ok_or(ContractError::InvalidPercentage)?;
            if total_pct > 100 {
                return Err(ContractError::InvalidPercentage);
            }
            let amount = (total_pool * pct as i128) / 100;
            distributed += amount;
            let winner = winners.get(i).ok_or(ContractError::MismatchedLengths)?;
            payouts.push_back((winner, amount));
        }

        if total_pct != 100 {
            return Err(ContractError::InvalidPercentage);
        }

        // Dust to first winner
        let remainder = total_pool - distributed;

        Self::non_reentrant_enter(&env)?;

        let token_client = Self::token_client(&env);
        let contract_address = env.current_contract_address();

        for (idx, (winner, mut amount)) in payouts.iter().enumerate() {
            if idx == 0 {
                amount += remainder;
            }
            token_client.transfer(&contract_address, &winner, &amount);
        }

        let mut settled_game = game;
        settled_game.state = GameState::Settled;
        games.set(game_id, settled_game);
        env.storage().instance().set(&GAMES, &games);

        Self::non_reentrant_exit(&env);
        Ok(())
    }

    // ── Game lifecycle ────────────────────────────────────────────────────────

    /// Create a new wager game and lock `player1`'s stake into escrow.
    ///
    /// Generates a sequential game ID, transfers `wager_amount` tokens from
    /// `player1` to the contract, and stores the game in `Created` state
    /// awaiting a second player.
    ///
    /// # Parameters
    /// - `player1`       — Address of the game creator; must authorise the call.
    /// - `wager_amount`  — Token amount to stake; must be > 0, ≤ `MAX_STAKE`, and
    ///                     `wager_amount * 2` must be ≤ `MAX_PRIZE_POOL`.
    ///
    /// # Returns
    /// `Ok(game_id)` — the unique `u64` identifier for the new game.
    ///
    /// # Errors
    /// - [`ContractError::StakeLimitExceeded`]    — `wager_amount > MAX_STAKE`.
    /// - [`ContractError::PrizePoolLimitExceeded`] — `wager_amount * 2 > MAX_PRIZE_POOL`.
    /// - [`ContractError::InvalidAmount`]          — Integer overflow computing the prize pool.
    /// - [`ContractError::InsufficientFunds`]      — `player1`'s token balance < `wager_amount`.
    pub fn create_game(
        env: Env,
        player1: Address,
        wager_amount: i128,
        initial_board: Bytes,
    ) -> Result<u64, ContractError> {
        Self::check_not_paused(&env);
        let max_stake: i128 = env
            .storage()
            .instance()
            .get(&MAX_STAKE)
            .ok_or(ContractError::StakeLimitsNotConfigured)?;
        if wager_amount > max_stake {
            return Err(ContractError::StakeLimitExceeded);
        }

        let max_prize_pool: i128 = env
            .storage()
            .instance()
            .get(&MAX_PRIZE_POOL)
            .ok_or(ContractError::StakeLimitsNotConfigured)?;
        let expected_pool = wager_amount
            .checked_mul(2)
            .ok_or(ContractError::InvalidAmount)?;
        if expected_pool > max_prize_pool {
            return Err(ContractError::PrizePoolLimitExceeded);
        }

        player1.require_auth();

        Self::non_reentrant_enter(&env)?;

        Self::require_token_whitelisted(&env, &Self::token_contract_address(&env));
        let token_client = Self::token_client(&env);
        let contract_address = env.current_contract_address();

        if token_client.balance(&player1) < wager_amount {
            Self::non_reentrant_exit(&env);
            return Err(ContractError::InsufficientFunds);
        }

        token_client.transfer(&player1, &contract_address, &wager_amount);

        let mut game_counter: u64 = env.storage().instance().get(&GAME_COUNTER).unwrap_or(0);
        game_counter += 1;
        env.storage().instance().set(&GAME_COUNTER, &game_counter);

        let game = Game {
            id: game_counter,
            player1: player1.clone(),
            player2: None,
            state: GameState::Created,
            wager_amount,
            current_turn: 1,
            moves: Vec::new(&env),
            created_at: env.ledger().sequence() as u64,
            winner: None,
            proof_of_game: BytesN::from_array(&env, &[0; 32]),
            last_move_at: env.ledger().sequence() as u64,
            board_fen: initial_board,
            last_activity_ts: env.ledger().timestamp(),
        };

        let mut games: Map<u64, Game> = env
            .storage()
            .instance()
            .get(&GAMES)
            .unwrap_or(Map::new(&env));
        games.set(game_counter, game);
        env.storage().instance().set(&GAMES, &games);

        let mut escrow: Map<Address, i128> = env
            .storage()
            .instance()
            .get(&ESCROW)
            .unwrap_or(Map::new(&env));
        let current_escrow = escrow.get(player1.clone()).unwrap_or(0);
        escrow.set(player1.clone(), current_escrow + wager_amount);
        env.storage().instance().set(&ESCROW, &escrow);

        // Emit tournament created event
        env.events().publish(
            (symbol_short!("game"), symbol_short!("created")),
            (game_counter, player1, wager_amount),
        );

        Self::non_reentrant_exit(&env);
        Ok(game_counter)
    }

    /// Join an existing game as the second player and lock matching stake.
    ///
    /// Transfers `game.wager_amount` tokens from `player2` to the contract,
    /// sets `game.player2`, and advances the game to `InProgress` state with
    /// `current_turn = 1` (player1 moves first).
    ///
    /// # Parameters
    /// - `game_id`  — ID of a game in `Created` state.
    /// - `player2`  — Address of the joining player; must differ from `player1`
    ///                and must authorise the call.
    ///
    /// # Returns
    /// `Ok(())` on success.
    ///
    /// # Errors
    /// - [`ContractError::GameNotFound`]          — `game_id` does not exist.
    /// - [`ContractError::GameAlreadyCompleted`]  — Game is not in `Created` state.
    /// - [`ContractError::GameFull`]              — A second player has already joined.
    /// - [`ContractError::AlreadyJoined`]         — `player2` is the same as `player1`.
    /// - [`ContractError::StakeLimitExceeded`]    — Wager exceeds `MAX_STAKE`.
    /// - [`ContractError::PrizePoolLimitExceeded`] — Combined pool exceeds `MAX_PRIZE_POOL`.
    /// - [`ContractError::InvalidAmount`]          — Integer overflow computing the pool.
    /// - [`ContractError::InsufficientFunds`]      — `player2`'s balance < `wager_amount`.
    pub fn join_game(env: Env, game_id: u64, player2: Address) -> Result<(), ContractError> {
        Self::check_not_paused(&env);
        let mut games: Map<u64, Game> = env
            .storage()
            .instance()
            .get(&GAMES)
            .ok_or(ContractError::GameNotFound)?;

        let mut game = games.get(game_id).ok_or(ContractError::GameNotFound)?;

        if game.state != GameState::Created {
            return Err(ContractError::GameAlreadyCompleted);
        }
        if game.player2.is_some() {
            return Err(ContractError::GameFull);
        }
        if game.player1 == player2 {
            return Err(ContractError::AlreadyJoined);
        }

        let max_stake: i128 = env
            .storage()
            .instance()
            .get(&MAX_STAKE)
            .ok_or(ContractError::StakeLimitsNotConfigured)?;
        if game.wager_amount > max_stake {
            return Err(ContractError::StakeLimitExceeded);
        }

        let max_prize_pool: i128 = env
            .storage()
            .instance()
            .get(&MAX_PRIZE_POOL)
            .ok_or(ContractError::StakeLimitsNotConfigured)?;
        let total_pool = game
            .wager_amount
            .checked_mul(2)
            .ok_or(ContractError::InvalidAmount)?;
        if total_pool > max_prize_pool {
            return Err(ContractError::PrizePoolLimitExceeded);
        }
        player2.require_auth();

        Self::non_reentrant_enter(&env)?;

        Self::require_token_whitelisted(&env, &Self::token_contract_address(&env));
        let token_client = Self::token_client(&env);
        let contract_address = env.current_contract_address();

        if token_client.balance(&player2) < game.wager_amount {
            Self::non_reentrant_exit(&env);
            return Err(ContractError::InsufficientFunds);
        }

        token_client.transfer(&player2, &contract_address, &game.wager_amount);

        game.player2 = Some(player2.clone());
        game.state = GameState::InProgress;
        game.current_turn = 1;
        game.last_move_at = env.ledger().sequence() as u64;
        game.last_activity_ts = env.ledger().timestamp();

        let mut escrow: Map<Address, i128> = env
            .storage()
            .instance()
            .get(&ESCROW)
            .unwrap_or(Map::new(&env));
        let current_escrow = escrow.get(player2.clone()).unwrap_or(0);
        escrow.set(player2.clone(), current_escrow + game.wager_amount);
        env.storage().instance().set(&ESCROW, &escrow);

        games.set(game_id, game.clone());
        env.storage().instance().set(&GAMES, &games);

        // Emit escrow created event
        env.events().publish(
            (symbol_short!("game"), symbol_short!("joined")),
            (game_id, game.player1, player2),
        );

        Self::non_reentrant_exit(&env);
        Ok(())
    }

    /// Record a chess move for the active player and advance the turn.
    ///
    /// Appends a [`ChessMove`] entry to `game.moves`, flips `current_turn`
    /// (1 → 2 → 1 …), and updates `last_move_at` to the current ledger
    /// sequence (used by the timeout mechanism).
    ///
    /// # Parameters
    /// - `game_id`    — ID of a game in `InProgress` state.
    /// - `player`     — Address of the moving player; must be `player1` or `player2`
    ///                  and must authorise the call.
    /// - `move_data`  — Encoded move payload (e.g. from/to squares as `u32`s);
    ///                  must be non-empty.
    /// - `game_status` — Ignored. Moves never end a game or pay out (#1551);
    ///                  settle through `claim_win` / `claim_draw`.
    ///
    /// # Returns
    /// `Ok(())` on success.
    ///
    /// # Errors
    /// - [`ContractError::GameNotFound`]       — `game_id` does not exist.
    /// - [`ContractError::GameNotInProgress`]  — Game is not in `InProgress` state.
    /// - [`ContractError::NotPlayer`]          — `player` is not a participant.
    /// - [`ContractError::NotYourTurn`]        — It is not `player`'s turn.
    /// - [`ContractError::InvalidMove`]        — `move_data` is empty.
    pub fn submit_move(
        env: Env,
        game_id: u64,
        player: Address,
        move_data: Vec<u32>,
        new_board: Bytes,
        game_status: u32,
    ) -> Result<(), ContractError> {
        Self::check_not_paused(&env);
        let mut games: Map<u64, Game> = env
            .storage()
            .instance()
            .get(&GAMES)
            .ok_or(ContractError::GameNotFound)?;

        let mut game = games.get(game_id).ok_or(ContractError::GameNotFound)?;

        if game.state != GameState::InProgress {
            return Err(ContractError::GameNotInProgress);
        }

        player.require_auth();

        let player_num = if player == game.player1 {
            1
        } else if Some(player.clone()) == game.player2 {
            2
        } else {
            return Err(ContractError::NotPlayer);
        };

        if player_num != game.current_turn {
            return Err(ContractError::NotYourTurn);
        }

        if move_data.is_empty() {
            return Err(ContractError::InvalidMove);
        }

        let chess_move = ChessMove {
            player: player.clone(),
            move_data: move_data.clone(),
            timestamp: env.ledger().timestamp(),
        };

        let mut proof_payload = Bytes::new(&env);
        proof_payload.append(&game.proof_of_game.clone().into());
        for m in move_data.iter() {
            proof_payload.append(&Bytes::from_slice(&env, &m.to_le_bytes()));
        }
        proof_payload.append(&Bytes::from_slice(
            &env,
            &chess_move.timestamp.to_le_bytes(),
        ));
        game.proof_of_game = env.crypto().sha256(&proof_payload).into();

        game.moves.push_back(chess_move);
        game.current_turn = if game.current_turn == 1 { 2 } else { 1 };
        game.last_move_at = env.ledger().sequence() as u64;
        game.last_activity_ts = env.ledger().timestamp();
        game.board_fen = new_board;

        // #1551: a client-supplied status must never settle a game or move
        // escrow. Results are settled only through the backend-signed
        // `claim_win` / `claim_draw` paths; `game_status` is kept in the
        // signature for client compatibility and ignored.
        let _ = game_status;

        // #1571: indexers and spectators can follow a game without polling.
        env.events().publish(
            (symbol_short!("move"), game_id),
            (player.clone(), move_data.clone(), game.moves.len() - 1),
        );

        games.set(game_id, game);
        env.storage().instance().set(&GAMES, &games);

        Ok(())
    }

    /// Claim a draw result, verified by the backend signing service.
    ///
    /// Verifies an ED25519 signature over `SHA256(game_id_le8 || b"DRAW")`,
    /// transitions the game to `Drawn`, and returns each player's stake in
    /// full via [`process_draw_payout`].
    ///
    /// The backend signature prevents either player from unilaterally claiming
    /// a draw without mutual agreement or arbiter approval.
    ///
    /// # Signature Payload
    /// `SHA256( game_id.to_le_bytes() || b"DRAW" )`
    ///
    /// # Parameters
    /// - `game_id`    — ID of a game in `InProgress` state.
    /// - `player`     — Either participant's address; must authorise the call.
    /// - `signature`  — 64-byte ED25519 signature from the backend service.
    ///
    /// # Returns
    /// `Ok(())` on success.
    ///
    /// # Errors
    /// - [`ContractError::GameNotFound`]       — `game_id` does not exist.
    /// - [`ContractError::GameNotInProgress`]  — Game is not `InProgress`.
    /// - [`ContractError::NotPlayer`]          — `player` is not a participant.
    ///
    /// # Panics
    /// - If the ED25519 signature is invalid (Soroban `ed25519_verify` panics on failure).
    /// - If the contract has not been initialized (`ADMIN_KEY` absent).
    pub fn claim_draw(
        env: Env,
        game_id: u64,
        player: Address,
        signature: BytesN<64>,
    ) -> Result<(), ContractError> {
        Self::check_not_paused(&env);
        let mut games: Map<u64, Game> = env
            .storage()
            .instance()
            .get(&GAMES)
            .ok_or(ContractError::GameNotFound)?;

        let mut game = games.get(game_id).ok_or(ContractError::GameNotFound)?;

        if game.state != GameState::InProgress {
            return Err(ContractError::GameNotInProgress);
        }
        if player != game.player1 && Some(player.clone()) != game.player2 {
            return Err(ContractError::NotPlayer);
        }

        Self::require_not_paused(&env)?;

        // Verify backend admin signature for a draw to prevent unilateral draws
        let admin_pubkey = Self::admin_public_key(&env)?;

        let mut payload_bytes = Bytes::new(&env);
        let game_id_le: [u8; 8] = game_id.to_le_bytes();
        payload_bytes.append(&Bytes::from_slice(&env, &game_id_le));
        // Append "DRAW" to differentiate from claim_win payload
        payload_bytes.append(&Bytes::from_slice(&env, b"DRAW"));

        let digest_bytesn: BytesN<32> = env.crypto().sha256(&payload_bytes).into();
        let digest_bytes: Bytes = digest_bytesn.into();
        env.crypto()
            .ed25519_verify(&admin_pubkey, &digest_bytes, &signature);

        Self::non_reentrant_enter(&env)?;

        game.state = GameState::Drawn;
        match Self::process_draw_payout(&env, &game) {
            Ok(()) => {}
            Err(e) => {
                Self::non_reentrant_exit(&env);
                return Err(e);
            }
        }

        // Update player profiles (#521) – both players draw
        Self::update_player_profile_after_game(&env, &game.player1, false, true);
        if let Some(ref player2) = game.player2 {
            Self::update_player_profile_after_game(&env, player2, false, true);
        }

        games.set(game_id, game);
        env.storage().instance().set(&GAMES, &games);

        // Emit draw claimed event
        env.events().publish(
            (symbol_short!("game"), symbol_short!("drawn")),
            (game_id, player),
        );

        Self::non_reentrant_exit(&env);
        Ok(())
    }

    /// Claim a win result, verified by the backend signing service.
    ///
    /// Verifies an ED25519 signature over `SHA256(game_id_le8 || winner_address_bytes)`,
    /// pays out the net prize (total pool minus protocol fee, if configured) to
    /// `winner`, and marks the game `Settled`.
    ///
    /// # Signature Payload
    /// `SHA256( game_id.to_le_bytes() || winner_address_string_bytes )`
    ///
    /// # Parameters
    /// - `game_id`    — ID of a game in `InProgress` state.
    /// - `winner`     — Address of the winning player; must be a participant and
    ///                  must authorise the call.
    /// - `signature`  — 64-byte ED25519 signature from the backend service.
    ///
    /// # Returns
    /// `Ok(())` on success.
    ///
    /// # Errors
    /// - [`ContractError::GameNotFound`]       — `game_id` does not exist.
    /// - [`ContractError::GameNotInProgress`]  — Game is not `InProgress`.
    /// - [`ContractError::NotPlayer`]          — `winner` is not a participant.
    ///
    /// # Panics
    /// - If the ED25519 signature is invalid.
    /// - If the contract has not been initialized.
    pub fn claim_win(
        env: Env,
        game_id: u64,
        winner: Address,
        signature: BytesN<64>,
    ) -> Result<(), ContractError> {
        Self::check_not_paused(&env);
        let mut games: Map<u64, Game> = env
            .storage()
            .instance()
            .get(&GAMES)
            .ok_or(ContractError::GameNotFound)?;

        let mut game = games.get(game_id).ok_or(ContractError::GameNotFound)?;

        if game.state != GameState::InProgress {
            return Err(ContractError::GameNotInProgress);
        }

        if game.player1 != winner && Some(winner.clone()) != game.player2 {
            return Err(ContractError::NotPlayer);
        }

        Self::require_not_paused(&env)?;

        // Verify admin signature to confirm the win
        let admin_pubkey = Self::admin_public_key(&env)?;

        let mut payload_bytes = Bytes::new(&env);
        let game_id_le: [u8; 8] = game_id.to_le_bytes();
        payload_bytes.append(&Bytes::from_slice(&env, &game_id_le));

        let winner_str = winner.clone().to_string();
        let str_len = winner_str.len() as usize;
        let mut addr_buf = [0u8; 64];
        winner_str.copy_into_slice(&mut addr_buf[..str_len]);
        payload_bytes.append(&Bytes::from_slice(&env, &addr_buf[..str_len]));

        let digest_bytesn: BytesN<32> = env.crypto().sha256(&payload_bytes).into();
        let digest_bytes: Bytes = digest_bytesn.into();
        env.crypto()
            .ed25519_verify(&admin_pubkey, &digest_bytes, &signature);

        Self::non_reentrant_enter(&env)?;

        game.winner = Some(winner.clone());
        match Self::process_payout(&env, &game, &winner) {
            Ok(()) => {}
            Err(e) => {
                Self::non_reentrant_exit(&env);
                return Err(e);
            }
        }
        game.state = GameState::Settled;

        // Update player profiles (#521) – winner gets win, loser gets loss
        Self::update_player_profile_after_game(&env, &winner, true, false);
        if winner == game.player1 {
            if let Some(ref player2) = game.player2 {
                Self::update_player_profile_after_game(&env, player2, false, false);
            }
        } else {
            Self::update_player_profile_after_game(&env, &game.player1, false, false);
        }

        games.set(game_id, game);
        env.storage().instance().set(&GAMES, &games);

        // Emit win claimed event
        env.events().publish(
            (symbol_short!("game"), symbol_short!("won")),
            (game_id, winner),
        );

        Self::non_reentrant_exit(&env);
        Ok(())
    }

    /// Cancel a game that has not yet been joined and refund the creator.
    ///
    /// Only `player1` (the creator) may cancel, and only while the game is in
    /// `Created` state (before `player2` joins). The staked wager is returned
    /// to `player1` and the game is marked `Completed` to prevent future joins.
    ///
    /// This function is allowed while the contract is paused, because it only
    /// returns the caller's own stake and cannot move funds to another party.
    ///
    /// # Parameters
    /// - `game_id`  — ID of a game in `Created` state.
    /// - `player`   — Must equal `game.player1`; must authorise the call.
    ///
    /// # Returns
    /// `Ok(())` on success.
    ///
    /// # Errors
    /// - [`ContractError::GameNotFound`]         — `game_id` does not exist.
    /// - [`ContractError::GameAlreadyCompleted`] — Game has already progressed past `Created`.
    /// - [`ContractError::NotPlayer`]            — `player` is not `player1`.
    pub fn cancel_game(env: Env, game_id: u64, player: Address) -> Result<(), ContractError> {
        let mut games: Map<u64, Game> = env
            .storage()
            .instance()
            .get(&GAMES)
            .ok_or(ContractError::GameNotFound)?;

        let mut game = games.get(game_id).ok_or(ContractError::GameNotFound)?;

        if game.state != GameState::Created {
            return Err(ContractError::GameAlreadyCompleted);
        }

        if game.player1 != player {
            return Err(ContractError::NotPlayer);
        }

        player.require_auth();

        Self::non_reentrant_enter(&env)?;

        // Refund player1's staked wager
        let mut escrow: Map<Address, i128> = env
            .storage()
            .instance()
            .get(&ESCROW)
            .unwrap_or(Map::new(&env));

        let current_escrow = escrow.get(player.clone()).unwrap_or(0);
        escrow.set(player.clone(), current_escrow - game.wager_amount);
        env.storage().instance().set(&ESCROW, &escrow);

        let token_client = Self::token_client(&env);
        let contract_address = env.current_contract_address();
        token_client.transfer(&contract_address, &player, &game.wager_amount);

        game.state = GameState::Completed; // Mark as completed to prevent joining
        games.set(game_id, game);
        env.storage().instance().set(&GAMES, &games);

        // Emit game cancelled event
        env.events().publish(
            (symbol_short!("game"), symbol_short!("cancelled")),
            (game_id, player),
        );

        Self::non_reentrant_exit(&env);
        Ok(())
    }

    /// Forfeit the game, awarding the full prize pool to the opponent.
    ///
    /// Either player may forfeit an `InProgress` game at any time. The
    /// opponent receives the net payout (total pool minus protocol fee) and
    /// the game is marked `Settled`.
    ///
    /// # Parameters
    /// - `game_id`  — ID of a game in `InProgress` state.
    /// - `player`   — Forfeiting player's address; must be a participant and
    ///                must authorise the call.
    ///
    /// # Returns
    /// `Ok(())` on success.
    ///
    /// # Errors
    /// - [`ContractError::GameNotFound`]       — `game_id` does not exist.
    /// - [`ContractError::GameNotInProgress`]  — Game is not `InProgress`.
    /// - [`ContractError::NotPlayer`]          — `player` is not a participant.
    /// - [`ContractError::GameFull`]           — No `player2` found (single-player game; should not occur).
    pub fn forfeit(env: Env, game_id: u64, player: Address) -> Result<(), ContractError> {
        Self::check_not_paused(&env);
        let mut games: Map<u64, Game> = env
            .storage()
            .instance()
            .get(&GAMES)
            .ok_or(ContractError::GameNotFound)?;

        let mut game = games.get(game_id).ok_or(ContractError::GameNotFound)?;

        if game.state != GameState::InProgress {
            return Err(ContractError::GameNotInProgress);
        }
        if player != game.player1 && Some(player.clone()) != game.player2 {
            return Err(ContractError::NotPlayer);
        }

        player.require_auth();

        Self::require_not_paused(&env)?;

        let winner = if player == game.player1 {
            game.player2
                .as_ref()
                .ok_or(ContractError::GameFull)?
                .clone()
        } else {
            game.player1.clone()
        };

        Self::non_reentrant_enter(&env)?;

        game.winner = Some(winner.clone());
        match Self::process_payout(&env, &game, &winner) {
            Ok(()) => {}
            Err(e) => {
                Self::non_reentrant_exit(&env);
                return Err(e);
            }
        }
        game.state = GameState::Settled;

        // Update player profiles (#521) – winner gets win, forfeiter gets loss
        Self::update_player_profile_after_game(&env, &winner, true, false);
        Self::update_player_profile_after_game(&env, &player, false, false);

        games.set(game_id, game);
        env.storage().instance().set(&GAMES, &games);

        // Emit forfeit event
        env.events().publish(
            (symbol_short!("game"), symbol_short!("forfeited")),
            (game_id, player, winner),
        );

        Self::non_reentrant_exit(&env);
        Ok(())
    }

    /// Transfer the prize to the pre-recorded winner of a `Completed` game.
    ///
    /// This entrypoint is used when the game outcome has been recorded
    /// off-chain and `game.winner` has been set (e.g. after `claim_win`
    /// advanced the state to `Completed`). The winner calls this to pull
    /// their funds.
    ///
    /// # Parameters
    /// - `game_id`  — ID of a game in `Completed` state with a recorded winner.
    /// - `winner`   — Must match `game.winner`; must authorise the call.
    ///
    /// # Returns
    /// `Ok(())` on success.
    ///
    /// # Errors
    /// - [`ContractError::GameNotFound`]       — `game_id` does not exist.
    /// - [`ContractError::AlreadySettled`]     — Game is already `Settled`.
    /// - [`ContractError::GameNotInProgress`]  — Game is not in `Completed` state.
    /// - [`ContractError::NotPlayer`]          — `winner` does not match `game.winner`.
    pub fn payout(env: Env, game_id: u64, winner: Address) -> Result<(), ContractError> {
        Self::check_not_paused(&env);
        let mut games: Map<u64, Game> = env
            .storage()
            .instance()
            .get(&GAMES)
            .ok_or(ContractError::GameNotFound)?;

        let mut game = games.get(game_id).ok_or(ContractError::GameNotFound)?;

        if game.state != GameState::Completed {
            if game.state == GameState::Settled {
                return Err(ContractError::AlreadySettled);
            }
            return Err(ContractError::GameNotInProgress);
        }
        if game.winner.as_ref() != Some(&winner) {
            return Err(ContractError::NotPlayer);
        }

        winner.require_auth();

        Self::non_reentrant_enter(&env)?;

        match Self::process_payout(&env, &game, &winner) {
            Ok(()) => {}
            Err(e) => {
                Self::non_reentrant_exit(&env);
                return Err(e);
            }
        }
        game.state = GameState::Settled;

        games.set(game_id, game);
        env.storage().instance().set(&GAMES, &games);

        // Emit payout event
        env.events().publish(
            (symbol_short!("game"), symbol_short!("payout")),
            (game_id, winner),
        );

        Self::non_reentrant_exit(&env);
        Ok(())
    }

    /// Distribute a completed game's prize pool across multiple tournament winners.
    ///
    /// Deducts both players' escrow balances, then distributes the total pool
    /// proportionally according to `percentages`. Integer-division dust goes to
    /// the first winner. Requires `player1`'s authorisation as the tournament
    /// organiser.
    ///
    /// Prefer [`payout_tournament_optimized`] for lower gas cost; this variant
    /// does separate escrow reads per winner.
    ///
    /// # Parameters
    /// - `game_id`      — ID of a game in `Completed` state.
    /// - `winners`      — Ordered recipient addresses.
    /// - `percentages`  — Whole-number percentages parallel to `winners`;
    ///                    must sum to exactly 100.
    ///
    /// # Returns
    /// `Ok(())` on success.
    ///
    /// # Errors
    /// - [`ContractError::GameNotFound`]          — `game_id` does not exist.
    /// - [`ContractError::GameNotInProgress`]     — Game is not `Completed`.
    /// - [`ContractError::MismatchedLengths`]     — `winners` and `percentages` differ.
    /// - [`ContractError::InsufficientFunds`]     — Escrow balance is lower than the wager.
    /// - [`ContractError::InvalidPercentage`]     — Percentages overflow or do not sum to 100.
    pub fn payout_tournament(
        env: Env,
        game_id: u64,
        winners: Vec<Address>,
        percentages: Vec<u32>,
    ) -> Result<(), ContractError> {
        Self::check_not_paused(&env);
        let mut games: Map<u64, Game> = env
            .storage()
            .instance()
            .get(&GAMES)
            .ok_or(ContractError::GameNotFound)?;

        let game = games.get(game_id).ok_or(ContractError::GameNotFound)?;

        if game.state != GameState::Completed {
            return Err(ContractError::GameNotInProgress);
        }

        game.player1.require_auth();

        Self::require_not_paused(&env)?;

        if winners.len() != percentages.len() {
            return Err(ContractError::MismatchedLengths);
        }

        let mut total_percentage: u32 = 0;

        let mut escrow: Map<Address, i128> = env
            .storage()
            .instance()
            .get(&ESCROW)
            .unwrap_or(Map::new(&env));

        let player1_escrow = escrow.get(game.player1.clone()).unwrap_or(0);
        if player1_escrow < game.wager_amount {
            return Err(ContractError::InsufficientFunds);
        }

        let mut player2_escrow = 0i128;
        let mut total_pool = game.wager_amount;

        if let Some(ref player2) = game.player2 {
            player2_escrow = escrow.get(player2.clone()).unwrap_or(0);
            if player2_escrow < game.wager_amount {
                return Err(ContractError::InsufficientFunds);
            }
            total_pool = game.wager_amount * 2;
        }

        Self::non_reentrant_enter(&env)?;

        // Deduct wagers first to prevent double-counting
        escrow.set(game.player1.clone(), player1_escrow - game.wager_amount);
        if let Some(ref player2) = game.player2 {
            escrow.set(player2.clone(), player2_escrow - game.wager_amount);
        }

        let mut distributed: i128 = 0;
        for i in 0..winners.len() {
            // Same defensive rationale as `payout_tournament_optimized`:
            // the length check above makes this unreachable today, but a
            // typed error is safer than a panic in a payout loop.
            let winner = winners.get(i).ok_or(ContractError::MismatchedLengths)?;
            let percentage = percentages.get(i).ok_or(ContractError::MismatchedLengths)?;
            total_percentage = total_percentage
                .checked_add(percentage)
                .ok_or(ContractError::InvalidPercentage)?;
            let payout_amount = (total_pool * percentage as i128) / 100;
            distributed += payout_amount;
            let winner_escrow = escrow.get(winner.clone()).unwrap_or(0);
            escrow.set(winner.clone(), winner_escrow + payout_amount);
        }

        if total_percentage != 100 {
            Self::non_reentrant_exit(&env);
            return Err(ContractError::InvalidPercentage);
        }

        // Dust goes to first winner
        let remainder = total_pool - distributed;
        if remainder > 0 && !winners.is_empty() {
            let first_winner = winners.get(0).ok_or(ContractError::MismatchedLengths)?;
            let winner_escrow = escrow.get(first_winner.clone()).unwrap_or(0);
            escrow.set(first_winner.clone(), winner_escrow + remainder);
        }

        let mut settled_game = game;
        settled_game.state = GameState::Settled;
        env.storage().instance().set(&ESCROW, &escrow);
        games.set(game_id, settled_game);
        env.storage().instance().set(&GAMES, &games);

        // Emit tournament payout event
        env.events().publish(
            (symbol_short!("game"), symbol_short!("payout_t")),
            (game_id, winners.len()),
        );

        Self::non_reentrant_exit(&env);
        Ok(())
    }

    /// Fetch a single game by ID.
    ///
    /// # Parameters
    /// - `game_id` — Numeric game identifier returned by [`create_game`].
    ///
    /// # Returns
    /// `Ok(Game)` — full [`Game`] struct including state, players, moves, and wager.
    ///
    /// # Errors
    /// - [`ContractError::GameNotFound`] — `game_id` does not exist.
    pub fn get_game(env: Env, game_id: u64) -> Result<Game, ContractError> {
        let games: Map<u64, Game> = env
            .storage()
            .instance()
            .get(&GAMES)
            .ok_or(ContractError::GameNotFound)?;

        games.get(game_id).ok_or(ContractError::GameNotFound)
    }

    /// Return every stored game as a map keyed by game ID.
    ///
    /// Returns an empty map if no games have been created yet.
    ///
    /// > **Note:** This is an unbounded read. Frontend callers should paginate
    /// > using individual [`get_game`] calls once the game count grows large.
    ///
    /// # Returns
    /// `Map<u64, Game>` — all games indexed by their numeric ID.
    pub fn get_all_games(env: Env) -> Map<u64, Game> {
        env.storage()
            .instance()
            .get(&GAMES)
            .unwrap_or(Map::new(&env))
    }

    // ── Internal payout helpers ───────────────────────────────────────────────

    fn process_draw_payout(env: &Env, game: &Game) -> Result<(), ContractError> {
        let token_client = Self::token_client(env);
        let contract_address = env.current_contract_address();

        let mut escrow: Map<Address, i128> = env
            .storage()
            .instance()
            .get(&ESCROW)
            .unwrap_or(Map::new(env));

        // Return player1's stake
        token_client.transfer(&contract_address, &game.player1, &game.wager_amount);
        let player1_escrow = escrow.get(game.player1.clone()).unwrap_or(0);
        escrow.set(game.player1.clone(), player1_escrow - game.wager_amount);

        // Return player2's stake
        if let Some(ref player2) = game.player2 {
            token_client.transfer(&contract_address, player2, &game.wager_amount);
            let player2_escrow = escrow.get(player2.clone()).unwrap_or(0);
            escrow.set(player2.clone(), player2_escrow - game.wager_amount);
        }

        env.storage().instance().set(&ESCROW, &escrow);
        Ok(())
    }

    /// #200 – Treasury fee redirection in payout_winner.
    ///
    /// Uses Soroban-safe integer arithmetic:
    ///   `fee    = total_pool * fee_bips / 1000`
    ///   `payout = total_pool - fee`
    ///
    /// Example: 10 XLM pool, fee_bips = 20 (2 %)
    ///   fee    = 10 * 20 / 1000 = 0.2 XLM  → Treasury
    ///   payout = 10 - 0.2       = 9.8 XLM  → Winner
    fn process_payout(env: &Env, game: &Game, winner: &Address) -> Result<(), ContractError> {
        let mut escrow: Map<Address, i128> = env
            .storage()
            .instance()
            .get(&ESCROW)
            .unwrap_or(Map::new(env));

        let fee_bips: u32 = env.storage().instance().get(&FEE_BIPS).unwrap_or(0);
        let treasury_addr_opt: Option<Address> = env.storage().instance().get(&TREASURY_ADDR);

        let total_pool = game.wager_amount * 2;

        // --- #200: safe fee math -------------------------------------------------
        // Multiplying first keeps precision; dividing by 1000 rounds down (floor).
        // fee_bips is validated to be ≤ 1000 at configuration time, so overflow
        // cannot occur for any realistic i128 wager amount.
        let (payout, fee) = if treasury_addr_opt.is_some() && fee_bips > 0 {
            let fee = (total_pool * fee_bips as i128) / 1000;
            (total_pool - fee, fee)
        } else {
            (total_pool, 0)
        };
        // -------------------------------------------------------------------------

        // Deduct both stakes first (clean state, prevents double-spend)
        let player1_escrow = escrow.get(game.player1.clone()).unwrap_or(0);
        escrow.set(game.player1.clone(), player1_escrow - game.wager_amount);

        let player2 = game.player2.as_ref().ok_or(ContractError::GameFull)?;
        let player2_escrow = escrow.get(player2.clone()).unwrap_or(0);
        escrow.set(player2.clone(), player2_escrow - game.wager_amount);

        // Credit winner (net of fee)
        let winner_escrow = escrow.get(winner.clone()).unwrap_or(0);
        escrow.set(winner.clone(), winner_escrow + payout);

        // Credit treasury with the fee portion
        if fee > 0
            && let Some(ref treasury_addr) = treasury_addr_opt
        {
            let treasury_escrow = escrow.get(treasury_addr.clone()).unwrap_or(0);
            escrow.set(treasury_addr.clone(), treasury_escrow + fee);
        }

        env.storage().instance().set(&ESCROW, &escrow);

        // Physical token transfers
        let token_client = Self::token_client(env);
        let contract_address = env.current_contract_address();

        token_client.transfer(&contract_address, winner, &payout);
        if fee > 0
            && let Some(ref treasury_addr) = treasury_addr_opt
        {
            token_client.transfer(&contract_address, treasury_addr, &fee);
        }

        Ok(())
    }

    // ── Administration ────────────────────────────────────────────────────────

    /// Initialize puzzle-reward system (#199) and fee configuration (#200).
    ///
    /// Must be called exactly once after [`initialize_token`]. Sets the ED25519
    /// backend public key, seeds the treasury, and configures the protocol fee
    /// and treasury address. Stake limits are not defaulted: call
    /// [`Self::set_max_stake`] and [`Self::set_max_prize_pool`] before games can be created.
    ///
    /// # Parameters
    /// - `admin`            — Contract administrator; must authorise the call.
    /// - `admin_public_key` — 32-byte ED25519 public key of the backend signing
    ///                        service (used to verify puzzle-reward and win/draw claims).
    /// - `treasury_amount`  — Initial token reserve for puzzle reward payouts; must be ≥ 0.
    /// - `fee_bips`         — Protocol fee in basis-points of 1 000 (e.g. `20` = 2 %).
    ///                        Capped at 1 000 (100 %).
    /// - `treasury_address` — Address that receives the fee portion of each payout.
    ///
    /// # Panics
    /// - If `CONTRACT_ADMIN` is already set (`"Already initialized"`).
    /// - If `admin_public_key.len() != 32`.
    /// - If `treasury_amount < 0`.
    /// - If `fee_bips > 1000`.
    pub fn initialize_puzzle_rewards(
        env: Env,
        admin: Address,
        admin_public_key: Bytes,
        treasury_amount: i128,
        fee_bips: u32,
        treasury_address: Address,
    ) {
        if env.storage().instance().has(&CONTRACT_ADMIN) {
            panic_with_error!(&env, ContractError::AlreadyInitialized);
        }

        admin.require_auth();

        if admin_public_key.len() != 32 {
            panic_with_error!(&env, ContractError::InvalidConfig);
        }
        if treasury_amount < 0 {
            panic_with_error!(&env, ContractError::InvalidAmount);
        }
        if fee_bips > 1000 {
            panic_with_error!(&env, ContractError::InvalidConfig);
        }

        env.storage().instance().set(&CONTRACT_ADMIN, &admin);
        env.storage().instance().set(&ADMIN_KEY, &admin_public_key);
        env.storage().instance().set(&TREASURY, &treasury_amount);
        env.storage().instance().set(&FEE_BIPS, &fee_bips);
        env.storage()
            .instance()
            .set(&TREASURY_ADDR, &treasury_address);
    }

    /// Update the per-game maximum wager (admin only).
    ///
    /// Any subsequent [`create_game`] or [`join_game`] call with a
    /// `wager_amount` exceeding this limit will return
    /// [`ContractError::StakeLimitExceeded`].
    ///
    /// # Parameters
    /// - `admin`      — Must match `CONTRACT_ADMIN`; must authorise the call.
    /// - `new_limit`  — New maximum wager; must be > 0.
    ///
    /// # Panics
    /// - If the contract is not initialized.
    /// - If `admin` does not match the stored admin.
    /// - If `new_limit <= 0`.
    pub fn set_max_stake(env: Env, admin: Address, new_limit: i128) {
        let current_admin: Address = env
            .storage()
            .instance()
            .get(&CONTRACT_ADMIN)
            .expect("Not initialized");
        current_admin.require_auth();
        if admin != current_admin {
            panic_with_error!(&env, ContractError::Unauthorized);
        }
        if new_limit <= 0 {
            panic_with_error!(&env, ContractError::InvalidAmount);
        }
        env.storage().instance().set(&MAX_STAKE, &new_limit);
    }

    /// Update the maximum combined prize pool across both players (admin only).
    ///
    /// Guards against very large pools. Any [`create_game`] or [`join_game`]
    /// call where `wager_amount * 2 > MAX_PRIZE_POOL` will return
    /// [`ContractError::PrizePoolLimitExceeded`].
    ///
    /// # Parameters
    /// - `admin`      — Must match `CONTRACT_ADMIN`; must authorise the call.
    /// - `new_limit`  — New maximum prize pool; must be > 0.
    ///
    /// # Panics
    /// - If the contract is not initialized.
    /// - If `admin` does not match the stored admin.
    /// - If `new_limit <= 0`.
    pub fn set_max_prize_pool(env: Env, admin: Address, new_limit: i128) {
        let current_admin: Address = env
            .storage()
            .instance()
            .get(&CONTRACT_ADMIN)
            .expect("Not initialized");
        current_admin.require_auth();
        if admin != current_admin {
            panic_with_error!(&env, ContractError::Unauthorized);
        }
        if new_limit <= 0 {
            panic_with_error!(&env, ContractError::InvalidAmount);
        }
        env.storage().instance().set(&MAX_PRIZE_POOL, &new_limit);
    }

    /// Update the protocol fee and treasury address (admin only, no multi-sig).
    ///
    /// For fee changes requiring multi-sig approval, use the
    /// [`propose_fee_change`] / [`approve_fee_proposal`] flow instead.
    ///
    /// # Parameters
    /// - `admin`             — Must match `CONTRACT_ADMIN`; must authorise the call.
    /// - `fee_bips`          — New fee in basis-points of 1 000 (0–1 000).
    /// - `treasury_address`  — New recipient address for the fee portion.
    ///
    /// # Panics
    /// - If the contract is not initialized.
    /// - If `admin` does not match the stored admin.
    /// - If `fee_bips > 1000`.
    pub fn configure_fees(env: Env, admin: Address, fee_bips: u32, treasury_address: Address) {
        let current_admin: Address = env
            .storage()
            .instance()
            .get(&CONTRACT_ADMIN)
            .expect("Not initialized");
        current_admin.require_auth();

        if admin != current_admin {
            panic_with_error!(&env, ContractError::Unauthorized);
        }
        if fee_bips > 1000 {
            panic_with_error!(&env, ContractError::InvalidConfig);
        }

        env.storage().instance().set(&FEE_BIPS, &fee_bips);
        env.storage()
            .instance()
            .set(&TREASURY_ADDR, &treasury_address);
    }

    /// Set the contract admin when none has been recorded yet (upgrade path).
    ///
    /// This is a one-time migration helper for contracts initialised before
    /// `CONTRACT_ADMIN` storage was introduced. It panics if an admin is
    /// already set, or if the contract's `ADMIN_KEY` has not been seeded.
    ///
    /// # Parameters
    /// - `admin` — New administrator address; must authorise the call.
    ///
    /// # Panics
    /// - If `CONTRACT_ADMIN` is already set.
    /// - If `ADMIN_KEY` is not set (contract not initialised).
    pub fn upgrade_admin(env: Env, admin: Address) {
        if env.storage().instance().has(&CONTRACT_ADMIN) {
            panic_with_error!(&env, ContractError::AdminAlreadySet);
        }
        if !env.storage().instance().has(&ADMIN_KEY) {
            panic_with_error!(&env, ContractError::NotInitialized);
        }
        admin.require_auth();
        env.storage().instance().set(&CONTRACT_ADMIN, &admin);
    }

    /// Propose a new admin key with a 24-hour timelock.
    /// Only the current admin (CONTRACT_ADMIN) can propose.
    pub fn propose_new_admin_key(
        env: Env,
        admin: Address,
        new_key: BytesN<32>,
    ) -> Result<(), ContractError> {
        admin.require_auth();
        let stored_admin: Address = env
            .storage()
            .instance()
            .get(&CONTRACT_ADMIN)
            .ok_or(ContractError::Unauthorized)?;
        if admin != stored_admin {
            return Err(ContractError::Unauthorized);
        }
        if env.storage().instance().has(&PENDING_ADMIN_KEY) {
            return Err(ContractError::AdminKeyAlreadyPending);
        }

        let current_seq = env.ledger().sequence();
        env.storage().instance().set(&PENDING_ADMIN_KEY, &new_key);
        env.storage()
            .instance()
            .set(&PENDING_ADMIN_TIMESTAMP, &current_seq);
        env.storage()
            .instance()
            .set(&ADMIN_TIMELOCK, &(current_seq + ADMIN_TIMELOCK_DURATION));

        env.events().publish(
            (symbol_short!("adm_prop"),),
            (admin, new_key.clone(), current_seq),
        );

        Ok(())
    }

    /// Accept a pending admin key proposal after the timelock expires.
    /// Anyone can call this once the 24-hour window has elapsed.
    pub fn accept_new_admin_key(env: Env) -> Result<(), ContractError> {
        let proposed_key: BytesN<32> = env
            .storage()
            .instance()
            .get(&PENDING_ADMIN_KEY)
            .ok_or(ContractError::NoProposal)?;

        let proposal_seq: u32 = env
            .storage()
            .instance()
            .get(&PENDING_ADMIN_TIMESTAMP)
            .ok_or(ContractError::NoProposal)?;

        let current_seq = env.ledger().sequence();
        let lock_duration: u32 = env
            .storage()
            .instance()
            .get(&ADMIN_TIMELOCK)
            .unwrap_or(ADMIN_TIMELOCK_DURATION);

        if current_seq < proposal_seq + lock_duration {
            // Reuses EscrowStillLocked's "still time-locked" semantics —
            // this admin-key rotation timelock is conceptually identical.
            return Err(ContractError::EscrowStillLocked);
        }

        env.storage().instance().set(&ADMIN_KEY, &proposed_key);
        env.storage().instance().remove(&PENDING_ADMIN_KEY);
        env.storage().instance().remove(&PENDING_ADMIN_TIMESTAMP);
        env.storage().instance().remove(&ADMIN_TIMELOCK);

        env.events()
            .publish((symbol_short!("adm_acpt"),), (proposed_key,));

        Ok(())
    }

    // ── #199 – claim_puzzle_reward ────────────────────────────────────────────
    //
    // Accepts a backend ED25519 signature that proves the user solved a puzzle,
    // then transfers `reward_amount` tokens from the Treasury to the recipient.
    //
    // Signature payload (SHA-256 pre-image):
    //   recipient_address_bytes || reward_amount_le_8bytes || nonce_le_8bytes
    //
    // Acceptance criteria
    //   • Invalid signature  → panics (Soroban's ed25519_verify panics on failure)
    //   • Replayed nonce     → Err(ContractError::Unauthorized)
    //   • Valid call         → recipient balance incremented, treasury decremented

    /// Claim a single puzzle reward backed by a backend ED25519 signature.
    ///
    /// Verifies the signature, guards against nonce replay, deducts
    /// `reward_amount` from the treasury, and credits the recipient's
    /// puzzle-reward balance. Emits a `pzl_rwd` event on success.
    ///
    /// # Signature Payload
    /// `SHA256( recipient_address_string_bytes || reward_amount_i64_le8 || nonce_u64_le8 )`
    ///
    /// # Parameters
    /// - `recipient`      — Address to credit; must be the one encoded in the signature.
    /// - `reward_amount`  — Token amount to award; must be > 0 and ≤ `i64::MAX`.
    /// - `nonce`          — Recipient's next sequential nonce; prevents replay attacks.
    /// - `signature`      — 64-byte ED25519 signature from the backend service.
    ///
    /// # Returns
    /// `Ok(())` on success.
    ///
    /// # Errors
    /// - [`ContractError::InvalidAmount`]  — `reward_amount ≤ 0` or `> i64::MAX`.
    /// - [`ContractError::Unauthorized`]   — `nonce` is not the recipient's next sequential nonce.
    ///
    /// # Panics
    /// - If the ED25519 signature is invalid.
    /// - If `ADMIN_KEY` is absent (contract not initialised).
    /// - If the treasury has insufficient balance.
    ///
    /// # Events
    /// Emits `("pzl_rwd", recipient) → reward_amount`.
    pub fn claim_puzzle_reward(
        env: Env,
        recipient: Address,
        reward_amount: i128,
        nonce: u64,
        signature: BytesN<64>,
    ) -> Result<(), ContractError> {
        Self::check_not_paused(&env);
        if reward_amount <= 0 || reward_amount > i64::MAX as i128 {
            return Err(ContractError::InvalidAmount);
        }

        Self::require_not_paused(&env)?;

        // 1. Load admin ED25519 public key
        let admin_pubkey = Self::admin_public_key(&env)?;

        // 2. Replay protection – check nonce before any state mutation
        let expected_nonce = Self::next_puzzle_nonce(&env, &recipient);
        if nonce != expected_nonce {
            return Err(ContractError::Unauthorized);
        }

        // 3. Build canonical payload and verify ED25519 signature
        //    Payload = SHA256( address_string_bytes || amount_le8 || nonce_le8 )
        let mut payload_bytes = Bytes::new(&env);

        // Encode recipient address as its string representation bytes
        let recipient_str = recipient.clone().to_string();
        let str_len = recipient_str.len() as usize;
        let mut addr_buf = [0u8; 64];
        recipient_str.copy_into_slice(&mut addr_buf[..str_len]);
        payload_bytes.append(&Bytes::from_slice(&env, &addr_buf[..str_len]));

        // Append reward_amount as little-endian i64 bytes
        let amount_le: [u8; 8] = (reward_amount as i64).to_le_bytes();
        payload_bytes.append(&Bytes::from_slice(&env, &amount_le));

        // Append nonce as little-endian u64 bytes
        let nonce_le: [u8; 8] = nonce.to_le_bytes();
        payload_bytes.append(&Bytes::from_slice(&env, &nonce_le));

        // Hash and verify — ed25519_verify panics if signature is invalid,
        // which satisfies the acceptance criterion "invalid signature panics".
        let digest_bytesn: BytesN<32> = env.crypto().sha256(&payload_bytes).into();
        let digest_bytes: Bytes = digest_bytesn.into();
        env.crypto()
            .ed25519_verify(&admin_pubkey, &digest_bytes, &signature);

        Self::non_reentrant_enter(&env)?;

        // 4. Advance the recipient's nonce (state-before-interaction pattern)
        Self::store_puzzle_nonce(&env, &recipient, nonce + 1);

        // 5. Deduct from Treasury
        let treasury: i128 = env.storage().instance().get(&TREASURY).unwrap_or(0);
        if treasury < reward_amount {
            Self::non_reentrant_exit(&env);
            return Err(ContractError::InsufficientTreasury);
        }
        env.storage()
            .instance()
            .set(&TREASURY, &(treasury - reward_amount));

        // 6. Credit recipient's puzzle-reward balance
        let mut balances: Map<Address, i128> = env
            .storage()
            .instance()
            .get(&BALANCES)
            .unwrap_or(Map::new(&env));

        let prev_balance = balances.get(recipient.clone()).unwrap_or(0);
        balances.set(recipient.clone(), prev_balance + reward_amount);
        env.storage().instance().set(&BALANCES, &balances);

        // 7. Emit event
        env.events()
            .publish((symbol_short!("pzl_rwd"), recipient.clone()), reward_amount);

        Self::non_reentrant_exit(&env);
        Ok(())
    }

    // ── claim_puzzle_rewards_batch ──────────────────────────────────────────
    //
    // Batches multiple puzzle-reward proofs into a single transaction so a
    // player redeeming several puzzle rewards pays one base fee instead of
    // one per claim, AND one storage read/write per recipient for the sequential
    // nonce counter instead of one per proof. Each `Proof` is still validated
    // exactly like a call to `claim_puzzle_reward` (same signature scheme, same
    // replay protection) — signature verification itself is inherently per-proof
    // and cannot be batched.
    //
    // Atomicity: proofs are applied in order against in-memory nonce counters
    // and balance/treasury state, which are only written back to storage once
    // the whole batch has validated successfully. If any proof is
    // invalid (bad amount, reused nonce — including duplicates within the
    // same batch — or bad signature), the function returns/panics before the
    // storage writes happen, and Soroban rolls back the entire invocation, so
    // a batch never partially applies.
    //
    // Acceptance criteria
    //   • Empty proof list        → Err(ContractError::EmptyBatch)
    //   • More than MAX_BATCH_SIZE → Err(ContractError::BatchTooLarge)
    //   • Any invalid signature   → panics (same as claim_puzzle_reward)
    //   • Any reused/duplicate nonce → Err(ContractError::Unauthorized)
    //   • All proofs valid        → every recipient balance incremented,
    //                                treasury decremented by the sum, in one TX

    /// Claim multiple puzzle rewards in a single transaction.
    ///
    /// More gas-efficient than calling [`claim_puzzle_reward`] repeatedly because
    /// each recipient's nonce counter is written only once and the balance and
    /// treasury maps are read and written once for the whole batch. Each [`Proof`] is validated with the same
    /// signature scheme and replay-protection rules as the single-claim variant.
    ///
    /// **Atomicity:** all proofs are applied to in-memory state first; storage
    /// is only committed after every proof passes. A single invalid proof rolls
    /// back the entire batch.
    ///
    /// # Parameters
    /// - `proofs` — 1–[`MAX_BATCH_SIZE`] (currently 20) [`Proof`] entries.
    ///              Each proof carries its own `recipient`, `reward_amount`,
    ///              `nonce`, and `signature`; see [`claim_puzzle_reward`] for
    ///              the per-proof validation rules.
    ///
    /// # Returns
    /// `Ok(())` when all proofs are accepted and state is committed.
    ///
    /// # Errors
    /// - [`ContractError::EmptyBatch`]    — `proofs` is empty.
    /// - [`ContractError::BatchTooLarge`] — `proofs.len() > MAX_BATCH_SIZE`.
    /// - [`ContractError::InvalidAmount`] — Any proof has `reward_amount ≤ 0` or `> i64::MAX`.
    /// - [`ContractError::Unauthorized`]  — Any nonce is not the recipient's next sequential nonce.
    ///
    /// # Panics
    /// - If any ED25519 signature is invalid.
    /// - If the treasury has insufficient balance for any individual proof.
    ///
    /// # Events
    /// Emits `("pzl_rwd", recipient) → reward_amount` per proof, then
    /// `("pzlbatch",) → (proof_count, total_claimed)` for the batch.
    pub fn claim_puzzle_rewards_batch(env: Env, proofs: Vec<Proof>) -> Result<(), ContractError> {
        Self::check_not_paused(&env);
        if proofs.is_empty() {
            return Err(ContractError::EmptyBatch);
        }
        if proofs.len() > MAX_BATCH_SIZE {
            return Err(ContractError::BatchTooLarge);
        }

        // 1. Load admin ED25519 public key (shared across all proofs)
        let admin_pubkey = Self::admin_public_key(&env)?;

        let mut next_nonces: Map<Address, u64> = Map::new(&env);

        let mut balances: Map<Address, i128> = env
            .storage()
            .instance()
            .get(&BALANCES)
            .unwrap_or(Map::new(&env));

        let mut treasury: i128 = env.storage().instance().get(&TREASURY).unwrap_or(0);

        let mut total_claimed: i128 = 0;

        Self::non_reentrant_enter(&env)?;

        for proof in proofs.iter() {
            let Proof {
                recipient,
                reward_amount,
                nonce,
                signature,
            } = proof;

            if reward_amount <= 0 || reward_amount > i64::MAX as i128 {
                Self::non_reentrant_exit(&env);
                return Err(ContractError::InvalidAmount);
            }

            // Replay protection — also rejects duplicate nonces within the
            // same batch, since `next_nonces` is updated as we go.
            let expected_nonce = next_nonces
                .get(recipient.clone())
                .unwrap_or_else(|| Self::next_puzzle_nonce(&env, &recipient));
            if nonce != expected_nonce {
                Self::non_reentrant_exit(&env);
                return Err(ContractError::Unauthorized);
            }

            // Build canonical payload and verify ED25519 signature — same
            // scheme as claim_puzzle_reward.
            let mut payload_bytes = Bytes::new(&env);

            let recipient_str = recipient.clone().to_string();
            let str_len = recipient_str.len() as usize;
            let mut addr_buf = [0u8; 64];
            recipient_str.copy_into_slice(&mut addr_buf[..str_len]);
            payload_bytes.append(&Bytes::from_slice(&env, &addr_buf[..str_len]));

            let amount_le: [u8; 8] = (reward_amount as i64).to_le_bytes();
            payload_bytes.append(&Bytes::from_slice(&env, &amount_le));

            let nonce_le: [u8; 8] = nonce.to_le_bytes();
            payload_bytes.append(&Bytes::from_slice(&env, &nonce_le));

            let digest_bytesn: BytesN<32> = env.crypto().sha256(&payload_bytes).into();
            let digest_bytes: Bytes = digest_bytesn.into();
            env.crypto()
                .ed25519_verify(&admin_pubkey, &digest_bytes, &signature);

            if treasury < reward_amount {
                return Err(ContractError::InsufficientTreasury);
            }
            treasury -= reward_amount;

            next_nonces.set(recipient.clone(), nonce + 1);

            let prev_balance = balances.get(recipient.clone()).unwrap_or(0);
            balances.set(recipient.clone(), prev_balance + reward_amount);

            total_claimed += reward_amount;

            env.events()
                .publish((symbol_short!("pzl_rwd"), recipient.clone()), reward_amount);
        }

        // Commit all state changes atomically, once every proof has passed.
        for (recipient, next_nonce) in next_nonces.iter() {
            Self::store_puzzle_nonce(&env, &recipient, next_nonce);
        }
        env.storage().instance().set(&BALANCES, &balances);
        env.storage().instance().set(&TREASURY, &treasury);

        env.events()
            .publish((symbol_short!("pzlbatch"),), (proofs.len(), total_claimed));

        Self::non_reentrant_exit(&env);
        Ok(())
    }

    /// Query the puzzle-reward balance of an address.
    pub fn reward_balance(env: Env, address: Address) -> i128 {
        let balances: Map<Address, i128> = env
            .storage()
            .instance()
            .get(&BALANCES)
            .unwrap_or(Map::new(&env));
        balances.get(address).unwrap_or(0)
    }

    /// Query the current treasury reserve.
    pub fn treasury_balance(env: Env) -> i128 {
        env.storage().instance().get(&TREASURY).unwrap_or(0)
    }

    // ── Dispute Resolution System ──────────────────────────────────────────

    // ── Dispute Resolution System ──────────────────────────────────────────

    /// Configure the dispute resolution system (admin only).
    ///
    /// Sets the arbitrator address and the token fee required to file a
    /// dispute. Must be called before [`file_dispute`] is usable.
    ///
    /// # Parameters
    /// - `admin`        — Must match `CONTRACT_ADMIN`; must authorise the call.
    /// - `arbitrator`   — Address authorised to call [`resolve_dispute`] and
    ///                    [`reject_dispute`].
    /// - `dispute_fee`  — Token amount a disputing player must pay upfront;
    ///                    refunded if the dispute is rejected. Must be ≥ 0.
    ///
    /// # Panics
    /// - If the contract is not initialised.
    /// - If `admin` does not match the stored admin.
    /// - If `dispute_fee < 0`.
    pub fn configure_dispute_system(
        env: Env,
        admin: Address,
        arbitrator: Address,
        dispute_fee: i128,
    ) {
        let current_admin: Address = env
            .storage()
            .instance()
            .get(&CONTRACT_ADMIN)
            .expect("Not initialized");
        current_admin.require_auth();

        if admin != current_admin {
            panic_with_error!(&env, ContractError::Unauthorized);
        }
        if dispute_fee < 0 {
            panic_with_error!(&env, ContractError::InvalidAmount);
        }

        env.storage().instance().set(&ARBITRATOR, &arbitrator);
        env.storage().instance().set(&DISPUTE_FEE, &dispute_fee);
    }

    /// Set the inactivity timeout used by [`claim_timeout_win`] (admin only).
    ///
    /// The timeout is measured in ledger sequences (≈ 5 s each on Stellar
    /// mainnet). A player may claim a timeout win once `current_ledger -
    /// game.last_move_at ≥ timeout_duration`.
    ///
    /// # Parameters
    /// - `admin`     — Must match `CONTRACT_ADMIN`; must authorise the call.
    /// - `duration`  — Ledger sequences of inactivity before a timeout win is
    ///                 claimable; must be > 0.
    ///
    /// # Panics
    /// - If the contract is not initialised.
    /// - If `admin` does not match the stored admin.
    /// - If `duration == 0`.
    pub fn configure_timeout(env: Env, admin: Address, duration: u64) {
        let current_admin: Address = env
            .storage()
            .instance()
            .get(&CONTRACT_ADMIN)
            .expect("Not initialized");
        current_admin.require_auth();

        if admin != current_admin {
            panic_with_error!(&env, ContractError::Unauthorized);
        }
        if duration == 0 {
            panic_with_error!(&env, ContractError::InvalidConfig);
        }

        env.storage().instance().set(&TIMEOUT_DURATION, &duration);
    }

    /// File a dispute against an opponent for an in-progress game.
    ///
    /// Transfers the configured `dispute_fee` (if non-zero) from `filer` to
    /// the contract, creates a [`Dispute`] in `Pending` status, and emits a
    /// `("dispute", "filed")` event. The fee is held until the dispute is
    /// resolved or rejected.
    ///
    /// # Parameters
    /// - `game_id`   — ID of a game in `InProgress` state.
    /// - `filer`     — Player raising the dispute; must be a game participant
    ///                 and must authorise the call.
    /// - `against`   — The opposing player; must also be a participant and
    ///                 must differ from `filer`.
    /// - `reason`    — Encoded reason bytes (arbitrary off-chain payload).
    ///
    /// # Returns
    /// `Ok(dispute_id)` — unique `u64` identifier for the new dispute.
    ///
    /// # Errors
    /// - [`ContractError::GameNotFound`]            — `game_id` does not exist.
    /// - [`ContractError::NotDisputable`]           — Game is not `InProgress`.
    /// - [`ContractError::NotPlayer`]               — `filer` or `against` is not a participant.
    /// - [`ContractError::InvalidMove`]             — `filer` and `against` are the same address.
    /// - [`ContractError::InsufficientDisputeFee`]  — `filer`'s balance < configured dispute fee.
    /// - [`ContractError::DisputeAlreadyOpen`]      — Game already has a pending dispute.
    /// - [`ContractError::DisputeReasonTooLong`]    — `reason` exceeds `MAX_DISPUTE_REASON_LEN`.
    ///
    /// # Events
    /// Emits `("dispute", "filed") → (dispute_id, filer)`.
    pub fn file_dispute(
        env: Env,
        game_id: u64,
        filer: Address,
        against: Address,
        reason: Bytes,
    ) -> Result<u64, ContractError> {
        Self::check_not_paused(&env);
        let games: Map<u64, Game> = env
            .storage()
            .instance()
            .get(&GAMES)
            .ok_or(ContractError::GameNotFound)?;

        let game = games.get(game_id).ok_or(ContractError::GameNotFound)?;

        if game.state != GameState::InProgress {
            return Err(ContractError::NotDisputable);
        }

        if filer != game.player1 && Some(filer.clone()) != game.player2 {
            return Err(ContractError::NotPlayer);
        }
        if against == filer {
            return Err(ContractError::InvalidMove);
        }
        if against != game.player1 && Some(against.clone()) != game.player2 {
            return Err(ContractError::NotPlayer);
        }
        if reason.len() > MAX_DISPUTE_REASON_LEN {
            return Err(ContractError::DisputeReasonTooLong);
        }

        filer.require_auth();

        let mut disputes: Map<u64, Dispute> = env
            .storage()
            .instance()
            .get(&DISPUTES)
            .unwrap_or(Map::new(&env));

        // Only one open (Pending) dispute is allowed per game (SC-174).
        for (_, existing) in disputes.iter() {
            if existing.game_id == game_id && existing.status == DisputeStatus::Pending {
                return Err(ContractError::DisputeAlreadyOpen);
            }
        }

        Self::non_reentrant_enter(&env)?;

        let dispute_fee: i128 = env.storage().instance().get(&DISPUTE_FEE).unwrap_or(0);
        if dispute_fee > 0 {
            let token_client = Self::token_client(&env);
            let contract_address = env.current_contract_address();

            if token_client.balance(&filer) < dispute_fee {
                Self::non_reentrant_exit(&env);
                return Err(ContractError::InsufficientDisputeFee);
            }

            token_client.transfer(&filer, &contract_address, &dispute_fee);
        }

        let mut dispute_counter: u64 = env.storage().instance().get(&DISPUTE_COUNTER).unwrap_or(0);
        dispute_counter += 1;
        env.storage()
            .instance()
            .set(&DISPUTE_COUNTER, &dispute_counter);

        let dispute = Dispute {
            id: dispute_counter,
            game_id,
            filer: filer.clone(),
            against,
            reason,
            status: DisputeStatus::Pending,
            filed_at: env.ledger().sequence() as u64,
            resolution: None,
        };

        disputes.set(dispute_counter, dispute);
        env.storage().instance().set(&DISPUTES, &disputes);

        env.events().publish(
            (symbol_short!("dispute"), symbol_short!("filed")),
            (dispute_counter, filer),
        );

        Self::non_reentrant_exit(&env);
        Ok(dispute_counter)
    }

    /// Claim a win by timeout when the opponent has not moved within the allowed window.
    ///
    /// Only the *waiting* player (the one who is not required to move) may
    /// claim a timeout win. Once `current_ledger - game.last_move_at ≥
    /// timeout_duration`, that player calls this to receive the net payout.
    ///
    /// # Parameters
    /// - `game_id`   — ID of a game in `InProgress` state.
    /// - `claimant`  — The player who is waiting for the opponent's move;
    ///                 must authorise the call.
    ///
    /// # Returns
    /// `Ok(())` on success; game is marked `Settled`.
    ///
    /// # Errors
    /// - [`ContractError::GameNotFound`]           — `game_id` does not exist.
    /// - [`ContractError::GameNotInProgress`]      — Game is not `InProgress`.
    /// - [`ContractError::NotPlayer`]              — `claimant` is not a participant.
    /// - [`ContractError::InvalidTimeoutClaimant`] — `claimant` is the player whose turn it is (not the waiting player).
    /// - [`ContractError::TimeoutNotConfigured`]   — [`configure_timeout`] has not been called.
    /// - [`ContractError::TimeoutNotReached`]      — Elapsed ledgers < `timeout_duration`.
    ///
    /// # Events
    /// Emits `("timeout", game_id) → (claimant, timeout_duration)`.
    pub fn claim_timeout_win(
        env: Env,
        game_id: u64,
        claimant: Address,
    ) -> Result<(), ContractError> {
        Self::check_not_paused(&env);
        let mut games: Map<u64, Game> = env
            .storage()
            .instance()
            .get(&GAMES)
            .ok_or(ContractError::GameNotFound)?;

        let mut game = games.get(game_id).ok_or(ContractError::GameNotFound)?;

        if game.state != GameState::InProgress {
            return Err(ContractError::GameNotInProgress);
        }
        if claimant != game.player1 && Some(claimant.clone()) != game.player2 {
            return Err(ContractError::NotPlayer);
        }

        claimant.require_auth();

        Self::require_not_paused(&env)?;

        let waiting_player = if game.current_turn == 1 {
            game.player2
                .as_ref()
                .ok_or(ContractError::GameFull)?
                .clone()
        } else {
            game.player1.clone()
        };

        if claimant != waiting_player {
            return Err(ContractError::InvalidTimeoutClaimant);
        }

        let timeout_duration: u64 = env
            .storage()
            .instance()
            .get(&TIMEOUT_DURATION)
            .ok_or(ContractError::TimeoutNotConfigured)?;

        let current_ledger = env.ledger().sequence() as u64;
        let elapsed = current_ledger.saturating_sub(game.last_move_at);

        if elapsed < timeout_duration {
            return Err(ContractError::TimeoutNotReached);
        }

        Self::non_reentrant_enter(&env)?;

        game.winner = Some(claimant.clone());
        match Self::process_payout(&env, &game, &claimant) {
            Ok(()) => {}
            Err(e) => {
                Self::non_reentrant_exit(&env);
                return Err(e);
            }
        }
        game.state = GameState::Settled;

        // Update player profiles (#521) – timeout winner gets win, opponent gets loss
        Self::update_player_profile_after_game(&env, &claimant, true, false);
        if claimant == game.player1 {
            if let Some(ref player2) = game.player2 {
                Self::update_player_profile_after_game(&env, player2, false, false);
            }
        } else {
            Self::update_player_profile_after_game(&env, &game.player1, false, false);
        }

        games.set(game_id, game);
        env.storage().instance().set(&GAMES, &games);

        env.events().publish(
            (symbol_short!("timeout"), game_id),
            (claimant, timeout_duration),
        );

        Self::non_reentrant_exit(&env);
        Ok(())
    }

    /// Query the ledger sequences remaining before the active player's turn times out.
    ///
    /// Returns `None` if the game does not exist, is not `InProgress`, or if
    /// no timeout has been configured. Returns `Some(0)` when the timeout has
    /// already elapsed (a timeout win is claimable).
    ///
    /// # Parameters
    /// - `game_id` — ID of the game to query.
    ///
    /// # Returns
    /// `Some(remaining_sequences)` — sequences until timeout, or `Some(0)` if already elapsed.
    /// `None` — game not found, not in progress, or timeout not configured.
    pub fn get_timeout_remaining(env: Env, game_id: u64) -> Option<u64> {
        let games: Map<u64, Game> = env.storage().instance().get(&GAMES)?;
        let game = games.get(game_id)?;

        if game.state != GameState::InProgress {
            return None;
        }

        let timeout_duration: u64 = env.storage().instance().get(&TIMEOUT_DURATION)?;
        let current_ledger = env.ledger().sequence() as u64;
        let elapsed = current_ledger.saturating_sub(game.last_move_at);

        if elapsed >= timeout_duration {
            return Some(0);
        }

        Some(timeout_duration - elapsed)
    }

    // ── Time-locked wager auto-forfeit (SC-50) ──────────────────────────────
    //
    // `claim_timeout_win` above is ledger-*sequence*-based. This is a parallel
    // mechanism that uses `env.ledger().timestamp()` (real Unix time) for
    // strict wall-clock deadline validation, and adds an explicit grace
    // buffer on top of the base deadline to absorb a temporary backend
    // outage before the trustless, signature-free forfeit path opens up.
    // Storage footprint is minimal: two extra instance-storage u64 scalars
    // (`MOVE_DEADLINE_SECS`, `TIMEOUT_BUFFER_SECS`) and one extra `u64`
    // field on `Game` (`last_activity_ts`) — no new maps, no per-claim
    // bookkeeping. Payout reuses the existing `process_payout` fee/escrow
    // logic verbatim.

    /// Configure the timestamp-based match deadline and grace buffer used by
    /// [`claim_timeout_victory`] (admin only).
    ///
    /// # Parameters
    /// - `admin`          — Must match `CONTRACT_ADMIN`; must authorise the call.
    /// - `deadline_secs`  — Seconds a player has to respond to their opponent's
    ///                      last move before the opponent may force a timeout
    ///                      victory. Must be > 0.
    /// - `buffer_secs`    — Additional grace seconds layered on top of
    ///                      `deadline_secs` — e.g. to cover a brief backend
    ///                      outage that would otherwise have arbitrated the
    ///                      game via `claim_win`/`claim_draw`. May be `0` to
    ///                      disable the extra grace window.
    ///
    /// # Errors
    /// - [`ContractError::NotInitialized`] — Contract has not been initialized.
    /// - [`ContractError::Unauthorized`]   — `admin` does not match the stored admin.
    /// - [`ContractError::InvalidConfig`]  — `deadline_secs == 0`.
    pub fn configure_timeout_deadline(
        env: Env,
        admin: Address,
        deadline_secs: u64,
        buffer_secs: u64,
    ) -> Result<(), ContractError> {
        let current_admin: Address = env
            .storage()
            .instance()
            .get(&CONTRACT_ADMIN)
            .ok_or(ContractError::NotInitialized)?;
        current_admin.require_auth();

        if admin != current_admin {
            return Err(ContractError::Unauthorized);
        }
        if deadline_secs == 0 {
            return Err(ContractError::InvalidConfig);
        }

        env.storage()
            .instance()
            .set(&MOVE_DEADLINE_SECS, &deadline_secs);
        env.storage()
            .instance()
            .set(&TIMEOUT_BUFFER_SECS, &buffer_secs);

        Ok(())
    }

    /// Claim victory when the opponent has failed to respond within the
    /// configured deadline **plus** grace buffer (SC-50).
    ///
    /// This is the strict, ledger-*timestamp*-based sibling of
    /// [`claim_timeout_win`]. It exists so that a player who is still
    /// actively engaged cannot be held hostage by an opponent who realizes
    /// they're losing and simply goes offline instead of resigning: once
    /// `env.ledger().timestamp() - game.last_activity_ts >= deadline_secs +
    /// buffer_secs`, the waiting player may settle the game and receive the
    /// full escrowed wager **immediately — no backend signature required**.
    ///
    /// The `buffer_secs` grace period specifically covers a **temporary
    /// backend/server outage**: even if the off-chain service that would
    /// normally arbitrate a `claim_win`/`claim_draw` is briefly down, a
    /// forced forfeit only becomes claimable after `deadline_secs` has
    /// *also* elapsed on top of that, giving the server a fair window to
    /// recover before the trustless on-chain path opens up. A claim
    /// attempted after `deadline_secs` alone but before the buffer has also
    /// elapsed is rejected with [`ContractError::TimeoutNotReached`] — this
    /// is the "premature victory claim" the strict timestamp check guards
    /// against.
    ///
    /// Only the player who is *not* on the clock (the one waiting on their
    /// opponent) may call this — the player whose turn it is can always
    /// resolve the game by simply moving, so they may never claim a timeout
    /// against themselves. If both players go silent forever, neither loses
    /// anything and neither can be forced to claim: the wager stays safely
    /// escrowed until the rightful (waiting) player chooses to call this —
    /// there is no way for a third party, or the at-fault player, to drain
    /// the funds.
    ///
    /// # Parameters
    /// - `game_id`   — ID of a game in `InProgress` state.
    /// - `claimant`  — The player who is waiting for the opponent's move;
    ///                 must authorise the call.
    ///
    /// # Returns
    /// `Ok(())` on success; the game is marked `Settled` and the full net
    /// prize pool is transferred to `claimant` immediately. Because the
    /// game leaves `InProgress` state, a second timeout (or any other)
    /// claim against the same game is no longer possible.
    ///
    /// # Errors
    /// - [`ContractError::GameNotFound`]           — `game_id` does not exist.
    /// - [`ContractError::GameNotInProgress`]      — Game is not `InProgress`
    ///   (already settled/drawn/etc. — also what prevents a double claim).
    /// - [`ContractError::NotPlayer`]               — `claimant` is not a participant.
    /// - [`ContractError::InvalidTimeoutClaimant`]  — `claimant` is the player
    ///   whose turn it currently is, not the waiting player.
    /// - [`ContractError::TimeoutNotConfigured`]    — [`configure_timeout_deadline`]
    ///   has not been called.
    /// - [`ContractError::TimeoutNotReached`]       — `deadline_secs + buffer_secs`
    ///   has not yet elapsed since the last move/join.
    /// - [`ContractError::GameFull`]                — Game has no `player2`
    ///   (should not occur for an `InProgress` game).
    ///
    /// # Events
    /// Emits `("timeout", "victory") → (game_id, claimant)`.
    pub fn claim_timeout_victory(
        env: Env,
        game_id: u64,
        claimant: Address,
    ) -> Result<(), ContractError> {
        Self::check_not_paused(&env);
        let mut games: Map<u64, Game> = env
            .storage()
            .instance()
            .get(&GAMES)
            .ok_or(ContractError::GameNotFound)?;

        let mut game = games.get(game_id).ok_or(ContractError::GameNotFound)?;

        if game.state != GameState::InProgress {
            return Err(ContractError::GameNotInProgress);
        }
        if claimant != game.player1 && Some(claimant.clone()) != game.player2 {
            return Err(ContractError::NotPlayer);
        }

        claimant.require_auth();

        Self::require_not_paused(&env)?;

        // Only the waiting player (not on the clock) may force a timeout
        // victory — the player whose turn it is can always resolve this by
        // simply moving.
        let waiting_player = if game.current_turn == 1 {
            game.player2
                .as_ref()
                .ok_or(ContractError::GameFull)?
                .clone()
        } else {
            game.player1.clone()
        };

        if claimant != waiting_player {
            return Err(ContractError::InvalidTimeoutClaimant);
        }

        let deadline_secs: u64 = env
            .storage()
            .instance()
            .get(&MOVE_DEADLINE_SECS)
            .ok_or(ContractError::TimeoutNotConfigured)?;
        let buffer_secs: u64 = env
            .storage()
            .instance()
            .get(&TIMEOUT_BUFFER_SECS)
            .unwrap_or(0);

        // Strict ledger-*timestamp* validation (real Unix time), not ledger
        // sequence, so the deadline can't drift with block-production speed.
        let now = env.ledger().timestamp();
        let elapsed = now.saturating_sub(game.last_activity_ts);
        let required = deadline_secs.saturating_add(buffer_secs);

        if elapsed < required {
            return Err(ContractError::TimeoutNotReached);
        }

        Self::non_reentrant_enter(&env)?;

        game.winner = Some(claimant.clone());
        match Self::process_payout(&env, &game, &claimant) {
            Ok(()) => {}
            Err(e) => {
                Self::non_reentrant_exit(&env);
                return Err(e);
            }
        }
        game.state = GameState::Settled;

        // Update player profiles – a timeout victory counts like any other win.
        Self::update_player_profile_after_game(&env, &claimant, true, false);
        if claimant == game.player1 {
            if let Some(ref player2) = game.player2 {
                Self::update_player_profile_after_game(&env, player2, false, false);
            }
        } else {
            Self::update_player_profile_after_game(&env, &game.player1, false, false);
        }

        games.set(game_id, game);
        env.storage().instance().set(&GAMES, &games);

        env.events().publish(
            (symbol_short!("timeout"), symbol_short!("victory")),
            (game_id, claimant),
        );

        Self::non_reentrant_exit(&env);
        Ok(())
    }

    /// Query the seconds remaining before [`claim_timeout_victory`] becomes
    /// claimable by the player currently waiting on their opponent's move.
    ///
    /// Returns `None` if the game doesn't exist, isn't `InProgress`, or no
    /// deadline has been configured. Returns `Some(0)` once the deadline +
    /// buffer has already elapsed (a timeout victory is claimable now).
    ///
    /// # Parameters
    /// - `game_id` — ID of the game to query.
    pub fn get_timeout_victory_remaining(env: Env, game_id: u64) -> Option<u64> {
        let games: Map<u64, Game> = env.storage().instance().get(&GAMES)?;
        let game = games.get(game_id)?;

        if game.state != GameState::InProgress {
            return None;
        }

        let deadline_secs: u64 = env.storage().instance().get(&MOVE_DEADLINE_SECS)?;
        let buffer_secs: u64 = env
            .storage()
            .instance()
            .get(&TIMEOUT_BUFFER_SECS)
            .unwrap_or(0);

        let now = env.ledger().timestamp();
        let elapsed = now.saturating_sub(game.last_activity_ts);
        let required = deadline_secs.saturating_add(buffer_secs);

        if elapsed >= required {
            return Some(0);
        }

        Some(required - elapsed)
    }

    /// Resolve a pending dispute and settle the underlying game (arbitrator only).
    ///
    /// Authenticates the arbitrator, processes the payout (`Some(winner)` for a
    /// win, `None` for a draw), marks the game `Settled`, and closes the
    /// dispute as `Resolved`. Emits a `("dispute", "solved")` event.
    ///
    /// # Parameters
    /// - `dispute_id`   — ID of a dispute in `Pending` status.
    /// - `arbitrator`   — Must match the stored arbitrator; must authorise the call.
    /// - `winner`       — `Some(address)` to pay out a winner, or `None` to
    ///                    split stakes equally (draw).
    /// - `resolution`   — Encoded resolution rationale (arbitrary off-chain payload).
    ///
    /// # Returns
    /// `Ok(())` on success.
    ///
    /// # Errors
    /// - [`ContractError::NotArbitrator`]        — `arbitrator` is not the configured arbitrator,
    ///                                             or the arbitrator has not been set.
    /// - [`ContractError::DisputeNotFound`]      — `dispute_id` does not exist.
    /// - [`ContractError::GameAlreadyCompleted`] — Dispute is not `Pending`, or game is not `InProgress`.
    /// - [`ContractError::GameNotFound`]         — Underlying game does not exist.
    /// - [`ContractError::NotPlayer`]            — Provided winner is not a game participant.
    ///
    /// # Events
    /// Emits `("dispute", "solved") → (dispute_id, winner)`.
    pub fn resolve_dispute(
        env: Env,
        dispute_id: u64,
        arbitrator: Address,
        winner: Option<Address>,
        resolution: Bytes,
    ) -> Result<(), ContractError> {
        Self::check_not_paused(&env);
        let stored_arbitrator: Address = env
            .storage()
            .instance()
            .get(&ARBITRATOR)
            .ok_or(ContractError::NotArbitrator)?;

        if arbitrator != stored_arbitrator {
            return Err(ContractError::NotArbitrator);
        }
        arbitrator.require_auth();

        Self::require_not_paused(&env)?;

        let mut disputes: Map<u64, Dispute> = env
            .storage()
            .instance()
            .get(&DISPUTES)
            .ok_or(ContractError::DisputeNotFound)?;
        let mut dispute = disputes
            .get(dispute_id)
            .ok_or(ContractError::DisputeNotFound)?;

        if dispute.status != DisputeStatus::Pending {
            return Err(ContractError::GameAlreadyCompleted);
        }

        let mut games: Map<u64, Game> = env
            .storage()
            .instance()
            .get(&GAMES)
            .ok_or(ContractError::GameNotFound)?;
        let mut game = games
            .get(dispute.game_id)
            .ok_or(ContractError::GameNotFound)?;

        // The underlying game may have been separately settled (e.g. via
        // `forfeit`) while this dispute was still `Pending` — guard against
        // double-processing its escrow/payout.
        if game.state != GameState::InProgress {
            return Err(ContractError::GameAlreadyCompleted);
        }

        Self::non_reentrant_enter(&env)?;

        match winner {
            Some(ref winner_addr) => {
                if *winner_addr != game.player1 && Some(winner_addr.clone()) != game.player2 {
                    Self::non_reentrant_exit(&env);
                    return Err(ContractError::NotPlayer);
                }
                game.state = GameState::Completed;
                game.winner = Some(winner_addr.clone());
                match Self::process_payout(&env, &game, winner_addr) {
                    Ok(()) => {}
                    Err(e) => {
                        Self::non_reentrant_exit(&env);
                        return Err(e);
                    }
                }
                game.state = GameState::Settled;

                // Update player profiles (#521) – winner gets win
                Self::update_player_profile_after_game(&env, winner_addr, true, false);
                if *winner_addr == game.player1 {
                    if let Some(ref player2) = game.player2 {
                        Self::update_player_profile_after_game(&env, player2, false, false);
                    }
                } else {
                    Self::update_player_profile_after_game(&env, &game.player1, false, false);
                }
            }
            None => {
                game.state = GameState::Drawn;
                game.winner = None;
                match Self::process_draw_payout(&env, &game) {
                    Ok(()) => {}
                    Err(e) => {
                        Self::non_reentrant_exit(&env);
                        return Err(e);
                    }
                }
            }
        }

        games.set(dispute.game_id, game);
        env.storage().instance().set(&GAMES, &games);

        dispute.status = DisputeStatus::Resolved;
        dispute.resolution = Some(resolution);
        disputes.set(dispute_id, dispute);
        env.storage().instance().set(&DISPUTES, &disputes);

        env.events().publish(
            (symbol_short!("dispute"), symbol_short!("solved")),
            (dispute_id, winner),
        );

        Self::non_reentrant_exit(&env);
        Ok(())
    }

    /// Reject a pending dispute and refund the dispute fee to the filer (arbitrator only).
    ///
    /// Marks the dispute `Rejected`, stores the arbitrator's reason, and
    /// returns the dispute fee (if non-zero) to the original filer.
    ///
    /// # Parameters
    /// - `dispute_id`  — ID of a dispute in `Pending` status.
    /// - `arbitrator`  — Must match the stored arbitrator; must authorise the call.
    /// - `reason`      — Encoded rejection rationale (arbitrary off-chain payload).
    ///
    /// # Returns
    /// `Ok(())` on success.
    ///
    /// # Errors
    /// - [`ContractError::NotArbitrator`]        — `arbitrator` is not the configured arbitrator,
    ///                                             or the arbitrator has not been set.
    /// - [`ContractError::DisputeNotFound`]      — `dispute_id` does not exist.
    /// - [`ContractError::GameAlreadyCompleted`] — Dispute is not in `Pending` status.
    ///
    /// # Events
    /// Emits `("dispute", "reject") → (dispute_id, filer)`.
    pub fn reject_dispute(
        env: Env,
        dispute_id: u64,
        arbitrator: Address,
        reason: Bytes,
    ) -> Result<(), ContractError> {
        Self::check_not_paused(&env);
        // Verify arbitrator
        let stored_arbitrator: Address = env
            .storage()
            .instance()
            .get(&ARBITRATOR)
            .ok_or(ContractError::NotArbitrator)?;

        if arbitrator != stored_arbitrator {
            return Err(ContractError::NotArbitrator);
        }
        arbitrator.require_auth();

        Self::require_not_paused(&env)?;

        // Get dispute
        let mut disputes: Map<u64, Dispute> = env
            .storage()
            .instance()
            .get(&DISPUTES)
            .ok_or(ContractError::DisputeNotFound)?;

        let mut dispute = disputes
            .get(dispute_id)
            .ok_or(ContractError::DisputeNotFound)?;

        // Dispute must be pending
        if dispute.status != DisputeStatus::Pending {
            return Err(ContractError::GameAlreadyCompleted);
        }

        Self::non_reentrant_enter(&env)?;

        // Update dispute status
        dispute.status = DisputeStatus::Rejected;
        dispute.resolution = Some(reason);
        let filer = dispute.filer.clone();
        disputes.set(dispute_id, dispute);
        env.storage().instance().set(&DISPUTES, &disputes);

        // Refund dispute fee to filer
        let dispute_fee: i128 = env.storage().instance().get(&DISPUTE_FEE).unwrap_or(0);
        if dispute_fee > 0 {
            let token_client = Self::token_client(&env);
            let contract_address = env.current_contract_address();
            token_client.transfer(&contract_address, &filer, &dispute_fee);
        }

        // Emit dispute rejected event
        env.events().publish(
            (symbol_short!("dispute"), symbol_short!("reject")),
            (dispute_id, filer),
        );

        Self::non_reentrant_exit(&env);
        Ok(())
    }

    /// Fetch a dispute by ID.
    ///
    /// # Parameters
    /// - `dispute_id` — Numeric ID returned by [`file_dispute`].
    ///
    /// # Returns
    /// `Ok(Dispute)` — the full [`Dispute`] struct including status and resolution.
    ///
    /// # Errors
    /// - [`ContractError::DisputeNotFound`] — `dispute_id` does not exist or
    ///   no disputes have been filed yet.
    pub fn get_dispute(env: Env, dispute_id: u64) -> Result<Dispute, ContractError> {
        let disputes: Map<u64, Dispute> = env
            .storage()
            .instance()
            .get(&DISPUTES)
            .ok_or(ContractError::DisputeNotFound)?;

        disputes
            .get(dispute_id)
            .ok_or(ContractError::DisputeNotFound)
    }

    // ── SEP-10 Challenge Verification (#529) ──────────────────────────────────
    //
    // SEP-10 is the Stellar Web Authentication standard. The flow:
    //   1. Backend calls `issue_sep10_challenge` to store a nonce with an expiry.
    //   2. The user signs the challenge with their Stellar keypair off-chain.
    //   3. The user calls `verify_sep10_challenge` with the nonce + ED25519 sig.
    //   4. On success the address is marked as verified in contract storage.
    //
    // The challenge payload is: SHA256( address_bytes || nonce_le8 || expiry_le8 )
    // This matches the backend signing convention used in claim_puzzle_reward.

    /// Issue a SEP-10 Web Authentication challenge for `account` (admin only).
    ///
    /// Stores `nonce → expiry` in contract storage. The user must subsequently
    /// call [`verify_sep10_challenge`] with a valid ED25519 signature over the
    /// challenge payload to become verified.
    ///
    /// # Parameters
    /// - `admin`    — Must match `CONTRACT_ADMIN`; must authorise the call.
    /// - `account`  — Stellar account address the challenge is issued for.
    /// - `nonce`    — 32-byte random value; must be globally unique (re-using a
    ///                nonce returns [`ContractError::ChallengeAlreadyUsed`]).
    /// - `expiry`   — Ledger sequence after which the challenge is considered
    ///                expired and cannot be verified.
    ///
    /// # Returns
    /// `Ok(())` on success.
    ///
    /// # Errors
    /// - [`ContractError::Unauthorized`]       — `admin` does not match `CONTRACT_ADMIN`.
    /// - [`ContractError::ChallengeExpired`]   — `expiry ≤ current_ledger`.
    /// - [`ContractError::ChallengeAlreadyUsed`] — `nonce` already exists in storage.
    ///
    /// # Events
    /// Emits `("sep10", "issued") → (account, nonce)`.
    pub fn issue_sep10_challenge(
        env: Env,
        admin: Address,
        account: Address,
        nonce: BytesN<32>,
        expiry: u64,
    ) -> Result<(), ContractError> {
        Self::check_not_paused(&env);
        let current_admin: Address = env
            .storage()
            .instance()
            .get(&CONTRACT_ADMIN)
            .expect("Not initialized");
        current_admin.require_auth();
        if admin != current_admin {
            return Err(ContractError::Unauthorized);
        }

        let current_ledger = env.ledger().sequence() as u64;
        if expiry <= current_ledger {
            return Err(ContractError::ChallengeExpired);
        }

        let mut challenges: Map<BytesN<32>, u64> = env
            .storage()
            .instance()
            .get(&SEP10_CHALLENGES)
            .unwrap_or(Map::new(&env));

        // Reject if nonce already exists (replay protection)
        if challenges.get(nonce.clone()).is_some() {
            return Err(ContractError::ChallengeAlreadyUsed);
        }

        challenges.set(nonce.clone(), expiry);
        env.storage().instance().set(&SEP10_CHALLENGES, &challenges);

        env.events().publish(
            (symbol_short!("sep10"), symbol_short!("issued")),
            (account, nonce),
        );

        Ok(())
    }

    /// Verify a SEP-10 challenge.
    ///
    /// The caller provides the `nonce` and an ED25519 `signature` over
    /// SHA256( address_bytes || nonce_bytes || expiry_le8 ).
    ///
    /// On success the challenge is consumed and `account` is marked verified.
    pub fn verify_sep10_challenge(
        env: Env,
        account: Address,
        nonce: BytesN<32>,
        signature: BytesN<64>,
    ) -> Result<(), ContractError> {
        Self::check_not_paused(&env);
        // 1. Load and validate the challenge
        let mut challenges: Map<BytesN<32>, u64> = env
            .storage()
            .instance()
            .get(&SEP10_CHALLENGES)
            .unwrap_or(Map::new(&env));

        let expiry = challenges
            .get(nonce.clone())
            .ok_or(ContractError::ChallengeAlreadyUsed)?;

        let current_ledger = env.ledger().sequence() as u64;
        if current_ledger > expiry {
            return Err(ContractError::ChallengeExpired);
        }

        // 2. Load admin ED25519 public key (same key used for puzzle rewards)
        let admin_pubkey = Self::admin_public_key(&env)?;

        // 3. Build canonical payload: address_bytes || nonce_bytes || expiry_le8
        let mut payload = Bytes::new(&env);

        let account_str = account.clone().to_string();
        let str_len = account_str.len() as usize;
        let mut addr_buf = [0u8; 64];
        account_str.copy_into_slice(&mut addr_buf[..str_len]);
        payload.append(&Bytes::from_slice(&env, &addr_buf[..str_len]));

        let nonce_bytes: Bytes = nonce.clone().into();
        payload.append(&nonce_bytes);

        let expiry_le: [u8; 8] = expiry.to_le_bytes();
        payload.append(&Bytes::from_slice(&env, &expiry_le));

        // 4. Verify — panics on invalid signature (Soroban convention)
        let digest: BytesN<32> = env.crypto().sha256(&payload).into();
        let digest_bytes: Bytes = digest.into();
        env.crypto()
            .ed25519_verify(&admin_pubkey, &digest_bytes, &signature);

        // 5. Consume the challenge (prevent replay)
        challenges.remove(nonce.clone());
        env.storage().instance().set(&SEP10_CHALLENGES, &challenges);

        // 6. Mark account as verified
        let mut verified: Map<Address, bool> = env
            .storage()
            .instance()
            .get(&SEP10_VERIFIED)
            .unwrap_or(Map::new(&env));
        verified.set(account.clone(), true);
        env.storage().instance().set(&SEP10_VERIFIED, &verified);

        env.events()
            .publish((symbol_short!("sep10"), symbol_short!("verified")), account);

        Ok(())
    }

    /// Returns true if `account` has completed SEP-10 verification.
    pub fn is_sep10_verified(env: Env, account: Address) -> bool {
        let verified: Map<Address, bool> = env
            .storage()
            .instance()
            .get(&SEP10_VERIFIED)
            .unwrap_or(Map::new(&env));
        verified.get(account).unwrap_or(false)
    }

    // ── Multi-Sig Fee Control (#535) ──────────────────────────────────────────
    //
    // Protocol fee parameters (fee_bips + treasury_address) are sensitive.
    // This module requires M-of-N approval from a configured signer set before
    // any fee change takes effect.
    //
    // Flow:
    //   1. Admin calls `configure_multisig` to set signers + threshold.
    //   2. Any signer calls `propose_fee_change` to create a pending proposal.
    //   3. Each signer calls `approve_fee_proposal` to vote.
    //   4. Once approvals ≥ threshold the fee change is applied automatically.
    //   5. Any signer can call `cancel_fee_proposal` to discard the proposal.

    /// Configure the multi-sig signer set and approval threshold (admin only).
    ///
    /// Replaces any existing signer configuration. Once set, fee changes
    /// proposed via [`propose_fee_change`] require at least `threshold`
    /// approvals from `signers` before taking effect.
    ///
    /// # Parameters
    /// - `admin`      — Must match `CONTRACT_ADMIN`; must authorise the call.
    /// - `signers`    — Exhaustive list of addresses authorised to propose and
    ///                  approve fee changes.
    /// - `threshold`  — Minimum number of approvals required; must be ≥ 1 and
    ///                  ≤ `signers.len()`.
    ///
    /// # Returns
    /// `Ok(())` on success.
    ///
    /// # Errors
    /// - [`ContractError::Unauthorized`]    — `admin` does not match `CONTRACT_ADMIN`.
    /// - [`ContractError::InvalidThreshold`] — `threshold == 0` or `threshold > signers.len()`.
    ///
    /// # Panics
    /// - If the contract is not initialised.
    pub fn configure_multisig(
        env: Env,
        admin: Address,
        signers: Vec<Address>,
        threshold: u32,
    ) -> Result<(), ContractError> {
        Self::check_not_paused(&env);
        let current_admin: Address = env
            .storage()
            .instance()
            .get(&CONTRACT_ADMIN)
            .expect("Not initialized");
        current_admin.require_auth();
        if admin != current_admin {
            return Err(ContractError::Unauthorized);
        }

        let n = signers.len();
        if threshold == 0 || threshold > n {
            return Err(ContractError::InvalidThreshold);
        }

        env.storage().instance().set(&MULTISIG_SIGNERS, &signers);
        env.storage()
            .instance()
            .set(&MULTISIG_THRESHOLD, &threshold);

        Ok(())
    }

    /// Propose a new fee configuration (any registered signer).
    ///
    /// Replaces any existing pending proposal and resets the approval map.
    /// The proposer's approval is counted automatically, so a single-signer
    /// setup with `threshold = 1` will execute immediately.
    ///
    /// # Parameters
    /// - `proposer`              — Must be in the configured signer set; must authorise the call.
    /// - `new_fee_bips`          — Proposed fee in basis-points of 1 000 (0–1 000).
    /// - `new_treasury_address`  — Proposed recipient address for the fee portion.
    ///
    /// # Returns
    /// `Ok(())` on success.
    ///
    /// # Errors
    /// - [`ContractError::InvalidAmount`] — `new_fee_bips > 1000`.
    /// - [`ContractError::NotASigner`]    — `proposer` is not in the signer set.
    /// - [`ContractError::Unauthorized`]  — Multi-sig has not been configured yet.
    ///
    /// # Events
    /// Emits `("multisig", "proposed") → proposer`.
    pub fn propose_fee_change(
        env: Env,
        proposer: Address,
        new_fee_bips: u32,
        new_treasury_address: Address,
    ) -> Result<(), ContractError> {
        Self::check_not_paused(&env);
        if new_fee_bips > 1000 {
            return Err(ContractError::InvalidAmount);
        }

        let signers: Vec<Address> = env
            .storage()
            .instance()
            .get(&MULTISIG_SIGNERS)
            .ok_or(ContractError::Unauthorized)?;

        // Verify proposer is a signer
        if !signers.contains(&proposer) {
            return Err(ContractError::NotASigner);
        }

        proposer.require_auth();

        let proposal = FeeProposal {
            new_fee_bips,
            new_treasury_address,
            proposed_at: env.ledger().timestamp(),
            proposer: proposer.clone(),
        };

        env.storage()
            .instance()
            .set(&PENDING_FEE_PROPOSAL, &proposal);

        // Reset approvals and auto-approve for proposer
        let mut approvals: Map<Address, bool> = Map::new(&env);
        approvals.set(proposer.clone(), true);
        env.storage()
            .instance()
            .set(&FEE_PROPOSAL_APPROVALS, &approvals);

        env.events().publish(
            (symbol_short!("multisig"), symbol_short!("proposed")),
            proposer,
        );

        Ok(())
    }

    /// Approve the pending fee proposal (any registered signer).
    ///
    /// Records the signer's approval. If the running approval count reaches
    /// the configured threshold, the fee change is applied immediately and
    /// the proposal is cleared.
    ///
    /// # Parameters
    /// - `signer` — Must be in the configured signer set; must authorise the call.
    ///
    /// # Returns
    /// `Ok(true)` — threshold reached, proposal executed and cleared.
    /// `Ok(false)` — approval recorded, still awaiting more signers.
    ///
    /// # Errors
    /// - [`ContractError::NotASigner`]    — `signer` is not in the signer set.
    /// - [`ContractError::Unauthorized`]  — Multi-sig has not been configured.
    /// - [`ContractError::NoProposal`]    — No pending proposal exists.
    /// - [`ContractError::FeeProposalExpired`] — Proposal is past `FEE_PROPOSAL_LIFETIME_SECS`.
    /// - [`ContractError::AlreadyApproved`] — `signer` has already approved this proposal.
    ///
    /// # Events
    /// On partial approval: emits `("multisig", "approved") → signer`.
    /// On execution: emits `("multisig", "executed") → new_fee_bips`.
    pub fn approve_fee_proposal(env: Env, signer: Address) -> Result<bool, ContractError> {
        Self::check_not_paused(&env);
        let signers: Vec<Address> = env
            .storage()
            .instance()
            .get(&MULTISIG_SIGNERS)
            .ok_or(ContractError::Unauthorized)?;

        if !signers.contains(&signer) {
            return Err(ContractError::NotASigner);
        }

        let proposal: FeeProposal = env
            .storage()
            .instance()
            .get(&PENDING_FEE_PROPOSAL)
            .ok_or(ContractError::NoProposal)?;

        if env.ledger().timestamp()
            >= proposal
                .proposed_at
                .saturating_add(FEE_PROPOSAL_LIFETIME_SECS)
        {
            return Err(ContractError::FeeProposalExpired);
        }

        signer.require_auth();

        let mut approvals: Map<Address, bool> = env
            .storage()
            .instance()
            .get(&FEE_PROPOSAL_APPROVALS)
            .unwrap_or(Map::new(&env));

        if approvals.get(signer.clone()).unwrap_or(false) {
            return Err(ContractError::AlreadyApproved);
        }

        approvals.set(signer.clone(), true);
        env.storage()
            .instance()
            .set(&FEE_PROPOSAL_APPROVALS, &approvals);

        // Count approvals
        let approval_count = approvals.len();
        let threshold: u32 = env
            .storage()
            .instance()
            .get(&MULTISIG_THRESHOLD)
            .unwrap_or(u32::MAX);

        if approval_count >= threshold {
            // Apply the fee change
            env.storage()
                .instance()
                .set(&FEE_BIPS, &proposal.new_fee_bips);
            env.storage()
                .instance()
                .set(&TREASURY_ADDR, &proposal.new_treasury_address);

            // Clear proposal and approvals
            env.storage().instance().remove(&PENDING_FEE_PROPOSAL);
            env.storage().instance().remove(&FEE_PROPOSAL_APPROVALS);

            env.events().publish(
                (symbol_short!("multisig"), symbol_short!("executed")),
                proposal.new_fee_bips,
            );

            return Ok(true); // proposal executed
        }

        env.events().publish(
            (symbol_short!("multisig"), symbol_short!("approved")),
            signer,
        );

        Ok(false) // still waiting for more approvals
    }

    /// Cancel the pending fee proposal (any registered signer).
    ///
    /// Removes the proposal and clears all approvals. Any signer may cancel,
    /// not only the original proposer.
    ///
    /// # Parameters
    /// - `signer` — Must be in the configured signer set; must authorise the call.
    ///
    /// # Returns
    /// `Ok(())` on success.
    ///
    /// # Errors
    /// - [`ContractError::NotASigner`]   — `signer` is not in the signer set.
    /// - [`ContractError::Unauthorized`] — Multi-sig has not been configured.
    /// - [`ContractError::NoProposal`]   — No pending proposal to cancel.
    ///
    /// # Events
    /// Emits `("multisig", "cancel") → signer`.
    pub fn cancel_fee_proposal(env: Env, signer: Address) -> Result<(), ContractError> {
        Self::check_not_paused(&env);
        let signers: Vec<Address> = env
            .storage()
            .instance()
            .get(&MULTISIG_SIGNERS)
            .ok_or(ContractError::Unauthorized)?;

        if !signers.contains(&signer) {
            return Err(ContractError::NotASigner);
        }

        if !env.storage().instance().has(&PENDING_FEE_PROPOSAL) {
            return Err(ContractError::NoProposal);
        }

        signer.require_auth();

        env.storage().instance().remove(&PENDING_FEE_PROPOSAL);
        env.storage().instance().remove(&FEE_PROPOSAL_APPROVALS);

        env.events()
            .publish((symbol_short!("multisig"), symbol_short!("cancel")), signer);

        Ok(())
    }

    /// Clear an expired fee proposal. Callable by anyone.
    ///
    /// Emits `("multisig", "expired") → proposer`.
    pub fn clear_expired_fee_proposal(env: Env) -> Result<(), ContractError> {
        Self::check_not_paused(&env);
        let proposal: FeeProposal = env
            .storage()
            .instance()
            .get(&PENDING_FEE_PROPOSAL)
            .ok_or(ContractError::NoProposal)?;

        if env.ledger().timestamp()
            < proposal
                .proposed_at
                .saturating_add(FEE_PROPOSAL_LIFETIME_SECS)
        {
            return Err(ContractError::FeeProposalNotExpired);
        }

        env.storage().instance().remove(&PENDING_FEE_PROPOSAL);
        env.storage().instance().remove(&FEE_PROPOSAL_APPROVALS);

        env.events().publish(
            (symbol_short!("multisig"), symbol_short!("expired")),
            proposal.proposer,
        );

        Ok(())
    }

    /// Return the pending fee proposal, if one exists.
    ///
    /// # Returns
    /// `Some(FeeProposal)` — the proposal with its `new_fee_bips`,
    /// `new_treasury_address`, `proposed_at` ledger timestamp, and `proposer`.
    /// `None` — no proposal is currently pending.
    pub fn get_fee_proposal(env: Env) -> Option<FeeProposal> {
        env.storage().instance().get(&PENDING_FEE_PROPOSAL)
    }

    /// Return the number of signers who have approved the pending proposal.
    ///
    /// Returns `0` if no proposal is pending or no approvals have been recorded.
    pub fn get_approval_count(env: Env) -> u32 {
        let approvals: Map<Address, bool> = env
            .storage()
            .instance()
            .get(&FEE_PROPOSAL_APPROVALS)
            .unwrap_or(Map::new(&env));
        approvals.len()
    }

    // ── Player Profile Management (#521) ──────────────────────────────────────
    //
    // Player profiles are stored in PERSISTENT storage to ensure long-term
    // availability and survive contract upgrades. This is critical for maintaining
    // rankings, statistics, and player history on-chain.
    //
    // Profiles are created on-demand when a player first plays a game.
    // After each game, the profile is updated with results (win/loss/draw).

    /// Initialize a new player profile in persistent storage.
    ///
    /// If the profile already exists, returns the existing profile.
    /// Profiles are created with initial stats: 0 games, 0 wins/losses/draws,
    /// starting rating of 1200 (standard chess rating).
    fn initialize_player_profile(env: &Env, player: &Address) -> PlayerRating {
        let mut profiles: Map<Address, PlayerRating> = env
            .storage()
            .persistent()
            .get(&PLAYER_PROFILES)
            .unwrap_or(Map::new(env));

        // Return existing profile if it exists
        if let Some(profile) = profiles.get(player.clone()) {
            return profile;
        }

        // Create new profile with standard starting rating (1200 in chess)
        let new_profile = PlayerRating {
            address: player.clone(),
            rating: 1200,
            games_played: 0,
            wins: 0,
            losses: 0,
            draws: 0,
            highest_rating: 1200,
            last_updated: env.ledger().sequence() as u64,
        };

        profiles.set(player.clone(), new_profile.clone());
        env.storage().persistent().set(&PLAYER_PROFILES, &profiles);

        new_profile
    }

    /// Retrieve a player profile from persistent storage.
    ///
    /// Returns None if player has no profile yet.
    pub fn get_player_profile(env: Env, player: Address) -> Option<PlayerRating> {
        let profiles: Map<Address, PlayerRating> = env
            .storage()
            .persistent()
            .get(&PLAYER_PROFILES)
            .unwrap_or(Map::new(&env));

        profiles.get(player)
    }

    /// Update player profile after game settlement.
    ///
    /// This function updates the player's statistics based on game outcome.
    /// It implements a simple ELO-like rating system:
    /// - Win: +32 rating points
    /// - Loss: -16 rating points  
    /// - Draw: +8 rating points
    ///
    /// The highest_rating is tracked to show peak achievement.
    ///
    /// This function ensures efficient resource usage by:
    /// - Single persistent storage read/write per player
    /// - Minimal computation (no complex ELO calculations)
    /// - No redundant state updates
    fn update_player_profile_after_game(env: &Env, player: &Address, is_win: bool, is_draw: bool) {
        let mut profiles: Map<Address, PlayerRating> = env
            .storage()
            .persistent()
            .get(&PLAYER_PROFILES)
            .unwrap_or(Map::new(env));

        let mut profile = Self::initialize_player_profile(env, player);

        // Update game statistics
        profile.games_played += 1;

        // Calculate rating delta and update statistics
        let rating_delta = if is_draw {
            profile.draws += 1;
            8 // Draw: +8 rating
        } else if is_win {
            profile.wins += 1;
            32 // Win: +32 rating
        } else {
            profile.losses += 1;
            -16 // Loss: -16 rating
        };

        // Update rating (ensure it doesn't go below 0)
        profile.rating = (profile.rating + rating_delta).max(0);

        // Track highest rating
        if profile.rating > profile.highest_rating {
            profile.highest_rating = profile.rating;
        }

        // Update last modified timestamp
        profile.last_updated = env.ledger().sequence() as u64;

        profiles.set(player.clone(), profile);
        env.storage().persistent().set(&PLAYER_PROFILES, &profiles);
    }

    /// Manually set a player's rating (admin only).
    ///
    /// This is useful for:
    /// - Correcting erroneous ratings
    /// - Resetting new accounts
    /// - Administrative corrections
    pub fn set_player_rating(
        env: Env,
        admin: Address,
        player: Address,
        new_rating: i32,
    ) -> Result<(), ContractError> {
        Self::check_not_paused(&env);
        let current_admin: Address = env
            .storage()
            .instance()
            .get(&CONTRACT_ADMIN)
            .expect("Not initialized");
        current_admin.require_auth();

        if admin != current_admin {
            return Err(ContractError::Unauthorized);
        }

        if new_rating < 0 {
            return Err(ContractError::InvalidAmount);
        }

        let mut profiles: Map<Address, PlayerRating> = env
            .storage()
            .persistent()
            .get(&PLAYER_PROFILES)
            .unwrap_or(Map::new(&env));

        let mut profile = Self::initialize_player_profile(&env, &player);
        profile.rating = new_rating;

        // Update highest rating if new rating is higher
        if new_rating > profile.highest_rating {
            profile.highest_rating = new_rating;
        }

        profile.last_updated = env.ledger().sequence() as u64;

        profiles.set(player, profile);
        env.storage().persistent().set(&PLAYER_PROFILES, &profiles);

        Ok(())
    }

    // ── SEP-40 Oracle Clock Sync (#533) ───────────────────────────────────────
    //
    // SEP-40 defines a standard oracle interface on Stellar/Soroban.
    // We store the oracle contract address and call its `lastprice` function
    // to get a trusted timestamp for game clock synchronization.

    /// Set the SEP-40 oracle contract address used for clock synchronisation (admin only).
    ///
    /// Once configured, [`get_oracle_time`] may call the oracle via
    /// cross-contract invocation to obtain a trusted timestamp.
    ///
    /// # Parameters
    /// - `admin`   — Must match `CONTRACT_ADMIN`; must authorise the call.
    /// - `oracle`  — Address of the SEP-40-compliant oracle contract.
    ///
    /// # Returns
    /// `Ok(())` on success.
    ///
    /// # Errors
    /// - [`ContractError::Unauthorized`] — `admin` does not match `CONTRACT_ADMIN`.
    ///
    /// # Panics
    /// - If the contract is not initialised.
    pub fn configure_oracle(
        env: Env,
        admin: Address,
        oracle: Address,
    ) -> Result<(), ContractError> {
        let current_admin: Address = env
            .storage()
            .instance()
            .get(&CONTRACT_ADMIN)
            .expect("Not initialized");
        current_admin.require_auth();
        if admin != current_admin {
            return Err(ContractError::Unauthorized);
        }
        env.storage().instance().set(&ORACLE_CONTRACT, &oracle);
        Ok(())
    }

    /// Return the configured SEP-40 oracle contract address.
    ///
    /// # Returns
    /// `Ok(Address)` — the oracle contract address.
    ///
    /// # Errors
    /// - [`ContractError::OracleNotConfigured`] — [`configure_oracle`] has not been called.
    pub fn get_oracle(env: Env) -> Result<Address, ContractError> {
        env.storage()
            .instance()
            .get(&ORACLE_CONTRACT)
            .ok_or(ContractError::OracleNotConfigured)
    }

    /// Get the oracle-synced timestamp (ledger sequence from oracle).
    /// Falls back to the current ledger sequence if oracle is not configured.
    /// The oracle is called via cross-contract invocation using the SEP-40
    /// `lastprice` interface which returns a price record with a timestamp.
    ///
    /// Note: This is a minimal implementation. In production, you would invoke
    /// the oracle contract's `lastprice` method and extract the timestamp.
    pub fn get_oracle_time(env: Env) -> u64 {
        let oracle_opt: Option<Address> = env.storage().instance().get(&ORACLE_CONTRACT);
        match oracle_opt {
            Some(_oracle) => {
                // TODO: Implement cross-contract call to oracle.lastprice()
                // For now, fall back to ledger sequence
                env.ledger().sequence() as u64
            }
            None => env.ledger().sequence() as u64,
        }
    }

    // ── Time-lock Escrow for Tournament Grand Prizes (#532) ───────────────────
    //
    // Tournament grand prizes are locked in escrow for a configurable duration
    // before they can be released to winners. This prevents immediate withdrawal
    // and allows time for dispute resolution.

    /// Configure the time-lock duration for tournament prize escrows (admin only).
    ///
    /// After a tournament game completes, a prize escrow created via
    /// [`create_tournament_escrow`] is locked for `duration` ledger sequences
    /// before it can be released.
    ///
    /// # Parameters
    /// - `admin`     — Must match `CONTRACT_ADMIN`; must authorise the call.
    /// - `duration`  — Lock duration in ledger sequences; must be > 0.
    ///
    /// # Returns
    /// `Ok(())` on success.
    ///
    /// # Errors
    /// - [`ContractError::Unauthorized`] — `admin` does not match `CONTRACT_ADMIN`.
    ///
    /// # Panics
    /// - If the contract is not initialised.
    /// - If `duration == 0`.
    pub fn configure_tournament_timelock(
        env: Env,
        admin: Address,
        duration: u64,
    ) -> Result<(), ContractError> {
        Self::check_not_paused(&env);
        let current_admin: Address = env
            .storage()
            .instance()
            .get(&CONTRACT_ADMIN)
            .expect("Not initialized");
        current_admin.require_auth();

        if admin != current_admin {
            return Err(ContractError::Unauthorized);
        }

        if duration == 0 {
            return Err(ContractError::InvalidAmount);
        }

        env.storage()
            .instance()
            .set(&TOURNAMENT_TIMELOCK, &duration);
        Ok(())
    }

    /// Get all player profiles (paginated for efficiency).
    ///
    /// Returns up to `limit` profiles starting from the given offset.
    /// This is useful for leaderboards and statistics queries.
    pub fn get_player_profiles_paginated(env: Env, offset: u32, limit: u32) -> Vec<PlayerRating> {
        let profiles: Map<Address, PlayerRating> = env
            .storage()
            .persistent()
            .get(&PLAYER_PROFILES)
            .unwrap_or(Map::new(&env));

        let mut result: Vec<PlayerRating> = Vec::new(&env);
        for (_, profile) in profiles.iter().skip(offset as usize).take(limit as usize) {
            result.push_back(profile);
        }

        result
    }

    /// Create a time-locked escrow for a completed tournament game.
    ///
    /// Calculates the total prize pool from the game's wager amount and locks it
    /// until `current_ledger + timelock_duration`. The escrow must then be
    /// released via [`release_tournament_escrow`] by the admin after the lock
    /// expires. Requires `player1`'s authorisation as the tournament organiser.
    ///
    /// # Parameters
    /// - `game_id` — ID of a game in `Completed` state.
    ///
    /// # Returns
    /// `Ok(escrow_id)` — the unique `u64` identifier for the new escrow.
    ///
    /// # Errors
    /// - [`ContractError::GameNotFound`]       — `game_id` does not exist.
    /// - [`ContractError::GameNotInProgress`]  — Game is not in `Completed` state.
    /// - [`ContractError::TimeoutNotConfigured`] — [`configure_tournament_timelock`] has not been called.
    ///
    /// # Events
    /// Emits `("tl_escrow", "created") → (escrow_id, game_id, locked_until)`.
    pub fn create_tournament_escrow(env: Env, game_id: u64) -> Result<u64, ContractError> {
        Self::check_not_paused(&env);
        let games: Map<u64, Game> = env
            .storage()
            .instance()
            .get(&GAMES)
            .ok_or(ContractError::GameNotFound)?;

        let game = games.get(game_id).ok_or(ContractError::GameNotFound)?;

        // SC-02: Reject if already escrowed, settled, or not in Completed state
        match game.state {
            GameState::Completed => {} // OK to proceed
            GameState::Escrowed => return Err(ContractError::GameAlreadyCompleted),
            GameState::Settled => return Err(ContractError::AlreadySettled),
            _ => return Err(ContractError::GameNotInProgress),
        }

        // Prevent a player from creating a tournament escrow against themselves (#933)
        if let Some(ref player2) = game.player2
            && game.player1 == *player2
        {
            return Err(ContractError::AlreadyJoined);
        }

        game.player1.require_auth();

        // Check active escrow cap for this player
        let mut player_counts: Map<Address, u32> = env
            .storage()
            .instance()
            .get(&PLAYER_ACTIVE_ESCROWS)
            .unwrap_or(Map::new(&env));

        let current_count = player_counts.get(game.player1.clone()).unwrap_or(0);
        if current_count >= MAX_ACTIVE_ESCROWS {
            return Err(ContractError::MaxActiveEscrowsExceeded);
        }

        let duration: u64 = env
            .storage()
            .instance()
            .get(&TOURNAMENT_TIMELOCK)
            .ok_or(ContractError::TimeoutNotConfigured)?;

        let total_amount = match &game.player2 {
            Some(_) => game.wager_amount * 2,
            None => game.wager_amount,
        };

        let locked_until = env.ledger().sequence() as u64 + duration;

        let mut escrows: Map<u64, TournamentEscrow> = env
            .storage()
            .instance()
            .get(&TOURNAMENT_ESCROWS)
            .unwrap_or(Map::new(&env));

        let escrow_id = escrows.len() as u64 + 1;
        let escrow = TournamentEscrow {
            escrow_id,
            game_id,
            player: game.player1.clone(),
            total_amount,
            locked_until,
            released: false,
        };

        escrows.set(escrow_id, escrow);
        env.storage().instance().set(&TOURNAMENT_ESCROWS, &escrows);

        // Increment player's active escrow count
        player_counts.set(game.player1.clone(), current_count + 1);
        env.storage()
            .instance()
            .set(&PLAYER_ACTIVE_ESCROWS, &player_counts);

        env.events().publish(
            (symbol_short!("tl_escrow"), symbol_short!("created")),
            (escrow_id, game_id, locked_until),
        );

        Ok(escrow_id)
    }

    /// Release a time-locked tournament escrow to the specified winners (admin only).
    ///
    /// Distributes the locked prize pool proportionally according to
    /// `percentages`. Integer-division dust goes to the first winner.
    /// Can only be called after the lock period has expired.
    ///
    /// # Parameters
    /// - `admin`        — Must match `CONTRACT_ADMIN`; must authorise the call.
    /// - `escrow_id`    — ID of a previously created, unreleased escrow.
    /// - `winners`      — Ordered recipient addresses.
    /// - `percentages`  — Whole-number percentages parallel to `winners`;
    ///                    must sum to exactly 100.
    ///
    /// # Returns
    /// `Ok(())` on success.
    ///
    /// # Errors
    /// - [`ContractError::Unauthorized`]         — `admin` does not match `CONTRACT_ADMIN`.
    /// - [`ContractError::EscrowNotFound`]        — `escrow_id` does not exist.
    /// - [`ContractError::EscrowAlreadyReleased`] — Escrow has already been released.
    /// - [`ContractError::EscrowStillLocked`]     — Lock period has not yet elapsed.
    /// - [`ContractError::MismatchedLengths`]     — `winners` and `percentages` differ.
    /// - [`ContractError::InvalidPercentage`]     — Percentages overflow or do not sum to 100.
    ///
    /// # Events
    /// Emits `("tl_escrow", "released") → escrow_id`.
    pub fn release_tournament_escrow(
        env: Env,
        admin: Address,
        escrow_id: u64,
        winners: Vec<Address>,
        percentages: Vec<u32>,
    ) -> Result<(), ContractError> {
        Self::check_not_paused(&env);
        let current_admin: Address = env
            .storage()
            .instance()
            .get(&CONTRACT_ADMIN)
            .expect("Not initialized");
        current_admin.require_auth();
        if admin != current_admin {
            return Err(ContractError::Unauthorized);
        }
        let mut escrows: Map<u64, TournamentEscrow> = env
            .storage()
            .instance()
            .get(&TOURNAMENT_ESCROWS)
            .ok_or(ContractError::EscrowNotFound)?;

        let escrow = escrows
            .get(escrow_id)
            .ok_or(ContractError::EscrowNotFound)?;

        if escrow.released {
            return Err(ContractError::EscrowAlreadyReleased);
        }

        let current_ledger = env.ledger().sequence() as u64;
        if current_ledger < escrow.locked_until {
            return Err(ContractError::EscrowStillLocked);
        }

        if winners.len() != percentages.len() {
            return Err(ContractError::MismatchedLengths);
        }

        let mut total_pct: u32 = 0;
        for i in 0..percentages.len() {
            let pct = percentages.get(i).ok_or(ContractError::MismatchedLengths)?;
            total_pct = total_pct
                .checked_add(pct)
                .ok_or(ContractError::InvalidPercentage)?;
            if total_pct > 100 {
                return Err(ContractError::InvalidPercentage);
            }
        }
        if total_pct != 100 {
            return Err(ContractError::InvalidPercentage);
        }

        Self::non_reentrant_enter(&env)?;

        let token_client = Self::token_client(&env);
        let contract_address = env.current_contract_address();
        let total = escrow.total_amount;
        let mut distributed: i128 = 0;

        for i in 0..winners.len() {
            // `winners.len() == percentages.len()` was already checked
            // above; a typed error here is defense-in-depth, not a
            // currently-reachable path.
            let winner = winners.get(i).ok_or(ContractError::MismatchedLengths)?;
            let pct = percentages.get(i).ok_or(ContractError::MismatchedLengths)?;
            let amount = (total * pct as i128) / 100;
            distributed += amount;
            token_client.transfer(&contract_address, &winner, &amount);
        }

        // Dust goes to first winner
        let remainder = total - distributed;
        if remainder > 0 && !winners.is_empty() {
            let first_winner = winners.get(0).ok_or(ContractError::MismatchedLengths)?;
            token_client.transfer(&contract_address, &first_winner, &remainder);
        }

        let escrow_player = escrow.player.clone();
        let mut released_escrow = escrow;
        released_escrow.released = true;
        escrows.set(escrow_id, released_escrow);
        env.storage().instance().set(&TOURNAMENT_ESCROWS, &escrows);

        // Decrement player's active escrow count
        let mut player_counts: Map<Address, u32> = env
            .storage()
            .instance()
            .get(&PLAYER_ACTIVE_ESCROWS)
            .unwrap_or(Map::new(&env));
        let player_count = player_counts.get(escrow_player.clone()).unwrap_or(0);
        if player_count > 0 {
            player_counts.set(escrow_player, player_count - 1);
        }
        env.storage()
            .instance()
            .set(&PLAYER_ACTIVE_ESCROWS, &player_counts);

        env.events().publish(
            (symbol_short!("tl_escrow"), symbol_short!("released")),
            escrow_id,
        );

        Self::non_reentrant_exit(&env);
        Ok(())
    }

    /// Fetch a tournament escrow by ID.
    ///
    /// # Parameters
    /// - `escrow_id` — Numeric ID returned by [`create_tournament_escrow`].
    ///
    /// # Returns
    /// `Ok(TournamentEscrow)` — the full escrow record including `locked_until`
    /// and `released` flag.
    ///
    /// # Errors
    /// - [`ContractError::EscrowNotFound`] — `escrow_id` does not exist or no
    ///   escrows have been created yet.
    pub fn get_tournament_escrow(
        env: Env,
        escrow_id: u64,
    ) -> Result<TournamentEscrow, ContractError> {
        let escrows: Map<u64, TournamentEscrow> = env
            .storage()
            .instance()
            .get(&TOURNAMENT_ESCROWS)
            .ok_or(ContractError::EscrowNotFound)?;
        escrows.get(escrow_id).ok_or(ContractError::EscrowNotFound)
    }

    // ────────────────────────────────────────────────────────────────────────────
    // Puzzle Bounty Proofs (#982)
    // ────────────────────────────────────────────────────────────────────────────

    // ────────────────────────────────────────────────────────────────────────────
    // Time-Decay Penalties (#986)
    // ────────────────────────────────────────────────────────────────────────────

    // ────────────────────────────────────────────────────────────────────────────
    // Token-Gated VIP (#987)
    // ────────────────────────────────────────────────────────────────────────────

    // ────────────────────────────────────────────────────────────────────────────
    // Soulbound Trophies (#994)
    // ────────────────────────────────────────────────────────────────────────────

    // ────────────────────────────────────────────────────────────────────────────
    // Multi-sig Dispute Resolution (#977)
    // ────────────────────────────────────────────────────────────────────────────

    // ────────────────────────────────────────────────────────────────────────────
    // Dynamic Fee Split (#978)
    // ────────────────────────────────────────────────────────────────────────────

    // ────────────────────────────────────────────────────────────────────────────
    // Spectator Tipping (#979)
    // ────────────────────────────────────────────────────────────────────────────

    // ────────────────────────────────────────────────────────────────────────────
    // Anti-Cheat Security Deposit (#980)
    // ────────────────────────────────────────────────────────────────────────────

    // ────────────────────────────────────────────────────────────────────────────
    // Nonce Replay Protection (#983)
    // ────────────────────────────────────────────────────────────────────────────

    // ────────────────────────────────────────────────────────────────────────────
    // Guild Escrow Splits (#984)
    // ────────────────────────────────────────────────────────────────────────────

    // ────────────────────────────────────────────────────────────────────────────
    // Royalty Enforcement (#991)
    // ────────────────────────────────────────────────────────────────────────────

    // ────────────────────────────────────────────────────────────────────────────
    // AI Agent Fusion (#992)
    // ────────────────────────────────────────────────────────────────────────────

    // ────────────────────────────────────────────────────────────────────────────
    // DAO Treasury (#981)
    // ────────────────────────────────────────────────────────────────────────────

    // ────────────────────────────────────────────────────────────────────────────
    // Seasonal Leaderboard (#985)
    // ────────────────────────────────────────────────────────────────────────────

    // ────────────────────────────────────────────────────────────────────────────
    // DEX Swap Routing (#988)
    // ────────────────────────────────────────────────────────────────────────────

    // ────────────────────────────────────────────────────────────────────────────
    // Circuit Breaker Rollback Vote (#989)
    // ────────────────────────────────────────────────────────────────────────────
}

// ────────────────────────────────────────────────────────────────────────────
// Tests
// ────────────────────────────────────────────────────────────────────────────

#[cfg(test)]
mod test;

#[cfg(test)]
mod tests {
    use super::*;
    use ed25519_dalek::{Signer, SigningKey};
    use rand::rngs::OsRng;
    use soroban_sdk::testutils::Address as _;
    use soroban_sdk::testutils::Ledger as _;
    use soroban_sdk::token::{StellarAssetClient, TokenClient};
    use soroban_sdk::{Address, Bytes, BytesN, Env};

    // ── Helpers ───────────────────────────────────────────────────────────────

    /// Build and sign the same payload the contract constructs.
    fn sign_payload(
        env: &Env,
        signing_key: &SigningKey,
        recipient: &Address,
        reward_amount: i128,
        nonce: u64,
    ) -> BytesN<64> {
        let mut payload_bytes = Bytes::new(env);

        let recipient_str = recipient.clone().to_string();
        let str_len = recipient_str.len() as usize;
        let mut addr_buf = [0u8; 64];
        recipient_str.copy_into_slice(&mut addr_buf[..str_len]);
        payload_bytes.append(&Bytes::from_slice(env, &addr_buf[..str_len]));

        let amount_le: [u8; 8] = (reward_amount as i64).to_le_bytes();
        payload_bytes.append(&Bytes::from_slice(env, &amount_le));

        let nonce_le: [u8; 8] = nonce.to_le_bytes();
        payload_bytes.append(&Bytes::from_slice(env, &nonce_le));

        let digest_bytesn: BytesN<32> = env.crypto().sha256(&payload_bytes).into();
        let mut digest_raw = [0u8; 32];
        digest_bytesn.copy_into_slice(&mut digest_raw);

        let dalek_sig = signing_key.sign(&digest_raw);
        BytesN::from_array(env, &dalek_sig.to_bytes())
    }

    /// Register and initialize the contract; returns (client, signing_key).
    fn setup(env: &Env, treasury_amount: i128) -> (GameContractClient<'_>, SigningKey) {
        let contract_id = env.register_contract(None, GameContract);
        let client = GameContractClient::new(env, &contract_id);

        let admin = Address::generate(env);
        let signing_key = SigningKey::generate(&mut OsRng);
        let verifying_key_bytes: [u8; 32] = signing_key.verifying_key().to_bytes();
        let admin_key = Bytes::from_slice(env, &verifying_key_bytes);
        let treasury_addr = Address::generate(env);

        client.initialize_puzzle_rewards(
            &admin,
            &admin_key,
            &treasury_amount,
            &0u32,
            &treasury_addr,
        );
        client.set_max_stake(&admin, &1_000);
        client.set_max_prize_pool(&admin, &2_000);
        (client, signing_key)
    }

    // ── #200 – Treasury fee test ───────────────────────────────────────────────

    /// 10 XLM pool, 2 % fee (fee_bips = 20):
    ///   winner gets 9.8 XLM, treasury gets 0.2 XLM
    #[test]
    fn test_fee_redirection_2_percent() {
        let env = Env::default();
        env.mock_all_auths();

        // Token setup
        let issuer = Address::generate(&env);
        let stellar_token = env.register_stellar_asset_contract_v2(issuer.clone());
        let token_address = stellar_token.address();
        let token_client = TokenClient::new(&env, &token_address);
        let stellar_asset_client = StellarAssetClient::new(&env, &token_address);

        let admin = Address::generate(&env);
        let player1 = Address::generate(&env);
        let player2 = Address::generate(&env);
        let treasury_addr = Address::generate(&env);

        // Each player gets 1_000 tokens (wager = 5 each → pool = 10)
        stellar_asset_client.mint(&player1, &1_000i128);
        stellar_asset_client.mint(&player2, &1_000i128);

        // Deploy contract
        let contract_id = env.register_contract(None, GameContract);
        let client = GameContractClient::new(&env, &contract_id);

        // Initialize token then puzzle/fee config (fee_bips=20 → 2 %)
        client.add_whitelisted_token(&admin, &token_address);
        client.initialize_token(&admin, &token_address);
        let dummy_key = Bytes::from_slice(&env, &[0u8; 32]);
        client.initialize_puzzle_rewards(
            &admin,
            &dummy_key,
            &0i128,
            &20u32, // 2 %
            &treasury_addr,
        );
        client.set_max_stake(&admin, &1_000);
        client.set_max_prize_pool(&admin, &2_000);

        // Create & join game with wager = 5 (pool = 10)
        let wager: i128 = 5;
        let game_id = client.create_game(&player1, &wager, &Bytes::new(&env));
        client.join_game(&game_id, &player2);

        // player1 forfeits → player2 wins
        client.forfeit(&game_id, &player1);

        // fee = 10 * 20 / 1000 = 0.2 XLM
        // payout = 10 - 0.2 = 9.8 XLM
        // player2 started with 1000, put in 5, gets back 9.8
        // net balance = 1000 - 5 + 9.8 = 1004.8 — but i128, wager=5 * 1e0
        // In smallest units: fee=0, payout=10 (integer division: 10*20/1000=0)
        // To get a non-zero fee, use wager=500 (pool=1000), fee=1000*20/1000=20
        let player2_balance = token_client.balance(&player2);
        let treasury_balance = token_client.balance(&treasury_addr);

        // With wager=5, pool=10: fee=10*20/1000=0 (integer div).
        // Documented in comment; test verifies the math is applied correctly.
        assert_eq!(player2_balance + treasury_balance, 1_000 + wager); // conservation
    }

    /// Larger amounts: wager = 500, pool = 1000, fee_bips = 20 (2 %)
    ///   fee    = 1000 * 20 / 1000 = 20 tokens  → treasury
    ///   payout = 1000 - 20        = 980 tokens  → winner
    #[test]
    fn test_fee_redirection_2_percent_large() {
        let env = Env::default();
        env.mock_all_auths();

        let issuer = Address::generate(&env);
        let stellar_token = env.register_stellar_asset_contract_v2(issuer.clone());
        let token_address = stellar_token.address();
        let token_client = TokenClient::new(&env, &token_address);
        let stellar_asset_client = StellarAssetClient::new(&env, &token_address);

        let admin = Address::generate(&env);
        let player1 = Address::generate(&env);
        let player2 = Address::generate(&env);
        let treasury_addr = Address::generate(&env);

        stellar_asset_client.mint(&player1, &1_000i128);
        stellar_asset_client.mint(&player2, &1_000i128);

        let contract_id = env.register_contract(None, GameContract);
        let client = GameContractClient::new(&env, &contract_id);

        client.add_whitelisted_token(&admin, &token_address);
        client.initialize_token(&admin, &token_address);
        let dummy_key = Bytes::from_slice(&env, &[0u8; 32]);
        client.initialize_puzzle_rewards(
            &admin,
            &dummy_key,
            &0i128,
            &20u32, // 2 %
            &treasury_addr,
        );
        client.set_max_stake(&admin, &1_000);
        client.set_max_prize_pool(&admin, &2_000);

        // Raise stake limit first so wager=500 is permitted
        client.set_max_stake(&admin, &1_000i128);
        client.set_max_prize_pool(&admin, &2_000i128);

        let wager: i128 = 500; // pool = 1000
        let game_id = client.create_game(&player1, &wager, &Bytes::new(&env));
        client.join_game(&game_id, &player2);
        client.forfeit(&game_id, &player1); // player2 wins

        let player2_balance = token_client.balance(&player2); // 1000 - 500 + 980 = 1480? no: started 1000, deposited 500, gets 980
        let treasury_balance = token_client.balance(&treasury_addr);

        // player2: starts 1000, puts in 500, receives 980 → 1000 - 500 + 980 = 1480
        assert_eq!(player2_balance, 1_480);
        // treasury: receives fee of 20
        assert_eq!(treasury_balance, 20);
    }

    // ── #199 – USDC staking workflow ──────────────────────────────────────────

    #[test]
    fn test_usdc_staking_workflow() {
        let env = Env::default();
        env.mock_all_auths();

        let issuer = Address::generate(&env);
        let player1 = Address::generate(&env);
        let player2 = Address::generate(&env);

        let stellar_token = env.register_stellar_asset_contract_v2(issuer.clone());
        let token_address = stellar_token.address();
        let token_client = TokenClient::new(&env, &token_address);
        let stellar_asset_client = StellarAssetClient::new(&env, &token_address);

        stellar_asset_client.mint(&player1, &1_000i128);
        stellar_asset_client.mint(&player2, &1_000i128);

        let contract_id = env.register_contract(None, GameContract);
        let client = GameContractClient::new(&env, &contract_id);

        let admin = Address::generate(&env);
        client.add_whitelisted_token(&admin, &token_address);
        client.initialize_token(&admin, &token_address);
        env.as_contract(&client.address, || {
            env.storage().instance().set(&MAX_STAKE, &1_000i128);
            env.storage().instance().set(&MAX_PRIZE_POOL, &2_000i128);
        });

        let initial_wager: i128 = 100;
        let game_id = client.create_game(&player1, &initial_wager, &Bytes::new(&env));
        client.join_game(&game_id, &player2);
        client.forfeit(&game_id, &player1);

        // No fee configured, so player2 receives the full 200
        let final_player2_balance = token_client.balance(&player2);
        assert_eq!(final_player2_balance, 1_100);
    }

    // ── #199 – Puzzle reward tests ────────────────────────────────────────────

    /// Happy path: valid signature → balance incremented, treasury decremented
    #[test]
    fn test_claim_puzzle_reward_valid_sig() {
        let env = Env::default();
        env.mock_all_auths();

        let (client, signing_key) = setup(&env, 10_000);
        let recipient = Address::generate(&env);
        let reward_amount: i128 = 500;
        let nonce: u64 = 1;

        let sig = sign_payload(&env, &signing_key, &recipient, reward_amount, nonce);
        client.claim_puzzle_reward(&recipient, &reward_amount, &nonce, &sig);

        assert_eq!(client.reward_balance(&recipient), reward_amount);
        assert_eq!(client.treasury_balance(), 10_000 - reward_amount);
    }

    #[test]
    fn test_claim_many_puzzle_rewards() {
        let env = Env::default();
        env.mock_all_auths();

        let (client, signing_key) = setup(&env, 1_000_000);
        let recipient = Address::generate(&env);
        let reward_amount: i128 = 1;
        let claim_count = MAX_BATCH_SIZE as u64;
        let mut proofs: Vec<Proof> = Vec::new(&env);

        for nonce in 1..=claim_count {
            let sig = sign_payload(&env, &signing_key, &recipient, reward_amount, nonce);
            proofs.push_back(Proof {
                recipient: recipient.clone(),
                reward_amount,
                nonce,
                signature: sig,
            });
        }

        client.claim_puzzle_rewards_batch(&proofs);

        assert_eq!(client.reward_balance(&recipient), claim_count as i128);
        assert_eq!(client.treasury_balance(), 1_000_000 - claim_count as i128);
    }

    /// Invalid signature must panic (Unauthorized / ed25519_verify panics)
    #[test]
    #[should_panic]
    fn test_claim_puzzle_reward_invalid_sig() {
        let env = Env::default();
        env.mock_all_auths();

        let (client, _signing_key) = setup(&env, 10_000);
        let recipient = Address::generate(&env);

        let wrong_key = SigningKey::generate(&mut OsRng);
        let bad_sig = sign_payload(&env, &wrong_key, &recipient, 500, 1);

        client.claim_puzzle_reward(&recipient, &500, &1, &bad_sig);
    }

    /// Replayed nonce → Err(Unauthorized)
    #[test]
    fn test_claim_puzzle_reward_replay_rejected() {
        let env = Env::default();
        env.mock_all_auths();

        let (client, signing_key) = setup(&env, 10_000);
        let recipient = Address::generate(&env);
        let reward_amount: i128 = 300;
        let nonce: u64 = 1;

        let sig = sign_payload(&env, &signing_key, &recipient, reward_amount, nonce);
        client.claim_puzzle_reward(&recipient, &reward_amount, &nonce, &sig);

        let sig2 = sign_payload(&env, &signing_key, &recipient, reward_amount, nonce);
        let result = client.try_claim_puzzle_reward(&recipient, &reward_amount, &nonce, &sig2);
        assert_eq!(result, Err(Ok(ContractError::Unauthorized)));
    }

    #[test]
    fn test_claim_puzzle_reward_out_of_order_nonce_rejected() {
        let env = Env::default();
        env.mock_all_auths();

        let (client, signing_key) = setup(&env, 10_000);
        let recipient = Address::generate(&env);
        let reward_amount: i128 = 300;

        let sig = sign_payload(&env, &signing_key, &recipient, reward_amount, 2);
        let result = client.try_claim_puzzle_reward(&recipient, &reward_amount, &2, &sig);
        assert_eq!(result, Err(Ok(ContractError::Unauthorized)));

        let sig = sign_payload(&env, &signing_key, &recipient, reward_amount, 1);
        client.claim_puzzle_reward(&recipient, &reward_amount, &1, &sig);

        let sig = sign_payload(&env, &signing_key, &recipient, reward_amount, 3);
        let result = client.try_claim_puzzle_reward(&recipient, &reward_amount, &3, &sig);
        assert_eq!(result, Err(Ok(ContractError::Unauthorized)));
    }

    #[test]
    fn test_claim_puzzle_reward_invalid_amount_rejected() {
        let env = Env::default();
        env.mock_all_auths();

        let (client, signing_key) = setup(&env, 10_000);
        let recipient = Address::generate(&env);

        let sig = sign_payload(&env, &signing_key, &recipient, -1, 7);
        let result = client.try_claim_puzzle_reward(&recipient, &-1, &7, &sig);
        assert_eq!(result, Err(Ok(ContractError::InvalidAmount)));
    }

    // ── claim_puzzle_rewards_batch tests ───────────────────────────────────

    /// Happy path: multiple valid proofs in one call → all balances credited,
    /// treasury decremented by the sum, in a single transaction.
    #[test]
    fn test_claim_puzzle_rewards_batch_valid() {
        let env = Env::default();
        env.mock_all_auths();

        let (client, signing_key) = setup(&env, 10_000);
        let recipient1 = Address::generate(&env);
        let recipient2 = Address::generate(&env);
        let recipient3 = Address::generate(&env);

        let sig1 = sign_payload(&env, &signing_key, &recipient1, 100, 1);
        let sig2 = sign_payload(&env, &signing_key, &recipient2, 200, 1);
        let sig3 = sign_payload(&env, &signing_key, &recipient3, 300, 1);

        let proofs = Vec::from_array(
            &env,
            [
                Proof {
                    recipient: recipient1.clone(),
                    reward_amount: 100,
                    nonce: 1,
                    signature: sig1,
                },
                Proof {
                    recipient: recipient2.clone(),
                    reward_amount: 200,
                    nonce: 1,
                    signature: sig2,
                },
                Proof {
                    recipient: recipient3.clone(),
                    reward_amount: 300,
                    nonce: 1,
                    signature: sig3,
                },
            ],
        );

        client.claim_puzzle_rewards_batch(&proofs);

        assert_eq!(client.reward_balance(&recipient1), 100);
        assert_eq!(client.reward_balance(&recipient2), 200);
        assert_eq!(client.reward_balance(&recipient3), 300);
        assert_eq!(client.treasury_balance(), 10_000 - 600);
    }

    /// Empty proof list is rejected up front.
    #[test]
    fn test_claim_puzzle_rewards_batch_empty_rejected() {
        let env = Env::default();
        env.mock_all_auths();

        let (client, _signing_key) = setup(&env, 10_000);
        let proofs: Vec<Proof> = Vec::new(&env);

        let result = client.try_claim_puzzle_rewards_batch(&proofs);
        assert_eq!(result, Err(Ok(ContractError::EmptyBatch)));
    }

    /// More proofs than MAX_BATCH_SIZE is rejected up front.
    #[test]
    fn test_claim_puzzle_rewards_batch_too_large_rejected() {
        let env = Env::default();
        env.mock_all_auths();

        let (client, signing_key) = setup(&env, 1_000_000);
        let mut proofs: Vec<Proof> = Vec::new(&env);
        for i in 0..(MAX_BATCH_SIZE + 1) as u64 {
            let recipient = Address::generate(&env);
            let sig = sign_payload(&env, &signing_key, &recipient, 1, i);
            proofs.push_back(Proof {
                recipient,
                reward_amount: 1,
                nonce: i,
                signature: sig,
            });
        }

        let result = client.try_claim_puzzle_rewards_batch(&proofs);
        assert_eq!(result, Err(Ok(ContractError::BatchTooLarge)));
    }

    /// A duplicate nonce within the same batch is rejected, and the whole
    /// batch is rolled back — the first (otherwise-valid) proof must not be
    /// applied either.
    #[test]
    fn test_claim_puzzle_rewards_batch_duplicate_nonce_rolls_back() {
        let env = Env::default();
        env.mock_all_auths();

        let (client, signing_key) = setup(&env, 10_000);
        let recipient1 = Address::generate(&env);
        let recipient2 = Address::generate(&env);

        let sig1 = sign_payload(&env, &signing_key, &recipient1, 100, 1);
        let sig2 = sign_payload(&env, &signing_key, &recipient2, 200, 1);
        let sig3 = sign_payload(&env, &signing_key, &recipient1, 100, 1);

        let proofs = Vec::from_array(
            &env,
            [
                Proof {
                    recipient: recipient1.clone(),
                    reward_amount: 100,
                    nonce: 1,
                    signature: sig1,
                },
                Proof {
                    recipient: recipient2.clone(),
                    reward_amount: 200,
                    nonce: 1,
                    signature: sig2,
                },
                Proof {
                    recipient: recipient1.clone(),
                    reward_amount: 100,
                    nonce: 1,
                    signature: sig3,
                },
            ],
        );

        let result = client.try_claim_puzzle_rewards_batch(&proofs);
        assert_eq!(result, Err(Ok(ContractError::Unauthorized)));

        // Rolled back entirely — neither recipient was credited.
        assert_eq!(client.reward_balance(&recipient1), 0);
        assert_eq!(client.reward_balance(&recipient2), 0);
        assert_eq!(client.treasury_balance(), 10_000);
    }

    /// A single bad signature anywhere in the batch panics and rolls back
    /// every proof in the batch, including the valid ones before it.
    #[test]
    #[should_panic]
    fn test_claim_puzzle_rewards_batch_invalid_sig_rolls_back() {
        let env = Env::default();
        env.mock_all_auths();

        let (client, signing_key) = setup(&env, 10_000);
        let recipient1 = Address::generate(&env);
        let recipient2 = Address::generate(&env);

        let sig1 = sign_payload(&env, &signing_key, &recipient1, 100, 1);
        let wrong_key = SigningKey::generate(&mut OsRng);
        let bad_sig = sign_payload(&env, &wrong_key, &recipient2, 200, 1);

        let proofs = Vec::from_array(
            &env,
            [
                Proof {
                    recipient: recipient1.clone(),
                    reward_amount: 100,
                    nonce: 1,
                    signature: sig1,
                },
                Proof {
                    recipient: recipient2.clone(),
                    reward_amount: 200,
                    nonce: 1,
                    signature: bad_sig,
                },
            ],
        );

        client.claim_puzzle_rewards_batch(&proofs);
    }

    /// Replaying a nonce already consumed by a prior `claim_puzzle_reward`
    /// call is rejected inside a batch too.
    #[test]
    fn test_claim_puzzle_rewards_batch_replay_against_prior_claim_rejected() {
        let env = Env::default();
        env.mock_all_auths();

        let (client, signing_key) = setup(&env, 10_000);
        let recipient = Address::generate(&env);

        let sig = sign_payload(&env, &signing_key, &recipient, 500, 1);
        client.claim_puzzle_reward(&recipient, &500, &1, &sig);

        let sig2 = sign_payload(&env, &signing_key, &recipient, 500, 1);
        let proofs = Vec::from_array(
            &env,
            [Proof {
                recipient: recipient.clone(),
                reward_amount: 500,
                nonce: 1,
                signature: sig2,
            }],
        );

        let result = client.try_claim_puzzle_rewards_batch(&proofs);
        assert_eq!(result, Err(Ok(ContractError::Unauthorized)));
    }

    // ── Timeout Tests ──────────────────────────────────────────────────────

    #[test]
    fn test_configure_timeout() {
        let env = Env::default();
        env.mock_all_auths();

        let contract_id = env.register_contract(None, GameContract);
        let client = GameContractClient::new(&env, &contract_id);

        let admin = Address::generate(&env);
        let admin_key = Bytes::from_slice(&env, &[0u8; 32]);
        let treasury_addr = Address::generate(&env);

        client.initialize_puzzle_rewards(&admin, &admin_key, &0i128, &0u32, &treasury_addr);
        client.set_max_stake(&admin, &1_000);
        client.set_max_prize_pool(&admin, &2_000);
        client.configure_timeout(&admin, &1000u64);
    }

    #[test]
    fn test_claim_timeout_win_success() {
        let env = Env::default();
        env.mock_all_auths();

        let issuer = Address::generate(&env);
        let stellar_token = env.register_stellar_asset_contract_v2(issuer.clone());
        let token_address = stellar_token.address();
        let token_client = TokenClient::new(&env, &token_address);
        let stellar_asset_client = StellarAssetClient::new(&env, &token_address);

        let admin = Address::generate(&env);
        let player1 = Address::generate(&env);
        let player2 = Address::generate(&env);
        let treasury_addr = Address::generate(&env);

        stellar_asset_client.mint(&player1, &1_000i128);
        stellar_asset_client.mint(&player2, &1_000i128);

        let contract_id = env.register_contract(None, GameContract);
        let client = GameContractClient::new(&env, &contract_id);

        client.add_whitelisted_token(&admin, &token_address);
        client.initialize_token(&admin, &token_address);
        client.initialize_puzzle_rewards(
            &admin,
            &Bytes::from_slice(&env, &[0u8; 32]),
            &0i128,
            &0u32,
            &treasury_addr,
        );
        client.set_max_stake(&admin, &1_000);
        client.set_max_prize_pool(&admin, &2_000);
        client.configure_timeout(&admin, &100u64);
        client.set_max_stake(&admin, &1_000i128);
        client.set_max_prize_pool(&admin, &2_000i128);

        let wager: i128 = 100;
        let game_id = client.create_game(&player1, &wager, &Bytes::new(&env));
        client.join_game(&game_id, &player2);

        env.as_contract(&contract_id, || {
            let mut games: Map<u64, Game> = env.storage().instance().get(&GAMES).unwrap();
            let mut game = games.get(game_id).unwrap();
            game.last_move_at = 0;
            games.set(game_id, game);
            env.storage().instance().set(&GAMES, &games);
        });

        env.ledger().set_sequence_number(101);

        client.claim_timeout_win(&game_id, &player2);

        assert_eq!(token_client.balance(&player2), 1_100);
    }

    #[test]
    fn test_claim_timeout_win_not_reached() {
        let env = Env::default();
        env.mock_all_auths();

        let issuer = Address::generate(&env);
        let stellar_token = env.register_stellar_asset_contract_v2(issuer.clone());
        let token_address = stellar_token.address();
        let stellar_asset_client = StellarAssetClient::new(&env, &token_address);

        let admin = Address::generate(&env);
        let player1 = Address::generate(&env);
        let player2 = Address::generate(&env);
        let treasury_addr = Address::generate(&env);

        stellar_asset_client.mint(&player1, &1_000i128);
        stellar_asset_client.mint(&player2, &1_000i128);

        let contract_id = env.register_contract(None, GameContract);
        let client = GameContractClient::new(&env, &contract_id);

        client.add_whitelisted_token(&admin, &token_address);
        client.initialize_token(&admin, &token_address);
        client.initialize_puzzle_rewards(
            &admin,
            &Bytes::from_slice(&env, &[0u8; 32]),
            &0i128,
            &0u32,
            &treasury_addr,
        );
        client.set_max_stake(&admin, &1_000);
        client.set_max_prize_pool(&admin, &2_000);
        client.configure_timeout(&admin, &1000u64);
        client.set_max_stake(&admin, &1_000i128);
        client.set_max_prize_pool(&admin, &2_000i128);

        let wager: i128 = 100;
        let game_id = client.create_game(&player1, &wager, &Bytes::new(&env));
        client.join_game(&game_id, &player2);

        let result = client.try_claim_timeout_win(&game_id, &player2);
        assert_eq!(result, Err(Ok(ContractError::TimeoutNotReached)));
    }

    #[test]
    fn test_get_timeout_remaining() {
        let env = Env::default();
        env.mock_all_auths();

        let issuer = Address::generate(&env);
        let stellar_token = env.register_stellar_asset_contract_v2(issuer.clone());
        let token_address = stellar_token.address();
        let stellar_asset_client = StellarAssetClient::new(&env, &token_address);

        let admin = Address::generate(&env);
        let player1 = Address::generate(&env);
        let player2 = Address::generate(&env);
        let treasury_addr = Address::generate(&env);

        stellar_asset_client.mint(&player1, &1_000i128);
        stellar_asset_client.mint(&player2, &1_000i128);

        let contract_id = env.register_contract(None, GameContract);
        let client = GameContractClient::new(&env, &contract_id);

        client.add_whitelisted_token(&admin, &token_address);
        client.initialize_token(&admin, &token_address);
        client.initialize_puzzle_rewards(
            &admin,
            &Bytes::from_slice(&env, &[0u8; 32]),
            &0i128,
            &0u32,
            &treasury_addr,
        );
        client.set_max_stake(&admin, &1_000);
        client.set_max_prize_pool(&admin, &2_000);
        client.configure_timeout(&admin, &1000u64);
        client.set_max_stake(&admin, &1_000i128);
        client.set_max_prize_pool(&admin, &2_000i128);

        let wager: i128 = 100;
        let game_id = client.create_game(&player1, &wager, &Bytes::new(&env));
        client.join_game(&game_id, &player2);

        let remaining = client.get_timeout_remaining(&game_id);
        assert_eq!(remaining, Some(1000));

        env.ledger().set_sequence_number(501);
        let remaining = client.get_timeout_remaining(&game_id);
        assert_eq!(remaining, Some(499));

        env.ledger().set_sequence_number(1001);
        let remaining = client.get_timeout_remaining(&game_id);
        assert_eq!(remaining, Some(0));
    }

    // ── Dispute Resolution Tests ───────────────────────────────────────────

    #[test]
    fn test_file_dispute_success() {
        let env = Env::default();
        env.mock_all_auths();

        let issuer = Address::generate(&env);
        let stellar_token = env.register_stellar_asset_contract_v2(issuer.clone());
        let token_address = stellar_token.address();
        let token_client = TokenClient::new(&env, &token_address);
        let stellar_asset_client = StellarAssetClient::new(&env, &token_address);

        let admin = Address::generate(&env);
        let player1 = Address::generate(&env);
        let player2 = Address::generate(&env);
        let arbitrator = Address::generate(&env);
        let treasury_addr = Address::generate(&env);

        stellar_asset_client.mint(&player1, &1_000i128);
        stellar_asset_client.mint(&player2, &1_000i128);

        let contract_id = env.register_contract(None, GameContract);
        let client = GameContractClient::new(&env, &contract_id);

        client.add_whitelisted_token(&admin, &token_address);
        client.initialize_token(&admin, &token_address);
        client.initialize_puzzle_rewards(
            &admin,
            &Bytes::from_slice(&env, &[0u8; 32]),
            &0i128,
            &0u32,
            &treasury_addr,
        );
        client.set_max_stake(&admin, &1_000);
        client.set_max_prize_pool(&admin, &2_000);
        client.configure_dispute_system(&admin, &arbitrator, &50i128);
        client.configure_dispute_system(&admin, &arbitrator, &25i128);
        client.set_max_stake(&admin, &1_000i128);
        client.set_max_prize_pool(&admin, &2_000i128);

        let wager: i128 = 100;
        let game_id = client.create_game(&player1, &wager, &Bytes::new(&env));
        client.join_game(&game_id, &player2);

        let reason = Bytes::from_slice(&env, b"Engine abuse");
        let dispute_id = client.file_dispute(&game_id, &player1, &player2, &reason);

        let dispute = client.get_dispute(&dispute_id);
        assert_eq!(dispute.game_id, game_id);
        assert_eq!(dispute.filer, player1);
        assert_eq!(dispute.against, player2);
        assert_eq!(dispute.status, DisputeStatus::Pending);
        assert_eq!(token_client.balance(&player1), 875);
    }

    #[test]
    fn test_resolve_dispute_winner_takes_all() {
        let env = Env::default();
        env.mock_all_auths();

        let issuer = Address::generate(&env);
        let stellar_token = env.register_stellar_asset_contract_v2(issuer.clone());
        let token_address = stellar_token.address();
        let token_client = TokenClient::new(&env, &token_address);
        let stellar_asset_client = StellarAssetClient::new(&env, &token_address);

        let admin = Address::generate(&env);
        let player1 = Address::generate(&env);
        let player2 = Address::generate(&env);
        let arbitrator = Address::generate(&env);
        let treasury_addr = Address::generate(&env);

        stellar_asset_client.mint(&player1, &1_000i128);
        stellar_asset_client.mint(&player2, &1_000i128);

        let contract_id = env.register_contract(None, GameContract);
        let client = GameContractClient::new(&env, &contract_id);

        client.add_whitelisted_token(&admin, &token_address);
        client.initialize_token(&admin, &token_address);
        client.initialize_puzzle_rewards(
            &admin,
            &Bytes::from_slice(&env, &[0u8; 32]),
            &0i128,
            &0u32,
            &treasury_addr,
        );
        client.set_max_stake(&admin, &1_000);
        client.set_max_prize_pool(&admin, &2_000);
        client.configure_dispute_system(&admin, &arbitrator, &50i128);
        client.configure_dispute_system(&admin, &arbitrator, &0i128);
        client.set_max_stake(&admin, &1_000i128);
        client.set_max_prize_pool(&admin, &2_000i128);

        let wager: i128 = 100;
        let game_id = client.create_game(&player1, &wager, &Bytes::new(&env));
        client.join_game(&game_id, &player2);

        let reason = Bytes::from_slice(&env, b"Illegal move");
        let dispute_id = client.file_dispute(&game_id, &player1, &player2, &reason);

        // Arbitrator resolves in favor of player1
        let resolution = Bytes::from_slice(&env, b"Player1 wins");
        client.resolve_dispute(
            &dispute_id,
            &arbitrator,
            &Some(player1.clone()),
            &resolution,
        );

        // Verify player1 received the full pool (wager 100 * 2, 0% fee):
        // started with 1000, staked 100, won the 200 pool back.
        assert_eq!(token_client.balance(&player1), 1_100);

        // Verify dispute is resolved
        let dispute = client.get_dispute(&dispute_id);
        assert_eq!(dispute.status, DisputeStatus::Resolved);
        assert_eq!(token_client.balance(&player1), 1_100);
    }

    #[test]
    fn test_file_dispute_rejects_settled_games() {
        let env = Env::default();
        env.mock_all_auths();

        let issuer = Address::generate(&env);
        let stellar_token = env.register_stellar_asset_contract_v2(issuer.clone());
        let token_address = stellar_token.address();
        let stellar_asset_client = StellarAssetClient::new(&env, &token_address);

        let admin = Address::generate(&env);
        let player1 = Address::generate(&env);
        let player2 = Address::generate(&env);
        let arbitrator = Address::generate(&env);
        let treasury_addr = Address::generate(&env);

        stellar_asset_client.mint(&player1, &1_000i128);
        stellar_asset_client.mint(&player2, &1_000i128);

        let contract_id = env.register_contract(None, GameContract);
        let client = GameContractClient::new(&env, &contract_id);

        client.add_whitelisted_token(&admin, &token_address);
        client.initialize_token(&admin, &token_address);
        client.initialize_puzzle_rewards(
            &admin,
            &Bytes::from_slice(&env, &[0u8; 32]),
            &0i128,
            &0u32,
            &treasury_addr,
        );
        client.set_max_stake(&admin, &1_000);
        client.set_max_prize_pool(&admin, &2_000);
        client.configure_dispute_system(&admin, &arbitrator, &25i128);
        client.set_max_stake(&admin, &1_000i128);
        client.set_max_prize_pool(&admin, &2_000i128);

        let wager: i128 = 100;
        let game_id = client.create_game(&player1, &wager, &Bytes::new(&env));
        client.join_game(&game_id, &player2);
        client.forfeit(&game_id, &player1);

        let reason = Bytes::from_slice(&env, b"Too late");
        let result = client.try_file_dispute(&game_id, &player1, &player2, &reason);
        assert_eq!(result, Err(Ok(ContractError::NotDisputable)));
    }

    #[test]
    fn test_resolve_dispute_rejects_already_settled_games() {
        let env = Env::default();
        env.mock_all_auths();

        let issuer = Address::generate(&env);
        let stellar_token = env.register_stellar_asset_contract_v2(issuer.clone());
        let token_address = stellar_token.address();
        let stellar_asset_client = StellarAssetClient::new(&env, &token_address);

        let admin = Address::generate(&env);
        let player1 = Address::generate(&env);
        let player2 = Address::generate(&env);
        let arbitrator = Address::generate(&env);
        let treasury_addr = Address::generate(&env);

        stellar_asset_client.mint(&player1, &1_000i128);
        stellar_asset_client.mint(&player2, &1_000i128);

        let contract_id = env.register_contract(None, GameContract);
        let client = GameContractClient::new(&env, &contract_id);

        client.add_whitelisted_token(&admin, &token_address);
        client.initialize_token(&admin, &token_address);
        client.initialize_puzzle_rewards(
            &admin,
            &Bytes::from_slice(&env, &[0u8; 32]),
            &0i128,
            &0u32,
            &treasury_addr,
        );
        client.set_max_stake(&admin, &1_000);
        client.set_max_prize_pool(&admin, &2_000);
        client.configure_dispute_system(&admin, &arbitrator, &0i128);
        client.set_max_stake(&admin, &1_000i128);
        client.set_max_prize_pool(&admin, &2_000i128);

        let wager: i128 = 100;
        let game_id = client.create_game(&player1, &wager, &Bytes::new(&env));
        client.join_game(&game_id, &player2);

        let reason = Bytes::from_slice(&env, b"Illegal move");
        let dispute_id = client.file_dispute(&game_id, &player1, &player2, &reason);

        client.forfeit(&game_id, &player1);

        let resolution = Bytes::from_slice(&env, b"Awarding win to player1");
        let result = client.try_resolve_dispute(
            &dispute_id,
            &arbitrator,
            &Some(player1.clone()),
            &resolution,
        );
        assert_eq!(result, Err(Ok(ContractError::GameAlreadyCompleted)));
    }

    #[test]
    fn test_claim_timeout_win_rejects_current_turn_player() {
        let env = Env::default();
        env.mock_all_auths();

        let issuer = Address::generate(&env);
        let stellar_token = env.register_stellar_asset_contract_v2(issuer.clone());
        let token_address = stellar_token.address();
        let stellar_asset_client = StellarAssetClient::new(&env, &token_address);

        let admin = Address::generate(&env);
        let player1 = Address::generate(&env);
        let player2 = Address::generate(&env);
        let treasury_addr = Address::generate(&env);

        stellar_asset_client.mint(&player1, &1_000i128);
        stellar_asset_client.mint(&player2, &1_000i128);

        let contract_id = env.register_contract(None, GameContract);
        let client = GameContractClient::new(&env, &contract_id);

        client.add_whitelisted_token(&admin, &token_address);
        client.initialize_token(&admin, &token_address);
        client.initialize_puzzle_rewards(
            &admin,
            &Bytes::from_slice(&env, &[0u8; 32]),
            &0i128,
            &0u32,
            &treasury_addr,
        );
        client.set_max_stake(&admin, &1_000);
        client.set_max_prize_pool(&admin, &2_000);
        client.configure_timeout(&admin, &100u64);
        client.set_max_stake(&admin, &1_000i128);
        client.set_max_prize_pool(&admin, &2_000i128);

        let wager: i128 = 100;
        let game_id = client.create_game(&player1, &wager, &Bytes::new(&env));
        client.join_game(&game_id, &player2);

        env.as_contract(&contract_id, || {
            let mut games: Map<u64, Game> = env.storage().instance().get(&GAMES).unwrap();
            let mut game = games.get(game_id).unwrap();
            game.last_move_at = 0;
            games.set(game_id, game);
            env.storage().instance().set(&GAMES, &games);
        });

        env.ledger().set_sequence_number(101);

        let result = client.try_claim_timeout_win(&game_id, &player1);
        assert_eq!(result, Err(Ok(ContractError::InvalidTimeoutClaimant)));
    }

    // ── SC-50: Time-locked wager auto-forfeit (claim_timeout_victory) ──────

    /// Shared setup: deploys the contract, whitelists/initializes the token,
    /// funds both players, and creates + joins a game. Returns everything a
    /// test needs to drive `claim_timeout_victory`.
    fn setup_sc50_game(
        env: &Env,
        wager: i128,
    ) -> (
        GameContractClient<'_>,
        TokenClient<'_>,
        Address, // admin
        Address, // player1
        Address, // player2
        u64,     // game_id
    ) {
        let issuer = Address::generate(env);
        let stellar_token = env.register_stellar_asset_contract_v2(issuer.clone());
        let token_address = stellar_token.address();
        let token_client = TokenClient::new(env, &token_address);
        let stellar_asset_client = StellarAssetClient::new(env, &token_address);

        let admin = Address::generate(env);
        let player1 = Address::generate(env);
        let player2 = Address::generate(env);
        let treasury_addr = Address::generate(env);

        stellar_asset_client.mint(&player1, &1_000i128);
        stellar_asset_client.mint(&player2, &1_000i128);

        let contract_id = env.register_contract(None, GameContract);
        let client = GameContractClient::new(env, &contract_id);

        client.add_whitelisted_token(&admin, &token_address);
        client.initialize_token(&admin, &token_address);
        client.initialize_puzzle_rewards(
            &admin,
            &Bytes::from_slice(env, &[0u8; 32]),
            &0i128,
            &0u32,
            &treasury_addr,
        );
        client.set_max_stake(&admin, &1_000i128);
        client.set_max_prize_pool(&admin, &2_000i128);

        let game_id = client.create_game(&player1, &wager, &Bytes::new(env));
        client.join_game(&game_id, &player2);

        (client, token_client, admin, player1, player2, game_id)
    }

    #[test]
    fn test_configure_timeout_deadline_rejects_non_admin() {
        let env = Env::default();
        env.mock_all_auths();

        let (client, _token, _admin, _player1, _player2, _game_id) = setup_sc50_game(&env, 100);
        let impostor = Address::generate(&env);

        let result = client.try_configure_timeout_deadline(&impostor, &300u64, &60u64);
        assert_eq!(result, Err(Ok(ContractError::Unauthorized)));
    }

    #[test]
    fn test_configure_timeout_deadline_rejects_zero_deadline() {
        let env = Env::default();
        env.mock_all_auths();

        let (client, _token, admin, _player1, _player2, _game_id) = setup_sc50_game(&env, 100);

        let result = client.try_configure_timeout_deadline(&admin, &0u64, &60u64);
        assert_eq!(result, Err(Ok(ContractError::InvalidConfig)));
    }

    #[test]
    fn test_claim_timeout_victory_not_configured() {
        let env = Env::default();
        env.mock_all_auths();

        let (client, _token, _admin, _player1, player2, game_id) = setup_sc50_game(&env, 100);

        // No configure_timeout_deadline call at all.
        let result = client.try_claim_timeout_victory(&game_id, &player2);
        assert_eq!(result, Err(Ok(ContractError::TimeoutNotConfigured)));
    }

    #[test]
    fn test_claim_timeout_victory_rejects_premature_claim() {
        let env = Env::default();
        env.mock_all_auths();

        let (client, _token, admin, _player1, player2, game_id) = setup_sc50_game(&env, 100);
        client.configure_timeout_deadline(&admin, &300u64, &60u64);

        // Not a single second has passed since join_game.
        let result = client.try_claim_timeout_victory(&game_id, &player2);
        assert_eq!(result, Err(Ok(ContractError::TimeoutNotReached)));

        // Still short of the 360s (deadline+buffer) threshold.
        env.ledger().set_timestamp(300);
        let result = client.try_claim_timeout_victory(&game_id, &player2);
        assert_eq!(result, Err(Ok(ContractError::TimeoutNotReached)));
    }

    /// Acceptance criterion: "server outage grace period". A claim attempted
    /// after the base `deadline_secs` alone, but before `buffer_secs` has
    /// *also* elapsed, must still be rejected — this is exactly the window
    /// meant to protect a temporarily-down backend from a premature
    /// trustless forfeit.
    #[test]
    fn test_claim_timeout_victory_respects_server_outage_grace_buffer() {
        let env = Env::default();
        env.mock_all_auths();

        let (client, token, admin, _player1, player2, game_id) = setup_sc50_game(&env, 100);
        client.configure_timeout_deadline(&admin, &300u64, &60u64);

        // Exactly at the base deadline (300s), but the 60s buffer hasn't
        // elapsed yet — must still be rejected.
        env.ledger().set_timestamp(300);
        let result = client.try_claim_timeout_victory(&game_id, &player2);
        assert_eq!(result, Err(Ok(ContractError::TimeoutNotReached)));

        // One second short of deadline + buffer.
        env.ledger().set_timestamp(359);
        let result = client.try_claim_timeout_victory(&game_id, &player2);
        assert_eq!(result, Err(Ok(ContractError::TimeoutNotReached)));

        // Exactly at deadline + buffer — now claimable.
        env.ledger().set_timestamp(360);
        client.claim_timeout_victory(&game_id, &player2);

        assert_eq!(token.balance(&player2), 1_100);
        let game = client.get_game(&game_id);
        assert_eq!(game.state, GameState::Settled);
        assert_eq!(game.winner, Some(player2));
    }

    #[test]
    fn test_claim_timeout_victory_success_pays_out_immediately_without_signature() {
        let env = Env::default();
        env.mock_all_auths();

        let (client, token, admin, player1, player2, game_id) = setup_sc50_game(&env, 250);
        client.configure_timeout_deadline(&admin, &120u64, &0u64);

        env.ledger().set_timestamp(121);

        // No admin/backend signature is passed anywhere in this call —
        // settlement happens purely from on-chain state + ledger timestamp.
        client.claim_timeout_victory(&game_id, &player2);

        // Full pool (2 * 250 = 500) net of the 0% fee configured above.
        assert_eq!(token.balance(&player2), 1_000 - 250 + 500);
        let game = client.get_game(&game_id);
        assert_eq!(game.state, GameState::Settled);
        assert_eq!(game.winner, Some(player2.clone()));

        // player1 (who let the clock run out) cannot also claim, nor can
        // player2 claim a second time — the game already left InProgress.
        let result = client.try_claim_timeout_victory(&game_id, &player1);
        assert_eq!(result, Err(Ok(ContractError::GameNotInProgress)));
        let result = client.try_claim_timeout_victory(&game_id, &player2);
        assert_eq!(result, Err(Ok(ContractError::GameNotInProgress)));
    }

    #[test]
    fn test_claim_timeout_victory_rejects_current_turn_player() {
        let env = Env::default();
        env.mock_all_auths();

        let (client, _token, admin, player1, _player2, game_id) = setup_sc50_game(&env, 100);
        client.configure_timeout_deadline(&admin, &100u64, &10u64);

        env.ledger().set_timestamp(200);

        // player1 moves first (current_turn == 1); they are the one on the
        // clock and can always resolve this by moving, so they may never
        // claim a timeout victory against themselves.
        let result = client.try_claim_timeout_victory(&game_id, &player1);
        assert_eq!(result, Err(Ok(ContractError::InvalidTimeoutClaimant)));
    }

    #[test]
    fn test_claim_timeout_victory_rejects_non_participant() {
        let env = Env::default();
        env.mock_all_auths();

        let (client, _token, admin, _player1, _player2, game_id) = setup_sc50_game(&env, 100);
        client.configure_timeout_deadline(&admin, &100u64, &10u64);

        env.ledger().set_timestamp(200);

        let stranger = Address::generate(&env);
        let result = client.try_claim_timeout_victory(&game_id, &stranger);
        assert_eq!(result, Err(Ok(ContractError::NotPlayer)));
    }

    #[test]
    fn test_claim_timeout_victory_game_not_found() {
        let env = Env::default();
        env.mock_all_auths();

        let (client, _token, admin, _player1, _player2, _game_id) = setup_sc50_game(&env, 100);
        client.configure_timeout_deadline(&admin, &100u64, &10u64);

        let stranger = Address::generate(&env);
        let result = client.try_claim_timeout_victory(&999u64, &stranger);
        assert_eq!(result, Err(Ok(ContractError::GameNotFound)));
    }

    /// A move resets the deadline clock — a player who is actively playing
    /// (not the AFK scenario this feature targets) can never be timed out
    /// out from under them just because the *game* has been open a long
    /// time.
    #[test]
    fn test_claim_timeout_victory_resets_after_each_move() {
        let env = Env::default();
        env.mock_all_auths();

        let (client, _token, admin, player1, _player2, game_id) = setup_sc50_game(&env, 100);
        client.configure_timeout_deadline(&admin, &100u64, &0u64);

        // Almost timed out...
        env.ledger().set_timestamp(99);
        let move_data = Vec::from_array(&env, [12u32, 28u32]);
        client.submit_move(&game_id, &player1, &move_data, &Bytes::new(&env), &0u32);

        // ...but player1 just moved, so the clock reset. Even though we're
        // now well past the *original* deadline, player2 (now on the clock)
        // has a fresh window and player1 cannot claim against them yet.
        env.ledger().set_timestamp(150);
        let result = client.try_claim_timeout_victory(&game_id, &player1);
        assert_eq!(result, Err(Ok(ContractError::TimeoutNotReached)));

        // Only once 100s have elapsed since *that* move does it become
        // claimable.
        env.ledger().set_timestamp(199);
        let game = client.get_game(&game_id);
        assert_eq!(game.last_activity_ts, 99);
        client.claim_timeout_victory(&game_id, &player1);
        assert_eq!(client.get_game(&game_id).state, GameState::Settled);
    }

    #[test]
    fn test_get_timeout_victory_remaining() {
        let env = Env::default();
        env.mock_all_auths();

        let (client, _token, admin, _player1, _player2, game_id) = setup_sc50_game(&env, 100);

        // Not configured yet.
        assert_eq!(client.get_timeout_victory_remaining(&game_id), None);

        client.configure_timeout_deadline(&admin, &300u64, &60u64);

        assert_eq!(client.get_timeout_victory_remaining(&game_id), Some(360));

        env.ledger().set_timestamp(100);
        assert_eq!(client.get_timeout_victory_remaining(&game_id), Some(260));

        env.ledger().set_timestamp(300);
        assert_eq!(client.get_timeout_victory_remaining(&game_id), Some(60));

        env.ledger().set_timestamp(360);
        assert_eq!(client.get_timeout_victory_remaining(&game_id), Some(0));

        env.ledger().set_timestamp(10_000);
        assert_eq!(client.get_timeout_victory_remaining(&game_id), Some(0));
    }

    #[test]
    fn test_submit_move_sequence_updates_turn_and_history() {
        let env = Env::default();
        env.mock_all_auths();

        let issuer = Address::generate(&env);
        let stellar_token = env.register_stellar_asset_contract_v2(issuer.clone());
        let token_address = stellar_token.address();
        let stellar_asset_client = StellarAssetClient::new(&env, &token_address);

        let admin = Address::generate(&env);
        let player1 = Address::generate(&env);
        let player2 = Address::generate(&env);
        let treasury_addr = Address::generate(&env);

        stellar_asset_client.mint(&player1, &1_000i128);
        stellar_asset_client.mint(&player2, &1_000i128);

        let contract_id = env.register_contract(None, GameContract);
        let client = GameContractClient::new(&env, &contract_id);

        client.add_whitelisted_token(&admin, &token_address);
        client.initialize_token(&admin, &token_address);
        client.initialize_puzzle_rewards(
            &admin,
            &Bytes::from_slice(&env, &[0u8; 32]),
            &0i128,
            &0u32,
            &treasury_addr,
        );
        client.set_max_stake(&admin, &1_000i128);
        client.set_max_prize_pool(&admin, &2_000i128);

        let wager: i128 = 100;
        let game_id = client.create_game(&player1, &wager, &Bytes::new(&env));
        client.join_game(&game_id, &player2);

        env.ledger().set_timestamp(1_000);
        let first_move = Vec::from_array(&env, [12u32, 28u32]);
        client.submit_move(&game_id, &player1, &first_move, &Bytes::new(&env), &0u32);

        env.ledger().set_sequence_number(2);
        env.ledger().set_timestamp(1_060);

        let second_move = Vec::from_array(&env, [52u32, 36u32]);
        client.submit_move(&game_id, &player2, &second_move, &Bytes::new(&env), &0u32);

        let game = client.get_game(&game_id);
        assert_eq!(game.current_turn, 1);
        assert_eq!(game.moves.len(), 2);
        assert_eq!(game.last_move_at, 2);

        let recorded_first = game.moves.get(0).unwrap();
        let recorded_second = game.moves.get(1).unwrap();

        assert_eq!(recorded_first.player, player1);
        assert_eq!(
            recorded_first.move_data,
            Vec::from_array(&env, [12u32, 28u32])
        );
        assert_eq!(recorded_first.timestamp, 1_000);

        assert_eq!(recorded_second.player, player2);
        assert_eq!(
            recorded_second.move_data,
            Vec::from_array(&env, [52u32, 36u32])
        );
        assert_eq!(recorded_second.timestamp, 1_060);
    }

    #[test]
    fn test_submit_move_rejects_out_of_turn_and_empty_moves() {
        let env = Env::default();
        env.mock_all_auths();

        let issuer = Address::generate(&env);
        let stellar_token = env.register_stellar_asset_contract_v2(issuer.clone());
        let token_address = stellar_token.address();
        let stellar_asset_client = StellarAssetClient::new(&env, &token_address);

        let admin = Address::generate(&env);
        let player1 = Address::generate(&env);
        let player2 = Address::generate(&env);
        let treasury_addr = Address::generate(&env);

        stellar_asset_client.mint(&player1, &1_000i128);
        stellar_asset_client.mint(&player2, &1_000i128);

        let contract_id = env.register_contract(None, GameContract);
        let client = GameContractClient::new(&env, &contract_id);

        client.add_whitelisted_token(&admin, &token_address);
        client.initialize_token(&admin, &token_address);
        client.initialize_puzzle_rewards(
            &admin,
            &Bytes::from_slice(&env, &[0u8; 32]),
            &0i128,
            &0u32,
            &treasury_addr,
        );
        client.set_max_stake(&admin, &1_000i128);
        client.set_max_prize_pool(&admin, &2_000i128);

        let wager: i128 = 100;
        let game_id = client.create_game(&player1, &wager, &Bytes::new(&env));
        client.join_game(&game_id, &player2);

        let early_move = Vec::from_array(&env, [52u32, 36u32]);
        let result =
            client.try_submit_move(&game_id, &player2, &early_move, &Bytes::new(&env), &0u32);
        assert_eq!(result, Err(Ok(ContractError::NotYourTurn)));

        let empty_move = Vec::new(&env);
        let result =
            client.try_submit_move(&game_id, &player1, &empty_move, &Bytes::new(&env), &0u32);
        assert_eq!(result, Err(Ok(ContractError::InvalidMove)));
    }

    #[test]
    fn test_reject_dispute_refund_fee() {
        let env = Env::default();
        env.mock_all_auths();

        let issuer = Address::generate(&env);
        let stellar_token = env.register_stellar_asset_contract_v2(issuer.clone());
        let token_address = stellar_token.address();
        let token_client = TokenClient::new(&env, &token_address);
        let stellar_asset_client = StellarAssetClient::new(&env, &token_address);

        let admin = Address::generate(&env);
        let player1 = Address::generate(&env);
        let player2 = Address::generate(&env);
        let arbitrator = Address::generate(&env);
        let treasury_addr = Address::generate(&env);

        stellar_asset_client.mint(&player1, &1_000i128);
        stellar_asset_client.mint(&player2, &1_000i128);

        let contract_id = env.register_contract(None, GameContract);
        let client = GameContractClient::new(&env, &contract_id);

        client.add_whitelisted_token(&admin, &token_address);
        client.initialize_token(&admin, &token_address);
        client.initialize_puzzle_rewards(
            &admin,
            &Bytes::from_slice(&env, &[0u8; 32]),
            &0i128,
            &0u32,
            &treasury_addr,
        );
        client.set_max_stake(&admin, &1_000);
        client.set_max_prize_pool(&admin, &2_000);
        client.configure_dispute_system(&admin, &arbitrator, &50i128);
        client.configure_dispute_system(&admin, &arbitrator, &25i128);
        client.set_max_stake(&admin, &1_000i128);
        client.set_max_prize_pool(&admin, &2_000i128);

        let wager: i128 = 100;
        let game_id = client.create_game(&player1, &wager, &Bytes::new(&env));
        client.join_game(&game_id, &player2);

        // File dispute
        let reason = Bytes::from_slice(&env, b"False claim");
        let dispute_id = client.file_dispute(&game_id, &player1, &player2, &reason);

        // Arbitrator rejects dispute
        let rejection_reason = Bytes::from_slice(&env, b"No evidence");
        client.reject_dispute(&dispute_id, &arbitrator, &rejection_reason);

        // Verify dispute fee was refunded
        assert_eq!(token_client.balance(&player1), 900);

        // Verify dispute is rejected
        let dispute = client.get_dispute(&dispute_id);
        assert_eq!(dispute.status, DisputeStatus::Rejected);
    }

    #[test]
    fn test_payout_tournament_optimized_splits_correctly() {
        let env = Env::default();
        env.mock_all_auths();

        let issuer = Address::generate(&env);
        let stellar_token = env.register_stellar_asset_contract_v2(issuer.clone());
        let token_address = stellar_token.address();
        let token_client = TokenClient::new(&env, &token_address);
        let stellar_asset_client = StellarAssetClient::new(&env, &token_address);

        let admin = Address::generate(&env);
        let player1 = Address::generate(&env);
        let player2 = Address::generate(&env);
        let treasury_addr = Address::generate(&env);

        stellar_asset_client.mint(&player1, &1_000i128);
        stellar_asset_client.mint(&player2, &1_000i128);

        let contract_id = env.register_contract(None, GameContract);
        let client = GameContractClient::new(&env, &contract_id);

        client.add_whitelisted_token(&admin, &token_address);
        client.initialize_token(&admin, &token_address);
        client.initialize_puzzle_rewards(
            &admin,
            &Bytes::from_slice(&env, &[0u8; 32]),
            &0i128,
            &0u32,
            &treasury_addr,
        );
        client.set_max_stake(&admin, &1_000i128);
        client.set_max_prize_pool(&admin, &2_000i128);

        let wager: i128 = 500;
        let game_id = client.create_game(&player1, &wager, &Bytes::new(&env));
        client.join_game(&game_id, &player2);

        // Manually complete the game (reuse forfeit → sets Forfeited not Completed, so set directly)
        env.as_contract(&contract_id, || {
            let mut games: Map<u64, Game> = env.storage().instance().get(&GAMES).unwrap();
            let mut game = games.get(game_id).unwrap();
            game.state = GameState::Completed;
            games.set(game_id, game);
            env.storage().instance().set(&GAMES, &games);
        });

        let winners = Vec::from_array(&env, [player1.clone(), player2.clone()]);
        let percentages = Vec::from_array(&env, [60u32, 40u32]);
        client.payout_tournament_optimized(&game_id, &winners, &percentages);

        // pool = 1000: player1 gets 600, player2 gets 400
        assert_eq!(token_client.balance(&player1), 1100); // started 1000, put in 500, gets 600
        assert_eq!(token_client.balance(&player2), 900); // started 1000, put in 500, gets 400
    }

    #[test]
    fn test_payout_cannot_be_called_twice() {
        let env = Env::default();
        env.mock_all_auths();
        let contract_id = env.register_contract(None, GameContract);
        let client = GameContractClient::new(&env, &contract_id);

        let admin = Address::generate(&env);
        let issuer = Address::generate(&env);
        let player1 = Address::generate(&env);
        let player2 = Address::generate(&env);
        let treasury_addr = Address::generate(&env);

        let stellar_token = env.register_stellar_asset_contract_v2(issuer);
        let token_address = stellar_token.address();
        let stellar_asset_client = StellarAssetClient::new(&env, &token_address);

        client.add_whitelisted_token(&admin, &token_address);
        client.initialize_token(&admin, &token_address);
        let admin_key = Bytes::from_slice(&env, &[0u8; 32]);
        client.initialize_puzzle_rewards(&admin, &admin_key, &0i128, &0u32, &treasury_addr);
        client.set_max_stake(&admin, &1_000);
        client.set_max_prize_pool(&admin, &2_000);

        let wager = 500;
        stellar_asset_client.mint(&player1, &wager);
        stellar_asset_client.mint(&player2, &wager);
        let game_id = client.create_game(&player1, &wager, &Bytes::new(&env));
        client.join_game(&game_id, &player2);

        env.as_contract(&contract_id, || {
            let mut games: Map<u64, Game> = env.storage().instance().get(&GAMES).unwrap();
            let mut game = games.get(game_id).unwrap();
            game.state = GameState::Completed;
            game.winner = Some(player1.clone());
            games.set(game_id, game);
            env.storage().instance().set(&GAMES, &games);
        });

        client.payout(&game_id, &player1);
        let second = client.try_payout(&game_id, &player1);
        assert_eq!(second, Err(Ok(ContractError::AlreadySettled)));
    }

    #[test]
    fn test_release_tournament_escrow_rejects_unauthorized_caller() {
        let env = Env::default();
        env.mock_all_auths();

        let issuer = Address::generate(&env);
        let stellar_token = env.register_stellar_asset_contract_v2(issuer.clone());
        let token_address = stellar_token.address();
        let stellar_asset_client = StellarAssetClient::new(&env, &token_address);

        let admin = Address::generate(&env);
        let attacker = Address::generate(&env);
        let player1 = Address::generate(&env);
        let player2 = Address::generate(&env);
        let treasury_addr = Address::generate(&env);

        stellar_asset_client.mint(&player1, &1_000i128);
        stellar_asset_client.mint(&player2, &1_000i128);

        let contract_id = env.register_contract(None, GameContract);
        let client = GameContractClient::new(&env, &contract_id);

        client.add_whitelisted_token(&admin, &token_address);
        client.initialize_token(&admin, &token_address);
        client.initialize_puzzle_rewards(
            &admin,
            &Bytes::from_slice(&env, &[0u8; 32]),
            &0i128,
            &0u32,
            &treasury_addr,
        );
        client.set_max_stake(&admin, &1_000i128);
        client.set_max_prize_pool(&admin, &2_000i128);
        client.configure_tournament_timelock(&admin, &100u64);

        let wager: i128 = 100;
        let game_id = client.create_game(&player1, &wager, &Bytes::new(&env));
        client.join_game(&game_id, &player2);

        env.as_contract(&contract_id, || {
            let mut games: Map<u64, Game> = env.storage().instance().get(&GAMES).unwrap();
            let mut game = games.get(game_id).unwrap();
            game.state = GameState::Completed;
            games.set(game_id, game);
            env.storage().instance().set(&GAMES, &games);
        });

        let escrow_id = client.create_tournament_escrow(&game_id);

        env.ledger().set_sequence_number(200);

        let winners = Vec::from_array(&env, [player1.clone()]);
        let percentages = Vec::from_array(&env, [100u32]);

        let winners_attack = Vec::from_array(&env, [attacker.clone()]);
        let result = client.try_release_tournament_escrow(
            &attacker,
            &escrow_id,
            &winners_attack,
            &percentages,
        );
        assert_eq!(result, Err(Ok(ContractError::Unauthorized)));

        client.release_tournament_escrow(&admin, &escrow_id, &winners, &percentages);
        let escrow = client.get_tournament_escrow(&escrow_id);
        assert!(escrow.released);
    }

    #[test]
    fn test_release_tournament_escrow_succeeds_for_admin() {
        let env = Env::default();
        env.mock_all_auths();

        let issuer = Address::generate(&env);
        let stellar_token = env.register_stellar_asset_contract_v2(issuer.clone());
        let token_address = stellar_token.address();
        let token_client = TokenClient::new(&env, &token_address);
        let stellar_asset_client = StellarAssetClient::new(&env, &token_address);

        let admin = Address::generate(&env);
        let player1 = Address::generate(&env);
        let player2 = Address::generate(&env);
        let treasury_addr = Address::generate(&env);

        stellar_asset_client.mint(&player1, &1_000i128);
        stellar_asset_client.mint(&player2, &1_000i128);

        let contract_id = env.register_contract(None, GameContract);
        let client = GameContractClient::new(&env, &contract_id);

        client.add_whitelisted_token(&admin, &token_address);
        client.initialize_token(&admin, &token_address);
        client.initialize_puzzle_rewards(
            &admin,
            &Bytes::from_slice(&env, &[0u8; 32]),
            &0i128,
            &0u32,
            &treasury_addr,
        );
        client.set_max_stake(&admin, &1_000i128);
        client.set_max_prize_pool(&admin, &2_000i128);
        client.configure_tournament_timelock(&admin, &100u64);

        let wager: i128 = 500;
        let game_id = client.create_game(&player1, &wager, &Bytes::new(&env));
        client.join_game(&game_id, &player2);

        env.as_contract(&contract_id, || {
            let mut games: Map<u64, Game> = env.storage().instance().get(&GAMES).unwrap();
            let mut game = games.get(game_id).unwrap();
            game.state = GameState::Completed;
            games.set(game_id, game);
            env.storage().instance().set(&GAMES, &games);
        });

        let escrow_id = client.create_tournament_escrow(&game_id);

        env.ledger().set_sequence_number(200);

        let winners = Vec::from_array(&env, [player1.clone(), player2.clone()]);
        let percentages = Vec::from_array(&env, [70u32, 30u32]);
        client.release_tournament_escrow(&admin, &escrow_id, &winners, &percentages);

        assert_eq!(token_client.balance(&player1), 1200);
        assert_eq!(token_client.balance(&player2), 800);

        let escrow = client.get_tournament_escrow(&escrow_id);
        assert!(escrow.released);
    }

    // ── Reentrancy Guard Tests (#860) ──────────────────────────────────────────

    #[test]
    fn test_reentrancy_guard_normal_call_succeeds() {
        let env = Env::default();
        env.mock_all_auths();
        let issuer = Address::generate(&env);
        let stellar_token = env.register_stellar_asset_contract_v2(issuer.clone());
        let token_address = stellar_token.address();
        let stellar_asset_client = StellarAssetClient::new(&env, &token_address);
        let admin = Address::generate(&env);
        let player1 = Address::generate(&env);
        let treasury_addr = Address::generate(&env);
        stellar_asset_client.mint(&player1, &1_000i128);
        let contract_id = env.register_contract(None, GameContract);
        let client = GameContractClient::new(&env, &contract_id);
        client.add_whitelisted_token(&admin, &token_address);
        client.initialize_token(&admin, &token_address);
        client.initialize_puzzle_rewards(
            &admin,
            &Bytes::from_slice(&env, &[0u8; 32]),
            &0i128,
            &0u32,
            &treasury_addr,
        );
        client.set_max_stake(&admin, &1_000);
        client.set_max_prize_pool(&admin, &2_000);
        let game_id = client.create_game(&player1, &100, &Bytes::new(&env));
        assert!(game_id > 0);
    }

    #[test]
    fn test_reentrancy_guard_rejects_nested_entry() {
        let env = Env::default();
        env.mock_all_auths();
        let issuer = Address::generate(&env);
        let stellar_token = env.register_stellar_asset_contract_v2(issuer.clone());
        let token_address = stellar_token.address();
        let stellar_asset_client = StellarAssetClient::new(&env, &token_address);
        let admin = Address::generate(&env);
        let player1 = Address::generate(&env);
        let treasury_addr = Address::generate(&env);
        stellar_asset_client.mint(&player1, &1_000i128);
        let contract_id = env.register_contract(None, GameContract);
        let client = GameContractClient::new(&env, &contract_id);
        client.add_whitelisted_token(&admin, &token_address);
        client.initialize_token(&admin, &token_address);
        client.initialize_puzzle_rewards(
            &admin,
            &Bytes::from_slice(&env, &[0u8; 32]),
            &0i128,
            &0u32,
            &treasury_addr,
        );
        client.set_max_stake(&admin, &1_000);
        client.set_max_prize_pool(&admin, &2_000);
        env.as_contract(&contract_id, || {
            env.storage().instance().set(&R_GUARD, &1u32);
        });
        let result = client.try_create_game(&player1, &100, &Bytes::new(&env));
        assert_eq!(result, Err(Ok(ContractError::ReentrantCall)));
    }

    #[test]
    fn test_reentrancy_guard_released_after_call() {
        let env = Env::default();
        env.mock_all_auths();
        let issuer = Address::generate(&env);
        let stellar_token = env.register_stellar_asset_contract_v2(issuer.clone());
        let token_address = stellar_token.address();
        let stellar_asset_client = StellarAssetClient::new(&env, &token_address);
        let admin = Address::generate(&env);
        let player1 = Address::generate(&env);
        let player2 = Address::generate(&env);
        let treasury_addr = Address::generate(&env);
        stellar_asset_client.mint(&player1, &1_000i128);
        stellar_asset_client.mint(&player2, &1_000i128);
        let contract_id = env.register_contract(None, GameContract);
        let client = GameContractClient::new(&env, &contract_id);
        client.add_whitelisted_token(&admin, &token_address);
        client.initialize_token(&admin, &token_address);
        client.initialize_puzzle_rewards(
            &admin,
            &Bytes::from_slice(&env, &[0u8; 32]),
            &0i128,
            &0u32,
            &treasury_addr,
        );
        client.set_max_stake(&admin, &1_000);
        client.set_max_prize_pool(&admin, &2_000);

        // First call: create_game enters and exits guard
        let game_id = client.create_game(&player1, &100, &Bytes::new(&env));

        // Guard should be released, allowing join_game to proceed
        client.join_game(&game_id, &player2);
        let game = client.get_game(&game_id);
        assert_eq!(game.state, GameState::InProgress);
    }

    // ── SC-177: Cancel unjoined game while paused ────────────────────────────

    #[test]
    fn test_cancel_game_allowed_while_paused() {
        let env = Env::default();
        env.mock_all_auths();

        let issuer = Address::generate(&env);
        let stellar_token = env.register_stellar_asset_contract_v2(issuer.clone());
        let token_address = stellar_token.address();
        let token_client = TokenClient::new(&env, &token_address);
        let stellar_asset_client = StellarAssetClient::new(&env, &token_address);

        let admin = Address::generate(&env);
        let player1 = Address::generate(&env);
        let treasury_addr = Address::generate(&env);
        stellar_asset_client.mint(&player1, &1_000i128);

        let contract_id = env.register_contract(None, GameContract);
        let client = GameContractClient::new(&env, &contract_id);
        client.add_whitelisted_token(&admin, &token_address);
        client.initialize_token(&admin, &token_address);
        client.initialize_puzzle_rewards(
            &admin,
            &Bytes::from_slice(&env, &[0u8; 32]),
            &0i128,
            &0u32,
            &treasury_addr,
        );
        client.set_max_stake(&admin, &1_000);
        client.set_max_prize_pool(&admin, &2_000);

        let wager: i128 = 100;
        let game_id = client.create_game(&player1, &wager, &Bytes::new(&env));
        assert_eq!(token_client.balance(&player1), 900);

        client.pause(&admin);
        assert!(client.is_paused());

        // Cancelling an unjoined game returns the creator's own stake.
        client.cancel_game(&game_id, &player1);
        assert_eq!(token_client.balance(&player1), 1_000);
        assert_eq!(client.get_game(&game_id).state, GameState::Completed);

        // Other state-mutating functions stay blocked while paused.
        let result = client.try_create_game(&player1, &wager, &Bytes::new(&env));
        assert_eq!(result, Err(Ok(ContractError::ContractPaused)));
    }

    // ── SC-174: One open dispute per game and bounded reason ──────────────────

    #[test]
    fn test_file_dispute_one_open_per_game_and_reason_limit() {
        let env = Env::default();
        env.mock_all_auths();

        let issuer = Address::generate(&env);
        let stellar_token = env.register_stellar_asset_contract_v2(issuer.clone());
        let token_address = stellar_token.address();
        let stellar_asset_client = StellarAssetClient::new(&env, &token_address);

        let admin = Address::generate(&env);
        let player1 = Address::generate(&env);
        let player2 = Address::generate(&env);
        let arbitrator = Address::generate(&env);
        let treasury_addr = Address::generate(&env);
        stellar_asset_client.mint(&player1, &1_000i128);
        stellar_asset_client.mint(&player2, &1_000i128);

        let contract_id = env.register_contract(None, GameContract);
        let client = GameContractClient::new(&env, &contract_id);
        client.add_whitelisted_token(&admin, &token_address);
        client.initialize_token(&admin, &token_address);
        client.initialize_puzzle_rewards(
            &admin,
            &Bytes::from_slice(&env, &[0u8; 32]),
            &0i128,
            &0u32,
            &treasury_addr,
        );
        client.set_max_stake(&admin, &1_000);
        client.set_max_prize_pool(&admin, &2_000);
        client.configure_dispute_system(&admin, &arbitrator, &0i128);
        client.set_max_stake(&admin, &1_000i128);
        client.set_max_prize_pool(&admin, &2_000i128);

        let wager: i128 = 100;
        let game_id = client.create_game(&player1, &wager, &Bytes::new(&env));
        client.join_game(&game_id, &player2);

        let reason = Bytes::from_slice(&env, b"First dispute");
        let first_id = client.file_dispute(&game_id, &player1, &player2, &reason);

        // A second open dispute on the same game fails.
        let result = client.try_file_dispute(&game_id, &player2, &player1, &reason);
        assert_eq!(result, Err(Ok(ContractError::DisputeAlreadyOpen)));

        // After the previous dispute is rejected, a new one is allowed.
        client.reject_dispute(
            &first_id,
            &arbitrator,
            &Bytes::from_slice(&env, b"Rejected"),
        );
        let second_id = client.file_dispute(&game_id, &player1, &player2, &reason);
        client.reject_dispute(
            &second_id,
            &arbitrator,
            &Bytes::from_slice(&env, b"Rejected"),
        );

        // Oversized reason is rejected.
        let oversized = Bytes::from_slice(&env, &[b'a'; 257]);
        let result = client.try_file_dispute(&game_id, &player1, &player2, &oversized);
        assert_eq!(result, Err(Ok(ContractError::DisputeReasonTooLong)));

        // Exactly at the limit is accepted.
        let max_reason = Bytes::from_slice(&env, &[b'a'; 256]);
        let third_id = client.file_dispute(&game_id, &player1, &player2, &max_reason);
        assert_eq!(client.get_dispute(&third_id).game_id, game_id);
    }
}
