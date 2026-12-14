# Renders docs/demo/demo.gif: vhs docs/demo/demo.tape (from the repository root).
# Use release binaries on PATH or set AIDRIVE_API_BIN and AIDRIVE_MCP.
Output docs/demo/demo.gif
Set Shell bash
Set FontSize 15
Set Width 1280
Set Height 760
Set TypingSpeed 35ms
Set Theme "Catppuccin Mocha"

Hide
Type 'export PS1="$ "; clear'
Enter
Show

Type "bash scripts/demo.sh"
Sleep 400ms
Enter
Sleep 32s
