## Work Package & Claim

- **Task ID:** `MPW-WP__`
- **Issue:** Closes #
- **Claim Owner:**
- **Environment:** `Cloud` | `Local Windows` | `Owner`
- **Base SHA:**
- **Resource Lock:**

## What changed

Describe the bounded change and its alignment with the work package scope.

## Verification

Report observed results honestly (`PASS` / `FAIL` / `PARTIAL` / `NOT_RUN`):

- [ ] `cargo fmt --all -- --check`
- [ ] `cargo clippy --workspace --all-targets --locked -- -D warnings`
- [ ] `cargo test --workspace --locked`
- [ ] `npm --prefix ui run typecheck`
- [ ] `npm --prefix ui test`

## Review & Merge Governance

- [ ] Exact head SHA tested and recorded
- [ ] Implementor self-check recorded (implementor will NOT merge or self-approve)
- [ ] Ready for independent read-only review and SHA-pinned merge (`gh pr merge --match-head-commit <SHA>`)
