# 0011. A job ends twice: when its command exits, and when it is drained

- **Status:** Accepted
- **Date:** 2026-12-21

## Context

A command can leave processes behind that outlive it: a server started with `&`, a test runner's
leaked browser or build service, or a background step that is still printing. Some of these hold
the command's stdout or stderr open; some don't.

Three definitions of "the job ended" were considered (see Alternatives). Each answers a different
question:

- "Did the command finish, and with what code?" (what `wait` callers need, promptly);
- "Is all of its output recorded?" (what `read` and `watch` need);
- "Is anything of this job still running?" (what cleanup needs).

Picking one hangs `wait` forever on leaked processes, or loses trailing output, or hides processes
left behind. The design goal is that a waiter is never stuck and never misled.

## Decision

Record two moments, and report what is left in between.

1. **Exited.** When the command (the direct child) exits, the supervisor waits briefly (at most
   50 ms) for its pipes to close, then writes the `exited` event and `exit.json` with the exit code
   or signal. If processes of the job are still running, or its output is still open, both carry
   `lingering`: the process ids and whether output is still open. The job's state is `exited` from
   this moment, and `wait --exit` fires.
2. **Drained.** The supervisor keeps recording output until the pipes are closed **and** no
   process of the job is left, then writes the `drained` event, releases the lock and exits. Until
   then the state is `exited` and **draining**; `read` and `watch` follow the log to this point.

The **processes of a job** are: the command's process group, every process descended from the
command, and, on Linux, every process the supervisor inherits as a child subreaper
(`PR_SET_CHILD_SUBREAPER`), which catches descendants that start their own session. On macOS,
descendants that leave the process group and are re-parented to `launchd` can't be tracked.

Leftover processes are **reported, not killed**, by default:

- `lingering` is in `exit.json`, the `exited` event and every JSON reply that reports the exit;
  human output prints a warning naming the processes and how to stop them.
- `--reap[=GRACE]` opts in to cleanup: `GRACE` after the command exits, the supervisor sends
  `SIGTERM` to the job's remaining processes, and `SIGKILL` 5 seconds later to any still left,
  recording a `reaped` event each time.
- `ow kill` stops a job's processes at any time, running or draining: `SIGTERM` (or `--signal`),
  then `SIGKILL` after `--grace`. A job stopped this way is marked `killed` in `exit.json`.

## Alternatives considered

- **Ended when the pipes close** (a shell pipeline's rule, and the first implementation): never
  loses output, but a leaked process holding stdout makes the job run forever and `wait --exit`
  hang. That is the failure outwait exists to remove.
- **Ended when the command exits**, reading no further (the container and service manager rule):
  prompt and predictable, but it cuts off trailing output and hides leftover processes.
- **Ended when no process of the job is left:** right for cleanup, but hangs on intentional
  background processes and on leaks alike, even ones that closed their output.
- **Kill leftovers by default** (as systemd and CI runners do): keeps machines clean, but breaks
  `sh -c 'server &'` and similar intended uses in a way users wouldn't expect from a tool that
  only observes. Kept as the opt-in `--reap`.

## Consequences

- `exit.json` means "the command is over", not "everything is over"; `drained` (or the lock being
  free) means the latter. The [job directory reference](../../reference/job-directory.md)
  describes both.
- The supervisor tracks the process tree: on Linux by reading `/proc` and acting as a subreaper
  (and reaping the zombies it inherits); elsewhere with `ps`. Tracking on macOS is best-effort.
- A process outside the tree that holds the output open (possible on macOS) delays `drained`
  indefinitely; the job still reports its exit, and `ow kill` can't find that process.
- `ow kill` needs the supervisor's process id to find inherited processes, so the `started` event
  records it.
