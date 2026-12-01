# Verify an MPW project

The composite action checks the project in `GITHUB_WORKSPACE` with the verifier
built from the action's own revision. Use a full checkout of the PR merge
result. Set `base` to the target branch commit for that PR.

```yaml
on: pull_request
permissions:
  contents: read
jobs:
  mpw:
    runs-on: ubuntu-latest
    steps:
      - uses: actions/checkout@fbc6f3992d24b796d5a048ff273f7fcc4a7b6c09
        with:
          fetch-depth: 0
          persist-credentials: false
      # Replace the placeholder with the approved MPW commit SHA.
      - uses: KaisAbiyyi/mind-place-workstation/.github/actions/verify@<mpw-sha>
        with:
          base: ${{ github.event.pull_request.base.sha }}
```

For an existing project, protect `/.mindplace/log/` and `/.mindplace/views/`
with maintainer entries in the project's GitHub `CODEOWNERS` and require
code-owner review on the protected branch. Copy the
`/.mindplace/log/*.jsonl -text` Git attribute to preserve exact log bytes and
`/.mindplace/views/*.md text eol=lf` to keep generated Markdown at LF line endings.

Run `mpw views generate` after appending records and commit the session's JSONL
and Markdown together. Run `mpw verify --base <commit>` from the project root
before pushing. Use `--project <dir>` after the required arguments to target
a different project.
