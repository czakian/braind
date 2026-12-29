# Braind Artifacts

## Publish a temporary preview

Use the local `braind-artifacts` MCP server to show a user one file. The host serves temporary copies for 30 days. Keep originals, source code and durable evidence in their owning project. Anyone with the URL and network access can read the file. Do not upload secrets, private logs, or anything the audience may not see.

Call `tools/list` for the live schemas. For small pages call `artifacts_create` with the following arguments.

```json
{"name":"review.html","text":"<!doctype html><title>Review</title><h1>Draft</h1>"}
```

For large or binary files, put a disposable **copy** in the private inbox named in the tool schema, normally `$BRAIND_HOME/artifacts/inbox/`. Use a unique basename. The tool consumes that copy on success. Remove your own failed staging copies. Only regular files up to 64 MiB are accepted. The public filename must start with an ASCII letter, digit, underscore or hyphen, followed by up to 99 of the same characters or periods.

```json
{"name":"review.html","staged_file":"session-48-review.html"}
```

Choose exactly one of `text` and `staged_file`. Self-contained HTML runs in a sandboxed frame with inline scripts, styles and data images. Embed dependencies. Requests to external APIs and arbitrary sibling files are blocked. Images, text and basic media have inline previews. Other formats can be saved locally. There is no public file index or HTTP upload endpoint.

Open the returned `url` in a fresh browser, verify the actual content and controls, then share the link and `expires_at` in UTC. The page includes a Save file link. Keep the returned `id` for later operations. Never guess a URL or offer a loopback address to a remote user.

## Read, change or withdraw

Call `artifacts_read` with `{"id":"<returned ID>"}` for size, URL and expiry. Add `"include_text":true` only for UTF-8 up to 64 KiB. Call `artifacts_update` with the ID and exactly one of `text` or `staged_file` to atomically replace a live copy. Updates preserve the URL, filename and first deadline. Call `artifacts_delete` with the ID to remove the hosted copy early. An expired or withdrawn ID cannot be revived. Reading a removed ID returns the deletion receipt if one was written.

## Retention and verification

The ID embeds the creation time in Unix milliseconds. Files live under `$BRAIND_HOME/artifacts/days/YYYY-MM-DD/` in UTC. The reader, updater and sweeper apply the same expiry check. At age 2,592,000,000 milliseconds no new request is admitted. The server sweeps on startup and every 30 seconds while running. An expired read also triggers cleanup. Unlinking depends on a working clock, a running service and successful filesystem operations. An offline host cleans up when it restarts. Check failures in `journalctl --user -u braind-artifacts.service`. Run `braind-artifacts sweep` to retry.

After unlink, directory sync and an absence check, the host writes a receipt to `artifacts/receipts/` with an ID digest, deadline, check time and reason. Receipts retain no payload or file name. They document local removal. They cannot establish physical media erasure, revoke finished or in-flight downloads, or cover independent copies and backups. Exclude the temporary store from archival backups.

The Lean theorem `Artifacts.expiry` checks the extracted Rust decision for every pair of unsigned 64-bit timestamps. Two negative controls move the boundary one millisecond each way. The tests check actual file operations, HTTP behavior and service startup. Replay from this crate directory with a trusted checkout and the Braind verification toolchain.

```bash
cargo test --locked -p braind-artifacts-mcp
cargo test --locked -p braind-artifacts-mcp --test host -- --ignored
braind verify replay verification/verify.toml --repo-root "$PWD"
```

## Install per host

The standard Linux host installer builds the binary, installs the user unit and registers the stdio tools with detected clients. Run `./install.sh --no-artifacts` to skip that component. Client-only and custom daemon installs skip it. The usual `--no-mcp` and `--no-start` flags apply. Existing installations and managed files remain when skipped.

By default the server listens only on `127.0.0.1:18781`. The HTTP service and MCP clients share the same absolute `BRAIND_HOME` (default `~/.braind`) and read `artifacts.json` there. A host can choose a different port and HTTPS origin. Reinstalls keep the existing file. Restart the user service and MCP clients after edits.

```json
{"origin":"https://previews.example.org","port":18781}
```

For a fresh proxy installation run `./install.sh --artifacts-host previews.example.org --ferron` from the repository root with your own DNS name. This reuses an existing Ferron or installs the pinned 2.8.1 source and writes a suggested `$BRAIND_HOME/artifacts.kdl` site. Configure DNS, access controls, certificates and the Ferron service for that host. Review the site before including it in your proxy. The installer leaves the global proxy and DNS untouched. For an existing proxy use `--artifacts-host` alone and route the full host to the selected loopback port. Keep the provider credentials outside the repository.

Check `systemctl --user is-active braind-artifacts`, then test a fresh link from the intended network with normal DNS and TLS verification. A forced DNS resolution checks only routing and TLS. The viewer, content and download routes must all reach the same service.
