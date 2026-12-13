# AetherDesk Python & Desktop SDK

Cross-platform Python SDK backed by UniFFI 0.33 (`aether-mobile-ffi`) for **Windows**, **Linux**, and **macOS**.

## Build & Verify Locally

- **Windows**:
  ```powershell
  .\scripts\windows-build-sdk.ps1
  ```
- **Linux**:
  ```bash
  ./scripts/linux-build-sdk.sh
  ```

Both scripts compile the native shared libraries (`aether_mobile_ffi` + `aether_c_abi`), generate UniFFI Python bindings into `src/aether_client/_ffi/`, stage the C99 header (`sdk/c/include/aether_client.h`) + binaries into `dist/sdk/<target>/`, and run the Python + C ABI live verification tests.

## Relay credentials

With a multi-relay runtime, viewer, probe and tunnel calls accept relay lists separated by commas, semicolons or line breaks. CRLF counts as one separator. Keep leading and trailing separators intact.

`AetherConnectTarget` ignores ASCII case in the scheme and host when removing duplicates. Paths and queries keep their case, so `/A` and `/a` keep separate credential slots.

Only a token without separators is shared. For three relays, `A,,C` assigns no token to the second relay, `A,B` sends no token to the third relay, and `\r\nB` assigns a token only to the second relay.

For `AetherConnectTarget`, each `backup_relay_urls` or `backup_relay_tokens` tuple item represents one slot and cannot contain a separator. A bare token for a nonempty primary group also applies to backups when no backup tokens are specified. Once you supply backup tokens, empty or missing backup entries carry no credential. For two primary URLs and one backup, a bare primary token `P` and backup tuple `("B",)` yield `P,P,B`. Without a primary URL, only explicit backup tokens apply.
