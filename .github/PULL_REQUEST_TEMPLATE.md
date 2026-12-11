## Summary

- What does this PR change and why?

## Risk & Scope

- [ ] Does not mix product changes with CI/gate/governance changes.
- [ ] Does not introduce hardcoded relay URLs, private IPs, personal hostnames, or credentials.
- [ ] Updates `Cargo.lock` if any `Cargo.toml` dependencies changed.

## Verification

- [ ] `python scripts/verify.py` passes locally (`fmt`, `clippy -D warnings`, `cargo test --workspace --locked`, static guards).
- [ ] Added or updated unit/integration tests for changed behavior.

## Notes for Reviewers

- List any platform-specific behavior or manual verification performed.
