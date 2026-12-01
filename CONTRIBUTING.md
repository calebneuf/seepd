# Contributing

Thanks for helping. A few ground rules keep seepd healthy.

## Before you start

- Read [docs/design.md](docs/design.md) and
  [docs/legal-posture.md](docs/legal-posture.md).
- For anything bigger than a bug fix, open an issue first so we can agree on
  the shape.

## Code

- Rust stable. `cargo fmt` and `cargo clippy --all-targets -- -D warnings`
  must pass.
- Small crates with clear boundaries. `seepd-core` must not depend on any
  module crate.
- Every public item has a doc comment. No `unwrap()`/`expect()` outside tests
  and startup; use `anyhow` in binaries and `thiserror` in libraries.
- No `unsafe` without a `// SAFETY:` comment and a maintainer's review.
- Tests for new behavior. Network and link behavior is tested with simulated
  slow/lossy links, not real services.
- No real copyrighted media in tests or fixtures. Generate test media with
  `ffmpeg -f lavfi` or use public domain sources.

## Commits and PRs

- Conventional, descriptive commit messages ("seeper: resume partial chunks
  after restart").
- One logical change per PR.
- New modules: say which legal-posture category the module falls under and
  which API or standard it uses.

## License

By contributing, you agree your contributions are licensed under the
[Apache License 2.0](LICENSE).
