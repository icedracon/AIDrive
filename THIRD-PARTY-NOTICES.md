# Third-party notices

`aidrive-api` built with the default `embedded-db` feature contains a PostgreSQL 17 build from [theseus-rs/postgresql-binaries](https://github.com/theseus-rs/postgresql-binaries). On first start it is extracted to the AIDrive data folder (`postgres/server/<version>/`), which also holds the notices of the libraries PostgreSQL itself links (`dependency-notices/`). Rust crate licenses are listed by `cargo deny list`.

## Microsoft Visual C++ runtime (Windows archive)

The Windows archive carries `vcruntime140.dll`, `vcruntime140_1.dll` and `msvcp140.dll` in `vc-runtime/`, unmodified, for the bundled PostgreSQL. They are Microsoft redistributable files, used under the Visual Studio license terms, and are not covered by AIDrive's MIT/Apache-2.0 license.

## PDFium (PDF text, Windows archive)

The Windows archive carries `pdfium.dll` next to `aidrive-extract.exe`, unmodified, from [bblanchon/pdfium-binaries](https://github.com/bblanchon/pdfium-binaries) release `chromium/8206` (PDFium 161.0.8206.0, built without V8 and XFA): asset `pdfium-win-x64.tgz`, SHA-256 `6b24b1d1247e2471ef90042546ec8500bffc3d6948b03c367bc148e87dd45489`; `pdfium.dll` SHA-256 `6cf559f7cfc9b780802a2416494b3b3043f67be8e09b08037a3b35e6a7002f8b`. PDFium is Copyright 2014 The PDFium Authors under a BSD 3-clause license (its LICENSE also carries the Apache License 2.0 text); the build scripts are MIT (Copyright 2014-2025 Benoit Blanchon). The archive's `licenses/pdfium/` folder holds PDFium's notices and those of the libraries compiled into it (FreeType under the FreeType License, HarfBuzz, ICU, libjpeg-turbo, libpng, OpenJPEG, Little CMS, zlib, Abseil, AGG, fast_float, dragonbox, Highway, simdutf, LLVM libc). The DLL is loaded only by `aidrive-extract`, a separate process.

## PostgreSQL

```text
PostgreSQL Database Management System
(also known as Postgres, formerly known as Postgres95)

Portions Copyright (c) 1996-2026, PostgreSQL Global Development Group

Portions Copyright (c) 1994, The Regents of the University of California

Permission to use, copy, modify, and distribute this software and its
documentation for any purpose, without fee, and without a written agreement
is hereby granted, provided that the above copyright notice and this
paragraph and the following two paragraphs appear in all copies.

IN NO EVENT SHALL THE UNIVERSITY OF CALIFORNIA BE LIABLE TO ANY PARTY FOR
DIRECT, INDIRECT, SPECIAL, INCIDENTAL, OR CONSEQUENTIAL DAMAGES, INCLUDING
LOST PROFITS, ARISING OUT OF THE USE OF THIS SOFTWARE AND ITS
DOCUMENTATION, EVEN IF THE UNIVERSITY OF CALIFORNIA HAS BEEN ADVISED OF THE
POSSIBILITY OF SUCH DAMAGE.

THE UNIVERSITY OF CALIFORNIA SPECIFICALLY DISCLAIMS ANY WARRANTIES,
INCLUDING, BUT NOT LIMITED TO, THE IMPLIED WARRANTIES OF MERCHANTABILITY
AND FITNESS FOR A PARTICULAR PURPOSE.  THE SOFTWARE PROVIDED HEREUNDER IS
ON AN "AS IS" BASIS, AND THE UNIVERSITY OF CALIFORNIA HAS NO OBLIGATIONS TO
PROVIDE MAINTENANCE, SUPPORT, UPDATES, ENHANCEMENTS, OR MODIFICATIONS.
```

## theseus-rs/postgresql-binaries

```text
Copyright (c) 2024, Theseus

Permission to use, copy, modify, and distribute this software and its documentation for any purpose, without fee, and without a written agreement is hereby granted, provided that the above copyright notice and this paragraph and the following two paragraphs appear in all copies.

IN NO EVENT SHALL Theseus BE LIABLE TO ANY PARTY FOR DIRECT, INDIRECT, SPECIAL, INCIDENTAL, OR CONSEQUENTIAL DAMAGES, INCLUDING LOST PROFITS, ARISING OUT OF THE USE OF THIS SOFTWARE AND ITS DOCUMENTATION, EVEN IF Theseus HAS BEEN ADVISED OF THE POSSIBILITY OF SUCH DAMAGE.

Theseus SPECIFICALLY DISCLAIMS ANY WARRANTIES, INCLUDING, BUT NOT LIMITED TO, THE IMPLIED WARRANTIES OF MERCHANTABILITY AND FITNESS FOR A PARTICULAR PURPOSE. THE SOFTWARE PROVIDED HEREUNDER IS ON AN “AS IS” BASIS, AND Theseus HAS NO OBLIGATIONS TO PROVIDE MAINTENANCE, SUPPORT, UPDATES, ENHANCEMENTS, OR MODIFICATIONS.
```

## Rust and web notices

The packaging scripts generate THIRD-PARTY-LICENSES.txt from the target-filtered Cargo dependency graph, installed production npm packages, notices in Next.js compiled dependencies and notices emitted in the static export. The list includes build dependencies and may therefore include packages absent from the final executable. Desktop places it in stack/licenses alongside the PostgreSQL and PDFium notices. Compare those files and the staged DLLs against the exact rebuilt setup.

The repository does not document the redistribution provenance of the desktop icon or the Arial subsets embedded in the PDF fixtures. The project license declaration does not establish those rights.
