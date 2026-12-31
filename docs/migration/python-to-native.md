# Transition to the native engine

1. Stop project writers. Preserve a full copy including hidden files, client
   configuration, the previous verified installer, and the Studio database.
2. Build using the [pinned tools](../native.md). Run doctor on an isolated
   output root. Keep unsigned qualification artifacts out of production.
3. With a disposable project copy run `comic-sol --json status PROJECT`,
   `comic-sol --json validate PROJECT` and `comic-sol --json skill resume-plan PROJECT`.
   Review stale work before running resume. Keep reviewed rasters unchanged.
4. Migrate explicitly with `comic-sol skill migrate-schema PROJECT`. For a
   bound older review use `comic-sol skill page-quality PROJECT --migrate --page 1`.
   Stop on missing or stale evidence. Never invent review results.
5. Recheck validation, export hashes and client configuration before switching
   binaries. Restore the original directory copy and previously verified binary
   together if the transition fails. See the [rollback procedure](../releases/native-rollback-runbook.md).

The read-only source baseline is 62fbec6d242e6aca2f2fab8a74450ad79a38e8c0
at [legacy/python](https://github.com/wenn-id/comicsol/tree/legacy/python).
Review [feature gaps](feature-parity.md), [test inventory](test-parity.md),
[removed components](removed-components.md), [Studio](studio-compatibility.md)
and [performance](../performance-report.md) before cutover.
