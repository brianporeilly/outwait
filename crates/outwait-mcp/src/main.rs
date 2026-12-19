//! MCP server exposing outwait's commands as tools, with the inner command as a structured field so
//! harness permission layers can inspect it. Not implemented yet; see section 6 of the
//! [design](https://github.com/brianporeilly/outwait/blob/main/docs/explanation/design.md).

use std::process::ExitCode;

fn main() -> ExitCode {
    eprintln!("outwait-mcp: not implemented yet");
    ExitCode::FAILURE
}
