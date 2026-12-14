# Local trust and capture limitations

Keep the API and development web server on loopback. Local trust grants owner access to a process that can read the device credential or local key. Use an OS account and data directory you control. Keep assistant sandboxing and tool prompts enabled.

Session capture redacts recognized credentials before storage. An unlabelled or unfamiliar secret may survive. Review the folders you bind and the workspace in which assistants will read captured text.

Review source versions before acting on a handoff. Uploaded documents, assistant messages and tool results can contain misleading instructions. Report suspected isolation or credential exposure through [the security policy](../SECURITY.md).
