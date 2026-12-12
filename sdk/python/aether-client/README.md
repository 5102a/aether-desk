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
