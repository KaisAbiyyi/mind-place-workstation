# MPW-WP25: spike S1–S4

Run on 2026-12-18, Windows 11, `claude` 2.1.345 and `agy` 1.5.25. Nobody logged in, logged out or
changed an account for this. Account fields (email, organization) are left out on purpose.

## S1: official `agy` login, and can it be separated?

```text
> agy --version
1.5.25
> agy help login
Error: unknown subcommand: login          (exit 1)
```

`agy --help` of 1.5.25 lists no login, logout, profile or config-dir command or flag. The official
page <https://antigravity.google/docs/cli/authentication> describes `agy login`,
`agy login --no-browser`, `agy login --status` (exit 0 signed in, 1 otherwise) and `agy logout`.
The official changelog adds them in **1.5.28**. Credentials live in the OS keyring. No flag,
variable or profile that separates the login is documented.

**Decision: `agy` isolation is `system`** (P8). MPW says "login sistem" and uses no `HOME` trick.
On versions before 1.5.28, login opens plain `agy` (its own TUI asks for the login), and the login
state is shown as "tidak diketahui", never "Siap".

## S2: `agy` permission modes

From `agy --help` of 1.5.25:

```text
--dangerously-skip-permissions  Auto-approve all tool permission requests without prompting
--mode                          Set the agent execution mode for this session (accept-edits, auto, plan)
--prompt-interactive / -i       Run an initial prompt interactively and continue the session
--conversation                  Resume a previous conversation by ID
```

| MPW mode | `agy` |
| --- | --- |
| Tanya dulu | no flag (its default asks) |
| Rencana | `--mode plan` |
| Auto edit | `--mode accept-edits` |
| Auto | `--mode auto` |
| Full access | `--dangerously-skip-permissions` |

## S3: `claude --permission-mode`

`claude --permission-mode <m> --version` (a dry run; it starts no session):

```text
default, acceptEdits, plan, auto, bypassPermissions, manual, dontAsk   accepted
bogus   Allowed choices are acceptEdits, auto, bypassPermissions, manual, dontAsk, plan.
```

All five modes of the WP25 allowlist exist. `manual` and `dontAsk` are not on the allowlist, so the
daemon refuses them. This proves the flag is accepted, not that the account may use `auto`.

## S4: `claude auth status`

With `CLAUDE_CONFIG_DIR` pointing at an empty temporary folder (exit 1):

```json
{"loggedIn": false, "authMethod": "none", "configDirectory": "<that temporary folder>", "loginExpiresAt": null}
```

Without it, the owner's system login answers `loggedIn: true`, `authMethod: "claude.ai"` and more
fields, some personal. MPW keeps only `loggedIn`, `authMethod`, `configDirectory` (to compare) and
`loginExpiresAt`; the rest is dropped when parsing.

## Reading of the providers' terms (2026-12-18)

Anthropic's legal page forbids a third-party product from offering Claude.ai login of its own,
routing requests through subscription credentials, or collecting credentials. Users may sign in to
the unmodified binary. MPW starts the unmodified binary in a raw terminal, and the owner signs in
there. No contradiction with the spec was found for **personal use on the owner's machine**. This
is a reading, not legal advice; check it again before MPW is distributed to others.

The Antigravity terms forbid using its login outside the official runtime. MPW runs the unmodified
`agy`. They do not mention driving it from a terminal emulator.
