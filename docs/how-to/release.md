# Release a new version

For maintainers. Why it works this way:
[ADR 0015](../explanation/decisions/0015-releases-are-drafted-by-our-own-workflow.md).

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
   This creates the tag `v0.2.0`.

If the workflow fails, nothing was published: fix the cause and run it again. If a draft already
exists, delete it first. Never replace the files of a published release; release a new patch version
instead.

To check that a downloaded archive was built by this repository's workflow:

```sh
gh attestation verify outwait-x86_64-unknown-linux-musl.tar.gz --repo brianporeilly/outwait
```
