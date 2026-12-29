# skugga

## Commit messages
Use [Conventional Commits](https://www.conventionalcommits.org/en/v1.0.0/): `<type>(<optional scope>): <summary>`.

- Types: `feat`, `fix`, `docs`, `test`, `refactor`, `perf`, `build`, `ci`, `chore`, `revert`.
- Scope, if any, is the area: `cli`, `engine`, `repo`, `format`, `os`.
- Summary: imperative, lower case, no final period, at most 72 characters.
- A breaking change has `!` after the type or scope and a `BREAKING CHANGE:` footer.
- A merge commit starts with `merge:` and says what it brings in.

- The next release version comes from the types: `!` is major, `feat` is minor, anything else is patch.

## CI and releases
- CI runs on pull requests and on pushes to `main`.
- A release is a manual run of the `build` workflow on `main`. Never tag by hand.

## Branch names
- `bugfix/<name>` for a fix, `feature/<name>` for everything else.
- `<name>` is lower case, words joined by `-`, and says what the branch does so that anyone understands it.
- No internal naming: no milestone, task, requirement or ticket ids, no agent or worktree names.
- Good: `feature/restore-to-windows-shares`, `bugfix/prune-keeps-damaged-packs`. Bad: `m3/t74`, `feature/FR-14`.
