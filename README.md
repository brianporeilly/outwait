# outwait

Run long commands (container builds, compiles, test suites, disk checks, servers) in the background
without losing output, then read, search, wait on, and kill them, from a terminal or from a
coding agent.

```sh
ow run --name build -- podman build .        # start in the background, get an id
ow wait build --fail-on '^Error' --timeout 9m # block until exit / match / stall / timeout
ow read build --tail 50 --ts elapsed          # bounded, normalized view of the output
ow run --until 'Listening on' -- cargo run    # start, return once ready, keep running
```

**Status:** design phase; nothing is implemented yet.

- [Design](docs/explanation/design.md)
- [Documentation](docs/README.md)
- [Contributing](CONTRIBUTING.md) and [agent instructions](AGENTS.md)
