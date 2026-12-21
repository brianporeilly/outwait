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

**Status:** early. `run`, `wait` (for exit, with a timeout), `status`, `read` (normalized or
raw, with `--ts`) and `kill` work, with `--json`; see the [CLI reference](docs/reference/cli.md).
Wait conditions (`--until`, `--fail-on`, `--stall`), `watch` and harness guides are next, so
parts of the example above are the target rather than today's behavior.

- [Design](docs/explanation/design.md)
- [Documentation](docs/README.md)
- [Contributing](CONTRIBUTING.md) and [agent instructions](AGENTS.md)

## License

Licensed under either of

- Apache License, Version 2.0 ([LICENSE-APACHE](LICENSE-APACHE))
- MIT license ([LICENSE-MIT](LICENSE-MIT))

at your option.

Unless you explicitly state otherwise, any contribution intentionally submitted for inclusion in
the work by you, as defined in the Apache-2.0 license, shall be dual licensed as above, without any
additional terms or conditions.
