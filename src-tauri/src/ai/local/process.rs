//! Helpers shared by the local server managers.
//!
//! `llama.cpp` and Strata are two different programs with two different CLIs,
//! but they are launched, watched and logged in exactly the same way: a hidden
//! child process, one log line per line of stdout/stderr, and a local port that
//! has to be free before the process can own it. Those three facts live here so
//! there is one implementation rather than one per runtime.

use std::net::TcpListener;

/// Whether a loopback port can still be bound.
///
/// A successful bind proves nothing is listening; the listener is dropped at
/// once, so the check does not hold the port itself.
pub fn port_is_available(port: u16) -> bool {
    TcpListener::bind(("127.0.0.1", port)).is_ok()
}

/// Reads a child's output line by line, handing each line to `sink`.
///
/// The read error is passed through rather than swallowed: a caller that shows
/// logs needs to say "Log read failed: ..." instead of an empty panel that
/// looks like a silent process. Reading stops after the first error, because a
/// broken pipe does not start working again.
pub fn read_lines<R, F>(reader: R, mut sink: F)
where
    R: std::io::Read,
    F: FnMut(Result<String, std::io::Error>),
{
    use std::io::{BufRead, BufReader};

    for line in BufReader::new(reader).lines() {
        let failed = line.is_err();
        sink(line);
        if failed {
            break;
        }
    }
}
