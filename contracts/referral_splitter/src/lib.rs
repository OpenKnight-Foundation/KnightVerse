#![no_std]
//! SC-54: Decentralized Referral & Affiliate Commission Splitter
//!
//! Records permanent on-chain referee→referrer bindings and automatically
//! splits a configurable fee percentage to the referrer on every wager.
//! Self-referral loops are rejected at registration time.
<<<<<<< HEAD
<<<<<<< HEAD
=======
>>>>>>> 9df5c231b175040dc761dfddb915e1599cf2161e

use soroban_sdk::{
    contract, contractimpl, contracttype, contracterror, panic_with_error,
    Address, Env, Vec,
<<<<<<< HEAD
=======
//!
//! Commissions are accrued by [`ReferralSplitter::settle_wager`] and paid out
//! on-chain by [`ReferralSplitter::withdraw_earnings`], which performs a real
//! `token::Client` transfer of the referrer's full balance and zeroes it.

use soroban_sdk::{
    contract, contracterror, contractimpl, contracttype, panic_with_error, symbol_short, token,
    Address, Env,
>>>>>>> 5a02c90040abc29fc279b25bc44388a542015a5f
=======
>>>>>>> 9df5c231b175040dc761dfddb915e1599cf2161e
};

/// Fee denominator: commission_bps / 10_000 = commission fraction.
const FEE_DENOMINATOR: i128 = 10_000;

#[contracttype]
pub enum DataKey {
    /// admin address
    Admin,
    /// referrer for a given referee address
    Referrer(Address),
<<<<<<< HEAD
<<<<<<< HEAD
    /// cumulative earnings for a referrer
=======
    /// withdrawable commission balance for a referrer
>>>>>>> 5a02c90040abc29fc279b25bc44388a542015a5f
=======
    /// cumulative earnings for a referrer
>>>>>>> 9df5c231b175040dc761dfddb915e1599cf2161e
    Earnings(Address),
    /// configurable commission in basis points (e.g. 1000 = 10%)
    CommissionBps,
    /// only this address may settle wagers (e.g. game_contract)
    SettlementCaller,
}

#[contracterror]
#[derive(Copy, Clone, Debug, Eq, PartialEq)]
pub enum Error {
    AlreadyInitialized = 1,
    NotAdmin = 2,
    /// Referee already has a referrer registered
    AlreadyReferred = 3,
    /// Self-referral is forbidden
    SelfReferral = 4,
    InvalidAmount = 5,
    InvalidCommission = 6,
    /// No settlement caller has been configured
    NotInitialized = 7,
    /// Caller is not the configured settlement caller
    NotSettlementCaller = 8,
}

/// Read the admin without panicking with an opaque host error (#1567).
fn read_admin(env: &Env) -> Address {
    env.storage()
        .instance()
        .get(&DataKey::Admin)
        .unwrap_or_else(|| panic_with_error!(env, Error::NotInitialized))
}

#[contract]
pub struct ReferralSplitter;

#[contractimpl]
impl ReferralSplitter {
    /// Initialise the contract; sets admin and commission in basis points.
    pub fn initialize(env: Env, admin: Address, commission_bps: u32) {
        if env.storage().instance().has(&DataKey::Admin) {
            panic_with_error!(&env, Error::AlreadyInitialized);
        }
        if commission_bps > 10_000 {
            panic_with_error!(&env, Error::InvalidCommission);
        }
        admin.require_auth();
        env.storage().instance().set(&DataKey::Admin, &admin);
        env.storage()
            .instance()
            .set(&DataKey::CommissionBps, &commission_bps);
    }

    /// Configure the single address allowed to settle wagers (#1554).
    pub fn set_settlement_caller(env: Env, caller: Address) {
        read_admin(&env).require_auth();
        env.storage()
            .instance()
            .set(&DataKey::SettlementCaller, &caller);
    }

    /// Register a referee→referrer binding. Permanent once set; self-referral rejected.
    pub fn register_referral(env: Env, referee: Address, referrer: Address) {
        referee.require_auth();
        if referee == referrer {
            panic_with_error!(&env, Error::SelfReferral);
        }
        let key = DataKey::Referrer(referee.clone());
        if env.storage().persistent().has(&key) {
            panic_with_error!(&env, Error::AlreadyReferred);
        }
        env.storage().persistent().set(&key, &referrer);
    }

    /// Settle a wager of `amount` stroops. Splits commission to the referrer
<<<<<<< HEAD
<<<<<<< HEAD
    /// (if one exists) and returns the referrer's cut. Emits a referral_earnings event.
=======
    /// (if one exists) and returns the referrer's cut, which is credited to
    /// their withdrawable balance. Emits a referral_earnings event.
    ///
    /// This is accounting only: the accrued balance is moved on-chain by
    /// [`ReferralSplitter::withdraw_earnings`].
>>>>>>> 5a02c90040abc29fc279b25bc44388a542015a5f
=======
    /// (if one exists) and returns the referrer's cut. Emits a referral_earnings event.
>>>>>>> 9df5c231b175040dc761dfddb915e1599cf2161e
    pub fn settle_wager(env: Env, referee: Address, amount: i128) -> i128 {
        // #1554: only the admin-configured settlement contract can credit
        // earnings; an arbitrary caller must not be able to inflate them.
        let settlement_caller: Address = env
            .storage()
            .instance()
            .get(&DataKey::SettlementCaller)
            .unwrap_or_else(|| panic_with_error!(&env, Error::NotInitialized));
        settlement_caller.require_auth();

        if amount <= 0 {
            panic_with_error!(&env, Error::InvalidAmount);
        }
        let referrer: Option<Address> = env.storage().persistent().get(&DataKey::Referrer(referee));
        if let Some(ref r) = referrer {
            let bps: u32 = env
                .storage()
                .instance()
                .get(&DataKey::CommissionBps)
                .unwrap_or(1_000);
            let cut = amount * (bps as i128) / FEE_DENOMINATOR;
            if cut > 0 {
                let prev: i128 = env
                    .storage()
                    .persistent()
                    .get(&DataKey::Earnings(r.clone()))
                    .unwrap_or(0);
                env.storage()
                    .persistent()
                    .set(&DataKey::Earnings(r.clone()), &(prev + cut));
<<<<<<< HEAD
                env.events().publish(
<<<<<<< HEAD
<<<<<<< HEAD
                    (soroban_sdk::symbol_short!("ref_earn"),),
=======
                    (symbol_short!("ref_earn"),),
>>>>>>> 5a02c90040abc29fc279b25bc44388a542015a5f
=======
                    (soroban_sdk::symbol_short!("ref_earn"),),
>>>>>>> 9df5c231b175040dc761dfddb915e1599cf2161e
                    (r.clone(), cut),
                );
=======
                env.events()
                    .publish((symbol_short!("ref_earn"),), (r.clone(), cut));
>>>>>>> de91cf5ef56310eb6db63898b4497ba8d25ff178
                return cut;
            }
        }
        0
    }

<<<<<<< HEAD
<<<<<<< HEAD
    /// Returns cumulative earnings for a referrer.
=======
    /// Withdraw a referrer's entire accrued commission balance in `token`.
    ///
    /// Requires the referrer's authorisation and transfers the full
    /// [`ReferralSplitter::get_earnings`] balance from this contract to the
    /// referrer using a real `token::Client` transfer. The balance is zeroed
    /// *before* the transfer (checks-effects-interactions) so a repeated or
    /// re-entrant call cannot double-pay.
    ///
    /// Withdrawing with nothing accrued is a no-op that returns `0` — it does
    /// not panic and does not move any funds. Returns the amount paid out.
    pub fn withdraw_earnings(env: Env, referrer: Address, token: Address) -> i128 {
        referrer.require_auth();

        let key = DataKey::Earnings(referrer.clone());
        let balance: i128 = env.storage().persistent().get(&key).unwrap_or(0);
        if balance <= 0 {
            return 0;
        }

        // Effects before interactions: zero the balance so the external call
        // can never be replayed into a second payout.
        env.storage().persistent().set(&key, &0i128);

        token::Client::new(&env, &token).transfer(
            &env.current_contract_address(),
            &referrer,
            &balance,
        );

        env.events()
            .publish((symbol_short!("ref_wd"),), (referrer, token, balance));

        balance
    }

    /// Returns the withdrawable commission balance for a referrer.
>>>>>>> 5a02c90040abc29fc279b25bc44388a542015a5f
=======
    /// Returns cumulative earnings for a referrer.
>>>>>>> 9df5c231b175040dc761dfddb915e1599cf2161e
    pub fn get_earnings(env: Env, referrer: Address) -> i128 {
        env.storage()
            .persistent()
            .get(&DataKey::Earnings(referrer))
            .unwrap_or(0)
    }

    /// Returns the referrer registered for a referee, if any.
    pub fn get_referrer(env: Env, referee: Address) -> Option<Address> {
        env.storage().persistent().get(&DataKey::Referrer(referee))
    }
<<<<<<< HEAD
<<<<<<< HEAD
}
=======

    /// Returns the configured commission in basis points.
    pub fn get_commission_bps(env: Env) -> u32 {
        env.storage()
            .instance()
            .get(&DataKey::CommissionBps)
            .unwrap_or(1_000)
    }
}

#[cfg(test)]
mod test;
<<<<<<< HEAD
>>>>>>> 5a02c90040abc29fc279b25bc44388a542015a5f
=======
}
>>>>>>> 9df5c231b175040dc761dfddb915e1599cf2161e
=======

// SC-105: timelocked upgrade path. The admin proposes new code with
// `propose_upgrade`; it can only be installed with `apply_upgrade` after
// `upgrade_timelock::UPGRADE_DELAY_SECS` (48 hours). Storage, timelock and
// events live in the shared `upgrade_timelock` crate.
#[contractimpl]
impl ReferralSplitter {
    /// Admin only. Records `wasm_hash` as the pending upgrade (restarting the
    /// timelock if one was already pending) and returns the timestamp from
    /// which it can be applied. Emits `("upg_prop", wasm_hash) -> eta`.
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
}

fn sc105_admin(env: &Env) -> Address {
    env.storage()
        .instance()
        .get(&DataKey::Admin)
        .expect("admin not set")
}

#[cfg(test)]
mod upgrade_test;
>>>>>>> cc555c29dc3d051162f3d88e97de74e0c910604f
