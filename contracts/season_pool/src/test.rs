use super::*;
extern crate std;
use soroban_sdk::{
    testutils::{Address as _, Events as _, Ledger as _},
    token::{Client as TokenClient, StellarAssetClient},
    xdr::ToXdr,
    Address, Bytes, BytesN, Env, IntoVal, TryIntoVal, Vec,
};

const START_TS: u64 = 1_000_000;
const CLAIM_WINDOW: u64 = 7 * 24 * 60 * 60;

struct TestContext {
    env: Env,
    contract_id: Address,
    admin: Address,
    token: Address,
    sponsor_a: Address,
    sponsor_b: Address,
    player_1: Address,
    player_2: Address,
    player_3: Address,
    outsider: Address,
}

fn client(ctx: &TestContext) -> SeasonPoolContractClient<'_> {
    SeasonPoolContractClient::new(&ctx.env, &ctx.contract_id)
}

fn token_client(ctx: &TestContext) -> TokenClient<'_> {
    TokenClient::new(&ctx.env, &ctx.token)
}

fn balance_of(ctx: &TestContext, who: &Address) -> i128 {
    token_client(ctx).balance(who)
}

fn setup() -> TestContext {
    let env = Env::default();
    env.mock_all_auths();
    env.ledger().set_timestamp(START_TS);

    let contract_id = env.register_contract(None, SeasonPoolContract);
    let admin = Address::generate(&env);

    let token_issuer = Address::generate(&env);
    let token_contract = env.register_stellar_asset_contract_v2(token_issuer);
    let token = token_contract.address();

    let sponsor_a = Address::generate(&env);
    let sponsor_b = Address::generate(&env);
    let player_1 = Address::generate(&env);
    let player_2 = Address::generate(&env);
    let player_3 = Address::generate(&env);
    let outsider = Address::generate(&env);

    let asset_admin = StellarAssetClient::new(&env, &token);
    asset_admin.mint(&sponsor_a, &1_000_000);
    asset_admin.mint(&sponsor_b, &1_000_000);

    SeasonPoolContractClient::new(&env, &contract_id).initialize(&admin, &token);

    TestContext {
        env,
        contract_id,
        admin,
        token,
        sponsor_a,
        sponsor_b,
        player_1,
        player_2,
        player_3,
        outsider,
    }
}

// =============================================================================
// MERKLE HELPERS (mirror the contract encoding)
// =============================================================================

fn leaf_of(env: &Env, player: &Address, amount: i128) -> BytesN<32> {
    let mut payload = player.to_xdr(env);
    payload.append(&Bytes::from_slice(env, &amount.to_be_bytes()));
    env.crypto().sha256(&payload).into()
}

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

fn build_levels(env: &Env, leaves: &[BytesN<32>]) -> std::vec::Vec<std::vec::Vec<BytesN<32>>> {
    let mut levels = std::vec![leaves.to_vec()];
    while levels.last().unwrap().len() > 1 {
        let current = levels.last().unwrap();
        let mut next = std::vec::Vec::new();
        let mut i = 0;
        while i < current.len() {
            let left = current[i].clone();
            let right = if i + 1 < current.len() {
                current[i + 1].clone()
            } else {
                current[i].clone()
            };
            next.push(hash_pair(env, &left, &right));
            i += 2;
        }
        levels.push(next);
    }
    levels
}

fn proof_for(env: &Env, levels: &[std::vec::Vec<BytesN<32>>], mut index: usize) -> Vec<BytesN<32>> {
    let mut proof = Vec::new(env);
    for level in &levels[..levels.len() - 1] {
        let sibling = if index.is_multiple_of(2) {
            if index + 1 < level.len() {
                level[index + 1].clone()
            } else {
                level[index].clone()
            }
        } else {
            level[index - 1].clone()
        };
        proof.push_back(sibling);
        index /= 2;
    }
    proof
}

fn root_of(levels: &[std::vec::Vec<BytesN<32>>]) -> BytesN<32> {
    levels.last().unwrap()[0].clone()
}

/// Build a 3-player tree and return `(root, proofs for player 1/2/3)`.
fn three_player_tree(
    ctx: &TestContext,
    amounts: (i128, i128, i128),
) -> (BytesN<32>, [Vec<BytesN<32>>; 3]) {
    let leaves = [
        leaf_of(&ctx.env, &ctx.player_1, amounts.0),
        leaf_of(&ctx.env, &ctx.player_2, amounts.1),
        leaf_of(&ctx.env, &ctx.player_3, amounts.2),
    ];
    let levels = build_levels(&ctx.env, &leaves);
    let proofs = [
        proof_for(&ctx.env, &levels, 0),
        proof_for(&ctx.env, &levels, 1),
        proof_for(&ctx.env, &levels, 2),
    ];
    (root_of(&levels), proofs)
}

fn fund_default(ctx: &TestContext, season_id: u64) {
    let c = client(ctx);
    c.fund_pool(&season_id, &ctx.sponsor_a, &6_000);
    c.fund_pool(&season_id, &ctx.sponsor_b, &4_000);
}

// =============================================================================
// INITIALIZATION & ADMIN
// =============================================================================

#[test]
fn initialize_sets_admin_and_token() {
    let ctx = setup();
    let c = client(&ctx);
    assert_eq!(c.get_admin(), ctx.admin);
    assert_eq!(c.get_token(), ctx.token);
    assert_eq!(c.default_claim_window(), DEFAULT_CLAIM_WINDOW_SECS);
}

#[test]
fn double_initialize_rejected() {
    let ctx = setup();
    let c = client(&ctx);
    let other = Address::generate(&ctx.env);
    assert!(c.try_initialize(&other, &ctx.token).is_err());
    assert_eq!(c.get_admin(), ctx.admin);
}

#[test]
fn transfer_admin_moves_role_and_rejects_non_admin() {
    let ctx = setup();
    let c = client(&ctx);
    let new_admin = Address::generate(&ctx.env);
    let outsider = ctx.outsider.clone();

    assert!(c.try_transfer_admin(&outsider, &new_admin).is_err());
    c.transfer_admin(&ctx.admin, &new_admin);
    assert_eq!(c.get_admin(), new_admin);

    // old admin can no longer post roots
    let root = BytesN::from_array(&ctx.env, &[9u8; 32]);
    fund_default(&ctx, 1);
    assert!(c
        .try_post_merkle_root(&1, &ctx.admin, &root, &CLAIM_WINDOW)
        .is_err());
    c.post_merkle_root(&1, &new_admin, &root, &CLAIM_WINDOW);
}

#[test]
fn calls_before_initialize_rejected() {
    let env = Env::default();
    env.mock_all_auths();
    let id = env.register_contract(None, SeasonPoolContract);
    let c = SeasonPoolContractClient::new(&env, &id);
    let who = Address::generate(&env);
    assert!(c.try_get_admin().is_err());
    assert!(c.try_get_token().is_err());
    assert!(c.try_fund_pool(&1, &who, &100).is_err());
}

// =============================================================================
// SPONSOR FUNDING
// =============================================================================

#[test]
fn sponsors_fund_pool_and_balance_is_tracked() {
    let ctx = setup();
    let c = client(&ctx);
    fund_default(&ctx, 7);

    let season = c.get_season(&7).unwrap();
    assert_eq!(season.total_funded, 10_000);
    assert_eq!(season.total_claimed, 0);
    assert_eq!(season.sponsor_count, 2);
    assert_eq!(season.status, SeasonStatus::Funding);
    assert_eq!(c.contribution_of(&7, &ctx.sponsor_a), 6_000);
    assert_eq!(c.contribution_of(&7, &ctx.sponsor_b), 4_000);
    assert_eq!(balance_of(&ctx, &ctx.contract_id), 10_000);
    assert_eq!(balance_of(&ctx, &ctx.sponsor_a), 994_000);
    assert_eq!(balance_of(&ctx, &ctx.sponsor_b), 996_000);
}

#[test]
fn sponsor_can_fund_same_season_multiple_times() {
    let ctx = setup();
    let c = client(&ctx);
    c.fund_pool(&3, &ctx.sponsor_a, &1_000);
    c.fund_pool(&3, &ctx.sponsor_a, &2_500);

    let season = c.get_season(&3).unwrap();
    assert_eq!(season.total_funded, 3_500);
    assert_eq!(season.sponsor_count, 1);
    assert_eq!(c.contribution_of(&3, &ctx.sponsor_a), 3_500);
    assert_eq!(balance_of(&ctx, &ctx.contract_id), 3_500);
}

#[test]
fn seasons_are_independent() {
    let ctx = setup();
    let c = client(&ctx);
    c.fund_pool(&1, &ctx.sponsor_a, &1_000);
    c.fund_pool(&2, &ctx.sponsor_b, &2_000);

    assert_eq!(c.get_season(&1).unwrap().total_funded, 1_000);
    assert_eq!(c.get_season(&2).unwrap().total_funded, 2_000);
    assert_eq!(c.contribution_of(&1, &ctx.sponsor_b), 0);
    assert_eq!(c.contribution_of(&2, &ctx.sponsor_a), 0);
    assert!(c.get_season(&99).is_none());
}

#[test]
fn zero_and_negative_funding_rejected() {
    let ctx = setup();
    let c = client(&ctx);
    assert!(c.try_fund_pool(&1, &ctx.sponsor_a, &0).is_err());
    assert!(c.try_fund_pool(&1, &ctx.sponsor_a, &-5).is_err());
    assert!(c.get_season(&1).is_none());
    assert_eq!(balance_of(&ctx, &ctx.contract_id), 0);
}

// =============================================================================
// MERKLE ROOT POSTING
// =============================================================================

#[test]
fn post_root_requires_admin_and_funds() {
    let ctx = setup();
    let c = client(&ctx);
    let root = BytesN::from_array(&ctx.env, &[7u8; 32]);

    // no funds yet
    assert!(c
        .try_post_merkle_root(&1, &ctx.admin, &root, &CLAIM_WINDOW)
        .is_err());

    fund_default(&ctx, 1);

    // outsider cannot post
    assert!(c
        .try_post_merkle_root(&1, &ctx.outsider, &root, &CLAIM_WINDOW)
        .is_err());

    // zero claim window rejected
    assert!(c.try_post_merkle_root(&1, &ctx.admin, &root, &0).is_err());

    c.post_merkle_root(&1, &ctx.admin, &root, &CLAIM_WINDOW);
    let season = c.get_season(&1).unwrap();
    assert_eq!(season.status, SeasonStatus::Claimable);
    assert_eq!(season.merkle_root, root);
    assert_eq!(season.claim_deadline, START_TS + CLAIM_WINDOW);
    assert_eq!(season.finalized_at, START_TS);
}

#[test]
fn root_cannot_be_posted_twice() {
    let ctx = setup();
    let c = client(&ctx);
    fund_default(&ctx, 1);
    let root = BytesN::from_array(&ctx.env, &[7u8; 32]);
    c.post_merkle_root(&1, &ctx.admin, &root, &CLAIM_WINDOW);

    let other = BytesN::from_array(&ctx.env, &[8u8; 32]);
    assert!(c
        .try_post_merkle_root(&1, &ctx.admin, &other, &CLAIM_WINDOW)
        .is_err());
    assert_eq!(c.get_season(&1).unwrap().merkle_root, root);
}

#[test]
fn funding_is_closed_after_root_posted() {
    let ctx = setup();
    let c = client(&ctx);
    fund_default(&ctx, 1);
    let root = BytesN::from_array(&ctx.env, &[7u8; 32]);
    c.post_merkle_root(&1, &ctx.admin, &root, &CLAIM_WINDOW);

    assert!(c.try_fund_pool(&1, &ctx.sponsor_a, &1_000).is_err());
    assert_eq!(c.get_season(&1).unwrap().total_funded, 10_000);
    assert_eq!(balance_of(&ctx, &ctx.contract_id), 10_000);
}

// =============================================================================
// CLAIMS
// =============================================================================

#[test]
fn players_claim_with_valid_proofs_and_double_claim_is_rejected() {
    let ctx = setup();
    let c = client(&ctx);
    fund_default(&ctx, 1);
    let amounts = (5_000, 3_000, 2_000);
    let (root, proofs) = three_player_tree(&ctx, amounts);
    c.post_merkle_root(&1, &ctx.admin, &root, &CLAIM_WINDOW);

    c.claim(&1, &ctx.player_1, &amounts.0, &proofs[0]);
    assert!(c.has_claimed(&1, &ctx.player_1));
    assert_eq!(balance_of(&ctx, &ctx.player_1), 5_000);
    assert_eq!(c.get_season(&1).unwrap().total_claimed, 5_000);
    assert_eq!(balance_of(&ctx, &ctx.contract_id), 5_000);

    // second claim for the same player is rejected and moves no funds
    assert!(c
        .try_claim(&1, &ctx.player_1, &amounts.0, &proofs[0])
        .is_err());
    assert_eq!(balance_of(&ctx, &ctx.player_1), 5_000);

    // the other players can still claim
    c.claim(&1, &ctx.player_2, &amounts.1, &proofs[1]);
    c.claim(&1, &ctx.player_3, &amounts.2, &proofs[2]);
    assert_eq!(balance_of(&ctx, &ctx.player_2), 3_000);
    assert_eq!(balance_of(&ctx, &ctx.player_3), 2_000);
    assert_eq!(balance_of(&ctx, &ctx.contract_id), 0);
    assert_eq!(c.get_season(&1).unwrap().total_claimed, 10_000);
}

#[test]
fn single_player_tree_claims_with_empty_proof() {
    let ctx = setup();
    let c = client(&ctx);
    c.fund_pool(&1, &ctx.sponsor_a, &1_000);
    let leaf = leaf_of(&ctx.env, &ctx.player_1, 1_000);
    let empty_proof = Vec::new(&ctx.env);
    c.post_merkle_root(&1, &ctx.admin, &leaf, &CLAIM_WINDOW);

    c.claim(&1, &ctx.player_1, &1_000, &empty_proof);
    assert_eq!(balance_of(&ctx, &ctx.player_1), 1_000);
    assert_eq!(balance_of(&ctx, &ctx.contract_id), 0);
}

#[test]
fn claim_rejects_wrong_amount_wrong_player_and_bad_proof() {
    let ctx = setup();
    let c = client(&ctx);
    fund_default(&ctx, 1);
    let amounts = (5_000, 3_000, 2_000);
    let (root, proofs) = three_player_tree(&ctx, amounts);
    c.post_merkle_root(&1, &ctx.admin, &root, &CLAIM_WINDOW);

    // wrong amount
    assert!(c.try_claim(&1, &ctx.player_1, &4_999, &proofs[0]).is_err());
    // wrong player using player 1's proof
    assert!(c
        .try_claim(&1, &ctx.outsider, &amounts.0, &proofs[0])
        .is_err());
    // tampered proof
    let mut bad_proof = proofs[0].clone();
    bad_proof.set(0, BytesN::from_array(&ctx.env, &[0u8; 32]));
    assert!(c
        .try_claim(&1, &ctx.player_1, &amounts.0, &bad_proof)
        .is_err());
    // truncated proof
    let mut short_proof = Vec::new(&ctx.env);
    short_proof.push_back(proofs[0].get(0).unwrap());
    assert!(c
        .try_claim(&1, &ctx.player_1, &amounts.0, &short_proof)
        .is_err());

    // nothing was paid or marked
    assert!(!c.has_claimed(&1, &ctx.player_1));
    assert_eq!(balance_of(&ctx, &ctx.player_1), 0);
    assert_eq!(c.get_season(&1).unwrap().total_claimed, 0);
}

#[test]
fn claim_rejects_zero_or_negative_amount() {
    let ctx = setup();
    let c = client(&ctx);
    fund_default(&ctx, 1);
    let amounts = (5_000, 3_000, 2_000);
    let (root, proofs) = three_player_tree(&ctx, amounts);
    c.post_merkle_root(&1, &ctx.admin, &root, &CLAIM_WINDOW);

    assert!(c.try_claim(&1, &ctx.player_1, &0, &proofs[0]).is_err());
    assert!(c.try_claim(&1, &ctx.player_1, &-1, &proofs[0]).is_err());
}

#[test]
fn claim_before_root_posted_rejected() {
    let ctx = setup();
    let c = client(&ctx);
    fund_default(&ctx, 1);
    let proof = Vec::new(&ctx.env);
    assert!(c.try_claim(&1, &ctx.player_1, &1_000, &proof).is_err());
}

#[test]
fn claim_for_missing_season_rejected() {
    let ctx = setup();
    let c = client(&ctx);
    let proof = Vec::new(&ctx.env);
    assert!(c.try_claim(&42, &ctx.player_1, &1_000, &proof).is_err());
}

#[test]
fn claim_after_deadline_rejected() {
    let ctx = setup();
    let c = client(&ctx);
    fund_default(&ctx, 1);
    let amounts = (5_000, 3_000, 2_000);
    let (root, proofs) = three_player_tree(&ctx, amounts);
    c.post_merkle_root(&1, &ctx.admin, &root, &CLAIM_WINDOW);

    ctx.env.ledger().set_timestamp(START_TS + CLAIM_WINDOW);

    assert!(c
        .try_claim(&1, &ctx.player_1, &amounts.0, &proofs[0])
        .is_err());
    assert_eq!(balance_of(&ctx, &ctx.player_1), 0);
}

#[test]
fn claim_cannot_exceed_pool() {
    let ctx = setup();
    let c = client(&ctx);
    c.fund_pool(&1, &ctx.sponsor_a, &1_000);
    // root promises 2_000 even though only 1_000 was funded
    let leaves = [leaf_of(&ctx.env, &ctx.player_1, 2_000)];
    let levels = build_levels(&ctx.env, &leaves);
    let root = root_of(&levels);
    let proofs = [proof_for(&ctx.env, &levels, 0)];
    c.post_merkle_root(&1, &ctx.admin, &root, &CLAIM_WINDOW);

    assert!(c.try_claim(&1, &ctx.player_1, &2_000, &proofs[0]).is_err());
    assert_eq!(balance_of(&ctx, &ctx.player_1), 0);
}

// =============================================================================
// UNCLAIMED REFUNDS
// =============================================================================

#[test]
fn unclaimed_funds_return_to_sponsors_pro_rata() {
    let ctx = setup();
    let c = client(&ctx);
    fund_default(&ctx, 1);
    let amounts = (2_000, 3_000, 2_000);
    let (root, proofs) = three_player_tree(&ctx, amounts);
    c.post_merkle_root(&1, &ctx.admin, &root, &CLAIM_WINDOW);

    // player 1 claims 2_000; 8_000 remains unclaimed
    c.claim(&1, &ctx.player_1, &amounts.0, &proofs[0]);
    let sponsor_a_start = balance_of(&ctx, &ctx.sponsor_a);
    let sponsor_b_start = balance_of(&ctx, &ctx.sponsor_b);

    // refund before the deadline is rejected
    assert!(c.try_refund_unclaimed(&1).is_err());

    ctx.env.ledger().set_timestamp(START_TS + CLAIM_WINDOW);
    c.refund_unclaimed(&1);

    // A put in 60% (6_000/10_000), B put in 40%: they share the 8_000 unclaimed
    assert_eq!(balance_of(&ctx, &ctx.sponsor_a) - sponsor_a_start, 4_800);
    assert_eq!(balance_of(&ctx, &ctx.sponsor_b) - sponsor_b_start, 3_200);
    assert_eq!(c.get_season(&1).unwrap().status, SeasonStatus::Refunded);
    // only rounding dust (none here) stays in the contract
    assert_eq!(balance_of(&ctx, &ctx.contract_id), 0);

    // claims and a second refund are rejected after refund
    assert!(c
        .try_claim(&1, &ctx.player_2, &amounts.1, &proofs[1])
        .is_err());
    assert!(c.try_refund_unclaimed(&1).is_err());
    assert_eq!(balance_of(&ctx, &ctx.player_2), 0);
}

#[test]
fn refund_when_nobody_claimed_returns_full_contributions() {
    let ctx = setup();
    let c = client(&ctx);
    fund_default(&ctx, 1);
    let root = BytesN::from_array(&ctx.env, &[3u8; 32]);
    c.post_merkle_root(&1, &ctx.admin, &root, &CLAIM_WINDOW);

    ctx.env.ledger().set_timestamp(START_TS + CLAIM_WINDOW + 1);
    c.refund_unclaimed(&1);

    assert_eq!(balance_of(&ctx, &ctx.sponsor_a), 1_000_000);
    assert_eq!(balance_of(&ctx, &ctx.sponsor_b), 1_000_000);
    assert_eq!(balance_of(&ctx, &ctx.contract_id), 0);
    assert_eq!(c.get_season(&1).unwrap().status, SeasonStatus::Refunded);
}

#[test]
fn refund_when_everything_claimed_moves_no_funds() {
    let ctx = setup();
    let c = client(&ctx);
    fund_default(&ctx, 1);
    let amounts = (5_000, 3_000, 2_000);
    let (root, proofs) = three_player_tree(&ctx, amounts);
    c.post_merkle_root(&1, &ctx.admin, &root, &CLAIM_WINDOW);
    c.claim(&1, &ctx.player_1, &amounts.0, &proofs[0]);
    c.claim(&1, &ctx.player_2, &amounts.1, &proofs[1]);
    c.claim(&1, &ctx.player_3, &amounts.2, &proofs[2]);

    let sponsor_a_start = balance_of(&ctx, &ctx.sponsor_a);
    let sponsor_b_start = balance_of(&ctx, &ctx.sponsor_b);
    ctx.env.ledger().set_timestamp(START_TS + CLAIM_WINDOW);
    c.refund_unclaimed(&1);

    assert_eq!(balance_of(&ctx, &ctx.sponsor_a), sponsor_a_start);
    assert_eq!(balance_of(&ctx, &ctx.sponsor_b), sponsor_b_start);
    assert_eq!(balance_of(&ctx, &ctx.contract_id), 0);
    assert_eq!(c.get_season(&1).unwrap().status, SeasonStatus::Refunded);
}

#[test]
fn refund_rejects_missing_and_still_funding_seasons() {
    let ctx = setup();
    let c = client(&ctx);
    assert!(c.try_refund_unclaimed(&1).is_err());

    fund_default(&ctx, 2);
    ctx.env
        .ledger()
        .set_timestamp(START_TS + CLAIM_WINDOW + 100);
    // root never posted, so there is nothing to refund against
    assert!(c.try_refund_unclaimed(&2).is_err());
}

#[test]
fn refund_handles_multiple_contributions_from_one_sponsor() {
    let ctx = setup();
    let c = client(&ctx);
    c.fund_pool(&1, &ctx.sponsor_a, &2_000);
    c.fund_pool(&1, &ctx.sponsor_b, &2_000);
    c.fund_pool(&1, &ctx.sponsor_a, &1_000);
    let root = BytesN::from_array(&ctx.env, &[4u8; 32]);
    c.post_merkle_root(&1, &ctx.admin, &root, &CLAIM_WINDOW);

    ctx.env.ledger().set_timestamp(START_TS + CLAIM_WINDOW);
    c.refund_unclaimed(&1);

    assert_eq!(balance_of(&ctx, &ctx.sponsor_a), 1_000_000);
    assert_eq!(balance_of(&ctx, &ctx.sponsor_b), 1_000_000);
    assert_eq!(balance_of(&ctx, &ctx.contract_id), 0);
}

// =============================================================================
// EVENTS
// =============================================================================

#[test]
fn funding_root_claim_and_refund_emit_events() {
    let ctx = setup();
    let c = client(&ctx);
    c.fund_pool(&1, &ctx.sponsor_a, &5_000);

    let events = ctx.env.events().all();
    let last = events.last().unwrap();
    assert_eq!(
        last.1,
        (symbol_short!("fund"), 1u64, ctx.sponsor_a.clone()).into_val(&ctx.env)
    );
    let fund_data: (i128, i128) = last.2.try_into_val(&ctx.env).unwrap();
    assert_eq!(fund_data, (5_000, 5_000));
    let leaf = leaf_of(&ctx.env, &ctx.player_1, 5_000);
    let root = leaf.clone();
    c.post_merkle_root(&1, &ctx.admin, &root, &CLAIM_WINDOW);
    let last = ctx.env.events().all().last().unwrap();
    assert_eq!(last.1, (symbol_short!("root"), 1u64).into_val(&ctx.env));
    let root_data: (BytesN<32>, u64) = last.2.try_into_val(&ctx.env).unwrap();
    assert_eq!(root_data, (root.clone(), START_TS + CLAIM_WINDOW));

    c.claim(&1, &ctx.player_1, &5_000, &Vec::new(&ctx.env));
    let last = ctx.env.events().all().last().unwrap();
    assert_eq!(
        last.1,
        (symbol_short!("claim"), 1u64, ctx.player_1.clone()).into_val(&ctx.env)
    );

    ctx.env.ledger().set_timestamp(START_TS + CLAIM_WINDOW);
    c.refund_unclaimed(&1);
    let last = ctx.env.events().all().last().unwrap();
    assert_eq!(last.1, (symbol_short!("closed"), 1u64).into_val(&ctx.env));
}
