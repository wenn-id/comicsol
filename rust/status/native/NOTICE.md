# Third-Party Notices and License Elections

Comic Sol itself is licensed under the MIT License (see `LICENSE`).

This native distribution links or embeds the third-party components summarized
below. The full verbatim license texts collected from the exact verified source
trees used to build this artifact follow this summary.

## License elections and statutory notices

- **FreeType 2.14.3**: Used and redistributed under the **FreeType License (FTL)**
  (not GPLv2). Portions of this software are copyright © The FreeType Project
  (www.freetype.org). All rights reserved. This software is based in part on
  the work of the FreeType Team.
- **libjpeg-turbo 3.2.0**: Distributed under the IJG (Independent JPEG Group)
  License, Modified (3-clause) BSD License, and zlib License. This software is
  based in part on the work of the Independent JPEG Group.
- **Pillow 13.0.0 standalone drawing sources & FriBiDi loader (`fribidi-shim`)**:
  Distributed under the MIT-CMU License. Comic Sol compiles only the standalone
  C drawing, polygon, ellipse, and optional FriBiDi dynamic-loading shim
  routines; no CPython interpreter, headers, or Python runtime is linked or
  required.
- **zlib 1.3.1** (prefixed for deterministic handoff ZIP compression):
  Distributed under the zlib License.
- **zlib-ng 2.3.3** (statically linked on Windows and macOS): Distributed under
  the zlib License.
- **HarfBuzz 14.5.0** (statically linked on Linux for complex text shaping):
  Distributed under the MIT-Old-Style License.
- **Raqm 0.11.0** (bundled from Pillow's `thirdparty/raqm` on Linux for complex
  text shaping): Distributed under the MIT License.
- **Bundled Fonts** (`ComicNeue-Regular.ttf`, `ComicNeue-Bold.ttf`,
  `NotoSans-Regular.ttf`): Embedded and distributed under the **SIL Open Font
  License 1.1 (OFL-1.1)**.
- **Linux dynamic system libraries** (not bundled in the archive; dynamically
  loaded from the host OS when present):
  - `libz.so.1` (zlib License, required)
  - `libstdc++.so.6` (GPL-3.0-or-later WITH GCC-exception-3.1, required for
    HarfBuzz C++ runtime)
  - `libfribidi.so.0` (LGPL-2.1-or-later, optional dynamic runtime load via
    `dlopen` for bidirectional/complex script shaping; falls back cleanly to
    basic layout when absent)
- **Rust crate dependencies**: All crates resolved for this platform in
  `Cargo.lock` use permissive licenses (MIT, Apache-2.0, Apache-2.0 WITH
  LLVM-exception, BSD-2-Clause, BSD-3-Clause, ISC, Zlib, Unicode-3.0, or
  CC0-1.0). Zero copyleft Rust crates are linked.
