//! `talkit` — send one IPC request to Kit and print the JSON response.
//!
//! The remaining arguments are joined with spaces, a newline is appended, and
//! the response is printed verbatim. `MANGO_INSTANCE_SIGNATURE` is accepted as
//! a fallback so the old `mmsg` scripts can talk to a nested Kit during tests.

use std::io::Write;
use std::os::unix::net::UnixStream;

const USAGE: &str = "\
usage: talkit <command> [args...]

examples:
  talkit get version
  talkit get all-monitors
  talkit dispatch view,2
  talkit dispatch spawn,gtk3-demo

input injection (same-user IPC socket only):
  talkit input move 960 540
  talkit input moveby -20 0
  talkit input click left
  talkit input down left
  talkit input up left
  talkit input key super+return
  talkit input keydown alt
  talkit input keyup alt
  talkit input type hello world
  talkit input scroll down 3
  talkit input scroll right 2

The socket is read from KIT_INSTANCE_SIGNATURE (or MANGO_INSTANCE_SIGNATURE).
";

fn main() -> std::process::ExitCode {
    match run() {
        Ok(()) => std::process::ExitCode::SUCCESS,
        Err(err) => {
            atomical::log_error!("talkit: {err}");
            std::process::ExitCode::FAILURE
        }
    }
}

fn run() -> Result<(), Box<dyn std::error::Error>> {
    let args: Vec<String> = std::env::args().skip(1).collect();
    if args.is_empty() || args[0] == "-h" || args[0] == "--help" || args[0] == "help" {
        print!("{USAGE}");
        return Ok(());
    }
    if args[0] == "--version" || args[0] == "-V" {
        println!("talkit {}", env!("CARGO_PKG_VERSION"));
        return Ok(());
    }

    let path = std::env::var_os("KIT_INSTANCE_SIGNATURE")
        .or_else(|| std::env::var_os("MANGO_INSTANCE_SIGNATURE"))
        .ok_or("KIT_INSTANCE_SIGNATURE is not set; is Kit running?")?;

    let mut stream = UnixStream::connect(path)?;
    stream.write_all(args.join(" ").as_bytes())?;
    stream.write_all(b"\n")?;
    stream.flush()?;

    use std::io::BufRead;
    let reader = std::io::BufReader::new(stream);
    for line in reader.lines() {
        println!("{}", line?);
    }
    Ok(())
}
