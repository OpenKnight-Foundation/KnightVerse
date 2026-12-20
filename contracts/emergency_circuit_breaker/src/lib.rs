#![no_std]

use common::{admin, pause, two_step};
use soroban_sdk::{
    contract, contracterror, contractimpl, contracttype, panic_with_error, Address, Env,
};

pub use common::two_step::{
    PendingAdmin, DEFAULT_ADMIN_TRANSFER_TIMELOCK_SECS as ADMIN_TRANSFER_TIMELOCK_SECS,
};

// Storage keys
#[contracttype]
pub enum DataKey {
    Balance(Address),
    TotalSupply,
    MatchEscrow(u64),
}

#[contracttype]
pub struct MatchEscrowData {
    pub player: Address,
    pub amount: i128,
}

/// Structured error codes for the PausableContract.
#[contracterror]
#[derive(Copy, Clone, Debug, Eq, PartialEq, PartialOrd, Ord)]
pub enum ContractError {
    /// Contract has already been initialized
    AlreadyInitialized = 1,
    /// Caller is not the contract admin
    NotAdmin = 2,
    /// Contract is already paused
    AlreadyPaused = 3,
    /// Contract is not currently paused
    NotPaused = 4,
    /// Contract is paused — state-changing operations are blocked
    ContractPaused = 5,
    /// Amount must be a positive integer
    InvalidAmount = 6,
    /// Account has insufficient balance for the requested operation
    InsufficientBalance = 7,
    /// Match escrow with this ID already exists
    EscrowAlreadyExists = 8,
    /// SC-66: no admin-transfer proposal is currently pending
    NoPendingAdminTransfer = 9,
    /// SC-66: the timelock delay has not yet elapsed
    TimelockNotElapsed = 10,
    /// A balance or total-supply update would overflow or underflow i128
    ArithmeticOverflow = 11,
    /// No match escrow exists with this ID
    EscrowNotFound = 12,
    /// Rescue amount exceeds the funds held in the source escrow
    RescueExceedsEscrow = 13,
    AdminTransferExpired = 14,
}

#[contract]
pub struct PausableContract;

// ============================================
// CHECKED BALANCE / SUPPLY HELPERS
// ============================================
//
// Every balance and supply mutation goes through these so overflow/underflow
// surfaces as a typed `ArithmeticOverflow` error regardless of build profile,
// instead of wrapping or panicking opaquely. Saturating arithmetic is
// deliberately not used: it would hide accounting bugs.

fn checked_add(env: &Env, a: i128, b: i128) -> i128 {
    a.checked_add(b)
        .unwrap_or_else(|| panic_with_error!(env, ContractError::ArithmeticOverflow))
}

fn checked_sub(env: &Env, a: i128, b: i128) -> i128 {
    a.checked_sub(b)
        .unwrap_or_else(|| panic_with_error!(env, ContractError::ArithmeticOverflow))
}

fn read_balance(env: &Env, who: &Address) -> i128 {
    env.storage()
        .instance()
        .get(&DataKey::Balance(who.clone()))
        .unwrap_or(0)
}

fn write_balance(env: &Env, who: &Address, value: i128) {
    env.storage()
        .instance()
        .set(&DataKey::Balance(who.clone()), &value);
}

fn read_supply(env: &Env) -> i128 {
    env.storage()
        .instance()
        .get(&DataKey::TotalSupply)
        .unwrap_or(0)
}

/// Credits `who` and grows total supply by `amount`. Both new values are
/// computed before either is written, so a failure leaves state untouched.
fn credit(env: &Env, who: &Address, amount: i128) {
    let new_balance = checked_add(env, read_balance(env, who), amount);
    let new_supply = checked_add(env, read_supply(env), amount);
    write_balance(env, who, new_balance);
    env.storage()
        .instance()
        .set(&DataKey::TotalSupply, &new_supply);
}

/// Debits `who` and shrinks total supply by `amount`. Callers must check the
/// balance first so they can report `InsufficientBalance`.
fn debit(env: &Env, who: &Address, amount: i128) {
    let new_balance = checked_sub(env, read_balance(env, who), amount);
    let new_supply = checked_sub(env, read_supply(env), amount);
    write_balance(env, who, new_balance);
    env.storage()
        .instance()
        .set(&DataKey::TotalSupply, &new_supply);
}

#[contractimpl]
impl PausableContract {
    /// Initialize the contract with an admin address
    pub fn initialize(env: Env, admin: Address) {
        common::admin::initialize(&env, &admin, ContractError::AlreadyInitialized);
        pause::initialize(&env);

        // Initialize total supply
        env.storage().instance().set(&DataKey::TotalSupply, &0i128);
    }

    // ============================================
    // PAUSE/UNPAUSE FUNCTIONS (ADMIN ONLY)
    // ============================================

    /// Pause the contract - blocks all state-changing operations
    /// Only callable by admin
    pub fn pause(env: Env, caller: Address) {
        pause::pause(
            &env,
            &caller,
            ContractError::NotAdmin,
            ContractError::AlreadyPaused,
        );
    }

    /// Unpause the contract - resumes normal operations
    /// Only callable by admin
    pub fn unpause(env: Env, caller: Address) {
        pause::unpause(
            &env,
            &caller,
            ContractError::NotAdmin,
            ContractError::NotPaused,
        );
    }

    /// Check if contract is currently paused
    pub fn is_paused(env: &Env) -> bool {
        pause::is_paused(env)
    }

    // ============================================
    // STATE-CHANGING FUNCTIONS (PAUSABLE)
    // ============================================

    /// Deposit tokens (guarded by pause check)
    pub fn deposit(env: Env, from: Address, amount: i128) {
        from.require_auth();

        // CHECK PAUSED - This is the circuit breaker in action!
        pause::check_not_paused(&env, ContractError::ContractPaused);

        if amount <= 0 {
            panic_with_error!(&env, ContractError::InvalidAmount);
        }

        credit(&env, &from, amount);

        // Emit event
        env.events().publish(
            (soroban_sdk::symbol_short!("deposit"), from.clone()),
            amount,
        );
    }

    /// Claim/withdraw tokens (guarded by pause check)
    pub fn claim(env: Env, to: Address, amount: i128) {
        to.require_auth();

        // CHECK PAUSED - Circuit breaker!
        pause::check_not_paused(&env, ContractError::ContractPaused);

        if amount <= 0 {
            panic_with_error!(&env, ContractError::InvalidAmount);
        }

        if read_balance(&env, &to) < amount {
            panic_with_error!(&env, ContractError::InsufficientBalance);
        }

        debit(&env, &to, amount);

        // Emit event
        env.events()
            .publish((soroban_sdk::symbol_short!("claim"), to.clone()), amount);
    }

    /// Mint new tokens (guarded by pause check)
    pub fn mint(env: Env, caller: Address, to: Address, amount: i128) {
        // Only admin can mint
        admin::require_admin(&env, &caller, ContractError::NotAdmin);

        // CHECK PAUSED - Circuit breaker!
        pause::check_not_paused(&env, ContractError::ContractPaused);

        if amount <= 0 {
            panic_with_error!(&env, ContractError::InvalidAmount);
        }

        credit(&env, &to, amount);

        // Emit event
        env.events()
            .publish((soroban_sdk::symbol_short!("mint"), to.clone()), amount);
    }

    /// Deposit into match escrow (guarded by pause check).
    ///
    /// Escrowed funds leave the player's balance and are excluded from
    /// `total_supply` until they are released by `admin_refund_match` or
    /// `emergency_rescue`, which add them back.
    pub fn deposit_match(env: Env, player: Address, match_id: u64, amount: i128) {
        player.require_auth();

        // CHECK PAUSED - Circuit breaker!
        pause::check_not_paused(&env, ContractError::ContractPaused);

        if amount <= 0 {
            panic_with_error!(&env, ContractError::InvalidAmount);
        }

        // Check if match escrow already exists
        let escrow_key = DataKey::MatchEscrow(match_id);
        if env.storage().instance().has(&escrow_key) {
            panic_with_error!(&env, ContractError::EscrowAlreadyExists);
        }

        if read_balance(&env, &player) < amount {
            panic_with_error!(&env, ContractError::InsufficientBalance);
        }

        debit(&env, &player, amount);

        // Create match escrow
        let escrow_data = MatchEscrowData {
            player: player.clone(),
            amount,
        };
        env.storage().instance().set(&escrow_key, &escrow_data);

        // Emit event
        env.events().publish(
            (
                soroban_sdk::symbol_short!("dep_mt"),
                match_id,
                player.clone(),
            ),
            amount,
        );
    }

    // ============================================
    // ADMIN RESCUE FUNCTIONS (WORKS EVEN WHEN PAUSED)
    // ============================================

    /// Emergency rescue — the admin releases funds stuck in a match escrow to
    /// `to`, even while the contract is paused.
    ///
    /// The credit is always backed: `amount` is debited from the escrow
    /// recorded for `match_id` (partial rescues are allowed; the escrow is
    /// removed once empty) and can never exceed what that escrow holds. Total
    /// supply grows by exactly `amount`, so the sum of balances keeps matching
    /// `total_supply()`.
    ///
    /// Emits `("rescue", match_id) -> (source_player, to, amount, remaining)`.
    pub fn emergency_rescue(env: Env, admin: Address, match_id: u64, to: Address, amount: i128) {
        // Check if caller is admin
        common::admin::require_admin(&env, &admin, ContractError::NotAdmin);

        // NOTE: No pause check here! This works even when paused.

        if amount <= 0 {
            panic_with_error!(&env, ContractError::InvalidAmount);
        }

        let escrow_key = DataKey::MatchEscrow(match_id);
        let mut escrow: MatchEscrowData = env
            .storage()
            .instance()
            .get(&escrow_key)
            .unwrap_or_else(|| panic_with_error!(&env, ContractError::EscrowNotFound));

        if amount > escrow.amount {
            panic_with_error!(&env, ContractError::RescueExceedsEscrow);
        }

        let remaining = checked_sub(&env, escrow.amount, amount);
        // Credit first: if it overflows, the escrow is left untouched.
        credit(&env, &to, amount);

        if remaining == 0 {
            env.storage().instance().remove(&escrow_key);
        } else {
            escrow.amount = remaining;
            env.storage().instance().set(&escrow_key, &escrow);
        }

        // Emit event recording both source and destination
        env.events().publish(
            (soroban_sdk::symbol_short!("rescue"), match_id),
            (escrow.player, to, amount, remaining),
        );
    }

    /// Admin refund match escrow - Manually unlock escrow and return funds
    /// Only callable by admin, works even when paused
    pub fn admin_refund_match(env: Env, admin: Address, match_id: u64) {
        // Check if caller is admin
        common::admin::require_admin(&env, &admin, ContractError::NotAdmin);

        // NOTE: No pause check here! This works even when paused.

        // Get match escrow data
        let escrow_key = DataKey::MatchEscrow(match_id);
        let escrow_data: MatchEscrowData = env
            .storage()
            .instance()
            .get(&escrow_key)
            .expect("Match escrow not found");

        let player = escrow_data.player;
        let amount = escrow_data.amount;

        // Credit first so an overflow leaves the escrow in place.
        credit(&env, &player, amount);
        env.storage().instance().remove(&escrow_key);

        // Emit event
        env.events().publish(
            (
                soroban_sdk::symbol_short!("refund_mt"),
                match_id,
                player.clone(),
            ),
            amount,
        );
    }

    /// Propose an admin transfer (works even when paused). Does not switch
    /// admin immediately — records a `PendingAdmin` that only takes effect
    /// after `ADMIN_TRANSFER_TIMELOCK_SECS` via [`accept_admin_transfer`],
    /// so a compromised or fat-fingered handoff has a window to be
    /// noticed and cancelled (SC-66). Calling this again while a proposal
    /// is already pending overwrites it with a new candidate and resets
    /// the timelock.
    pub fn transfer_admin(env: Env, current_admin: Address, new_admin: Address) {
        // NOTE: No pause check - admin transfer should work even when paused
        two_step::propose(&env, &current_admin, &new_admin, ContractError::NotAdmin);
    }

    /// Finalizes a pending admin transfer once the timelock has elapsed.
    /// Requires the candidate's own auth, so a bad/unreachable address
    /// can't be force-finalized by anyone else (SC-66).
    pub fn accept_admin_transfer(env: Env, candidate: Address) -> Result<(), ContractError> {
        two_step::accept(
            &env,
            &candidate,
            ContractError::NoPendingAdminTransfer,
            ContractError::NotAdmin,
            ContractError::TimelockNotElapsed,
            ContractError::AdminTransferExpired,
        )
    }

    /// The current admin cancels a pending admin transfer before it takes
    /// effect (SC-66) — e.g. because `transfer_admin` was called with the
    /// wrong address, or the current admin key recovers control before a
    /// compromised-key handoff finalizes.
    pub fn cancel_admin_transfer(env: Env, current_admin: Address) -> Result<(), ContractError> {
        two_step::cancel(
            &env,
            &current_admin,
            ContractError::NotAdmin,
            ContractError::NoPendingAdminTransfer,
        )
    }

    /// Returns the pending admin-transfer proposal, if any.
    pub fn get_pending_admin_transfer(env: Env) -> Option<PendingAdmin> {
        two_step::pending(&env)
    }

    // ============================================
    // VIEW FUNCTIONS (READ-ONLY, ALWAYS AVAILABLE)
    // ============================================

    /// Get balance of an address
    pub fn balance_of(env: Env, address: Address) -> i128 {
        let balance_key = DataKey::Balance(address);
        env.storage().instance().get(&balance_key).unwrap_or(0)
    }

    /// Get total supply
    pub fn total_supply(env: Env) -> i128 {
        env.storage()
            .instance()
            .get(&DataKey::TotalSupply)
            .unwrap_or(0)
    }

    /// Get admin address
    pub fn get_admin(env: Env) -> Address {
        common::admin::get(&env).expect("Admin not set")
    }

    /// Get match escrow data
    pub fn get_match_escrow(env: Env, match_id: u64) -> Option<MatchEscrowData> {
        let escrow_key = DataKey::MatchEscrow(match_id);
        env.storage().instance().get(&escrow_key)
    }

    /// Get paused status
    pub fn paused(env: Env) -> bool {
        Self::is_paused(&env)
    }
}

#[cfg(test)]
mod test {
    use super::*;
    use soroban_sdk::{
        testutils::{Address as _, Ledger},
        Address, Env,
    };

    #[test]
    fn test_initialize() {
        let env = Env::default();
        let contract_id = env.register_contract(None, PausableContract);
        let client = PausableContractClient::new(&env, &contract_id);

        let admin = Address::generate(&env);
        client.initialize(&admin);

        assert!(!client.paused());
        assert_eq!(client.get_admin(), admin);
    }

    #[test]
    fn test_pause_unpause() {
        let env = Env::default();
        env.mock_all_auths();

        let contract_id = env.register_contract(None, PausableContract);
        let client = PausableContractClient::new(&env, &contract_id);

        let admin = Address::generate(&env);
        client.initialize(&admin);

        // Pause
        client.pause(&admin);
        assert!(client.paused());

        // Unpause
        client.unpause(&admin);
        assert!(!client.paused());
    }

    #[test]
    #[should_panic]
    fn test_deposit_when_paused() {
        let env = Env::default();
        env.mock_all_auths();

        let contract_id = env.register_contract(None, PausableContract);
        let client = PausableContractClient::new(&env, &contract_id);

        let admin = Address::generate(&env);
        let user = Address::generate(&env);

        client.initialize(&admin);
        client.pause(&admin);

        // This should return ContractError::ContractPaused
        client.deposit(&user, &1000);
    }

    #[test]
    fn test_deposit_when_not_paused() {
        let env = Env::default();
        env.mock_all_auths();

        let contract_id = env.register_contract(None, PausableContract);
        let client = PausableContractClient::new(&env, &contract_id);

        let admin = Address::generate(&env);
        let user = Address::generate(&env);

        client.initialize(&admin);

        // Deposit should work when not paused
        client.deposit(&user, &1000);
        assert_eq!(client.balance_of(&user), 1000);
    }

    #[test]
    #[should_panic]
    fn test_claim_when_paused() {
        let env = Env::default();
        env.mock_all_auths();

        let contract_id = env.register_contract(None, PausableContract);
        let client = PausableContractClient::new(&env, &contract_id);

        let admin = Address::generate(&env);
        let user = Address::generate(&env);

        client.initialize(&admin);
        client.deposit(&user, &1000);
        client.pause(&admin);

        // This should return ContractError::ContractPaused
        client.claim(&user, &500);
    }

    #[test]
    #[should_panic]
    fn test_mint_when_paused() {
        let env = Env::default();
        env.mock_all_auths();

        let contract_id = env.register_contract(None, PausableContract);
        let client = PausableContractClient::new(&env, &contract_id);

        let admin = Address::generate(&env);
        let user = Address::generate(&env);

        client.initialize(&admin);
        client.pause(&admin);

        // This should return ContractError::ContractPaused
        client.mint(&admin, &user, &1000);
    }

    #[test]
    fn test_emergency_rescue_when_paused() {
        let env = Env::default();
        env.mock_all_auths();

        let contract_id = env.register_contract(None, PausableContract);
        let client = PausableContractClient::new(&env, &contract_id);

        let admin = Address::generate(&env);
        let user = Address::generate(&env);

        client.initialize(&admin);
        client.mint(&admin, &user, &5000);
        client.deposit_match(&user, &7, &5000);
        client.pause(&admin);

        // Emergency rescue should work even when paused!
        client.emergency_rescue(&admin, &7, &user, &5000);
        assert_eq!(client.balance_of(&user), 5000);
        assert_eq!(client.total_supply(), 5000);
        assert!(client.get_match_escrow(&7).is_none());
    }

    fn setup() -> (Env, PausableContractClient<'static>, Address) {
        let env = Env::default();
        env.mock_all_auths();
        let contract_id = env.register_contract(None, PausableContract);
        let client = PausableContractClient::new(&env, &contract_id);
        let admin = Address::generate(&env);
        client.initialize(&admin);
        (env, client, admin)
    }

    #[test]
    fn test_rescue_keeps_supply_equal_to_sum_of_balances() {
        let (env, client, admin) = setup();
        let player = Address::generate(&env);
        let recipient = Address::generate(&env);

        client.mint(&admin, &player, &1000);
        client.deposit_match(&player, &1, &600);
        client.pause(&admin);

        // Partial rescue to a different address.
        client.emergency_rescue(&admin, &1, &recipient, &250);
        assert_eq!(client.balance_of(&recipient), 250);
        assert_eq!(client.get_match_escrow(&1).unwrap().amount, 350);
        assert_eq!(
            client.total_supply(),
            client.balance_of(&player) + client.balance_of(&recipient)
        );

        // Rescue the rest; escrow is removed once empty.
        client.emergency_rescue(&admin, &1, &recipient, &350);
        assert!(client.get_match_escrow(&1).is_none());
        assert_eq!(client.balance_of(&recipient), 600);
        assert_eq!(client.total_supply(), 1000);
        assert_eq!(
            client.total_supply(),
            client.balance_of(&player) + client.balance_of(&recipient)
        );
    }

    #[test]
    fn test_rescue_emits_source_and_destination() {
        use soroban_sdk::{testutils::Events, IntoVal};

        let (env, client, admin) = setup();
        let player = Address::generate(&env);
        let recipient = Address::generate(&env);
        client.mint(&admin, &player, &100);
        client.deposit_match(&player, &9, &100);

        client.emergency_rescue(&admin, &9, &recipient, &40);

        let (_, topics, data) = env.events().all().last().unwrap();
        assert_eq!(
            topics,
            (soroban_sdk::symbol_short!("rescue"), 9u64).into_val(&env)
        );
        let decoded: (Address, Address, i128, i128) = data.into_val(&env);
        assert_eq!(decoded, (player, recipient, 40, 60));
    }

    #[test]
    fn test_rescue_cannot_exceed_escrow() {
        let (env, client, admin) = setup();
        let player = Address::generate(&env);
        client.mint(&admin, &player, &100);
        client.deposit_match(&player, &1, &100);

        assert_eq!(
            client.try_emergency_rescue(&admin, &1, &player, &101),
            Err(Ok(ContractError::RescueExceedsEscrow.into()))
        );
        assert_eq!(client.get_match_escrow(&1).unwrap().amount, 100);
        assert_eq!(client.total_supply(), 0);
    }

    #[test]
    fn test_rescue_requires_existing_escrow() {
        let (env, client, admin) = setup();
        let user = Address::generate(&env);
        assert_eq!(
            client.try_emergency_rescue(&admin, &404, &user, &1),
            Err(Ok(ContractError::EscrowNotFound.into()))
        );
        assert_eq!(client.balance_of(&user), 0);
        assert_eq!(client.total_supply(), 0);
    }

    #[test]
    fn test_rescue_rejects_non_admin_and_bad_amount() {
        let (env, client, admin) = setup();
        let player = Address::generate(&env);
        client.mint(&admin, &player, &100);
        client.deposit_match(&player, &1, &100);

        assert_eq!(
            client.try_emergency_rescue(&player, &1, &player, &100),
            Err(Ok(ContractError::NotAdmin.into()))
        );
        assert_eq!(
            client.try_emergency_rescue(&admin, &1, &player, &0),
            Err(Ok(ContractError::InvalidAmount.into()))
        );
    }

    // ── i128::MAX boundaries: checked arithmetic returns ArithmeticOverflow ──

    #[test]
    fn test_deposit_up_to_max_then_overflow() {
        let (env, client, _admin) = setup();
        let user = Address::generate(&env);

        client.deposit(&user, &i128::MAX);
        assert_eq!(client.balance_of(&user), i128::MAX);
        assert_eq!(client.total_supply(), i128::MAX);

        assert_eq!(
            client.try_deposit(&user, &1),
            Err(Ok(ContractError::ArithmeticOverflow.into()))
        );
        // State unchanged after the failed call.
        assert_eq!(client.balance_of(&user), i128::MAX);
        assert_eq!(client.total_supply(), i128::MAX);
    }

    #[test]
    fn test_mint_supply_overflow_across_accounts() {
        let (env, client, admin) = setup();
        let a = Address::generate(&env);
        let b = Address::generate(&env);

        client.mint(&admin, &a, &i128::MAX);
        // b's balance would fit, but total supply would not.
        assert_eq!(
            client.try_mint(&admin, &b, &1),
            Err(Ok(ContractError::ArithmeticOverflow.into()))
        );
        assert_eq!(client.balance_of(&b), 0);
        assert_eq!(client.total_supply(), i128::MAX);
    }

    #[test]
    fn test_claim_full_max_balance() {
        let (env, client, _admin) = setup();
        let user = Address::generate(&env);
        client.deposit(&user, &i128::MAX);
        client.claim(&user, &i128::MAX);
        assert_eq!(client.balance_of(&user), 0);
        assert_eq!(client.total_supply(), 0);
    }

    #[test]
    fn test_refund_overflow_keeps_escrow() {
        let (env, client, admin) = setup();
        let player = Address::generate(&env);

        client.deposit(&player, &i128::MAX);
        client.deposit_match(&player, &1, &1);
        client.deposit(&player, &1); // balance back at i128::MAX

        assert_eq!(
            client.try_admin_refund_match(&admin, &1),
            Err(Ok(ContractError::ArithmeticOverflow.into()))
        );
        assert_eq!(client.get_match_escrow(&1).unwrap().amount, 1);
        assert_eq!(client.balance_of(&player), i128::MAX);
    }

    #[test]
    fn test_rescue_overflow_keeps_escrow() {
        let (env, client, admin) = setup();
        let player = Address::generate(&env);
        let whale = Address::generate(&env);

        client.mint(&admin, &player, &10);
        client.deposit_match(&player, &1, &10); // supply back to 0
        client.mint(&admin, &whale, &i128::MAX); // supply at the limit
        client.pause(&admin);

        assert_eq!(
            client.try_emergency_rescue(&admin, &1, &player, &1),
            Err(Ok(ContractError::ArithmeticOverflow.into()))
        );
        assert_eq!(client.get_match_escrow(&1).unwrap().amount, 10);
        assert_eq!(client.balance_of(&player), 0);
        assert_eq!(client.total_supply(), i128::MAX);
    }

    #[test]
    #[should_panic]
    fn test_pause_non_admin() {
        let env = Env::default();
        env.mock_all_auths();

        let contract_id = env.register_contract(None, PausableContract);
        let client = PausableContractClient::new(&env, &contract_id);

        let admin = Address::generate(&env);
        let non_admin = Address::generate(&env);

        client.initialize(&admin);

        // Non-admin trying to pause should return ContractError::NotAdmin
        client.pause(&non_admin);
    }

    #[test]
    fn test_transfer_admin_when_paused() {
        let env = Env::default();
        env.mock_all_auths();

        let contract_id = env.register_contract(None, PausableContract);
        let client = PausableContractClient::new(&env, &contract_id);

        let admin = Address::generate(&env);
        let new_admin = Address::generate(&env);

        client.initialize(&admin);
        client.pause(&admin);

        // Admin transfer should work even when paused, but only after the timelock
        client.transfer_admin(&admin, &new_admin);
        assert_eq!(client.get_admin(), admin);

        env.ledger().set_timestamp(ADMIN_TRANSFER_TIMELOCK_SECS);
        client.accept_admin_transfer(&new_admin);
        assert_eq!(client.get_admin(), new_admin);
        assert_eq!(client.get_pending_admin_transfer(), None);
    }

    #[test]
    fn test_admin_transfer_waits_for_timelock() {
        let env = Env::default();
        env.mock_all_auths();
        env.ledger().set_timestamp(1_000);

        let contract_id = env.register_contract(None, PausableContract);
        let client = PausableContractClient::new(&env, &contract_id);

        let admin = Address::generate(&env);
        let new_admin = Address::generate(&env);
        client.initialize(&admin);

        client.transfer_admin(&admin, &new_admin);
        let effective_at = 1_000 + ADMIN_TRANSFER_TIMELOCK_SECS;
        assert_eq!(
            client.get_pending_admin_transfer(),
            Some(PendingAdmin {
                candidate: new_admin.clone(),
                effective_at,
                expires_at: effective_at + common::two_step::ACCEPTANCE_WINDOW_SECS,
            })
        );

        env.ledger().set_timestamp(effective_at - 1);
        assert_eq!(
            client.try_accept_admin_transfer(&new_admin),
            Err(Ok(ContractError::TimelockNotElapsed))
        );
        assert_eq!(client.get_admin(), admin);

        env.ledger().set_timestamp(effective_at);
        client.accept_admin_transfer(&new_admin);
        assert_eq!(client.get_admin(), new_admin);
    }

    #[test]
    fn test_admin_transfer_rejects_other_candidate() {
        let env = Env::default();
        env.mock_all_auths();

        let contract_id = env.register_contract(None, PausableContract);
        let client = PausableContractClient::new(&env, &contract_id);

        let admin = Address::generate(&env);
        let new_admin = Address::generate(&env);
        let intruder = Address::generate(&env);
        client.initialize(&admin);

        client.transfer_admin(&admin, &new_admin);
        env.ledger().set_timestamp(ADMIN_TRANSFER_TIMELOCK_SECS);

        assert!(client.try_accept_admin_transfer(&intruder).is_err());
        assert_eq!(client.get_admin(), admin);
    }

    #[test]
    fn test_cancel_admin_transfer() {
        let env = Env::default();
        env.mock_all_auths();

        let contract_id = env.register_contract(None, PausableContract);
        let client = PausableContractClient::new(&env, &contract_id);

        let admin = Address::generate(&env);
        let new_admin = Address::generate(&env);
        client.initialize(&admin);

        assert_eq!(
            client.try_cancel_admin_transfer(&admin),
            Err(Ok(ContractError::NoPendingAdminTransfer))
        );

        client.transfer_admin(&admin, &new_admin);
        client.cancel_admin_transfer(&admin);
        assert_eq!(client.get_pending_admin_transfer(), None);

        env.ledger().set_timestamp(ADMIN_TRANSFER_TIMELOCK_SECS);
        assert_eq!(
            client.try_accept_admin_transfer(&new_admin),
            Err(Ok(ContractError::NoPendingAdminTransfer))
        );
        assert_eq!(client.get_admin(), admin);
    }

    #[test]
    fn test_view_functions_when_paused() {
        let env = Env::default();
        env.mock_all_auths();

        let contract_id = env.register_contract(None, PausableContract);
        let client = PausableContractClient::new(&env, &contract_id);

        let admin = Address::generate(&env);
        let user = Address::generate(&env);

        client.initialize(&admin);
        client.deposit(&user, &1000);
        client.pause(&admin);

        // View functions should work even when paused
        assert_eq!(client.balance_of(&user), 1000);
        assert_eq!(client.total_supply(), 1000);
        assert!(client.paused());
        assert_eq!(client.get_admin(), admin);
    }

    #[test]
    fn test_deposit_match() {
        let env = Env::default();
        env.mock_all_auths();

        let contract_id = env.register_contract(None, PausableContract);
        let client = PausableContractClient::new(&env, &contract_id);

        let admin = Address::generate(&env);
        let player = Address::generate(&env);

        client.initialize(&admin);
        client.mint(&admin, &player, &1000);

        // Deposit into match escrow
        client.deposit_match(&player, &123, &500);

        // Check balances
        assert_eq!(client.balance_of(&player), 500);
        assert_eq!(client.total_supply(), 500);

        // Check escrow data
        let escrow = client.get_match_escrow(&123).unwrap();
        assert_eq!(escrow.player, player);
        assert_eq!(escrow.amount, 500);
    }

    #[test]
    fn test_admin_refund_match() {
        let env = Env::default();
        env.mock_all_auths();

        let contract_id = env.register_contract(None, PausableContract);
        let client = PausableContractClient::new(&env, &contract_id);

        let admin = Address::generate(&env);
        let player = Address::generate(&env);

        client.initialize(&admin);
        client.mint(&admin, &player, &1000);
        client.deposit_match(&player, &123, &500);

        // Admin refund match
        client.admin_refund_match(&admin, &123);

        // Check balances - player should have funds back
        assert_eq!(client.balance_of(&player), 1000);
        assert_eq!(client.total_supply(), 1000);

        // Check escrow data is removed
        assert!(client.get_match_escrow(&123).is_none());
    }

    #[test]
    #[should_panic]
    fn test_admin_refund_match_non_admin() {
        let env = Env::default();
        env.mock_all_auths();

        let contract_id = env.register_contract(None, PausableContract);
        let client = PausableContractClient::new(&env, &contract_id);

        let admin = Address::generate(&env);
        let non_admin = Address::generate(&env);
        let player = Address::generate(&env);

        client.initialize(&admin);
        client.mint(&admin, &player, &1000);
        client.deposit_match(&player, &123, &500);

        // Non-admin trying to refund should return ContractError::NotAdmin
        client.admin_refund_match(&non_admin, &123);
    }

    #[test]
    #[should_panic(expected = "Match escrow not found")]
    fn test_admin_refund_match_nonexistent() {
        let env = Env::default();
        env.mock_all_auths();

        let contract_id = env.register_contract(None, PausableContract);
        let client = PausableContractClient::new(&env, &contract_id);

        let admin = Address::generate(&env);

        client.initialize(&admin);

        // Trying to refund non-existent match should fail
        client.admin_refund_match(&admin, &999);
    }
}

// SC-105: timelocked upgrade path. The admin proposes new code with
// `propose_upgrade`; it can only be installed with `apply_upgrade` after
// `upgrade_timelock::UPGRADE_DELAY_SECS` (48 hours). Storage, timelock and
// events live in the shared `upgrade_timelock` crate.
#[contractimpl]
impl PausableContract {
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
    admin::get(env).expect("admin not set")
}

#[cfg(test)]
mod upgrade_test;
