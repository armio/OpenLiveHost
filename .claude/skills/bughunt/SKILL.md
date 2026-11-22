---
name: bughunt
description: Hunt this repository for bugs that would hurt a live show (crashes, silence, noise to the PA, wrong recalls, lost show files) by the protocol in docs/BUGHUNT.md, fix what is confirmed with a failing test first, and record everything in its log. Use when asked to hunt bugs, harden before a show or release, or review an area for robustness.
---

# Bug hunt

The protocol is `docs/BUGHUNT.md`; read it first and follow its steps in order.

In short:

1. Start from `main` with `cargo test --workspace` passing.
2. Fuzz: `cargo test -p olh-core --test fuzz -- --ignored` (debug, overflow
   checks), then a deep pass in release on a few seeds
   (`OLH_FUZZ_ITERS=200000 OLH_FUZZ_SEED=<n> cargo test -p olh-core --release --test fuzz -- --ignored --nocapture`).
   Check each target's "reached the engine" share; under about 25% the
   mutations need sharpening.
3. Review by area (the table in the protocol). Parallel reviewers are fine;
   brief them with the area's files and what to look for, read-only, and
   treat what they report as leads.
4. Triage every lead with the four questions; confirm with a failing test.
5. Fix with the smallest change, then `cargo fmt --all`, clippy on Linux and
   `aarch64-apple-darwin`, `cargo test --workspace`.
6. Add every finding to the log in `docs/BUGHUNT.md`: fixed ones with how
   they were found, open ones with their status.

Severity is about the stage: S0 stops the show, S1 makes it wrong, S2 is an
edge case, S3 is cosmetic. Plugins are untrusted: a plugin reporting
nonsense must not take the show down.
