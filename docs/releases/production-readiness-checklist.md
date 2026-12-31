# Production decision — BLOCKED

See [stable criteria](v2.0-stable-criteria.md). Candidate CI does not authorize
a release. Require fresh evidence for the exact protected main SHA.

- [ ] Close [parity gaps](../migration/feature-parity.md), including standalone
  delivery, integration and qualification tools. Review [test mapping](../migration/test-parity.md).
- [ ] Verify all three native matrix jobs, CodeQL, RustSec, platform SBOM scans,
  Studio and the [live WSL2 procedure](../support-matrix.md).
- [ ] Review signed upgrade, rollback, permission failures and project preservation.
- [ ] Restore candidate-bound benchmark decisions, independent live visual
  approval, evidence retention and the protected tag signal. Validate branch
  and tag rulesets, deployment approval and immutable candidate promotion.
- [ ] Run the required negative and positive disposable release drills only
  under separate authorization. Confirm platform signatures, Cosign subject,
  provenance and release notes. Never reuse a tag or republish its assets.
- [ ] Resolve security alerts, data loss risks, review findings and owner approval.

## Owner action before merge

Main currently requires native-distribution, Quality gates, six test jobs
(Ubuntu, Windows and macOS, each base and MCP), and the Intel macOS base
leg. Those legacy jobs cannot be fulfilled by the native matrix under their
old names. Preserve required coverage, including the Intel source policy.
Review replacements for each required context before changing protection.
Do not bypass checks. No settings were changed by this migration.

Dependabot handles Cargo and action updates. Native archive locks require
manual checksum and notice review. The reusable workflow only creates a
draft and has no enabled caller. Read the [trust chain](native-release-trust-chain.md)
and [rollback guide](native-rollback-runbook.md).
