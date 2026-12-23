# Security Policy

## Reporting a Vulnerability

If you discover a security vulnerability in **TidyDrive**, please report it responsibly by opening a private security advisory on GitHub (`Security` → `Report a vulnerability`) or contacting the repository maintainer directly.

Please avoid posting exploitable details in public issues until a fix is released.

## Security Architecture & Guarantees

TidyDrive enforces strict defense-in-depth guardrails:

1. **Zero-Dependency Runtime**: Core backend runs strictly on Python 3.12+ standard library (`dependencies = []`).
2. **Immutable Deny-List & Risk Levels (`L0–L3`)**: System roots (`Windows`, `Program Files`, `Recovery`, `$Recycle.Bin`, `.git`, `.ssh`, `.gnupg`, etc.) and `L3` protected directories are hard-blocked from deletion in backend code.
3. **Recycle Bin First**: Routine cleanup uses Windows `SHFileOperationW` (`FOF_ALLOWUNDO`) and blocks silent permanent deletion if a drive disables the Recycle Bin or a target exceeds capacity limits.
4. **Transactional Lossless Migration**: Directory migrations verify `robocopy` exit codes (`< 8`), confirm exact file/byte counts, preserve `.bak_migrate_*` backups, and support restoring junctions back to origin.
5. **MCP Permission Isolation**: Destructive MCP actions are marked `APP_ONLY_META` and require local UI authentication tokens; model-visible tools are strictly read-only or proposal-only.
6. **DPAPI Secret Storage & Redaction**: External AI API keys are encrypted via Windows DPAPI (`CryptProtectData`), and outbound prompts redact Windows usernames and paths by default.
