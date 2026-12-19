# Arbiter Escrow Contract

`arbiter_escrow` locks equal stakes from two players and resolves disputes with
a 2-of-3 Fair Play Arbiter panel.

## Dispute evidence (SC-141, #1754)

`dispute_match(match_id, caller, evidence_hash)` requires a 32-byte SHA-256 hash
of the off-chain evidence bundle (game PGN, engine report, screenshots, etc.).
Only the hash is stored on-chain:

- `MatchEscrow.evidence_hash` is included in `get_escrow` and in the `dispute`
  event.
- Evidence itself must remain off-chain; use content-addressed storage (for
  example IPFS) and publish the SHA-256 digest in the dispute event so arbiters
  can pin and audit the same bundle later.
- Escrows that were never disputed expose a zero hash.

## Replacing an unresponsive arbiter (SC-140, #1753)

`replace_arbiter(match_id, admin, old, new)` is admin-only and only valid while
the escrow is `Disputed`, before `arbitration_deadline`, and when `old` has not
voted. The new address must not already be on the panel and must not be one of
the players. A successful call emits `arbiter_replaced(match_id) -> (old, new)`.
The arbitration deadline is never extended, so replacement must happen promptly.
