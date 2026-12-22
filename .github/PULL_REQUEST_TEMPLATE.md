> **Privacy:** Never post real agent logs, prompt or message contents, unredacted file paths, tokens, or API keys. Share only sanitized output or a synthetic repro.

## Summary

<!-- What does this change and why? -->

## Platforms

<!-- Where did you run it (Linux / macOS / Windows)? What is only cross-type-checked or simulated with `with_os`? -->

## Checklist

- [ ] `./scripts/verify.sh` passes locally
- [ ] Tests use synthetic fixtures only and include privacy canaries where adapters are touched (plus a non-access test for new SQLite reads)
- [ ] File access goes through the admission helpers; no agent configuration file is read
- [ ] No prompt text, credentials, or real agent data in code, fixtures, logs, or screenshots
- [ ] Monitored agent directories stay read-only; no new network calls or disk writes
- [ ] Missing values stay `None`/`null`, never `0`
- [ ] New locations, variables and formats have an upstream source; assumptions are marked
- [ ] Docs updated if behavior changed (README, docs/SUPPORTED_AGENTS.md, docs/PRIVACY.md, CHANGELOG.md)
