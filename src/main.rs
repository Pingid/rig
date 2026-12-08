use rig::init_cli;
use std::process::exit;

fn main() {
    match init_cli() {
        Ok(()) => {}
        Err(e) => {
            eprintln!("Error: {e:?}");
            exit(1)
        }
    }
}
