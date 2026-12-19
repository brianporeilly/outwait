# Add a CI check

Use this to add a lint, test step or tool to CI while keeping `just check` identical to CI.

1. Add a `just` recipe that runs the check, and add it to `check` (or to `meta` for non-Rust
   checks).
2. Add the step to `.github/workflows/ci.yml`:
   - in an existing job if it's quick and fits, or in a new job with
     `permissions: contents: read`;
   - pin any new action to a full commit SHA with a `# vX.Y.Z` comment;
   - install cargo tools with `taiki-e/install-action`, pinned to an exact version;
   - pin any other tool version in an `env:` variable with a Renovate `customManagers` entry;
   - pass values to scripts through `env:`, never `${{ }}` inside `run:`.
3. If you added a job, add it to `ci-ok`'s `needs` list. Branch protection doesn't change.
4. Add tool configuration at the repository root (or `.config/`), not inside the workflow.
5. Update the job table in [CI conventions](../reference/conventions/ci.md) and the tool list in
   [run the checks locally](run-checks-locally.md).
6. Run `just check` and `just actions`, then open the PR with a `ci:` commit.
