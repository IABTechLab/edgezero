//! Live suites share a lifecycle across multiple Cargo test binaries.
use crate::Result;

mod aws;
mod celld;

pub(super) fn run(args: &[String]) -> Result<()> {
    let root = crate::repository_root();
    match args {
        [name] if name == "aws" => aws::run(&root),
        [name] if name == "celld" => celld::run(&root),
        _ => Err("use provider <aws|celld>".into()),
    }
}
