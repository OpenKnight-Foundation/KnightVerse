//! SC-124: Season Prize Pool.
//!
//! Sponsors fund a ladder season's prize pool. When the season ends the admin
//! posts a Merkle root that commits to every `(player, amount)` reward. Each
//! player then claims their share with a Merkle proof, and a claim can only be
//! made once. Any funds that are still unclaimed when the claim window closes
//! are returned to the sponsors pro rata.
//!
//! ## Leaf and node encoding
//!
//! A leaf is `sha256(xdr(player) || amount_be_bytes)`. Internal nodes hash the
//! concatenation of their two children after sorting them lexicographically,
//! so a proof does not depend on the order of its siblings. An empty proof
//! means the claimed leaf is the root (a pool with one winner).
#![no_std]

use soroban_sdk::{
    contract, contracterror, contractimpl, contracttype, panic_with_error, symbol_short, token,
    xdr::ToXdr, Address, Bytes, BytesN, Env, Vec,
};

// =============================================================================
// CONSTANTS
// =============================================================================

/// Default claim window used when the admin does not pass one explicitly.
pub const DEFAULT_CLAIM_WINDOW_SECS: u64 = 30 * 24 * 60 * 60; // 30 days

// =============================================================================
// ERRORS
// =============================================================================

/// Structured error codes for [`SeasonPoolContract`].
#[contracterror]
#[derive(Copy, Clone, Debug, Eq, PartialEq, PartialOrd, Ord)]
#[repr(u32)]
pub enum PoolError {
    /// Contract has already been initialized
    AlreadyInitialized = 1,
    /// Contract has not been initialized yet
    NotInitialized = 2,
    /// Caller is not the contract admin
    NotAdmin = 3,
    /// Funding, claiming or refunding amount must be positive
    InvalidAmount = 4,
    /// The season is not accepting sponsor funds
    FundingClosed = 5,
    /// The admin has not posted a Merkle root for this season yet
    RootNotPosted = 6,
    /// The admin already posted the Merkle root for this season
    RootAlreadyPosted = 7,
    /// The claim window has closed
    ClaimWindowClosed = 8,
    /// The claim window has not closed yet
    ClaimWindowOpen = 9,
    /// This player already claimed their reward
    AlreadyClaimed = 10,
    /// The Merkle proof does not match the posted root
    InvalidProof = 11,
    /// The season has already been refunded
    AlreadyRefunded = 12,
    /// The claim window must be a positive number of seconds
    InvalidClaimWindow = 13,
    /// A season cannot be closed without any sponsor funds
    EmptyPool = 14,
}

// =============================================================================
// TYPES
// =============================================================================

/// Lifecycle status of a season prize pool.
#[contracttype]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u32)]
pub enum SeasonStatus {
    /// Sponsors can deposit funds
    Funding = 1,
    /// The Merkle root is posted and players can claim
    Claimable = 2,
    /// The claim window closed and unclaimed funds went back to sponsors
    Refunded = 3,
}

/// State of a single season prize pool.
#[contracttype]
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Season {
    /// Merkle root of the `(player, amount)` rewards, zero while funding
    pub merkle_root: BytesN<32>,
    /// Sum of all sponsor contributions
    pub total_funded: i128,
    /// Sum of all rewards claimed so far
    pub total_claimed: i128,
    /// Number of distinct sponsor contributions recorded
    pub sponsor_count: u32,
    /// Timestamp after which claims close (0 until the root is posted)
    pub claim_deadline: u64,
    /// Timestamp at which the admin posted the root (0 until posted)
    pub finalized_at: u64,
    pub status: SeasonStatus,
}

/// Storage keys for the contract.
#[contracttype]
pub enum DataKey {
    Admin,
    Token,
    Season(u64),
    /// Amount a sponsor deposited into a season
    Contribution(u64, Address),
    /// Sponsors of a season, indexed to allow a pro-rata refund
    SponsorAt(u64, u32),
    /// Presence marks a player as already paid for a season
    Claimed(u64, Address),
}

// =============================================================================
// CONTRACT
// =============================================================================

#[contract]
pub struct SeasonPoolContract;

#[contractimpl]
impl SeasonPoolContract {
    // =========================================================================
    // ADMIN
    // =========================================================================

    /// Initialize the contract with the pool admin and the reward token.
    pub fn initialize(env: Env, admin: Address, token: Address) {
        if env.storage().instance().has(&DataKey::Admin) {
            panic_with_error!(&env, PoolError::AlreadyInitialized);
        }
        env.storage().instance().set(&DataKey::Admin, &admin);
        env.storage().instance().set(&DataKey::Token, &token);
        env.events().publish((symbol_short!("init"),), admin);
    }

    /// Transfer the admin role.
    pub fn transfer_admin(env: Env, current_admin: Address, new_admin: Address) {
        current_admin.require_auth();
        Self::check_admin(&env, &current_admin);
        env.storage().instance().set(&DataKey::Admin, &new_admin);
        env.events()
            .publish((symbol_short!("adm_xfer"),), new_admin);
    }

    // =========================================================================
    // SPONSOR FUNDING
    // =========================================================================

    /// Deposit `amount` of the reward token into a season's prize pool.
    ///
    /// A season is created on its first deposit. Sponsors may fund it as many
    /// times as they want until the admin posts the Merkle root.
    pub fn fund_pool(env: Env, season_id: u64, sponsor: Address, amount: i128) {
        Self::require_initialized(&env);
        if amount <= 0 {
            panic_with_error!(&env, PoolError::InvalidAmount);
        }

        let mut season = Self::read_or_new_season(&env, season_id);
        if season.status != SeasonStatus::Funding {
            panic_with_error!(&env, PoolError::FundingClosed);
        }

        sponsor.require_auth();

        let token_client = token::Client::new(&env, &Self::token(&env));
        token_client.transfer(&sponsor, &env.current_contract_address(), &amount);

        let contribution_key = DataKey::Contribution(season_id, sponsor.clone());
        let previous = Self::contribution(&env, season_id, &sponsor);
        env.storage()
            .persistent()
            .set(&contribution_key, &(previous + amount));

        if previous == 0 {
            env.storage().persistent().set(
                &DataKey::SponsorAt(season_id, season.sponsor_count),
                &sponsor,
            );
            season.sponsor_count += 1;
        }

        season.total_funded = season
            .total_funded
            .checked_add(amount)
            .unwrap_or_else(|| panic_with_error!(&env, PoolError::InvalidAmount));
        Self::write_season(&env, season_id, &season);

        env.events().publish(
            (symbol_short!("fund"), season_id, sponsor),
            (amount, season.total_funded),
        );
    }

    // =========================================================================
    // SEASON CLOSE
    // =========================================================================

    /// Post the Merkle root of `(player, amount)` rewards and open the claim
    /// window for `claim_window_secs` seconds.
    pub fn post_merkle_root(
        env: Env,
        season_id: u64,
        admin: Address,
        root: BytesN<32>,
        claim_window_secs: u64,
    ) {
        admin.require_auth();
        Self::check_admin(&env, &admin);
        if claim_window_secs == 0 {
            panic_with_error!(&env, PoolError::InvalidClaimWindow);
        }

        let mut season = Self::read_or_new_season(&env, season_id);
        if season.status != SeasonStatus::Funding {
            panic_with_error!(&env, PoolError::RootAlreadyPosted);
        }
        if season.total_funded <= 0 {
            panic_with_error!(&env, PoolError::EmptyPool);
        }

        let now = env.ledger().timestamp();
        season.merkle_root = root.clone();
        season.finalized_at = now;
        season.claim_deadline = now.saturating_add(claim_window_secs);
        season.status = SeasonStatus::Claimable;
        Self::write_season(&env, season_id, &season);

        env.events().publish(
            (symbol_short!("root"), season_id),
            (root, season.claim_deadline),
        );
    }

    // =========================================================================
    // CLAIMS
    // =========================================================================

    /// Claim a reward with a Merkle proof.
    ///
    /// The leaf is recomputed from `player` and `amount`, so a player cannot
    /// claim a different amount than the one the admin committed to. A second
    /// claim for the same season and player is rejected even if the first one
    /// transferred zero tokens.
    pub fn claim(env: Env, season_id: u64, player: Address, amount: i128, proof: Vec<BytesN<32>>) {
        player.require_auth();

        let mut season = Self::read_season(&env, season_id);
        if season.status == SeasonStatus::Funding {
            panic_with_error!(&env, PoolError::RootNotPosted);
        }
        if season.status == SeasonStatus::Refunded {
            panic_with_error!(&env, PoolError::ClaimWindowClosed);
        }
        if env.ledger().timestamp() >= season.claim_deadline {
            panic_with_error!(&env, PoolError::ClaimWindowClosed);
        }
        if amount <= 0 {
            panic_with_error!(&env, PoolError::InvalidAmount);
        }

        let claim_key = DataKey::Claimed(season_id, player.clone());
        if env.storage().persistent().has(&claim_key) {
            panic_with_error!(&env, PoolError::AlreadyClaimed);
        }

        let leaf = Self::leaf(&env, &player, amount);
        if !Self::verify(&env, leaf, proof, season.merkle_root.clone()) {
            panic_with_error!(&env, PoolError::InvalidProof);
        }

        if season.total_claimed + amount > season.total_funded {
            panic_with_error!(&env, PoolError::InvalidAmount);
        }

        env.storage().persistent().set(&claim_key, &true);
        season.total_claimed += amount;
        Self::write_season(&env, season_id, &season);

        let token_client = token::Client::new(&env, &Self::token(&env));
        token_client.transfer(&env.current_contract_address(), &player, &amount);

        env.events().publish(
            (symbol_short!("claim"), season_id, player),
            (amount, season.total_claimed),
        );
    }

    // =========================================================================
    // REFUNDS
    // =========================================================================

    /// Return the unclaimed part of a season's pool to its sponsors pro rata.
    ///
    /// Permissionless: anyone may call it after the claim window closes. Each
    /// sponsor receives `contribution * unclaimed / total_funded`; any rounding
    /// dust stays in the contract.
    pub fn refund_unclaimed(env: Env, season_id: u64) {
        let mut season = Self::read_season(&env, season_id);
        if season.status == SeasonStatus::Refunded {
            panic_with_error!(&env, PoolError::AlreadyRefunded);
        }
        if season.status == SeasonStatus::Funding {
            panic_with_error!(&env, PoolError::RootNotPosted);
        }
        if env.ledger().timestamp() < season.claim_deadline {
            panic_with_error!(&env, PoolError::ClaimWindowOpen);
        }

        let unclaimed = season.total_funded - season.total_claimed;
        let token_client = token::Client::new(&env, &Self::token(&env));
        let contract = env.current_contract_address();

        if unclaimed > 0 {
            let mut index = 0u32;
            while index < season.sponsor_count {
                let sponsor: Address = env
                    .storage()
                    .persistent()
                    .get(&DataKey::SponsorAt(season_id, index))
                    .unwrap();
                let contribution = Self::contribution(&env, season_id, &sponsor);
                let refund = contribution
                    .checked_mul(unclaimed)
                    .unwrap_or_else(|| panic_with_error!(&env, PoolError::InvalidAmount))
                    / season.total_funded;
                if refund > 0 {
                    token_client.transfer(&contract, &sponsor, &refund);
                    env.events()
                        .publish((symbol_short!("refund"), season_id, sponsor), refund);
                }
                index += 1;
            }
        }

        season.status = SeasonStatus::Refunded;
        Self::write_season(&env, season_id, &season);

        env.events()
            .publish((symbol_short!("closed"), season_id), unclaimed);
    }

    // =========================================================================
    // VIEWS
    // =========================================================================

    /// The contract admin.
    pub fn get_admin(env: Env) -> Address {
        Self::admin(&env)
    }

    /// The reward token.
    pub fn get_token(env: Env) -> Address {
        Self::token(&env)
    }

    /// Full season state, if the season exists.
    pub fn get_season(env: Env, season_id: u64) -> Option<Season> {
        env.storage().persistent().get(&DataKey::Season(season_id))
    }

    /// Amount a sponsor deposited into a season.
    pub fn contribution_of(env: Env, season_id: u64, sponsor: Address) -> i128 {
        Self::contribution(&env, season_id, &sponsor)
    }

    /// Whether a player already claimed their season reward.
    pub fn has_claimed(env: Env, season_id: u64, player: Address) -> bool {
        env.storage()
            .persistent()
            .has(&DataKey::Claimed(season_id, player))
    }

    /// Default claim window, in seconds.
    pub fn default_claim_window(_env: Env) -> u64 {
        DEFAULT_CLAIM_WINDOW_SECS
    }

    // =========================================================================
    // INTERNAL HELPERS
    // =========================================================================

    fn admin(env: &Env) -> Address {
        env.storage()
            .instance()
            .get(&DataKey::Admin)
            .unwrap_or_else(|| panic_with_error!(env, PoolError::NotInitialized))
    }

    fn token(env: &Env) -> Address {
        env.storage()
            .instance()
            .get(&DataKey::Token)
            .unwrap_or_else(|| panic_with_error!(env, PoolError::NotInitialized))
    }

    fn require_initialized(env: &Env) {
        if !env.storage().instance().has(&DataKey::Admin) {
            panic_with_error!(env, PoolError::NotInitialized);
        }
    }

    fn check_admin(env: &Env, caller: &Address) {
        if Self::admin(env) != *caller {
            panic_with_error!(env, PoolError::NotAdmin);
        }
    }

    fn read_season(env: &Env, season_id: u64) -> Season {
        env.storage()
            .persistent()
            .get(&DataKey::Season(season_id))
            .unwrap_or_else(|| panic_with_error!(env, PoolError::RootNotPosted))
    }

    fn read_or_new_season(env: &Env, season_id: u64) -> Season {
        env.storage()
            .persistent()
            .get(&DataKey::Season(season_id))
            .unwrap_or(Season {
                merkle_root: BytesN::from_array(env, &[0u8; 32]),
                total_funded: 0,
                total_claimed: 0,
                sponsor_count: 0,
                claim_deadline: 0,
                finalized_at: 0,
                status: SeasonStatus::Funding,
            })
    }

    fn write_season(env: &Env, season_id: u64, season: &Season) {
        env.storage()
            .persistent()
            .set(&DataKey::Season(season_id), season);
    }

    fn contribution(env: &Env, season_id: u64, sponsor: &Address) -> i128 {
        env.storage()
            .persistent()
            .get(&DataKey::Contribution(season_id, sponsor.clone()))
            .unwrap_or(0)
    }

    /// Leaf commitment for a `(player, amount)` reward.
    fn leaf(env: &Env, player: &Address, amount: i128) -> BytesN<32> {
        let mut payload = player.to_xdr(env);
        payload.append(&Bytes::from_slice(env, &amount.to_be_bytes()));
        env.crypto().sha256(&payload).into()
    }

    /// Hash two nodes in a deterministic, order-independent way.
    fn hash_pair(env: &Env, a: &BytesN<32>, b: &BytesN<32>) -> BytesN<32> {
        let a_bytes = a.to_array();
        let b_bytes = b.to_array();
        let (lo, hi) = if a_bytes <= b_bytes {
            (a_bytes, b_bytes)
        } else {
            (b_bytes, a_bytes)
        };
        let mut payload = Bytes::from_slice(env, &lo);
        payload.append(&Bytes::from_slice(env, &hi));
        env.crypto().sha256(&payload).into()
    }

    /// Walk the Merkle proof from `leaf` and check it against `root`.
    fn verify(env: &Env, leaf: BytesN<32>, proof: Vec<BytesN<32>>, root: BytesN<32>) -> bool {
        let mut node = leaf;
        for sibling in proof.iter() {
            node = Self::hash_pair(env, &node, &sibling);
        }
        node == root
    }
}

#[cfg(test)]
mod test;
