# Linux ARM64 measurements

Ubuntu 24.04.5, four logical CPUs, 23 GiB RAM (15 GiB available at
preflight), no swap. Rust 1.101.0 release, Blood 0.0.26, Clang 18, CMake
3.28.3. Baseline 62fbec6 used an isolated CPython 3.14.9 environment with
Pillow 13.0.0. Candidate runtime from 24b515f. Both used fresh child processes,
alternating order and separate temporary projects on the same filesystem.
The machine was shared with other workloads and timings varied substantially.
These are exploratory measurements, unsuitable as a release regression gate.

| Operation | n per engine | Legacy median ms | Native median ms | Legacy variance ms² | Native variance ms² |
|---|---:|---:|---:|---:|---:|
| compose | 5 | 418.753 | 269.539 | 1895.008 | 548.686 |
| export | 5 | 2209.388 | 1060.398 | 32183.280 | 7521.791 |
| first | 1 | 153.960 | 2.186 | 0.000 | 0.000 |
| init1 | 5 | 410.466 | 246.379 | 20407.781 | 3536.021 |
| init4 | 5 | 298.214 | 86.167 | 2085.540 | 105.152 |
| letter | 5 | 535.246 | 258.460 | 10261.131 | 1024.835 |
| normalize | 5 | 336.923 | 238.386 | 520.579 | 510.997 |
| qa | 5 | 195.343 | 12.614 | 1069.032 | 2.276 |
| status1 | 5 | 180.047 | 3.237 | 80.061 | 47.180 |
| status4 | 5 | 208.379 | 5.896 | 168.432 | 191.500 |
| validate | 5 | 181.104 | 4.929 | 75.206 | 4.513 |
| version | 4 | 91.597 | 2.985 | 159.087 | 1.106 |
| resume | 10 | 186.368 | 2.979 | 1059.219 | 0.995 |

Variance is population variance. First means first observed version invocation,
with no cache flush. A genuinely cold host is NOT TESTED. The legacy CLI used
a shell wrapper invoking its source entry point. Repeat version calls exclude
the first. Resume uses the checked-in bench harness with two warmups.

One-page runs used minimal-one-page, exact-size solid RGB input, storyboard
validation, lettering, full composition and deterministic QA context. Legacy
render commands used the corresponding scripts or direct helper calls.
Export used an independent copy of the reviewed two-page replay per run.
Four-page timings cover initialization with demo-story.md and status only.
Full four-page rendering is covered separately by hardening_parity. Ten-page
performance is NOT APPLICABLE. Both CLIs reject 10 with CS-CLI-001.

GNU time maximum RSS on Sunlight status (median of three) was 32,700 KiB
legacy and 5,064 KiB native. The ARM64 binary is 13,508,456 bytes and the
extracted package occupies 14,576,988 apparent bytes including its directory.
The legacy environment was a source checkout, so a like-for-like legacy
installed size is NOT TESTED. These numbers exclude platform libraries.
