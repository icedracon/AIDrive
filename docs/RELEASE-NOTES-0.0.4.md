# AIDrive 0.0.4

## Assistant keys no longer stop while you use them

Until now the access key of an assistant ended 30 days after you connected it, even if you worked with it every day. Now the requests an assistant makes keep its key alive. A key ends after 30 days without use, or at once when you revoke it.

- **Your assistant still works?** Update the app. Nothing else to do.
- **Your assistant says that its key is invalid, expired or revoked?** Update first, then connect it again:
  - Windows app: follow "Connect manually in PowerShell" in the [README](https://github.com/icedracon/AIDrive#readme).
  - Command line: run `aidrive-mcp-server connect --client claude` (or `codex`) from the project folder.

Connecting again now returns to the space the old key opened. Before, it could make a new, empty space named after the folder. Your files and their history stay in the old space in both cases.

## Windows desktop

Download `AIDrive_0.0.4_x64-setup.exe` for the local edition. Compare its SHA-256 against the checksum published for that filename. Windows may display an unknown publisher warning. Close the running desktop app before updating.

## Command line

Use the platform archive with its matching installer script. Check the archive against `SHA256SUMS` before installation.
