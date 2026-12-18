#![no_std]
use soroban_sdk::{
    contract, contracterror, contractimpl, contracttype, panic_with_error, symbol_short, Address,
    BytesN, Env, Map, String, Symbol,
};

// AI NFT metadata structure
#[contracttype]
#[derive(Clone, Debug)]
pub struct AINFTMetadata {
    pub owner: Address,
    pub nft_id: u64,
    pub metadata_hash: BytesN<32>,  // IPFS/content hash
    pub personality_traits: String, // JSON describing personality
    pub created_at: u64,
    pub minter: Address, // Original minting user
}

// Contract storage keys
const ADMIN: Symbol = symbol_short!("ADMIN");
const NFT_COUNTER: Symbol = symbol_short!("NFT_CNT");
const LIVE_SUPPLY: Symbol = symbol_short!("LIVE_SUP");
const NFT_OWNERS: Symbol = symbol_short!("OWNERS");
const NFT_METADATA: Symbol = symbol_short!("METADATA");
const MINTER_REGISTRY: Symbol = symbol_short!("MINTER");
// Dynamic metadata (FE-10)
const METADATA_VERSION: Symbol = symbol_short!("META_VER");
// Pausable extension (SC-11)
const PAUSED: Symbol = symbol_short!("PAUSED");
// Optional supply cap (SC-137)
const MAX_SUPPLY: Symbol = symbol_short!("MAX_SUP");

// Contract errors
#[contracterror]
#[derive(Copy, Clone, Debug, Eq, PartialEq, PartialOrd, Ord)]
pub enum ContractError {
    NotAuthorized = 1,
    NFTNotFound = 2,
    InvalidMetadataHash = 3,
    AlreadyTransferred = 4,
    InvalidOwner = 5,
    MinterMismatch = 6,
    /// Contract is paused for emergency halt (SC-11)
    ContractPaused = 7,
    /// Contract has already been initialized
    AlreadyInitialized = 8,
    /// Caller is not the contract admin
    NotAdmin = 9,
    /// Contract is already paused
    AlreadyPaused = 10,
    /// Contract is not currently paused
    NotPaused = 11,
    /// A transfer must change the token owner
    SelfTransferNotAllowed = 12,
    /// Tokens cannot be transferred to the contract itself
    TransferToContract = 13,
    /// Minting would exceed the configured maximum supply
    MaxSupplyReached = 14,
    /// An already configured maximum supply cannot be raised or removed
    MaxSupplyCannotIncrease = 15,
}

#[contract]
pub struct AINFTContract;

#[contractimpl]
impl AINFTContract {
    /// Initialize the AI NFT contract with an admin address
    pub fn initialize(env: Env, admin: Address) {
        if env.storage().instance().has(&ADMIN) {
            panic_with_error!(&env, ContractError::AlreadyInitialized);
        }
        admin.require_auth();
        env.storage().instance().set(&ADMIN, &admin);
        env.storage().instance().set(&NFT_COUNTER, &0u64);
        env.storage().instance().set(&LIVE_SUPPLY, &0u64);
    }

    /// Get the current admin
    pub fn admin(env: Env) -> Address {
        env.storage().instance().get(&ADMIN).expect("Admin not set")
    }

    // ── Pausable extension (SC-11) ────────────────────────────────────────────

    /// Pause the contract — blocks all state-mutating operations.
    /// Only the contract admin may call this.
    pub fn pause(env: Env, caller: Address) {
        caller.require_auth();
        let admin: Address = env.storage().instance().get(&ADMIN).expect("Admin not set");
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
        let admin: Address = env.storage().instance().get(&ADMIN).expect("Admin not set");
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

    /// Mint a new AI NFT with metadata hash
    pub fn mint(
        env: Env,
        minter: Address,
        metadata_hash: BytesN<32>,
        personality_traits: String,
    ) -> Result<u64, ContractError> {
        Self::check_not_paused(&env);
        let admin = Self::admin(env.clone());
        admin.require_auth();
        minter.require_auth();

        // Enforce the optional supply cap before allocating an id. Burned
        // tokens leave the live supply, so they free capacity under the cap.
        let current_supply: u64 = env.storage().instance().get(&LIVE_SUPPLY).unwrap_or(0);
        if let Some(limit) = Self::max_supply(env.clone()) {
            if current_supply >= limit {
                return Err(ContractError::MaxSupplyReached);
            }
        }

        // NFT ids are monotonic; live supply is tracked separately so burns
        // never cause a later mint to reuse an existing token id.
        let nft_counter: u64 = env
            .storage()
            .instance()
            .get(&NFT_COUNTER)
            .unwrap_or(0)
            + 1;
        env.storage().instance().set(&NFT_COUNTER, &nft_counter);
        env.storage()
            .instance()
            .set(&LIVE_SUPPLY, &(current_supply + 1));

        // Create NFT metadata
        let nft = AINFTMetadata {
            owner: minter.clone(),
            nft_id: nft_counter,
            metadata_hash: metadata_hash.clone(),
            personality_traits: personality_traits.clone(),
            created_at: env.ledger().sequence() as u64,
            minter: minter.clone(),
        };

        // Store metadata with owner association
        let mut nft_metadata: Map<u64, AINFTMetadata> = env
            .storage()
            .instance()
            .get(&NFT_METADATA)
            .unwrap_or(Map::new(&env));
        nft_metadata.set(nft_counter, nft);
        env.storage().instance().set(&NFT_METADATA, &nft_metadata);

        // Record owner
        let mut owners: Map<u64, Address> = env
            .storage()
            .instance()
            .get(&NFT_OWNERS)
            .unwrap_or(Map::new(&env));
        owners.set(nft_counter, minter.clone());
        env.storage().instance().set(&NFT_OWNERS, &owners);

        // Record minter for this NFT
        let mut minter_registry: Map<u64, Address> = env
            .storage()
            .instance()
            .get(&MINTER_REGISTRY)
            .unwrap_or(Map::new(&env));
        minter_registry.set(nft_counter, minter.clone());
        env.storage()
            .instance()
            .set(&MINTER_REGISTRY, &minter_registry);

        // Emit NFT minted event
        env.events().publish(
            (symbol_short!("ai_nft"), symbol_short!("mint")),
            (nft_counter, minter, metadata_hash),
        );

        Ok(nft_counter)
    }

    /// Transfer NFT from current owner to a new owner
    pub fn transfer(env: Env, nft_id: u64, to: Address) -> Result<(), ContractError> {
        Self::check_not_paused(&env);
        let mut owners: Map<u64, Address> = env
            .storage()
            .instance()
            .get(&NFT_OWNERS)
            .ok_or(ContractError::NFTNotFound)?;

        let current_owner = owners.get(nft_id).ok_or(ContractError::NFTNotFound)?;
        current_owner.require_auth();

        if to == current_owner {
            return Err(ContractError::SelfTransferNotAllowed);
        }
        if to == env.current_contract_address() {
            return Err(ContractError::TransferToContract);
        }

        // Update owner in NFT_OWNERS
        owners.set(nft_id, to.clone());
        env.storage().instance().set(&NFT_OWNERS, &owners);

        // Update owner in NFT_METADATA
        let mut nft_metadata: Map<u64, AINFTMetadata> = env
            .storage()
            .instance()
            .get(&NFT_METADATA)
            .ok_or(ContractError::NFTNotFound)?;
        let mut nft = nft_metadata.get(nft_id).ok_or(ContractError::NFTNotFound)?;
        nft.owner = to.clone();
        nft_metadata.set(nft_id, nft);
        env.storage().instance().set(&NFT_METADATA, &nft_metadata);

        // Emit NFT transferred event
        env.events().publish(
            (symbol_short!("ai_nft"), symbol_short!("transfer")),
            (nft_id, current_owner, to),
        );

        Ok(())
    }

    /// Get the current owner of an NFT
    pub fn owner_of(env: Env, nft_id: u64) -> Result<Address, ContractError> {
        let owners: Map<u64, Address> = env
            .storage()
            .instance()
            .get(&NFT_OWNERS)
            .ok_or(ContractError::NFTNotFound)?;

        owners.get(nft_id).ok_or(ContractError::NFTNotFound)
    }

    /// Get the minter of an NFT (original creator)
    pub fn minter_of(env: Env, nft_id: u64) -> Result<Address, ContractError> {
        let minter_registry: Map<u64, Address> = env
            .storage()
            .instance()
            .get(&MINTER_REGISTRY)
            .ok_or(ContractError::NFTNotFound)?;

        minter_registry
            .get(nft_id)
            .ok_or(ContractError::MinterMismatch)
    }

    /// Get full metadata of an NFT
    pub fn metadata(env: Env, nft_id: u64) -> Result<AINFTMetadata, ContractError> {
        let nft_metadata: Map<u64, AINFTMetadata> = env
            .storage()
            .instance()
            .get(&NFT_METADATA)
            .ok_or(ContractError::NFTNotFound)?;

        nft_metadata.get(nft_id).ok_or(ContractError::NFTNotFound)
    }

    /// Get total number of live NFTs
    pub fn total_supply(env: Env) -> u64 {
        env.storage().instance().get(&LIVE_SUPPLY).unwrap_or(0)
    }

    /// Get the optional maximum number of live NFTs that may exist.
    pub fn max_supply(env: Env) -> Option<u64> {
        env.storage().instance().get(&MAX_SUPPLY)
    }

    /// Configure the optional maximum supply. The cap may be set once and can
    /// only be lowered afterwards; it can never be removed or raised.
    pub fn set_max_supply(
        env: Env,
        caller: Address,
        new_max_supply: Option<u64>,
    ) -> Result<(), ContractError> {
        caller.require_auth();
        if caller != Self::admin(env.clone()) {
            return Err(ContractError::NotAdmin);
        }
        Self::check_not_paused(&env);

        let current = Self::max_supply(env.clone());
        match (current, new_max_supply) {
            (None, Some(limit)) => {
                env.storage().instance().set(&MAX_SUPPLY, &limit);
            }
            (Some(current_limit), Some(new_limit)) => {
                if new_limit > current_limit {
                    return Err(ContractError::MaxSupplyCannotIncrease);
                }
                env.storage().instance().set(&MAX_SUPPLY, &new_limit);
            }
            (Some(_), None) => {
                return Err(ContractError::MaxSupplyCannotIncrease);
            }
            (None, None) => {}
        }

        env.events().publish(
            (symbol_short!("ai_nft"), symbol_short!("maxsup")),
            (caller, new_max_supply),
        );
        Ok(())
    }

    // ── Dynamic NFT Metadata (FE-10) ──────────────────────────────────────────

    /// Update the personality traits and metadata hash for an existing NFT.
    /// Only the current owner or the original minter may call this.
    pub fn update_metadata(
        env: Env,
        caller: Address,
        nft_id: u64,
        new_metadata_hash: BytesN<32>,
        new_personality_traits: String,
    ) -> Result<u64, ContractError> {
        Self::check_not_paused(&env);
        caller.require_auth();

        let mut nft_metadata: Map<u64, AINFTMetadata> = env
            .storage()
            .instance()
            .get(&NFT_METADATA)
            .ok_or(ContractError::NFTNotFound)?;
        let mut nft = nft_metadata.get(nft_id).ok_or(ContractError::NFTNotFound)?;

        let is_owner = nft.owner == caller;
        let is_minter = nft.minter == caller;
        if !is_owner && !is_minter {
            return Err(ContractError::NotAuthorized);
        }

        // Bump version
        let version: u64 = env.storage().instance().get(&METADATA_VERSION).unwrap_or(0);
        let new_version = version + 1;
        env.storage()
            .instance()
            .set(&METADATA_VERSION, &new_version);

        // Update NFT metadata
        nft.metadata_hash = new_metadata_hash.clone();
        nft.personality_traits = new_personality_traits.clone();
        nft_metadata.set(nft_id, nft);
        env.storage().instance().set(&NFT_METADATA, &nft_metadata);

        // Emit metadata updated event
        env.events().publish(
            (symbol_short!("ai_nft"), symbol_short!("meta_upd")),
            (nft_id, caller, new_version, new_metadata_hash),
        );

        Ok(new_version)
    }

    /// Get the current metadata version (incremented on each update)
    pub fn metadata_version(env: Env) -> u64 {
        env.storage().instance().get(&METADATA_VERSION).unwrap_or(0)
    }

    // ── Burn (SC-61) ────────────────────────────────────────────────────────

    /// Permanently retire an AI NFT. Only the current owner may burn it.
    /// Removes the NFT's owner, metadata, and minter-registry entries and
    /// decrements the total supply. The `nft_id` is not reused.
    pub fn burn(env: Env, owner: Address, nft_id: u64) -> Result<(), ContractError> {
        Self::check_not_paused(&env);
        owner.require_auth();

        let mut owners: Map<u64, Address> = env
            .storage()
            .instance()
            .get(&NFT_OWNERS)
            .ok_or(ContractError::NFTNotFound)?;
        let current_owner = owners.get(nft_id).ok_or(ContractError::NFTNotFound)?;
        if current_owner != owner {
            return Err(ContractError::NotAuthorized);
        }

        // Remove owner entry
        owners.remove(nft_id);
        env.storage().instance().set(&NFT_OWNERS, &owners);

        // Remove metadata entry
        let mut nft_metadata: Map<u64, AINFTMetadata> = env
            .storage()
            .instance()
            .get(&NFT_METADATA)
            .ok_or(ContractError::NFTNotFound)?;
        nft_metadata.remove(nft_id);
        env.storage().instance().set(&NFT_METADATA, &nft_metadata);

        // Remove minter registry entry
        let mut minter_registry: Map<u64, Address> = env
            .storage()
            .instance()
            .get(&MINTER_REGISTRY)
            .unwrap_or(Map::new(&env));
        minter_registry.remove(nft_id);
        env.storage()
            .instance()
            .set(&MINTER_REGISTRY, &minter_registry);

        // Decrement live supply; NFT ids are never reused.
        let supply: u64 = env.storage().instance().get(&LIVE_SUPPLY).unwrap_or(0);
        if supply > 0 {
            env.storage().instance().set(&LIVE_SUPPLY, &(supply - 1));
        }

        // Emit burn event
        env.events().publish(
            (symbol_short!("ai_nft"), symbol_short!("burn")),
            (nft_id, owner),
        );

        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use soroban_sdk::testutils::{Address as _, Events as _};
    use soroban_sdk::{Address, BytesN, Env};

    #[test]
    fn test_ai_nft_mint_and_transfer() {
        let env = Env::default();
        env.mock_all_auths();

        let admin = Address::generate(&env);
        let minter = Address::generate(&env);
        let new_owner = Address::generate(&env);

        // Initialize contract
        let contract_id = env.register_contract(None, AINFTContract);
        let client = AINFTContractClient::new(&env, &contract_id);
        client.initialize(&admin);

        // Create metadata hash
        let metadata_hash: BytesN<32> = BytesN::from_array(&env, &[1u8; 32]);
        let personality = String::from_str(&env, "creative_artist_robot");

        // Mint NFT
        let nft_id = client
            .mint(&minter, &metadata_hash, &personality);
        assert_eq!(nft_id, 1u64);

        // Verify owner
        let owner = client.owner_of(&nft_id);
        assert_eq!(owner, minter);

        // Verify minter is recorded
        let minter_addr = client.minter_of(&nft_id);
        assert_eq!(minter_addr, minter);

        // Verify metadata includes minter
        let nft_meta = client.metadata(&nft_id);
        assert_eq!(nft_meta.minter, minter);
        assert_eq!(nft_meta.metadata_hash, metadata_hash);
        assert_eq!(nft_meta.personality_traits, personality);

        // Transfer to new owner
        client.transfer(&nft_id, &new_owner);

        // Verify new owner
        let new_owner_check = client.owner_of(&nft_id);
        assert_eq!(new_owner_check, new_owner);

        // Verify metadata owner is also updated
        let nft_meta_after = client.metadata(&nft_id);
        assert_eq!(nft_meta_after.owner, new_owner);

        // Verify minter is still the original minter
        let minter_check = client.minter_of(&nft_id);
        assert_eq!(minter_check, minter);

        // Verify total supply
        assert_eq!(client.total_supply(), 1u64);
    }

    #[test]
    fn test_multiple_nft_minting() {
        let env = Env::default();
        env.mock_all_auths();

        let admin = Address::generate(&env);
        let minter1 = Address::generate(&env);
        let minter2 = Address::generate(&env);

        let contract_id = env.register_contract(None, AINFTContract);
        let client = AINFTContractClient::new(&env, &contract_id);
        client.initialize(&admin);

        let metadata_hash1: BytesN<32> = BytesN::from_array(&env, &[1u8; 32]);
        let metadata_hash2: BytesN<32> = BytesN::from_array(&env, &[2u8; 32]);

        // Mint first NFT
        let nft_id1 = client
            .mint(&minter1, &metadata_hash1, &String::from_str(&env, "bot1"));

        // Mint second NFT with different minter
        let nft_id2 = client
            .mint(&minter2, &metadata_hash2, &String::from_str(&env, "bot2"));

        assert_eq!(nft_id1, 1u64);
        assert_eq!(nft_id2, 2u64);

        // Verify each NFT has correct minter and metadata
        let minter1_check = client.minter_of(&nft_id1);
        assert_eq!(minter1_check, minter1);

        let minter2_check = client.minter_of(&nft_id2);
        assert_eq!(minter2_check, minter2);

        let meta1 = client.metadata(&nft_id1);
        let meta2 = client.metadata(&nft_id2);

        assert_eq!(meta1.minter, minter1);
        assert_eq!(meta1.metadata_hash, metadata_hash1);

        assert_eq!(meta2.minter, minter2);
        assert_eq!(meta2.metadata_hash, metadata_hash2);

        // Total supply should be 2
        assert_eq!(client.total_supply(), 2u64);
    }

    #[test]
    fn test_metadata_hash_association() {
        let env = Env::default();
        env.mock_all_auths();

        let admin = Address::generate(&env);
        let minter = Address::generate(&env);

        let contract_id = env.register_contract(None, AINFTContract);
        let client = AINFTContractClient::new(&env, &contract_id);
        client.initialize(&admin);

        // Create specific metadata hash
        let metadata_hash: BytesN<32> = BytesN::from_array(&env, &[42u8; 32]);
        let personality = String::from_str(&env, "philosophical_ai");

        // Mint with specific hash
        let nft_id = client
            .mint(&minter, &metadata_hash, &personality);

        // Verify metadata hash is correctly stored and associated with minter
        let retrieved = client.metadata(&nft_id);
        assert_eq!(retrieved.metadata_hash, metadata_hash);
        assert_eq!(retrieved.minter, minter);
        assert_eq!(retrieved.owner, minter);
        assert_eq!(retrieved.personality_traits, personality);
    }

    // ── Pausable / SC-11 Tests ────────────────────────────────────────────────

    /// mint is blocked when the contract is paused.
    #[test]
    fn test_pause_blocks_mint() {
        let env = Env::default();
        env.mock_all_auths();

        let admin = Address::generate(&env);
        let minter = Address::generate(&env);

        let contract_id = env.register_contract(None, AINFTContract);
        let client = AINFTContractClient::new(&env, &contract_id);
        client.initialize(&admin);
        client.pause(&admin);

        let metadata_hash: BytesN<32> = BytesN::from_array(&env, &[1u8; 32]);
        let personality = String::from_str(&env, "blocked_bot");

        let result = client.try_mint(&minter, &metadata_hash, &personality);
        assert!(result.is_err(), "mint should fail when paused");
    }

    /// transfer is blocked when the contract is paused.
    #[test]
    fn test_pause_blocks_transfer() {
        let env = Env::default();
        env.mock_all_auths();

        let admin = Address::generate(&env);
        let minter = Address::generate(&env);
        let new_owner = Address::generate(&env);

        let contract_id = env.register_contract(None, AINFTContract);
        let client = AINFTContractClient::new(&env, &contract_id);
        client.initialize(&admin);

        // Mint while not yet paused
        let metadata_hash: BytesN<32> = BytesN::from_array(&env, &[2u8; 32]);
        let nft_id = client
            .mint(&minter, &metadata_hash, &String::from_str(&env, "live_bot"));

        // Pause and verify transfer is blocked
        client.pause(&admin);
        let result = client.try_transfer(&nft_id, &new_owner);
        assert!(result.is_err(), "transfer should fail when paused");
    }

    /// After unpausing, mint and transfer work again.
    #[test]
    fn test_unpause_resumes_mint_and_transfer() {
        let env = Env::default();
        env.mock_all_auths();

        let admin = Address::generate(&env);
        let minter = Address::generate(&env);
        let new_owner = Address::generate(&env);

        let contract_id = env.register_contract(None, AINFTContract);
        let client = AINFTContractClient::new(&env, &contract_id);
        client.initialize(&admin);
        client.pause(&admin);

        let metadata_hash: BytesN<32> = BytesN::from_array(&env, &[3u8; 32]);
        // mint blocked while paused
        assert!(client
            .try_mint(&minter, &metadata_hash, &String::from_str(&env, "bot"))
            .is_err());

        client.unpause(&admin);

        // Now mint succeeds
        let nft_id = client
            .mint(&minter, &metadata_hash, &String::from_str(&env, "bot"));
        assert_eq!(client.owner_of(&nft_id), minter);

        // And transfer succeeds
        client.transfer(&nft_id, &new_owner);
        assert_eq!(client.owner_of(&nft_id), new_owner);
    }

    // ── Burn / SC-61 Tests ────────────────────────────────────────────────────

    /// The owner can burn their own NFT; storage is cleaned up and supply decrements.
    #[test]
    fn test_burn_removes_nft_and_decrements_supply() {
        let env = Env::default();
        env.mock_all_auths();

        let admin = Address::generate(&env);
        let minter = Address::generate(&env);

        let contract_id = env.register_contract(None, AINFTContract);
        let client = AINFTContractClient::new(&env, &contract_id);
        client.initialize(&admin);

        let metadata_hash: BytesN<32> = BytesN::from_array(&env, &[7u8; 32]);
        let personality = String::from_str(&env, "burnable_bot");
        let nft_id = client
            .mint(&minter, &metadata_hash, &personality);

        assert_eq!(client.total_supply(), 1u64);

        client.burn(&minter, &nft_id);

        assert_eq!(client.total_supply(), 0u64);
        assert!(client.try_owner_of(&nft_id).is_err());
        assert!(client.try_metadata(&nft_id).is_err());
    }

    /// A non-owner calling burn is rejected.
    #[test]
    fn test_burn_rejects_non_owner() {
        let env = Env::default();
        env.mock_all_auths();

        let admin = Address::generate(&env);
        let minter = Address::generate(&env);
        let attacker = Address::generate(&env);

        let contract_id = env.register_contract(None, AINFTContract);
        let client = AINFTContractClient::new(&env, &contract_id);
        client.initialize(&admin);

        let metadata_hash: BytesN<32> = BytesN::from_array(&env, &[8u8; 32]);
        let nft_id = client
            .mint(
                &minter,
                &metadata_hash,
                &String::from_str(&env, "protected_bot"),
            );

        let result = client.try_burn(&attacker, &nft_id);
        assert!(
            result.is_err(),
            "burn should fail when caller is not the owner"
        );

        // NFT should be untouched
        assert_eq!(client.owner_of(&nft_id), minter);
        assert_eq!(client.total_supply(), 1u64);
    }

    /// Burning a nonexistent NFT fails with NFTNotFound.
    #[test]
    fn test_burn_nonexistent_nft_fails() {
        let env = Env::default();
        env.mock_all_auths();

        let admin = Address::generate(&env);
        let caller = Address::generate(&env);

        let contract_id = env.register_contract(None, AINFTContract);
        let client = AINFTContractClient::new(&env, &contract_id);
        client.initialize(&admin);

        let result = client.try_burn(&caller, &999u64);
        assert!(result.is_err(), "burning a nonexistent NFT should fail");
    }

    /// burn is blocked when the contract is paused.
    #[test]
    fn test_pause_blocks_burn() {
        let env = Env::default();
        env.mock_all_auths();

        let admin = Address::generate(&env);
        let minter = Address::generate(&env);

        let contract_id = env.register_contract(None, AINFTContract);
        let client = AINFTContractClient::new(&env, &contract_id);
        client.initialize(&admin);

        let metadata_hash: BytesN<32> = BytesN::from_array(&env, &[9u8; 32]);
        let nft_id = client
            .mint(
                &minter,
                &metadata_hash,
                &String::from_str(&env, "pausable_bot"),
            );

        client.pause(&admin);
        let result = client.try_burn(&minter, &nft_id);
        assert!(result.is_err(), "burn should fail when paused");
    }

    #[test]
    fn test_transfer_rejects_self_and_contract_recipients() {
        let env = Env::default();
        env.mock_all_auths();

        let admin = Address::generate(&env);
        let minter = Address::generate(&env);

        let contract_id = env.register_contract(None, AINFTContract);
        let client = AINFTContractClient::new(&env, &contract_id);
        client.initialize(&admin);

        let metadata_hash: BytesN<32> = BytesN::from_array(&env, &[10u8; 32]);
        let nft_id = client
            .mint(&minter, &metadata_hash, &String::from_str(&env, "safe_bot"));

        let events_before = env.events().all().len();
        assert!(client.try_transfer(&nft_id, &minter).is_err());
        assert!(client.try_transfer(&nft_id, &contract_id).is_err());
        assert_eq!(env.events().all().len(), events_before);
        assert_eq!(client.owner_of(&nft_id), minter);
    }

    #[test]
    fn test_max_supply_caps_mints_and_cannot_be_raised() {
        let env = Env::default();
        env.mock_all_auths();

        let admin = Address::generate(&env);
        let minter = Address::generate(&env);
        let outsider = Address::generate(&env);

        let contract_id = env.register_contract(None, AINFTContract);
        let client = AINFTContractClient::new(&env, &contract_id);
        client.initialize(&admin);

        assert_eq!(client.max_supply(), None);
        assert!(client
            .try_set_max_supply(&outsider, &Some(2u64))
            .is_err());
        client.set_max_supply(&admin, &Some(2u64));
        assert_eq!(client.max_supply(), Some(2u64));

        let metadata_hash: BytesN<32> = BytesN::from_array(&env, &[11u8; 32]);
        client
            .mint(&minter, &metadata_hash, &String::from_str(&env, "one"));
        client
            .mint(&minter, &metadata_hash, &String::from_str(&env, "two"));
        assert!(client
            .try_mint(&minter, &metadata_hash, &String::from_str(&env, "three"))
            .is_err());
        assert_eq!(client.total_supply(), 2u64);

        assert!(client
            .try_set_max_supply(&admin, &Some(3u64))
            .is_err());
        assert!(client
            .try_set_max_supply(&admin, &Option::<u64>::None)
            .is_err());
        client.set_max_supply(&admin, &Some(1u64));
        assert_eq!(client.max_supply(), Some(1u64));
        assert!(client
            .try_mint(&minter, &metadata_hash, &String::from_str(&env, "four"))
            .is_err());
    }

    #[test]
    fn test_burn_frees_capacity_and_does_not_reuse_token_id() {
        let env = Env::default();
        env.mock_all_auths();

        let admin = Address::generate(&env);
        let minter = Address::generate(&env);

        let contract_id = env.register_contract(None, AINFTContract);
        let client = AINFTContractClient::new(&env, &contract_id);
        client.initialize(&admin);
        client.set_max_supply(&admin, &Some(2u64));

        let metadata_hash: BytesN<32> = BytesN::from_array(&env, &[12u8; 32]);
        let first = client.mint(
            &minter,
            &metadata_hash,
            &String::from_str(&env, "first"),
        );
        client.mint(
            &minter,
            &metadata_hash,
            &String::from_str(&env, "second"),
        );
        assert!(client
            .try_mint(&minter, &metadata_hash, &String::from_str(&env, "blocked"))
            .is_err());

        client.burn(&minter, &first);
        assert_eq!(client.total_supply(), 1u64);

        let third = client.mint(
            &minter,
            &metadata_hash,
            &String::from_str(&env, "third"),
        );
        assert_eq!(third, 3u64);
        assert_eq!(client.total_supply(), 2u64);
        assert!(client
            .try_mint(&minter, &metadata_hash, &String::from_str(&env, "blocked"))
            .is_err());
    }
}

// SC-105: timelocked upgrade path. The admin proposes new code with
// `propose_upgrade`; it can only be installed with `apply_upgrade` after
// `upgrade_timelock::UPGRADE_DELAY_SECS` (48 hours). Storage, timelock and
// events live in the shared `upgrade_timelock` crate.
#[contractimpl]
impl AINFTContract {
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
    env.storage().instance().get(&ADMIN).expect("admin not set")
}

#[cfg(test)]
mod upgrade_test;
