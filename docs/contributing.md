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

## License

Contributions are dual licensed under MIT and Apache 2.0, as the project is.
