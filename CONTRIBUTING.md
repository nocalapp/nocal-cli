# Contributing

Bug reports and pull requests are welcome.

## Report a bug or ask for a feature

Open an issue with the bug or feature template. For a security problem, see
[SECURITY.md](SECURITY.md) instead.

## Send a pull request

1. Fork the repository and branch off `main`.
2. Make your change. Keep it small and focused.
3. Run the checks:

   ```sh
   cargo fmt --all --check
   cargo clippy --all-targets -- -D warnings
   cargo test
   cargo build -p nocal && NOCAL_BIN=target/debug/nocal cargo test -p nocal-contract
   node scripts/generate-commands.mjs --check
   ```

4. Add a line to `CHANGELOG.md` under `[Unreleased]` if users see the change.
5. Open the pull request and describe what it changes and why.

## The public contract

Commands, flags and `--json` output are a public contract. Scripts and
agents depend on them. You can add a command, a flag or a field. Do not
rename or remove one, and do not change what a field means.
