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

## Protocol Change Gates

The following protocol changes are gated on an approved design and on
reproducible validation evidence attached to the pull request. None of them
authorise a change to deployed authority or a live-network deployment as part
of routine validation.

### #403 — Threshold multisignature control for protocol administration

**Status:** design-gated. Single-key control of high-impact administrative
actions (upgrade, pause/unpause, parameter changes, treasury and fee
configuration) is replaced by a reviewed threshold model only after the design
below is approved.

**Affected boundaries:** contract admin authority and its storage keys, the
contract interface for admin entry points, the backend's admin/operator tooling,
and the deployment scripts that set the admin address.

**Design requirements (must be captured before implementation):**

- **Enrollment:** how signers are added, the initial threshold, the minimum
  signer count, and the quorum rule (e.g. `m` of `n`). Enrollment must be an
  explicit, auditable contract call, not an implicit side effect of deployment.
- **Rotation:** how a signer is removed or replaced, how the threshold is
  changed, and the invariant that rotation cannot transiently drop the effective
  quorum below the approved minimum.
- **Emergency recovery:** the documented path when signers are lost or
  compromised, including who may invoke it, what it can do, and how it is
  logged and reviewed after the fact.
- **Compatibility gate:** the versioned rollout plan — how the contract
  interface change is proposed, reviewed, and deployed alongside the backend,
  and how the previous single-key authority is retired without a window in
  which neither model is authoritative.

**Validation evidence required in the PR:**

- Unit and integration tests covering enrollment, rotation, threshold changes,
  and emergency recovery, including the negative cases (below-threshold
  approvals rejected, duplicate signers rejected, rotation that would violate
  the minimum quorum rejected).
- A reproducible local run (e.g. `cargo test` for the contract crate plus the
  backend contract test suite) with the exact commands and their output
  recorded in the PR description.
- Confirmation that no production keys, secrets, or live-network transactions
  are included.

### #404 — Bonded oracle participation and slashing economics

**Status:** design-gated. Oracle participation remains opt-in; no bond is
required until the design is approved and a migration plan is reviewed.

**Affected boundaries:** oracle registration and stake accounting in contract
storage, the resolution path that consumes oracle reports, the backend's oracle
indexing and reporting, and operator documentation for running an oracle.

**Design requirements (must be captured before implementation):**

- **Opt-in bond model:** bond asset, minimum bond size, lock and unbonding
  periods, and how a bonded oracle differs from an unbonded one in the
  resolution path.
- **Objective fault criteria:** the deterministic, on-chain-checkable
  conditions that constitute a slashable fault (e.g. conflicting reports for
  the same market, a report that contradicts settled on-chain state, missed
  reporting deadlines). Subjective judgements must not be slashable.
- **Evidence:** what is recorded on-chain to support a slash, how long it is
  retained, and how a third party can verify it from chain state alone.
- **Appeal rights:** who may appeal, the window, the authority that decides,
  and the guarantee that funds are not irreversibly moved before the appeal
  window closes.
- **Accounting invariants:** conservation of bonded funds across
  bond/slash/unbond, no double-slash of the same fault, and that slashed funds
  have a defined destination.
- **Migration plan:** how existing unbonded oracles transition, whether
  participation is grandfathered, and the versioned rollout.

**Validation evidence required in the PR:**

- Property tests for the accounting invariants (conservation, no double-slash,
  appeal-window protection) and unit tests for each fault criterion, including
  the case where a report is correct but late.
- A reproducible local run of the contract and backend test suites, with
  commands and output recorded in the PR description.
- Confirmation that no production keys, secrets, or live-network transactions
  are included.

### #411 — Deterministic contract-side settlement quote view

**Status:** implementation-ready once the parity tests below exist.

**Affected boundaries:** a new read-only contract view (quote) entry point, the
settlement/claim code path it must share, and any backend or frontend caller
that displays an estimate.

**Requirements:**

- The quote view is **read-only** and has no state-mutating side effects.
- Fee computation, rounding, and eligibility checks in the quote must be
  produced by the **same code path** as settlement, not a parallel
  reimplementation. Any divergence is a bug.
- The quote must be deterministic: identical inputs produce identical outputs
  regardless of caller, ledger time within the same validity window, or
  invocation order.
- Eligibility semantics (e.g. already-claimed, expired, paused, insufficient
  balance) must match the claim path exactly, including the error surfaced.

**Parity guarantee and validation evidence required in the PR:**

- A test that, for a matrix of inputs (including rounding boundaries, zero and
  maximum amounts, and each ineligible state), asserts the quote output equals
  the amount actually transferred by a successful claim, and that ineligible
  inputs fail identically on both paths.
- A reproducible local run of the contract test suite with the exact commands
  and output recorded in the PR description.
- Documentation of the quote entry point in the contract interface reference,
  including that it is an estimate and that settlement remains authoritative.

### #412 — Bounded token-decimals discovery

**Status:** implementation-ready once the bounds and fallback behaviour below
are tested.

**Affected boundaries:** token metadata reads used for display, the backend's
amount formatting, and any API field that renders a human-readable amount.

**Requirements:**

- Decimals are discovered from token metadata **only for display**. All
  settlement, accounting, and storage continue to use integer base units and
  must never depend on the discovered decimals value.
- Metadata reads are **bounded**: a maximum decimals value, a maximum metadata
  payload size, and a bounded number of retries/timeouts. Out-of-range or
  malformed metadata is rejected rather than clamped silently.
- **Missing metadata:** the system falls back to a documented default (or
  renders base units with an explicit "unknown decimals" marker) and never
  blocks settlement or claims.
- **Changed metadata:** if a token's reported decimals change after
  configuration, the change is detected and surfaced to operators; stored
  base-unit amounts are unaffected and no historical amount is reinterpreted.
- Amount safety is preserved: no floating-point arithmetic is introduced into
  any settlement or accounting path.

**Validation evidence required in the PR:**

- Tests for: valid decimals, decimals at and beyond the configured bound,
  missing metadata, metadata that changes between reads, and oversized
  payloads — asserting that settlement amounts are byte-for-byte unchanged in
  every case.
- A reproducible local run of the backend and contract test suites with the
  exact commands and output recorded in the PR description.
- Operator documentation describing the fallback display behaviour and how a
  metadata change is detected.

### Reproducible validation commands

Run from the repository root; record the exact commands and their output in
the pull request description:

```bash
# Contract crate tests (threshold admin, oracle bond, quote parity, decimals bounds)
cargo test --manifest-path contracts/Cargo.toml

# Backend contract integration tests
cargo test --manifest-path backend/Cargo.toml contract

# Formatting and lint gates
cargo fmt --all -- --check
cargo clippy --all-targets -- -D warnings
```

Evidence is not accepted if it was produced against a live network, if it
includes production secrets, or if the commands above were not run on the
commit under review.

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
