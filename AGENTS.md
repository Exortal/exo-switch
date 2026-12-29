# Contribution guide

## Formatting

- Use stable rustfmt and the root `rustfmt.toml` for both Cargo workspaces.
  Format with `cargo fmt --all` and `cargo fmt --manifest-path src-tauri/Cargo.toml --all`.
  Append `-- --check` to each command to verify the result.
- Keep bulk formatting in a separate commit. Run `git diff --check` before staging.
- Text files use UTF-8, a final newline and LF line endings. Batch and command
  files use CRLF because Windows executes them directly.
- Use four spaces for Rust and PowerShell. Use two spaces for TOML, JSON, YAML,
  Markdown, HTML, CSS and JavaScript. Do not mix tabs and spaces.
- Keep generated build output, target directories, local configuration,
  credentials and downloaded release artifacts out of commits.

## Verification

- Run `cargo test --locked --all-targets` for backend changes.
- For build, wiring or desktop changes, run `cargo build --release --locked`
  and `cargo build --release --locked --manifest-path src-tauri/Cargo.toml`.
- For dashboard or API changes, run `node scripts/smoke-dashboard.mjs`
  with Chromium installed. Set `CHROME_BIN` if needed.
- For dependency changes, run `cargo audit` and `cargo audit --file src-tauri/Cargo.lock`.
- When updating JavaScript actions, check the selected tag's `action.yml`
  for Node.js 24 support. Keep write permissions scoped to the publishing job.

## Protocol and configuration changes

- Preserve unrelated provider and harness settings when writing configuration.
- Use synthetic credentials and temporary profiles in tests. Keep imported OAuth
  tokens out of logs, fixtures and saved configuration.
- Add a regression test for each supported wire format or harness schema that
  changes.
- Keep comments focused on constraints, protocol behavior, security, or
  non-obvious decisions.
