# Use outwait from a Strands-based harness

Give a [Strands Agents](https://strandsagents.com/) agent tools that start, wait on, read and stop
long-running commands through outwait. The tools call the `ow` CLI with `--json` and return its
replies, so the agent sees exit codes, timings and bounded output instead of raw logs.

If the harness already uses MCP servers, [connecting over MCP](connect-over-mcp.md) needs no tool code.

## 1. Install `ow`

[Install outwait](install.md). The process that runs the agent needs `ow` on its `PATH` (or use the
full path below).

## 2. Define the tools

```python
import json
import subprocess

from strands import Agent, tool

OW = "ow"


def ow(command: str, *args: str) -> dict:
    """Runs `ow COMMAND --json ARGS...` and returns its JSON reply (errors included)."""
    done = subprocess.run(
        [OW, command, "--json", *args], capture_output=True, text=True, check=False
    )
    reply = json.loads(done.stdout) if done.stdout.strip() else {"error": done.stderr}
    reply["exit_status"] = done.returncode
    return reply


@tool
def start_job(name: str, command: list[str], until: str = "") -> dict:
    """Start a long-running command in the background and return its job id.

    Args:
        name: Short name for the job, such as "build" or "server".
        command: The program and its arguments, for example ["cargo", "test"].
        until: Optional regular expression; if set, wait until a line of output matches it
            (for example "Listening on") before returning.
    """
    wait = ["--until", until, "--timeout", "5m"] if until else []
    return ow("run", "--name", name, *wait, "--", *command)


@tool
def wait_job(job: str, timeout: str = "5m", fail_on: str = "") -> dict:
    """Wait until a job's command exits, then return its exit code and last lines of output.

    If "fired" is "timeout", the job is still running; call this again to keep waiting.

    Args:
        job: Job id or name.
        timeout: How long to wait at most, for example "30s" or "5m".
        fail_on: Optional regular expression; stop early if a line of output matches it.
    """
    extra = ["--fail-on", fail_on] if fail_on else []
    return ow("wait", job, "--timeout", timeout, *extra)


@tool
def read_job(job: str, tail: int = 50, stream: str = "both") -> dict:
    """Return the last lines of a job's output.

    Args:
        job: Job id or name.
        tail: How many lines.
        stream: "out", "err" or "both".
    """
    return ow("read", job, "--tail", str(tail), "--stream", stream)


@tool
def stop_job(job: str) -> dict:
    """Stop a job and every process it started."""
    return ow("kill", job)


agent = Agent(tools=[start_job, wait_job, read_job, stop_job])
```

`exit_status` is `ow`'s own exit code: for `wait`, the command's exit code, 124 for a timeout and
125 for an outwait error (see [exit codes](../reference/cli.md#exit-codes)).

## 3. Tell the agent when to use them

Add the rules from [agent instructions](../reference/agent-instructions.md) to the system prompt,
reworded for the tools: start long commands with `start_job`, wait with `wait_job`, read slices
with `read_job`, and stop with `stop_job`.

## 4. Detach slow shell commands (optional)

If the harness has its own shell tool with a time limit, it can detach from a slow command instead of
killing it. The agent then doesn't have to guess which commands are slow:

```python
@tool
def shell(script: str) -> dict:
    """Run a shell script. Returns its output and exit code if it finishes within 100 seconds.

    If "fired" is "timeout", it is still running as the job "id", and "tail" is its output so far:
    use wait_job to wait for it, read_job to read more, or stop_job to stop it.
    """
    limits = ["--timeout", "100s", "--tail", "all", "--max-bytes", "16K"]
    return ow("run", "--wait", *limits, "--", "sh", "-c", script)
```

If `tail_truncated` is true, the output was longer: `read_job` has the rest. To stop what is still running
when the session ends, see [clean up after an agent session](clean-up-after-a-session.md).

## 5. Events instead of waiting (optional)

A harness that runs its own event loop can follow a job in a thread and inject events into the
conversation. `ow watch JOB --json` prints one JSON object per line of output, then one with
`"event": "end"`:

```python
def follow(job: str, on_event) -> None:
    with subprocess.Popen(
        [OW, "watch", job, "--json", "--grep", "(error|FAILED)"],
        stdout=subprocess.PIPE,
        text=True,
    ) as watch:
        for line in watch.stdout:
            on_event(json.loads(line))
```

## Check it works

Ask the agent to "start `sleep 20 && echo done` as a job, wait for it, and tell me what it
printed". It should call `start_job`, then `wait_job`, and report `done` with exit code 0. `ow
status` in a terminal shows the same job.
