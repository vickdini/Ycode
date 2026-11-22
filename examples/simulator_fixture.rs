#[path = "../src/simulator_fixture.rs"]
mod support;

use std::{env, fs, io};

fn main() -> io::Result<()> {
    let path = env::args_os().nth(1).ok_or_else(|| {
        io::Error::new(io::ErrorKind::InvalidInput, "Pass the output fixture path.")
    })?;
    fs::write(path, support::import_fixture("_abs"))
}
