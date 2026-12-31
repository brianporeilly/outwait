# Release a new version

For maintainers. Why it works this way:
[ADR 0015](../explanation/decisions/0015-releases-are-drafted-by-our-own-workflow.md) and, for crates.io,
[ADR 0029](../explanation/decisions/0029-publish-to-crates-io.md).

1. Pick the version from the changes under `## [Unreleased]` in `CHANGELOG.md`, following the
   [versioning rules](../reference/conventions/git-and-prs.md#versioning-and-releases).
2. On a new branch, run `just prepare-release 0.2.0`. It sets the version and dates the changelog
   section.
3. Edit the new changelog section for someone who uses outwait: it becomes the release notes. Merge
   lines about the same feature, and drop what users don't notice.
4. Open a PR titled `chore(release): v0.2.0`. The `Release` workflow runs a trial build of every
   target. Merge the PR once it's green.
5. In **Actions → Release**, choose **Run workflow** on `main`. It tests and builds again, then
   creates a draft release.
6. Open the draft under **Releases**, check the notes and the files, and choose **Publish release**.
   This creates the tag `v0.2.0` and starts the `Publish crates` workflow, which publishes the same version to crates.io.
7. Check that **Actions → Publish crates** is green.

If the `Release` workflow fails, nothing was published: fix the cause and run it again. If a draft already
exists, delete it first. Never replace the files of a published release; release a new patch version
instead.

If `Publish crates` fails, choose **Re-run failed jobs**: it publishes only what is missing. If the code has to change for that,
release a new patch version.

## The first time on crates.io

Trusted publishing works only for crates that exist, so publish the first version by hand, after step 6:

1. Sign in to [crates.io](https://crates.io/) with GitHub, and verify your email address in the account settings.
2. Create an API token with the scope `publish-new`, no longer valid than a day.
3. Publish from the tag, in a clean clone. `cargo login` asks for the token:

   ```sh
   git clone --branch v0.2.0 https://github.com/brianporeilly/outwait outwait-release
   cd outwait-release
   cargo login
   cargo publish --locked -p outwait-core
   cargo publish --locked -p outwait
   cargo logout
   ```

4. Revoke the token on crates.io.
5. For **both** crates, open **Settings → Trusted Publishing** and add a GitHub publisher: owner `brianporeilly`, repository `outwait`,
   workflow `publish-crates.yml`, environment `crates-io`. Then turn on the setting that requires trusted publishing, so that
   no token can publish them.

## Check an archive

To check that a downloaded archive was built by this repository's workflow:

```sh
gh attestation verify outwait-x86_64-unknown-linux-musl.tar.gz --repo brianporeilly/outwait
```
