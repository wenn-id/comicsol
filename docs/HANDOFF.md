# Native migration handoff

Branch native/rust-blood. Last completed implementation and evidence
checkpoint 51656257f86d27b061a4b7e12a8ad56499f890c2. Current phase is PR qualification. Read the PR for live
CI status, candidate SHA and simulated tree, which change on each commit.

Main and verified remote archive legacy/python both point at
62fbec6d242e6aca2f2fab8a74450ad79a38e8c0. No tag or release was created.
Studio main 4f997cc was read only. Keep rust/status because Studio builds
from it. Rust handles projects and rendering. Blood owns six stage records.
The C drawing header shim has no interpreter implementation.

Local evidence on Linux ARM64 includes three Blood tests, strict Clippy,
archived project and page review fixtures, 45 Rust tests on the extracted
candidate, repeated ZIP packaging, fixture installer smoke, hash-bound
Sunlight replay and 43 downstream tests. See [measurements](performance-report.md).
These checks do not establish full legacy coverage.

## Next work

1. Inspect the exact head and PR checks and compare the tree to fresh
   origin/main using git merge-tree --write-tree origin/main HEAD.
2. Close the [feature gaps](migration/feature-parity.md). Start with the
   external executor's original mapping and isolation tests in the archive.
   Keep provider code outside the engine. Review each remaining module in
   [test parity](migration/test-parity.md).
3. Resolve [owner gates](releases/production-readiness-checklist.md)
   including branch protection and live WSL2. Keep the PR open. No merge,
   signing, promotion or deployment is authorized.
