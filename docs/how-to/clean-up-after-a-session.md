# Clean up after an agent session

Jobs outlive the agent that started them. If you run agents from a harness or a script, tag each
session's jobs, so that you can see what is still running when it ends, and stop it.

## 1. Tag the session's jobs

Set `OUTWAIT_TAGS` to an id of your own in the agent's environment. Every job started from there gets the
tag, through the shell or through `ow mcp`; the agent doesn't need to know.

```sh
OUTWAIT_TAGS=session-42 my-agent
```

If the harness runs `ow` itself, `ow run --tag session-42` does the same for one job.

The environment has to reach the `ow` process. If commands run in a container or on another machine, set
the variable there.

## 2. Check for running jobs

When the agent says it is done:

```sh
ow ls --tag session-42 --state starting,running,draining --all --json
```

If `jobs` is empty, nothing is running. Otherwise you can tell the agent which jobs are left, and let it
wait for them or stop them. `draining` jobs have finished but left processes behind.
Add `lost` to the states to see jobs whose supervisor died: `ow status ID --json` says in `lost.command`
whether the command is still running.

## 3. Stop what is left

Once the agent itself has stopped, so that it can't start another job:

```sh
ow kill --tag session-42 --grace 5s --json
```

This exits with 0 when everything is stopped or nothing was running. The logs stay: read them with
`ow read`, and remove old ones with `ow gc`.

Check `lost` in the reply as well. Those jobs' supervisors died, for example for lack of memory, and it isn't
certain that the processes found are theirs. Look at them with `ow status ID`, and stop them with
`ow kill ID`.
