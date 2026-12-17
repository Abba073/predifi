# Contract Runbooks

The backend reads Soroban contract state through `PREDIFI_STELLAR_RPC_URL` and
records those calls under `query_type` values containing `contract`. The
contract itself is authoritative ([ADR 0001](../adr/0001-contract-state-authoritative.md)).

For the schema and contract change workflow (including how contract interface
changes are proposed, reviewed, and rolled out) and for release sign-off
requirements, see the maintainer handbook:
[`docs/maintainer-handbook.md`](../maintainer-handbook.md). Any contract
interface change must follow that workflow before it reaches production.

Liquidity-provider accounting (shares, deposits, withdrawals, fee accrual,
rounding, loss allocation, and lifecycle edge cases) is specified in
[RFC 0001: Liquidity-Provider Accounting](../rfcs/0001-liquidity-provider-accounting.md).
That RFC is the normative reference for LP behaviour; implementation approval
requires contract maintainer review and passing conservation property tests as
described there.

---

## ContractInteractionFailures

**Owner:** contract-oncall · **Severity:** critical

**User impact:** The backend cannot read or verify contract state. Pool totals,
resolutions, and claim status in the app may not match the chain. Users can
still sign transactions with their wallet, but the app may show wrong numbers
before and after.

**Dashboards & queries:**
- Failures by call: `sum by (query_type) (rate(app_db_queries_total{query_type=~".*contract.*", result="error"}[5m]))`
- RPC health: `GET /api/v1/health` (Soroban `getHealth` result).
- Logs (Loki): `{job="predifi", service="backend"} |~ "(?i)(soroban|rpc|contract)" | level="ERROR"`

**Diagnosis:**
1. Check RPC health and the provider status page. Timeouts or 429s point at the
   RPC, not the contract.
2. Errors that decode to a contract error code → look up the code in
   [`docs/ERROR_HANDLING_REFERENCE.md`](../ERROR_HANDLING_REFERENCE.md).
3. Check whether the contract was upgraded or the configured contract ID changed
   recently ([`docs/contract-upgrade-procedure.md`](../contract-upgrade-procedure.md)).
   A changed interface breaks the backend's calls.
4. Check whether the contract is paused (admin action) — reads that require an
   active contract will fail.

**Safe mitigation:**
1. **RPC problem:** switch `PREDIFI_STELLAR_RPC_URL` to the backup provider and
   restart instances one at a time.
2. **Wrong contract ID after a deploy:** roll back the backend release or
   restore the previous contract ID configuration.
3. **Contract interface change:** roll back the backend to the last release
   compatible with the deployed contract. Do **not** call admin or upgrade
   functions on the contract as a mitigation without maintainer approval.
   Follow the schema and contract change workflow in the
   [maintainer handbook](../maintainer-handbook.md) for the forward fix, and
   obtain release sign-off as described there before shipping it.

**Verification:** Contract error rate is 0 for 10 minutes and
`GET /api/v1/pools/<id>` for a recently active pool matches the chain.

**Rollback:** Restore the original RPC URL or contract ID and restart.

**Escalation:** Immediately page `@Web3Novalabs/maintainers` if you suspect
the contract itself is misbehaving (unexpected state, failed invariant, paused
without notice). Otherwise, not mitigated in 30 minutes → secondary
contract-oncall and backend-oncall.

---

## Oracle Payload Verification and Signer Rotation (#405)

**Owner:** contract-oncall · **Severity:** high

**User impact:** Oracle price/resolution payloads are rejected or accepted
incorrectly. Markets may stay unresolved or resolve against stale data.

**Verification flow (on-chain):**
1. The oracle submits a payload containing the feed ID, asset, value,
   timestamp, and nonce, signed by an authorized signer key.
2. The contract adapter verifies the signature over a domain-separated digest
   (contract ID + network passphrase + payload type), so signatures cannot be
   replayed across contracts, networks, or payload types.
3. The contract rejects payloads whose timestamp is outside the accepted
   freshness window, whose asset does not match the target feed, or whose
   nonce has already been consumed (replay protection).
4. Only after all checks pass is the value written to feed state.

**Diagnosis:**
1. Check contract error codes in
   [`docs/ERROR_HANDLING_REFERENCE.md`](../ERROR_HANDLING_REFERENCE.md) for
   signature, timestamp, asset-mismatch, or replay failures.
2. Confirm the signer key used by the oracle matches the active signer set in
   contract state.
3. Confirm the oracle host clock is within the freshness window.

**Signer rotation procedure:**
1. Add the new signer key to the contract's authorized signer set (admin
   action, maintainer approval required).
2. Roll the oracle to sign with the new key; verify payloads are accepted.
3. Remove the old signer key from the authorized set.
4. Never remove the last active signer; rotation is additive first, then
   subtractive. Record the rotation in the change log.

**Safe mitigation:** Do not disable signature verification. If a signer is
compromised, rotate immediately per the procedure above and pause affected
feeds (see circuit breakers below).

**Validation:**
```bash
cargo test --manifest-path contracts/Cargo.toml oracle_signature
```

---

## Per-Feed Circuit Breakers and Recovery (#406)

**Owner:** contract-oncall · **Severity:** high

**User impact:** A feed is stale, discontinuous, paused, or recovering; markets
that depend on it must not resolve on unreliable data.

**Feed states (deterministic, bounded transitions):**
- `Active` → `Stale`: no fresh payload within the staleness window.
- `Active` → `Paused`: admin pause or detected discontinuity (jump beyond the
  configured bound).
- `Stale` → `Active`: a fresh, valid payload arrives.
- `Paused` → `Recovering`: admin resumes the feed.
- `Recovering` → `Active`: a configured number of consecutive valid payloads
  are observed.
- `Recovering` → `Paused`: another invalid/discontinuous payload is observed.

**Affected markets:** While a feed is `Stale`, `Paused`, or `Recovering`,
markets bound to that feed cannot resolve and challenge windows do not advance
on that feed's data. The state is exposed in contract reads so the backend and
app can surface it.

**Diagnosis:**
1. Read feed state from the contract and compare with the last payload
   timestamp.
2. Check oracle submission logs for gaps or out-of-bound jumps.
3. Confirm no admin pause is in effect.

**Recovery procedure:**
1. For `Stale`: restore oracle submissions; the feed returns to `Active` on the
   next valid payload.
2. For `Paused`: confirm the root cause (discontinuity or admin action), then
   resume to `Recovering` and let the consecutive-valid-payload threshold
   return it to `Active`.
3. Do not force `Active` directly; transitions are bounded by contract rules.

**Validation:**
```bash
cargo test --manifest-path contracts/Cargo.toml circuit_breaker
```

---

## Resolution Challenge Economic Rules (#407)

**Owner:** contract-oncall · **Severity:** high

**Protocol review gate:** Any change to bond amounts, refund/forfeit rules, or
no-contest handling requires protocol review and approval before
implementation. Do not deploy economic-rule changes without a recorded review.

**Rules:**
- Challengers post a bond bounded by configured min/max limits; the bond is
  escrowed for the duration of the challenge window.
- If the challenge succeeds, the challenger's bond is refunded (plus any
  configured reward) and the original resolution is overturned.
- If the challenge fails, the bond is forfeited per the configured outcome.
- If no contest is raised within the challenge window, the resolution stands
  and the window closes deterministically.
- If a challenge is withdrawn or the window expires without a decision, the
  no-contest path applies and bonds are returned per the documented rule.

**Diagnosis:** Check challenge state, bond escrow balance, and window
timestamps in contract reads. Confirm the bond amount is within configured
bounds.

**Safe mitigation:** Do not manually release or seize bonds outside the
contract's refund/forfeit paths. Escalate economic-rule anomalies to
`@Web3Novalabs/maintainers` for protocol review.

**Validation:**
```bash
cargo test --manifest-path contracts/Cargo.toml challenge_bond
```

---

## Commit-Reveal Voting for Multi-Oracle Resolution (#408)

**Owner:** contract-oncall · **Severity:** high

**User impact:** Multi-oracle resolutions may stall if commitments or reveals
are missing; markets stay unresolved until recovery.

**Flow:**
1. **Commit phase:** each oracle submits a commitment (hash of vote + salt)
   before the commit deadline. Commitments are stored without revealing votes.
2. **Reveal phase:** after the commit deadline and before the reveal deadline,
   each oracle reveals its vote and salt; the contract verifies the hash
   matches the stored commitment. Invalid reveals (bad hash, missing salt, or
   late reveal) are ignored and do not count toward quorum.
3. **Quorum accounting:** only valid reveals count. Once quorum is reached, the
   resolution is finalized deterministically from the revealed votes.
4. **Missed reveal quorum:** if the reveal deadline passes without quorum, the
   round enters a recovery state; the documented recovery path (re-run round or
   fallback resolution) applies. Do not finalize without quorum.

**Diagnosis:**
1. Read round state, commit count, valid reveal count, and deadlines from the
   contract.
2. Check oracle logs for missed commits, invalid reveals, or clock skew.

**Safe mitigation:** Do not bypass quorum or finalize manually. If the reveal
deadline is missed, follow the contract's recovery path and escalate to
`@Web3Novalabs/maintainers` if recovery does not complete.

**Validation:**
```bash
cargo test --manifest-path contracts/Cargo.toml commit_reveal
```
