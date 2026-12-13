# Release verification

Run `python -B .github/workflows/release/test_gate.py` from the repository root with Python 3.11+ for offline fixtures. These tests use synthetic tool responses. They cannot establish a trusted signing identity.

Only stable vMAJOR.MINOR.PATCH tags are accepted. Tag builds require the full package set. For desktop-only delivery select the manual workflow on the matching tag and set `desktop_only` explicitly. The workflow commit must equal the peeled tag, belong to main history and have a matching Cargo version. A failed Android job never becomes a desktop-only success. The unsigned iOS device build remains a separate verification job.

Before tagging Android, update Gradle versionName and versionCode in the reviewed source. The Cargo version helper alone is insufficient. Set the reviewed repository variable `ANDROID_PREVIOUS_VERSION_CODE` to 0 for the first trusted distribution, then to the last trusted code. Missing or non-increasing values block Android.

For Android, independently establish the release certificate and set the reviewed repository variable `ANDROID_CERT_SHA256` to its 64 hexadecimal digits without separators. The signing job requires the keystore and its passwords and alias via Actions secrets. Never derive the trusted pin from the candidate. Check the package ID, version, device installation and data recovery on a test device before approving distribution.

Each platform uploads a build receipt. The publish job checks exact inputs, tag, commit, file digests and APK identity before generating the manifest. Verify the downloaded files against SHA256SUMS.txt and check each attestation with `gh attestation verify FILE --repo OWNER/REPO --source-digest COMMIT`. A checksum alone cannot authenticate the publisher.

If a run stops during upload, inspect drafts and published assets before another attempt. Existing releases and drafts are never replaced by this workflow. Use a new reviewed version for a correction. Reverting workflow code does not retract published assets.
