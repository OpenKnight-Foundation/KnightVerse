# AI NFT Contract

The `ai_nft` Soroban contract mints AI NFTs, tracks their owners and original
minters, and supports transfers, metadata updates, and burns.

## Current sale and royalty behavior

The contract currently supports owner transfers, approved-spender transfers via
`transfer_from`, and operator transfers via `operator_transfer`; it has no sale
or payment entry point and does not store or pay royalties. A transfer changes
the NFT owner without a payment. The original minter is recorded separately
from the current owner.

`mint` and `update_metadata` limit `personality_traits` to 1,024 UTF-8 bytes.
Longer values are rejected with `PersonalityTraitsTooLong` before they are
stored.

## Collection metadata (SC-135, #1748)

`initialize_with_metadata(admin, name, symbol, base_uri)` records the
collection `name`, `symbol`, and `base_uri`. The read-only `name()`, `symbol()`,
`base_uri()`, and `token_uri(nft_id)` entry points expose this data; contracts
initialized with the legacy `initialize` entry point return defaults. Only the
admin may call `set_base_uri`, which emits an event for indexers. `token_uri`
appends the decimal token id to the base URI and returns `NFTNotFound` for
unknown ids.

## Token and operator approvals (SC-133, #1746/#1747)

Owners may call `approve(owner, spender, nft_id, expiration_ledger)` to allow a
single transfer by that spender; `get_approved(nft_id)` returns the approved
address while the ledger is before the expiration. `transfer_from` consumes the
approval and fails with `NotApproved` if it is missing, expired, or used by a
different spender.

`set_approval_for_all(owner, operator, approved)` grants or revokes an operator
for all tokens owned by `owner`; `is_approved_for_all(owner, operator)` exposes
the flag, and `operator_transfer` uses it. Self-approval is rejected with
`InvalidOperator`. Both approval forms live in persistent storage with a
100,000-ledger threshold and 500,000-ledger TTL extension. Every transfer and
burn clears any per-token approval.

## Transfers and supply cap

`transfer` rejects a no-op transfer to the current owner and a transfer to the
contract address itself with distinct typed errors.

`set_max_supply` optionally caps the number of live NFTs. The cap can be set
once by the admin and can only be lowered afterwards; it cannot be removed or
raised. Burned tokens are removed from `total_supply`, so they free capacity
under the cap.

## Royalty follow-up (SC-119, #1578)

The royalty work tracked by [SC-119](https://github.com/OpenKnight-Foundation/KnightVerse/issues/1578)
is not implemented yet. Its acceptance criteria are:

- Store a royalty recipient and royalty rate in basis points for each token.
  The minter is the default recipient, and the rate must be capped.
- Add a `sell` or `transfer_with_payment` entry point that transfers the NFT
  and pays the royalty as part of the sale.
- Add tests for the royalty configuration and payment behavior.

The existing `transfer` entry point is a free transfer, not a sale. Do not
assume that it pays a royalty.

## Development

Run the contract tests from the `contracts` directory:

```bash
cargo test -p ai_nft
```
