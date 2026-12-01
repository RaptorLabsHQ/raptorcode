# Third-Party Notices

Date: 2026-12-01
Author: Bob Vasic
Company: RaptorLabs.dev

RaptorCode is open-source software (`MIT OR Apache-2.0`; see `LICENSE-MIT` and
`LICENSE-APACHE`). It is built on third-party open-source components that remain
governed by their own licenses, which are listed below.

RaptorCode's direct dependencies (and their transitive dependency graph) are
permissively licensed — predominantly `MIT`, `Apache-2.0`, and similarly
permissive terms (e.g. `BSD`, `ISC`, `Unicode`, `Zlib`, and
`CDLA-Permissive-2.0` for the Mozilla root-certificate data in
`webpki-roots`). These licenses
permit source and binary redistribution provided their copyright and permission
notices are preserved. **No copyleft (GPL/LGPL/AGPL/MPL) license is
present in the dependency tree.**

## Direct dependencies

| Crate | Purpose | License class |
|-------|---------|---------------|
| `crossterm` | Cross-platform terminal control | MIT |
| `globset` | File globs for the agent's `find_files` and `search_files` tools | Unlicense OR MIT |
| `ignore` | `.gitignore`-aware directory walking for the agent's search tools | Unlicense OR MIT |
| `ratatui` | Terminal UI rendering | MIT |
| `regex` | Regular expressions for the agent's `search_files` tool | MIT OR Apache-2.0 |
| `reqwest` (rustls-tls) | HTTPS client for the DeepSeek API | MIT OR Apache-2.0 |
| `serde` | Serialization framework | MIT OR Apache-2.0 |
| `serde_json` | JSON serialization | MIT OR Apache-2.0 |

The transitive graph (about 220 crates resolved in `Cargo.lock`) carries the
same permissive license classes through `reqwest`/`rustls`, `tokio`, `hyper`,
the `serde` ecosystem and the ripgrep libraries (`walkdir`, `same-file` and
`aho-corasick` are `Unlicense OR MIT`, used under MIT).

## Generating the complete attribution manifest

Release archives and the Debian package ship `LICENSE-MIT`, `LICENSE-APACHE`
and this file. A complete per-crate attribution list with the full license
texts can be generated from `Cargo.lock`; this is not yet automated in the
release workflow:

```bash
# Option A: cargo-about (bundled notices document)
cargo install cargo-about --locked
cargo about init        # one-time: creates about.toml
cargo about generate about.hbs > THIRD-PARTY-LICENSES.html

# Option B: cargo-license (quick tabular summary)
cargo install cargo-license --locked
cargo license --avoid-build-deps --avoid-dev-deps
```

## Verifying license hygiene

`cargo deny check` enforces the license allow-list in `deny.toml`; CI runs it
in `security.yml` whenever dependencies change and nightly. Run it locally
with:

```bash
cargo install cargo-deny --locked
cargo deny check licenses
```
