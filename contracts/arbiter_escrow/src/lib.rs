//! SC-45: Multi-Sig Arbiter Escrow for high-stakes chess match disputes.
//!
//! Two players stake an equal amount of a token into escrow. If the result of
//! the match is agreed, the admin can settle it immediately and the winner
//! takes the whole pot. If a player raises a cheating allegation,
//! [`ArbiterEscrowContract::dispute_match`] freezes the payout and opens a
//! 48-hour arbitration window during which the three appointed Fair Play
//! Arbiters vote. A 2-of-3 majority releases the pot to the rightful winner
//! or refunds both players.
//!
//! If the arbiters fail to reach a 2-of-3 majority, the funds stay frozen and
//! a time-locked fallback becomes available 7 days after the dispute was
//! raised, returning each player's original stake.
#![no_std]

pub use common::two_step::PendingAdmin;
use common::two_step::{ACCEPTANCE_WINDOW_SECS, DEFAULT_ADMIN_TRANSFER_TIMELOCK_SECS};
use soroban_sdk::{
    contract, contracterror, contractimpl, contracttype, panic_with_error, symbol_short, token,
    Address, BytesN, Env, Symbol, Vec,
};

// =============================================================================
// CONSTANTS
// =============================================================================

/// Arbitration window opened by [`ArbiterEscrowContract::dispute_match`].
///
/// Once a match is disputed, the payout is frozen and the appointed Fair Play
/// Arbiters have this long to record their votes.
pub const ARBITRATION_WINDOW_SECS: u64 = 48 * 60 * 60; // 48 hours

/// Time-locked fallback deadline, measured from the moment the match was
/// disputed. If the arbiters have not produced a 2-of-3 majority by then the
/// escrow can be unwound and both players receive their original stake back.
pub const FALLBACK_TIMEOUT_SECS: u64 = 7 * 24 * 60 * 60; // 7 days

/// Votes required from the arbiter panel to settle a disputed match (2-of-3).
pub const QUORUM: u32 = 2;

/// Number of Fair Play Arbiters appointed per match.
pub const ARBITER_COUNT: u32 = 3;

/// Default window during which players may fund an escrow.
pub const FUNDING_DEADLINE_SECS: u64 = 24 * 60 * 60; // 24 hours

/// Window between an admin's proposed settlement and claimable payout.
pub const SETTLEMENT_CHALLENGE_SECS: u64 = 24 * 60 * 60; // 24 hours

/// Maximum number of dispute ids returned by `open_disputes_for`.
pub const MAX_OPEN_DISPUTES_PER_PAGE: u32 = 50;
const DISPUTE_INDEX_TTL_THRESHOLD: u32 = 100_000;
const DISPUTE_INDEX_TTL_EXTEND_TO: u32 = 500_000;

// =============================================================================
// ERRORS
// =============================================================================

/// Structured error codes for [`ArbiterEscrowContract`].
#[contracterror]
#[derive(Copy, Clone, Debug, Eq, PartialEq, PartialOrd, Ord)]
#[repr(u32)]
pub enum EscrowError {
    /// Contract has already been initialized
    AlreadyInitialized = 1,
    /// Contract has not been initialized yet
    NotInitialized = 2,
    /// Caller is not the contract admin
    NotAdmin = 3,
    /// An escrow for this match id already exists
    EscrowAlreadyExists = 4,
    /// No escrow exists for this match id
    EscrowNotFound = 5,
    /// Stake amount must be a positive integer
    InvalidAmount = 6,
    /// Winner / player address is not valid for this escrow
    InvalidPlayer = 7,
    /// The three arbiters must be distinct, non-player addresses
    InvalidArbiterPanel = 8,
    /// Operation is not valid for the escrow's current status
    InvalidStatus = 9,
    /// Caller is neither a player nor the admin
    NotParticipant = 10,
    /// This player has already funded their side of the escrow
    AlreadyFunded = 11,
    /// Caller is not one of the arbiters appointed for this match
    UnauthorizedArbiter = 12,
    /// This arbiter has already cast a vote for this match
    AlreadyVoted = 13,
    /// The 48-hour arbitration window has closed; no more votes are accepted
    ArbitrationWindowClosed = 14,
    /// The 2-of-3 arbiter threshold has not been reached yet
    ThresholdNotMet = 15,
    /// The 7-day fallback timelock has not elapsed yet
    FallbackNotElapsed = 16,
    /// A 2-of-3 majority exists, so the fallback cannot be used — resolve instead
    ResolutionAvailable = 17,
    /// Caller is not allowed to perform this operation
    Unauthorized = 18,
    /// Funding is closed because the funding deadline has passed
    FundingDeadlinePassed = 19,
    /// The funding deadline has not elapsed yet
    FundingDeadlineNotElapsed = 20,
    /// The settlement challenge window has not elapsed yet
    SettlementWindowOpen = 21,
    /// The settlement challenge window has elapsed
    SettlementWindowClosed = 22,
    /// The named arbiter is not on this match's panel
    ArbiterNotOnPanel = 23,
    /// The named arbiter has already voted and cannot be replaced
    ArbiterAlreadyVoted = 24,
    /// The new arbiter would duplicate an existing panel member
    DuplicateArbiter = 25,
    /// The new arbiter is one of the match players
    ArbiterIsPlayer = 26,
    /// No pending admin-transfer proposal exists
    NoPendingAdminTransfer = 27,
    /// The timelock on the admin transfer has not elapsed yet
    TimelockNotElapsed = 28,
    /// The admin-transfer acceptance window has expired
    AdminTransferExpired = 29,
}

// =============================================================================
// TYPES
// =============================================================================

/// Lifecycle status of a match escrow.
#[contracttype]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u32)]
pub enum EscrowStatus {
    /// Created; waiting for both players to deposit their stake
    AwaitingFunding = 1,
    /// Both stakes are locked and the match can be settled
    Funded = 2,
    /// A dispute is open: payout is frozen for arbitration
    Disputed = 3,
    /// Funds have been released or refunded; the escrow is closed
    Resolved = 4,
    /// Admin proposed a winner; funds await the challenge window
    PendingPayout = 5,
    /// Funding deadline passed before both players deposited; deposits returned
    Cancelled = 6,
}

/// The three ways an arbiter can vote on a disputed match.
#[contracttype]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum VoteChoice {
    /// Release the pot to player A
    PlayerA,
    /// Release the pot to player B
    PlayerB,
    /// Refund each player their original stake
    Refund,
}

impl VoteChoice {
    /// Stable numeric code published in events (PlayerA = 1, PlayerB = 2, Refund = 3).
    pub fn code(self) -> u32 {
        match self {
            VoteChoice::PlayerA => 1,
            VoteChoice::PlayerB => 2,
            VoteChoice::Refund => 3,
        }
    }
}

/// Resolution of a match escrow. Stored instead of `Option<VoteChoice>`,
/// which soroban-sdk can't convert as a `#[contracttype]` struct field.
#[contracttype]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Outcome {
    Undecided,
    Decided(VoteChoice),
}

/// Proposed winner recorded while a settlement is pending payout.
/// Stored as an enum because `Option<Address>` is not supported as a
/// `#[contracttype]` struct field.
#[contracttype]
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum PendingWinner {
    None,
    Winner(Address),
}

/// Full state of a single match escrow.
#[contracttype]
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MatchEscrow {
    pub match_id: u64,
    pub token: Address,
    pub player_a: Address,
    pub player_b: Address,
    /// Amount each player must deposit
    pub stake: i128,
    /// Total amount currently locked (2 * stake once fully funded)
    pub pot: i128,
    pub funded_a: bool,
    pub funded_b: bool,
    /// Timestamp after which an under-funded escrow may be cancelled
    pub funding_deadline: u64,
    pub arbiter_1: Address,
    pub arbiter_2: Address,
    pub arbiter_3: Address,
    pub status: EscrowStatus,
    /// Winner proposed by `settle_match`, awaiting `release_payout`
    pub pending_winner: PendingWinner,
    /// Timestamp at which the proposed winner may claim the pot
    pub claimable_at: u64,
    /// Ledger timestamp at which the dispute was raised (0 if never disputed)
    pub dispute_started_at: u64,
    /// End of the 48-hour arbitration window (0 if never disputed)
    pub arbitration_deadline: u64,
    /// Deadline of the 7-day time-locked fallback (0 if never disputed)
    pub fallback_deadline: u64,
    /// SHA-256 hash of the off-chain evidence bundle (zero if never disputed)
    pub evidence_hash: BytesN<32>,
    pub votes_for_a: u32,
    pub votes_for_b: u32,
    pub votes_for_refund: u32,
    /// Winning outcome once resolved
    pub outcome: Outcome,
    pub resolved_at: u64,
}

impl MatchEscrow {
    /// Winning outcome once resolved.
    pub fn winning_choice(&self) -> Option<VoteChoice> {
        match self.outcome {
            Outcome::Undecided => None,
            Outcome::Decided(choice) => Some(choice),
        }
    }
}

/// Storage keys for the contract.
#[contracttype]
pub enum DataKey {
    Admin,
    /// Timelocked admin-transfer proposal (SC-183).
    PendingAdmin,
    Escrow(u64),
    /// Recorded vote for a given match and arbiter (presence blocks double votes)
    ArbiterVote(u64, Address),
    /// Admin-configured default funding window in seconds
    FundingWindow,
    /// Open disputes still awaiting this arbiter's vote
    ArbiterDisputes(Address),
}

// =============================================================================
// CONTRACT
// =============================================================================

#[contract]
pub struct ArbiterEscrowContract;

#[contractimpl]
impl ArbiterEscrowContract {
    // =========================================================================
    // ADMIN
    // =========================================================================

    /// Initialize the contract with the escrow admin (the KnightVerse
    /// settlement authority that appoints Fair Play Arbiters per match).
    pub fn initialize(env: Env, admin: Address) {
        if env.storage().instance().has(&DataKey::Admin) {
            panic_with_error!(&env, EscrowError::AlreadyInitialized);
        }
        env.storage().instance().set(&DataKey::Admin, &admin);
        env.events().publish((symbol_short!("init"),), admin);
    }

    /// Propose an admin transfer. Overwrites any prior proposal.
    ///
    /// The new admin is **not** active until they call [`accept_admin_transfer`]
    /// after the 48-hour timelock, so a typo or a wrong address can be
    /// corrected by calling [`cancel_admin_transfer`] before acceptance.
    pub fn propose_admin_transfer(env: Env, current_admin: Address, new_admin: Address) {
        current_admin.require_auth();
        Self::check_admin(&env, &current_admin);
        let effective_at = env
            .ledger()
            .timestamp()
            .saturating_add(DEFAULT_ADMIN_TRANSFER_TIMELOCK_SECS);
        let expires_at = effective_at.saturating_add(ACCEPTANCE_WINDOW_SECS);
        env.storage().instance().set(
            &DataKey::PendingAdmin,
            &PendingAdmin {
                candidate: new_admin.clone(),
                effective_at,
                expires_at,
            },
        );
        env.events().publish(
            (symbol_short!("adm_prop"),),
            (new_admin, effective_at),
        );
    }

    /// Accept a pending admin transfer. Only the named candidate may call this,
    /// and only after the 48-hour timelock recorded in the proposal.
    pub fn accept_admin_transfer(env: Env, candidate: Address) -> Result<(), EscrowError> {
        candidate.require_auth();
        let proposal = env
            .storage()
            .instance()
            .get::<_, PendingAdmin>(&DataKey::PendingAdmin)
            .ok_or(EscrowError::NoPendingAdminTransfer)?;

        if proposal.candidate != candidate {
            panic_with_error!(&env, EscrowError::NotAdmin);
        }

        let now = env.ledger().timestamp();
        if now < proposal.effective_at {
            return Err(EscrowError::TimelockNotElapsed);
        }
        if now >= proposal.expires_at {
            env.storage().instance().remove(&DataKey::PendingAdmin);
            return Err(EscrowError::AdminTransferExpired);
        }

        env.storage().instance().set(&DataKey::Admin, &candidate);
        env.storage().instance().remove(&DataKey::PendingAdmin);
        env.events()
            .publish((symbol_short!("adm_xfer"),), candidate);
        Ok(())
    }

    /// Cancel a pending admin transfer. Only the current admin may cancel.
    pub fn cancel_admin_transfer(env: Env, current_admin: Address) -> Result<(), EscrowError> {
        current_admin.require_auth();
        Self::check_admin(&env, &current_admin);
        if !env.storage().instance().has(&DataKey::PendingAdmin) {
            return Err(EscrowError::NoPendingAdminTransfer);
        }
        env.storage().instance().remove(&DataKey::PendingAdmin);
        env.events()
            .publish((symbol_short!("adm_cncl"),), current_admin);
        Ok(())
    }

    /// Return the pending admin-transfer proposal, if any.
    pub fn get_pending_admin_transfer(env: Env) -> Option<PendingAdmin> {
        env.storage().instance().get(&DataKey::PendingAdmin)
    }

    /// Get the contract admin.
    pub fn get_admin(env: Env) -> Address {
        Self::admin(&env)
    }

    /// Configure the default funding window used by newly created escrows.
    pub fn set_funding_window(env: Env, admin: Address, funding_window_secs: u64) {
        admin.require_auth();
        Self::check_admin(&env, &admin);
        if funding_window_secs == 0 {
            panic_with_error!(&env, EscrowError::InvalidAmount);
        }
        env.storage()
            .instance()
            .set(&DataKey::FundingWindow, &funding_window_secs);
        env.events()
            .publish((symbol_short!("fund_cfg"),), (admin, funding_window_secs));
    }

    /// Default funding window used for new escrows, in seconds.
    pub fn funding_window(env: Env) -> u64 {
        env.storage()
            .instance()
            .get(&DataKey::FundingWindow)
            .unwrap_or(FUNDING_DEADLINE_SECS)
    }

    /// Window between a proposed settlement and its claimable payout.
    pub fn settlement_challenge_window(_env: Env) -> u64 {
        SETTLEMENT_CHALLENGE_SECS
    }

    // =========================================================================
    // ESCROW SETUP & FUNDING
    // =========================================================================

    /// Create a match escrow and appoint its three Fair Play Arbiters.
    ///
    /// Only the admin can open an escrow. The panel must consist of three
    /// distinct addresses that are not the two players.
    #[allow(clippy::too_many_arguments)]
    pub fn create_escrow(
        env: Env,
        admin: Address,
        match_id: u64,
        token: Address,
        player_a: Address,
        player_b: Address,
        stake: i128,
        arbiter_1: Address,
        arbiter_2: Address,
        arbiter_3: Address,
    ) {
        admin.require_auth();
        Self::check_admin(&env, &admin);

        if env.storage().instance().has(&DataKey::Escrow(match_id)) {
            panic_with_error!(&env, EscrowError::EscrowAlreadyExists);
        }
        if stake <= 0 {
            panic_with_error!(&env, EscrowError::InvalidAmount);
        }
        if player_a == player_b {
            panic_with_error!(&env, EscrowError::InvalidPlayer);
        }
        if arbiter_1 == arbiter_2 || arbiter_1 == arbiter_3 || arbiter_2 == arbiter_3 {
            panic_with_error!(&env, EscrowError::InvalidArbiterPanel);
        }
        if arbiter_1 == player_a
            || arbiter_1 == player_b
            || arbiter_2 == player_a
            || arbiter_2 == player_b
            || arbiter_3 == player_a
            || arbiter_3 == player_b
        {
            panic_with_error!(&env, EscrowError::InvalidArbiterPanel);
        }

        let funding_deadline = env
            .ledger()
            .timestamp()
            .saturating_add(Self::funding_window(env.clone()));

        let escrow = MatchEscrow {
            match_id,
            token: token.clone(),
            player_a: player_a.clone(),
            player_b: player_b.clone(),
            stake,
            pot: 0,
            funded_a: false,
            funded_b: false,
            funding_deadline,
            arbiter_1: arbiter_1.clone(),
            arbiter_2: arbiter_2.clone(),
            arbiter_3: arbiter_3.clone(),
            status: EscrowStatus::AwaitingFunding,
            pending_winner: PendingWinner::None,
            claimable_at: 0,
            dispute_started_at: 0,
            arbitration_deadline: 0,
            fallback_deadline: 0,
            evidence_hash: BytesN::from_array(&env, &[0u8; 32]),
            votes_for_a: 0,
            votes_for_b: 0,
            votes_for_refund: 0,
            outcome: Outcome::Undecided,
            resolved_at: 0,
        };
        env.storage()
            .instance()
            .set(&DataKey::Escrow(match_id), &escrow);

        env.events().publish(
            (symbol_short!("created"), match_id),
            (player_a, player_b, stake, token),
        );
        env.events().publish(
            (symbol_short!("arbiters"), match_id),
            (arbiter_1, arbiter_2, arbiter_3),
        );
    }

    /// Deposit a player's stake into the escrow.
    ///
    /// Each player must call this once. When both stakes are locked the escrow
    /// becomes `Funded` and a `ready` event is emitted.
    pub fn fund_escrow(env: Env, match_id: u64, player: Address) {
        let mut escrow = Self::read_escrow(&env, match_id);
        if escrow.status != EscrowStatus::AwaitingFunding {
            panic_with_error!(&env, EscrowError::InvalidStatus);
        }

        let is_a = player == escrow.player_a;
        let is_b = player == escrow.player_b;
        if !is_a && !is_b {
            panic_with_error!(&env, EscrowError::NotParticipant);
        }
        if (is_a && escrow.funded_a) || (is_b && escrow.funded_b) {
            panic_with_error!(&env, EscrowError::AlreadyFunded);
        }
        if env.ledger().timestamp() >= escrow.funding_deadline {
            panic_with_error!(&env, EscrowError::FundingDeadlinePassed);
        }

        player.require_auth();

        let token_client = token::Client::new(&env, &escrow.token);
        token_client.transfer(&player, &env.current_contract_address(), &escrow.stake);

        if is_a {
            escrow.funded_a = true;
        } else {
            escrow.funded_b = true;
        }
        escrow.pot += escrow.stake;

        let both_funded = escrow.funded_a && escrow.funded_b;
        if both_funded {
            escrow.status = EscrowStatus::Funded;
        }
        env.storage()
            .instance()
            .set(&DataKey::Escrow(match_id), &escrow);

        env.events().publish(
            (symbol_short!("funded"), match_id, player),
            (escrow.stake, escrow.pot),
        );
        if both_funded {
            env.events()
                .publish((symbol_short!("ready"), match_id), escrow.pot);
        }
    }

    /// Cancel an escrow that was not fully funded before its deadline and
    /// return whatever each player deposited.
    pub fn cancel_unfunded(env: Env, match_id: u64, caller: Address) {
        caller.require_auth();

        let mut escrow = Self::read_escrow(&env, match_id);
        if escrow.status != EscrowStatus::AwaitingFunding {
            panic_with_error!(&env, EscrowError::InvalidStatus);
        }

        let is_admin = Self::admin(&env) == caller;
        if caller != escrow.player_a && caller != escrow.player_b && !is_admin {
            panic_with_error!(&env, EscrowError::NotParticipant);
        }

        let now = env.ledger().timestamp();
        if now < escrow.funding_deadline {
            panic_with_error!(&env, EscrowError::FundingDeadlineNotElapsed);
        }

        let refund_a = if escrow.funded_a { escrow.stake } else { 0 };
        let refund_b = if escrow.funded_b { escrow.stake } else { 0 };
        let token_client = token::Client::new(&env, &escrow.token);
        let contract = env.current_contract_address();
        if refund_a > 0 {
            token_client.transfer(&contract, &escrow.player_a, &refund_a);
        }
        if refund_b > 0 {
            token_client.transfer(&contract, &escrow.player_b, &refund_b);
        }

        escrow.status = EscrowStatus::Cancelled;
        escrow.pot = 0;
        escrow.funded_a = false;
        escrow.funded_b = false;
        env.storage()
            .instance()
            .set(&DataKey::Escrow(match_id), &escrow);

        env.events().publish(
            (symbol_short!("cancel"), match_id),
            (caller, refund_a, refund_b),
        );
    }

    // =========================================================================
    // UNDISPUTED SETTLEMENT (FROZEN ONCE DISPUTED)
    // =========================================================================

    /// Settle an undisputed match by attesting the winner.
    ///
    /// This is the normal fast path and is deliberately unavailable once a
    /// dispute has been raised — at that point only the arbiter panel may move
    /// the funds.
    pub fn settle_match(env: Env, match_id: u64, admin: Address, winner: Address) {
        admin.require_auth();
        Self::check_admin(&env, &admin);

        let mut escrow = Self::read_escrow(&env, match_id);
        if escrow.status != EscrowStatus::Funded {
            panic_with_error!(&env, EscrowError::InvalidStatus);
        }

        if winner != escrow.player_a && winner != escrow.player_b {
            panic_with_error!(&env, EscrowError::InvalidPlayer);
        }

        let now = env.ledger().timestamp();
        escrow.status = EscrowStatus::PendingPayout;
        escrow.pending_winner = PendingWinner::Winner(winner.clone());
        escrow.claimable_at = now.saturating_add(SETTLEMENT_CHALLENGE_SECS);
        env.storage()
            .instance()
            .set(&DataKey::Escrow(match_id), &escrow);

        env.events().publish(
            (symbol_short!("settle"), match_id),
            (winner, escrow.claimable_at),
        );
    }

    /// Release a settlement after its challenge window if it was not disputed.
    /// Permissionless by design: anyone may finalize an uncontested payout.
    pub fn release_payout(env: Env, match_id: u64) {
        let mut escrow = Self::read_escrow(&env, match_id);
        if escrow.status != EscrowStatus::PendingPayout {
            panic_with_error!(&env, EscrowError::InvalidStatus);
        }

        let now = env.ledger().timestamp();
        if now < escrow.claimable_at {
            panic_with_error!(&env, EscrowError::SettlementWindowOpen);
        }

        let winner = match escrow.pending_winner.clone() {
            PendingWinner::Winner(winner) => winner,
            PendingWinner::None => panic_with_error!(&env, EscrowError::InvalidStatus),
        };
        let choice = if winner == escrow.player_a {
            VoteChoice::PlayerA
        } else if winner == escrow.player_b {
            VoteChoice::PlayerB
        } else {
            panic_with_error!(&env, EscrowError::InvalidPlayer);
        };

        Self::release(&env, &escrow, choice);
        escrow.status = EscrowStatus::Resolved;
        escrow.outcome = Outcome::Decided(choice);
        escrow.resolved_at = now;
        escrow.pending_winner = PendingWinner::None;
        escrow.claimable_at = 0;
        env.storage()
            .instance()
            .set(&DataKey::Escrow(match_id), &escrow);

        env.events()
            .publish((symbol_short!("released"), match_id), winner);
    }

    /// Settle an undisputed match as a draw/refund, returning each stake.
    pub fn settle_refund(env: Env, match_id: u64, admin: Address) {
        admin.require_auth();
        Self::check_admin(&env, &admin);

        let mut escrow = Self::read_escrow(&env, match_id);
        if escrow.status != EscrowStatus::Funded {
            panic_with_error!(&env, EscrowError::InvalidStatus);
        }

        Self::release(&env, &escrow, VoteChoice::Refund);
        escrow.status = EscrowStatus::Resolved;
        escrow.outcome = Outcome::Decided(VoteChoice::Refund);
        escrow.resolved_at = env.ledger().timestamp();
        env.storage()
            .instance()
            .set(&DataKey::Escrow(match_id), &escrow);

        env.events().publish(
            (symbol_short!("refund"), match_id),
            (escrow.player_a, escrow.player_b, escrow.stake),
        );
    }

    // =========================================================================
    // DISPUTE & ARBITRATION
    // =========================================================================

    /// Raise a cheating dispute and freeze the payout.
    ///
    /// Callable by either player or the admin. Opens the 48-hour arbitration
    /// window and arms the 7-day time-locked fallback.
    pub fn dispute_match(env: Env, match_id: u64, caller: Address, evidence_hash: BytesN<32>) {
        caller.require_auth();

        let mut escrow = Self::read_escrow(&env, match_id);
        let from_pending_payout = escrow.status == EscrowStatus::PendingPayout;
        if escrow.status != EscrowStatus::Funded && !from_pending_payout {
            panic_with_error!(&env, EscrowError::InvalidStatus);
        }

        let is_admin = Self::admin(&env) == caller;
        if caller != escrow.player_a && caller != escrow.player_b && !is_admin {
            panic_with_error!(&env, EscrowError::NotParticipant);
        }

        let now = env.ledger().timestamp();
        if from_pending_payout {
            if now >= escrow.claimable_at {
                panic_with_error!(&env, EscrowError::SettlementWindowClosed);
            }
            escrow.pending_winner = PendingWinner::None;
            escrow.claimable_at = 0;
        }
        escrow.status = EscrowStatus::Disputed;
        escrow.dispute_started_at = now;
        escrow.arbitration_deadline = now + ARBITRATION_WINDOW_SECS;
        escrow.fallback_deadline = now + FALLBACK_TIMEOUT_SECS;
        escrow.evidence_hash = evidence_hash.clone();
        env.storage()
            .instance()
            .set(&DataKey::Escrow(match_id), &escrow);
        Self::add_dispute_for_arbiter(&env, &escrow.arbiter_1, match_id);
        Self::add_dispute_for_arbiter(&env, &escrow.arbiter_2, match_id);
        Self::add_dispute_for_arbiter(&env, &escrow.arbiter_3, match_id);

        env.events().publish(
            (symbol_short!("dispute"), match_id),
            (
                caller,
                escrow.arbitration_deadline,
                escrow.fallback_deadline,
                evidence_hash,
            ),
        );
    }

    /// Replace an unresponsive arbiter while the dispute is still open.
    ///
    /// Admin-only. The outgoing arbiter must not have voted yet, and the
    /// arbitration deadline must not have passed. The deadline is never
    /// extended by this operation.
    pub fn replace_arbiter(env: Env, match_id: u64, admin: Address, old: Address, new: Address) {
        admin.require_auth();
        Self::check_admin(&env, &admin);

        let mut escrow = Self::read_escrow(&env, match_id);
        if escrow.status != EscrowStatus::Disputed {
            panic_with_error!(&env, EscrowError::InvalidStatus);
        }
        if env.ledger().timestamp() >= escrow.arbitration_deadline {
            panic_with_error!(&env, EscrowError::ArbitrationWindowClosed);
        }
        if !Self::is_arbiter(&escrow, &old) {
            panic_with_error!(&env, EscrowError::ArbiterNotOnPanel);
        }
        if env
            .storage()
            .instance()
            .has(&DataKey::ArbiterVote(match_id, old.clone()))
        {
            panic_with_error!(&env, EscrowError::ArbiterAlreadyVoted);
        }
        if new == escrow.arbiter_1 || new == escrow.arbiter_2 || new == escrow.arbiter_3 {
            panic_with_error!(&env, EscrowError::DuplicateArbiter);
        }
        if new == escrow.player_a || new == escrow.player_b {
            panic_with_error!(&env, EscrowError::ArbiterIsPlayer);
        }

        if old == escrow.arbiter_1 {
            escrow.arbiter_1 = new.clone();
        } else if old == escrow.arbiter_2 {
            escrow.arbiter_2 = new.clone();
        } else {
            escrow.arbiter_3 = new.clone();
        }
        Self::remove_dispute_for_arbiter(&env, &old, match_id);
        Self::add_dispute_for_arbiter(&env, &new, match_id);
        env.storage()
            .instance()
            .set(&DataKey::Escrow(match_id), &escrow);

        env.events().publish(
            (Symbol::new(&env, "arbiter_replaced"), match_id),
            (old, new),
        );
    }

    /// Cast a Fair Play Arbiter's vote on a disputed match.
    ///
    /// Each appointed arbiter may vote once, and only while the 48-hour
    /// arbitration window is open. The vote is a signed call
    /// ([`Address::require_auth`]) so a 2-of-3 majority is a 2-of-3
    /// multi-signature decision.
    pub fn vote(env: Env, match_id: u64, arbiter: Address, choice: VoteChoice) {
        arbiter.require_auth();

        let mut escrow = Self::read_escrow(&env, match_id);
        if escrow.status != EscrowStatus::Disputed {
            panic_with_error!(&env, EscrowError::InvalidStatus);
        }
        if !Self::is_arbiter(&escrow, &arbiter) {
            panic_with_error!(&env, EscrowError::UnauthorizedArbiter);
        }
        if env.ledger().timestamp() >= escrow.arbitration_deadline {
            panic_with_error!(&env, EscrowError::ArbitrationWindowClosed);
        }

        let vote_key = DataKey::ArbiterVote(match_id, arbiter.clone());
        if env.storage().instance().has(&vote_key) {
            panic_with_error!(&env, EscrowError::AlreadyVoted);
        }
        env.storage().instance().set(&vote_key, &choice);
        Self::remove_dispute_for_arbiter(&env, &arbiter, match_id);

        match choice {
            VoteChoice::PlayerA => escrow.votes_for_a += 1,
            VoteChoice::PlayerB => escrow.votes_for_b += 1,
            VoteChoice::Refund => escrow.votes_for_refund += 1,
        }
        env.storage()
            .instance()
            .set(&DataKey::Escrow(match_id), &escrow);
        Self::remove_dispute_from_all_arbiters(&env, &escrow);

        env.events().publish(
            (symbol_short!("vote"), match_id, arbiter),
            (
                choice.code(),
                escrow.votes_for_a,
                escrow.votes_for_b,
                escrow.votes_for_refund,
            ),
        );
    }

    /// Execute the arbiters' decision once a 2-of-3 majority exists.
    ///
    /// Callable by the admin, either player, or one of the arbiters. Reverts
    /// with [`EscrowError::ThresholdNotMet`] while fewer than two arbiters
    /// agree, which is what prevents an early release.
    pub fn resolve_dispute(env: Env, match_id: u64, caller: Address) {
        caller.require_auth();

        let mut escrow = Self::read_escrow(&env, match_id);
        if escrow.status != EscrowStatus::Disputed {
            panic_with_error!(&env, EscrowError::InvalidStatus);
        }

        let is_admin = Self::admin(&env) == caller;
        let allowed = is_admin
            || caller == escrow.player_a
            || caller == escrow.player_b
            || Self::is_arbiter(&escrow, &caller);
        if !allowed {
            panic_with_error!(&env, EscrowError::Unauthorized);
        }

        let choice = match Self::quorum_choice(&escrow) {
            Some(choice) => choice,
            None => panic_with_error!(&env, EscrowError::ThresholdNotMet),
        };

        Self::release(&env, &escrow, choice);
        escrow.status = EscrowStatus::Resolved;
        escrow.outcome = Outcome::Decided(choice);
        escrow.resolved_at = env.ledger().timestamp();
        env.storage()
            .instance()
            .set(&DataKey::Escrow(match_id), &escrow);
        Self::remove_dispute_from_all_arbiters(&env, &escrow);

        env.events().publish(
            (symbol_short!("resolved"), match_id),
            (choice.code(), caller),
        );
    }

    /// Time-locked fallback: if the arbiters failed to reach a 2-of-3 majority
    /// within 7 days of the dispute, refund each player their original stake.
    ///
    /// Permissionless by design — anyone can unwind a stalled arbitration as
    /// long as the timelock has elapsed and no majority exists.
    pub fn execute_fallback(env: Env, match_id: u64, caller: Address) {
        caller.require_auth();

        let mut escrow = Self::read_escrow(&env, match_id);
        if escrow.status != EscrowStatus::Disputed {
            panic_with_error!(&env, EscrowError::InvalidStatus);
        }

        let now = env.ledger().timestamp();
        if now < escrow.fallback_deadline {
            panic_with_error!(&env, EscrowError::FallbackNotElapsed);
        }
        if Self::quorum_choice(&escrow).is_some() {
            panic_with_error!(&env, EscrowError::ResolutionAvailable);
        }

        Self::release(&env, &escrow, VoteChoice::Refund);
        escrow.status = EscrowStatus::Resolved;
        escrow.outcome = Outcome::Decided(VoteChoice::Refund);
        escrow.resolved_at = now;
        env.storage()
            .instance()
            .set(&DataKey::Escrow(match_id), &escrow);

        env.events().publish(
            (symbol_short!("fallback"), match_id),
            (escrow.player_a, escrow.player_b, escrow.stake),
        );
    }

    // =========================================================================
    // VIEWS
    // =========================================================================

    /// Get the full escrow record for a match.
    pub fn get_escrow(env: Env, match_id: u64) -> Option<MatchEscrow> {
        env.storage().instance().get(&DataKey::Escrow(match_id))
    }

    /// Get the vote an arbiter recorded for a match, if any.
    pub fn get_vote(env: Env, match_id: u64, arbiter: Address) -> Option<VoteChoice> {
        env.storage()
            .instance()
            .get(&DataKey::ArbiterVote(match_id, arbiter))
    }

    /// Return a page of open disputes that still need `arbiter`'s vote.
    ///
    /// `start` is an offset into the arbiter's outstanding-dispute index.
    /// `limit` is capped at `MAX_OPEN_DISPUTES_PER_PAGE`.
    pub fn open_disputes_for(env: Env, arbiter: Address, start: u32, limit: u32) -> Vec<u64> {
        let ids = Self::dispute_ids_for_arbiter(&env, &arbiter);
        let end = start
            .saturating_add(limit.min(MAX_OPEN_DISPUTES_PER_PAGE))
            .min(ids.len());
        let mut open_ids = Vec::new(&env);

        for index in start.min(ids.len())..end {
            let match_id = ids.get_unchecked(index);
            let escrow: Option<MatchEscrow> = env
                .storage()
                .instance()
                .get(&DataKey::Escrow(match_id));
            if let Some(escrow) = escrow {
                if escrow.status == EscrowStatus::Disputed
                    && Self::is_arbiter(&escrow, &arbiter)
                    && !env
                        .storage()
                        .instance()
                        .has(&DataKey::ArbiterVote(match_id, arbiter.clone()))
                {
                    open_ids.push_back(match_id);
                }
            }
        }

        open_ids
    }

    /// The 48-hour arbitration window, in seconds.
    pub fn arbitration_window(_env: Env) -> u64 {
        ARBITRATION_WINDOW_SECS
    }

    /// The 7-day fallback timelock, in seconds.
    pub fn fallback_timeout(_env: Env) -> u64 {
        FALLBACK_TIMEOUT_SECS
    }

    /// Votes required to settle a dispute (2-of-3).
    pub fn quorum(_env: Env) -> u32 {
        QUORUM
    }

    /// Number of arbiters appointed per match.
    pub fn arbiter_count(_env: Env) -> u32 {
        ARBITER_COUNT
    }

    // =========================================================================
    // INTERNAL HELPERS
    // =========================================================================

    fn admin(env: &Env) -> Address {
        env.storage()
            .instance()
            .get(&DataKey::Admin)
            .unwrap_or_else(|| panic_with_error!(env, EscrowError::NotInitialized))
    }

    fn check_admin(env: &Env, caller: &Address) {
        let admin = Self::admin(env);
        if admin != *caller {
            panic_with_error!(env, EscrowError::NotAdmin);
        }
    }

    fn read_escrow(env: &Env, match_id: u64) -> MatchEscrow {
        env.storage()
            .instance()
            .get(&DataKey::Escrow(match_id))
            .unwrap_or_else(|| panic_with_error!(env, EscrowError::EscrowNotFound))
    }

    fn is_arbiter(escrow: &MatchEscrow, who: &Address) -> bool {
        who == &escrow.arbiter_1 || who == &escrow.arbiter_2 || who == &escrow.arbiter_3
    }

    fn dispute_ids_for_arbiter(env: &Env, arbiter: &Address) -> Vec<u64> {
        let key = DataKey::ArbiterDisputes(arbiter.clone());
        if !env.storage().persistent().has(&key) {
            return Vec::new(env);
        }
        env.storage().persistent().extend_ttl(
            &key,
            DISPUTE_INDEX_TTL_THRESHOLD,
            DISPUTE_INDEX_TTL_EXTEND_TO,
        );
        env.storage()
            .persistent()
            .get(&key)
            .unwrap_or_else(|| Vec::new(env))
    }

    fn store_dispute_ids_for_arbiter(env: &Env, arbiter: &Address, ids: &Vec<u64>) {
        let key = DataKey::ArbiterDisputes(arbiter.clone());
        if ids.is_empty() {
            env.storage().persistent().remove(&key);
            return;
        }
        env.storage().persistent().set(&key, ids);
        env.storage().persistent().extend_ttl(
            &key,
            DISPUTE_INDEX_TTL_THRESHOLD,
            DISPUTE_INDEX_TTL_EXTEND_TO,
        );
    }

    fn add_dispute_for_arbiter(env: &Env, arbiter: &Address, match_id: u64) {
        let mut ids = Self::dispute_ids_for_arbiter(env, arbiter);
        ids.push_back(match_id);
        Self::store_dispute_ids_for_arbiter(env, arbiter, &ids);
    }

    fn remove_dispute_for_arbiter(env: &Env, arbiter: &Address, match_id: u64) {
        let ids = Self::dispute_ids_for_arbiter(env, arbiter);
        let mut remaining = Vec::new(env);
        for index in 0..ids.len() {
            let id = ids.get_unchecked(index);
            if id != match_id {
                remaining.push_back(id);
            }
        }
        Self::store_dispute_ids_for_arbiter(env, arbiter, &remaining);
    }

    fn remove_dispute_from_all_arbiters(env: &Env, escrow: &MatchEscrow) {
        Self::remove_dispute_for_arbiter(env, &escrow.arbiter_1, escrow.match_id);
        Self::remove_dispute_for_arbiter(env, &escrow.arbiter_2, escrow.match_id);
        Self::remove_dispute_for_arbiter(env, &escrow.arbiter_3, escrow.match_id);
    }

    /// Returns the outcome that has reached the 2-of-3 threshold, if any.
    fn quorum_choice(escrow: &MatchEscrow) -> Option<VoteChoice> {
        if escrow.votes_for_a >= QUORUM {
            Some(VoteChoice::PlayerA)
        } else if escrow.votes_for_b >= QUORUM {
            Some(VoteChoice::PlayerB)
        } else if escrow.votes_for_refund >= QUORUM {
            Some(VoteChoice::Refund)
        } else {
            None
        }
    }

    /// Move the escrowed funds according to `choice` and emit a `payout` event
    /// per recipient for on-chain transparency.
    fn release(env: &Env, escrow: &MatchEscrow, choice: VoteChoice) {
        let token_client = token::Client::new(env, &escrow.token);
        let contract = env.current_contract_address();

        match choice {
            VoteChoice::PlayerA => {
                token_client.transfer(&contract, &escrow.player_a, &escrow.pot);
                env.events().publish(
                    (symbol_short!("payout"), escrow.match_id),
                    (escrow.player_a.clone(), escrow.pot),
                );
            }
            VoteChoice::PlayerB => {
                token_client.transfer(&contract, &escrow.player_b, &escrow.pot);
                env.events().publish(
                    (symbol_short!("payout"), escrow.match_id),
                    (escrow.player_b.clone(), escrow.pot),
                );
            }
            VoteChoice::Refund => {
                token_client.transfer(&contract, &escrow.player_a, &escrow.stake);
                token_client.transfer(&contract, &escrow.player_b, &escrow.stake);
                env.events().publish(
                    (symbol_short!("payout"), escrow.match_id),
                    (escrow.player_a.clone(), escrow.stake),
                );
                env.events().publish(
                    (symbol_short!("payout"), escrow.match_id),
                    (escrow.player_b.clone(), escrow.stake),
                );
            }
        }
    }
}

#[cfg(test)]
mod test;

// SC-105: timelocked upgrade path. The admin proposes new code with
// `propose_upgrade`; it can only be installed with `apply_upgrade` after
// `upgrade_timelock::UPGRADE_DELAY_SECS` (48 hours). Storage, timelock and
// events live in the shared `upgrade_timelock` crate.
#[contractimpl]
impl ArbiterEscrowContract {
    /// Admin only. Records `wasm_hash` as the pending upgrade (restarting the
    /// timelock if one was already pending) and returns the timestamp from
    /// which it can be applied. Emits `("upg_prop", wasm_hash) -> (eta, expires_at)`.
    pub fn propose_upgrade(env: Env, wasm_hash: soroban_sdk::BytesN<32>) -> u64 {
        sc105_admin(&env).require_auth();
        upgrade_timelock::propose(&env, wasm_hash)
    }

    /// Admin only. Installs the pending code once the timelock has expired.
    /// Emits `("upgraded", wasm_hash)`.
    pub fn apply_upgrade(env: Env) {
        sc105_admin(&env).require_auth();
        upgrade_timelock::apply(&env);
    }

    /// Admin only. Withdraws the pending upgrade. Emits `("upg_cncl", wasm_hash)`.
    pub fn cancel_upgrade(env: Env) {
        sc105_admin(&env).require_auth();
        upgrade_timelock::cancel(&env);
    }

    /// The pending upgrade and the time it becomes applicable, if any.
    pub fn pending_upgrade(env: Env) -> Option<upgrade_timelock::PendingUpgrade> {
        upgrade_timelock::pending(&env)
    }

    pub fn clear_expired_upgrade(env: Env) {
        upgrade_timelock::clear_expired(&env);
    }
}

fn sc105_admin(env: &Env) -> Address {
    env.storage()
        .instance()
        .get(&DataKey::Admin)
        .expect("admin not set")
}

#[cfg(test)]
mod upgrade_test;
