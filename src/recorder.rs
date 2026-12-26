//! Windows console entry point. PowerShell waits for and collects the result
//! even when the recorder is the last command in a pipeline.
#![windows_subsystem = "console"]
#![allow(dead_code, unused_imports)]
mod com;
mod common;
mod fps;
fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    std::process::exit(fps::run(&args));
}
