# Offline fixture proof placeholders

These small non-empty static placeholder files exist only so the deterministic
fixture can exercise the evidence path-existence rule locally. Each `.log` is
60 bytes and each `.artifact` is 62 bytes of fixed marker text. They are not
verification outputs, build artifacts, or test results and must never be
presented as real evidence.
