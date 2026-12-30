# Contributing

The project is young and changes quickly. Open an [issue](https://github.com/Erik142/skugga/issues) before
you start on anything larger than a small fix.

## Branches

- `bugfix/<name>` for a fix, `feature/<name>` for everything else.
- The name is lower case with `-` between words and says what the branch does, without internal ids.

## Commits

[Conventional Commits](https://www.conventionalcommits.org/en/v1.0.0/):

```text
fix(repo): keep a pack that no index lists
```

Types are `feat`, `fix`, `docs`, `test`, `refactor`, `perf`, `build`, `ci`, `chore` and `revert`. Mark a
breaking change with `!`.

## Pull requests

- Run the [checks](building.md#checks) first.
- A change in behaviour comes with a test. A bug fix comes with a test that failed before.
- Do not weaken or skip a test to make a change pass.
- Update the documentation in the same pull request.
- A change to the bytes of a repository changes the [format](format.md) too.

## Safety

No test, tool or change may write to a physical disk. Tests use files and virtual disks.

## Releases

The workflow `build.yml` runs the checks and builds the binaries.

- On a pull request and on a push to `main` it keeps the binaries as artifacts of the run.
- Started by hand on `main`, it creates the tag `vX.Y.Z` and a GitHub pre-release with the binaries and
  `SHA256SUMS`.

The version comes from the commit messages since the last release:

| Commits since the last release | Next version |
|---|---|
| `!` after the type, or a `BREAKING CHANGE:` footer | major |
| `feat:` | minor |
| anything else, such as `fix:`, `docs:` or `ci:` | patch |

## License

Contributions are dual licensed under MIT and Apache 2.0, as the project is.
