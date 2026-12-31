# outwait-core

The internals of [outwait](https://github.com/brianporeilly/outwait), which runs long commands in the background and
keeps their output: job directories, the output log, the supervisor of each job, and what `wait`, `watch`, `read` and
`status` are built on.

**This isn't a library for other programs.** Its Rust API may change in any release, also in patch releases, and
isn't in the changelog. To use outwait from a program, run `ow` with `--json`: its
[output](https://github.com/brianporeilly/outwait/blob/main/docs/reference/cli.md) and the files of a
[job directory](https://github.com/brianporeilly/outwait/blob/main/docs/reference/job-directory.md) are documented.
