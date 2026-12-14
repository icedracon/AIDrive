# Clean-machine check

Run once on the commit that will be tagged. Record the exact setup filename, SHA-256, OS and observations with the release artifacts.

## Automated, on a throwaway profile

1. Freeze the commit: `git status` is clean; note `git rev-parse HEAD`.
2. `bash scripts/gate.sh`, then `bash scripts/package-release.sh` (set `AIDRIVE_DIST_DIR=dist-rc`).
3. `python -I -B scripts/clean-install-check.py dist-rc` (ports 17480/17481; refuses 8080/5433).

It checks: ZIP against SHA256SUMS, install to ready in under 5 minutes, PostgreSQL running on the shipped Visual C++ runtime, handoff A to B with the exact source version, staleness after the source changes, refusal of a write from the old version. A and B are MCP connections, not real assistant chats.

For a desktop package (installer and `SHA256SUMS.txt` in one ZIP): `python -I -B scripts/clean-install-check.py <package.zip>`. It needs 7-Zip, unpacks the installer without running it, uses the bundled stack/bin/aidrive-mcp-server.exe, starts the app tray-only on a temporary data folder and adds a binary-file round trip.

## By hand, on a clean Windows machine or VM

- [ ] Windows version, no Rust/Node/PostgreSQL installed.
- [ ] Compare the SHA-256 of the setup EXE with its release checksum. Run the wizard as the current user and record its prompts, selected clients and elapsed time.
- [ ] Use **Open AIDrive** from the tray. Check the workspace from fresh real Claude Code and Codex sessions.
- [ ] Create `brief.md` in one client and record a handoff citing its version. Read the handoff from the other client, verify the version, then change the file and check staleness.
- [ ] Make a decision from a tray notification. Verify it from the second client.
- [ ] With one selected CLI missing, verify that the tray reports the failure. Install the CLI, restart AIDrive and check that the pending connection succeeds.
- [ ] Restart the app and verify the history persists. Record any console flashes or unexpected prompts.
