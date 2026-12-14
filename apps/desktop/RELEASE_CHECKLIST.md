# Windows desktop release checks

- Record the source revision, test results and Windows build tools. Run the targeted extractor tests with the PDFium distribution checked by `scripts/stage.ps1`.
- Build with `scripts/build.ps1`. Supply PostgreSQL 17, the matching PDFium distribution, the Visual C++ runtime and Python 3. Use the generated NSIS setup under `src-tauri/target/release/bundle/nsis/`.
- Inspect the setup payload for the API, database helper, MCP helper, extractor, PDFium, PostgreSQL, web bundle and notices. Compute SHA-256 for the exact EXE.
- Follow [the clean Windows installation check](../../docs/CLEAN-INSTALL.md) on a standard account, including a missing client CLI and a real two-client handoff. Record those observations alongside the checksum.
