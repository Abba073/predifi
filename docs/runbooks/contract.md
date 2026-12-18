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

Protocol design documents (approved designs for the issues below; each is the
normative reference for its area and includes reproducible validation commands):

- [409 — Stable semantic outcome identifiers](409-outcome-identifiers.md)
  (`OutcomeId` newtype, canonical encoding, uniqueness, event payloads, backfill
  migration).
- [410 — Claim expiry and unclaimed-funds disposition](410-claim-expiry.md)
  (claim deadline, outage extensions, residual-fund sink, conservation proof).
- [414 — Emergency cancellation compensation](414-emergency-cancel-compensation.md)
  (compensation matrix and atomic escrow conservation proof).
- [416 — Contract capability registry](416-capability-registry.md)
  (versioned registry schema, artifact-hash mismatch rejection, compatibility
  policy).

Creator bonds, per-market protocol revenue accounting, and end-to-end request
deadlines are specified in
[RFC 0002: Creator Bonds, Revenue Attribution, and Request Deadlines](../rfcs/0002-creator-bonds-revenue-and-deadlines.md).
That RFC is the normative reference for bond lifecycle, revenue reconciliation,
and deadline semantics; implementation approval requires contract maintainer
review and passing the invariant tests described there.

---

## CreatorBondLifecycle

**Owner:** contract-oncall · **Severity:** high

**User impact:** A market creator's refundable bond is held, refunded, or
forfeited incorrectly. Creators may see funds locked longer than expected, or
markets may be published without the bond that backs them.

**Model (see RFC 0002 for the normative rules):**
- A creator posts a refundable bond when creating a market. The bond is held
  by the contract, not by the backend, and is recorded per market ID.
- **Refund** is the default outcome: the bond returns to the creator when the
  market reaches a valid terminal state (resolved, or cancelled through the
  normal admin path) within the lifecycle window.
- **Forfeit** happens only on objectively verifiable outcomes, never on
  subjective judgement:
  1. the market is abandoned — it passes its resolution deadline with no
     resolution submitted and no admin cancellation; or
  2. the market is invalid — resolution is submitted with an invalid-market
     outcome that the contract can verify against its own state.
- Forfeited bonds are routed per RFC 0002 (treasury and/or LP compensation);
  the routing is fixed at forfeit time and is auditable on-chain.

**Appeals:**
1. A creator may appeal a forfeit within the appeal window defined in RFC 0002
   by submitting an on-chain appeal with the disputed market ID.
2. Appeals are reviewed by the contract maintainers using the evidence
   recorded on-chain (deadlines, resolution submissions, cancellation events).
   Off-chain evidence is not accepted as a basis for reversing a forfeit.
3. An upheld appeal returns the bond to the creator; a rejected appeal leaves
   the forfeit in place. Both outcomes emit an event so the backend can
   reconcile.

**Abuse resistance:**
- Bonds must be large enough to make spam markets uneconomic; the minimum is a
  contract parameter, not a backend setting.
- Bond amounts are per-market and immutable after creation, so a creator cannot
  reduce exposure after publishing.
- Forfeit triggers are derived only from contract state, so neither the backend
  nor an admin can forfeit a bond arbitrarily.
- Repeated abandonment by the same creator is visible on-chain and is the input
  to any future rate-limiting design; do not add off-chain blacklists as a
  mitigation.

**Accessibility impact:** creators must fund a bond before publishing, which
raises the cost of entry. Document the minimum bond and refund timeline in
creator-facing material whenever the parameter changes.

**Diagnosis:**
1. Compare the market's bond record on-chain with the backend's view:
   `GET /api/v1/pools/<id>` includes bond status when the backend is on a
   compatible release.
2. Check the market's resolution deadline and whether a resolution or
   cancellation event exists after it.
3. Check for appeal events on the market ID before assuming a forfeit is final.

**Safe mitigation:**
1. **Backend shows the wrong bond status:** roll back the backend release; do
   not attempt to move funds.
2. **Bond parameter misconfigured at deploy:** follow the contract change
   workflow in the [maintainer handbook](../maintainer-handbook.md). Do not
   change bond parameters on a live contract without maintainer approval.
3. **Suspected incorrect forfeit:** open an appeal per the process above
   rather than calling admin functions directly.

**Verification:** For a sample of recently created markets, the on-chain bond
record matches `GET /api/v1/pools/<id>`, and refund/forfeit events reconcile
with treasury balances.

**Rollback:** Restore the previous backend release or contract ID. Bond state
is on-chain and is not rolled back by a backend deploy.

**Escalation:** Page `@Web3Novalabs/maintainers` for any suspected incorrect
forfeit or appeal dispute. Otherwise, not mitigated in 30 minutes → secondary
contract-oncall and backend-oncall.

---

## PerMarketRevenueReconciliation

**Owner:** contract-oncall · **Severity:** medium

**User impact:** Protocol fees or referral allocations are attributed to the
wrong market, or the per-market view does not match treasury totals. Users are
not directly blocked, but revenue reporting and payouts become unauditable.

**Model (see RFC 0002 for the normative rules):**
- Every protocol fee and referral allocation is recorded against the
  originating market ID at the point the contract moves the tokens.
- The per-market view is derived from those records and must reconcile with
  actual token movements and with treasury totals over the same window.
- Reconciliation is a read-only operation; it never moves funds.

**Diagnosis:**
1. Compare the per-market totals for a window against treasury balance deltas
   for the same window.
2. Check for markets whose fees were recorded but whose token movement is
   missing (or vice versa) — this indicates a partial failure or a backend
   release that predates per-market attribution.
3. Check whether the contract was upgraded mid-window; attribution records
   before and after an upgrade may use different event shapes.

**Safe mitigation:**
1. **Attribution mismatch after a deploy:** roll back the backend release and
   re-run reconciliation for the affected window.
2. **Contract-side attribution bug:** do not adjust treasury balances manually.
   Follow the contract change workflow in the
   [maintainer handbook](../maintainer-handbook.md) for the forward fix.

**Verification:** Per-market fee and referral totals for the window equal the
treasury delta for the same window, and the reconciliation report is attached
to the incident.

**Rollback:** Restore the previous backend release; on-chain attribution
records are immutable.

**Escalation:** Not mitigated in 30 minutes → secondary contract-oncall and
backend-oncall. Escalate to maintainers if treasury totals themselves are
inconsistent.

---

## RequestDeadlinesInContractOperations

**Owner:** contract-oncall · **Severity:** medium

**User impact:** Contract reads and writes issued by the backend hang instead
of failing fast, tying up request handlers and connection pools. Users see
slow or stuck pages rather than a clear retryable error.

**Model (see RFC 0002 for the normative rules):**
- Each inbound request carries a deadline budget that is propagated to
  Postgres, Redis, and Soroban RPC calls. When the budget expires, in-flight
  work is cancelled and the caller receives a stable retryable error.
- Deadline expiry is not a contract failure: the contract state is unchanged
  and the operation can be retried safely.

**Diagnosis:**
1. Look for deadline-expiry errors in logs:
   `{job="predifi", service="backend"} |~ "(?i)(deadline|budget|timeout)" | level="WARN"`
2. Check whether expiries cluster on contract calls — that points at RPC
   latency, not at the contract.
3. Confirm the RPC provider's latency and error rate before assuming a
   contract-side problem.

**Safe mitigation:**
1. **RPC latency:** switch `PREDIFI_STELLAR_RPC_URL` to the backup provider
   and restart instances one at a time.
2. **Deadline budget too tight for a known-slow call:** raise the budget via
   configuration only after confirming the call is genuinely slow, and record
   the change in the incident.

**Verification:** Deadline-expiry rate returns to baseline and no request
handlers remain stuck past their budget.

**Rollback:** Restore the previous deadline configuration and restart.

**Escalation:** Not mitigated in 30 minutes → secondary contract-oncall and
backend-oncall.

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

## CapabilityRegistryMismatch

**Owner:** contract-oncall · **Severity:** high

**User impact:** The backend refuses to serve pool, resolution, or claim data
because the deployed contract's capability registry does not match the release
artifact the backend was built against. Reads fail closed; no funds are at
risk, but the app is unavailable for contract-backed views.

**Dashboards & queries:**
- Mismatches by reason: `sum by (reason) (rate(app_contract_capability_mismatch_total[5m]))`
- Registry probe: `GET /api/v1/health` (includes `contract.capability_registry`).
- Logs (Loki): `{job="predifi", service="backend"} |~ "(?i)(capability|registry|artifact)" | level="ERROR"`

**Diagnosis:**
1. Compare the `artifact_hash` reported by the contract with the hash embedded
   in the running backend release (see
   [416 — Contract capability registry](416-capability-registry.md)).
2. Check whether the contract was upgraded without a matching backend release,
   or the backend was rolled out ahead of the contract upgrade
   ([`docs/contract-upgrade-procedure.md`](../contract-upgrade-procedure.md)).
3. Check for a missing or unknown optional feature flag required by the backend
   (`required_features` in the registry).

**Safe mitigation:**
1. **Backend ahead of contract:** roll back the backend to the release matching
   the deployed contract's `artifact_hash`.
2. **Contract ahead of backend:** roll forward the backend to the release
   embedding the deployed contract's `artifact_hash`; do **not** downgrade the
   contract without maintainer approval.
3. Never bypass the mismatch check or disable registry validation in
   production configuration.

**Verification:** `app_contract_capability_mismatch_total` is flat for 10
minutes and `GET /api/v1/health` reports `contract.capability_registry.status = "ok"`.

**Rollback:** Restore the previous backend release (or contract ID
configuration) and restart.

**Escalation:** Not mitigated in 30 minutes → secondary contract-oncall and
backend-oncall; page `@Web3Novalabs/maintainers` if the contract's registry
entry points are missing or unreadable.
