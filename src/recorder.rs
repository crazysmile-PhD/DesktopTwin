//! Windows console entry point. PowerShell waits for and collects the result
//! even when the recorder is the last command in a pipeline.
#![windows_subsystem = "console"]
#![allow(dead_code, unused_imports)]
mod com;
mod common;
mod fps;
fn main() {
    let mut args: Vec<String> = std::env::args().skip(1).collect();
    if args.is_empty()
        && common::exe()
            .file_stem()
            .is_some_and(|v| v.to_string_lossy().ends_with("LiveFPS"))
    {
        args.push("--live".to_owned());
    }
    std::process::exit(fps::run(&args));
}
