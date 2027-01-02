<!--
PR Title Format (English Conventional Commits, <= 72 chars, no trailing period):
  <type>(<scope>): <concise English summary>
  Types: feat | fix | perf | refactor | test | docs | ci | chore
  Scopes: core | daemon | storage | protocol | cli | cli-host | desktop | windows | unix | ci | docs

Language:
  English by default; bilingual (English + 简体中文) summaries are welcome.
-->

## Summary / 变更摘要
- What changed and why? (English default; optional concise 简体中文 summary below)

## Scope / 改动范围
- [ ] Rust (`crates/*`)
- [ ] Protocol (`crates/protocol` + regenerated `apps/desktop/lib/generated/protocol.dart`)
- [ ] Flutter Desktop (`apps/desktop`)
- [ ] Packaging / CI (`.github/`, `packaging/`, `scripts/`)
- [ ] Docs (`README*`, `docs/`, `CONTRIBUTING.md`)

Key files touched:
-

## Impact & Compatibility / 影响与兼容性
- **Wire protocol / SQLite schema**: None / Describe backward-compatible migration
- **Security / permissions**: None / Describe boundary changes
- **Breaking changes**: None / Describe impact

## Verification / 验证记录
Record exact commands run and actual results (explicitly note any untested platforms or scenarios):
- `python scripts/check-docs.py` (documentation changes)
- `cargo fmt --all -- --check`:
- `cargo clippy --workspace --all-targets --locked -- -D warnings`:
- `cargo test --workspace --locked`:
- `dart format --output=none --set-exit-if-changed lib test`:
- `flutter analyze --no-pub`:
- `flutter test --no-pub -r compact`:
- Not tested locally (if any):

## Checklist / 自查清单
- [ ] PR title follows `<type>(<scope>): <concise English summary>` (<= 72 chars, no trailing period).
- [ ] Single focused topic; no unrelated refactors or stray files.
- [ ] No real API keys, tokens, credentials, personal emails, or local absolute paths in code, tests, commits, or screenshots.
- [ ] No bypassed permission checks, pre-write snapshots, Stop Hook checks, or weakened test assertions.
- [ ] `apps/desktop/lib/generated/protocol.dart` was not edited by hand (regenerated via `export_dart` if protocol changed).
