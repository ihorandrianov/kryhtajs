//! Vuzol REPL and CLI
//!
//! Uses Runtime with CEKH machine for direct AST interpretation.

use vuzol::typecheck::diagnostics::render_all;
use vuzol::{JSError, JSValue, Result, RunOutcome, Runtime};

use std::io::{self, BufRead, Write};

fn parse_size(s: &str) -> Option<u64> {
    let (digits, mult) = match s.as_bytes().last()? {
        b'K' | b'k' => (&s[..s.len() - 1], 1024u64),
        b'M' | b'm' => (&s[..s.len() - 1], 1024 * 1024),
        b'G' | b'g' => (&s[..s.len() - 1], 1024 * 1024 * 1024),
        _ => (s, 1),
    };
    if digits.is_empty() {
        return None;
    }
    digits.parse::<u64>().ok()?.checked_mul(mult)
}

fn main() -> Result<()> {
    let mut args: Vec<String> = std::env::args().skip(1).collect();

    let mut fuel: Option<u64> = None;
    if let Some(pos) = args.iter().position(|a| a == "--fuel") {
        if pos + 1 >= args.len() {
            eprintln!("Error: --fuel requires a step count");
            std::process::exit(1);
        }
        match args[pos + 1].parse::<u64>() {
            Ok(n) => fuel = Some(n),
            Err(_) => {
                eprintln!("Error: --fuel expects an integer, got '{}'", args[pos + 1]);
                std::process::exit(1);
            }
        }
        args.drain(pos..pos + 2);
        if args.iter().any(|a| a == "--fuel") {
            eprintln!("Error: --fuel given more than once");
            std::process::exit(1);
        }
    }

    let mut memory: Option<u64> = None;
    if let Some(pos) = args.iter().position(|a| a == "--memory") {
        if pos + 1 >= args.len() {
            eprintln!("Error: --memory requires a size (logical bytes; K/M/G suffixes)");
            std::process::exit(1);
        }
        match parse_size(&args[pos + 1]) {
            Some(n) => memory = Some(n),
            None => {
                eprintln!(
                    "Error: --memory expects an integer with an optional K/M/G suffix, got '{}'",
                    args[pos + 1]
                );
                std::process::exit(1);
            }
        }
        args.drain(pos..pos + 2);
        if args.iter().any(|a| a == "--memory") {
            eprintln!("Error: --memory given more than once");
            std::process::exit(1);
        }
    }

    if let Some(pos) = args.iter().position(|a| a == "--check") {
        args.remove(pos);
        if args.iter().any(|a| a == "--check") {
            eprintln!("Error: --check given more than once");
            std::process::exit(1);
        }
        for (flag, given) in [("--fuel", fuel.is_some()), ("--memory", memory.is_some())] {
            if given {
                eprintln!("Error: {flag} cannot be combined with --check; nothing runs");
                std::process::exit(1);
            }
        }
        return match args.as_slice() {
            [path] => check(path),
            _ => {
                eprintln!("Error: Usage: vuzol --check <file.vzl>");
                std::process::exit(1);
            }
        };
    }

    match args.first().map(String::as_str) {
        Some("--resume") => match args.get(1) {
            Some(path) => {
                if fuel.is_some() {
                    eprintln!(
                        "Error: --fuel cannot be combined with --resume; a resumed runtime is not fresh"
                    );
                    std::process::exit(1);
                }
                if memory.is_some() {
                    eprintln!(
                        "Error: --memory cannot be combined with --resume; a resumed runtime is not fresh"
                    );
                    std::process::exit(1);
                }
                resume(path)
            }
            None => {
                eprintln!("Error: Usage: vuzol --resume <file.snap>");
                std::process::exit(1);
            }
        },
        Some("--record") => match (args.get(1), args.get(2)) {
            (Some(log), Some(script)) => record(log, script, fuel, memory),
            _ => {
                eprintln!("Error: Usage: vuzol --record <file.vlog> <script.vzl>");
                std::process::exit(1);
            }
        },
        Some("--replay") => match args.get(1) {
            Some(path) => {
                if fuel.is_some() {
                    eprintln!(
                        "Error: --fuel cannot be combined with --replay; fuel config comes from the log header"
                    );
                    std::process::exit(1);
                }
                if memory.is_some() {
                    eprintln!(
                        "Error: --memory cannot be combined with --replay; memory config comes from the log header"
                    );
                    std::process::exit(1);
                }
                replay_log(path)
            }
            None => {
                eprintln!("Error: Usage: vuzol --replay <file.vlog>");
                std::process::exit(1);
            }
        },
        Some(path) => {
            let source = std::fs::read_to_string(path)
                .map_err(|_| JSError::InternalError("Failed to read file"))?;
            run(path, &source, fuel, memory)
        }
        None => {
            if fuel.is_some() {
                eprintln!("Error: --fuel is not supported in the REPL; provide a script");
                std::process::exit(1);
            }
            if memory.is_some() {
                eprintln!("Error: --memory is not supported in the REPL; provide a script");
                std::process::exit(1);
            }
            repl()
        }
    }
}

/// `path` is where the program came from.
fn print_error(path: &str, error: &JSError) {
    match error {
        JSError::Rejected(rejection) => eprint!("{}", rejection.render(path)),
        _ => eprintln!("Error: {error}"),
    }
}

/// Prints the warnings before `source` runs. Its errors come from the run.
fn print_warnings(runtime: &Runtime, path: &str, source: &str) {
    if let Ok(warnings) = runtime.check(source) {
        eprint!("{}", render_all(&warnings, path, source));
    }
}

fn check(path: &str) -> Result<()> {
    let checked = std::fs::read_to_string(path)
        .map_err(|e| JSError::Message(format!("cannot read {path}: {e}")))
        .and_then(|source| {
            let warnings = Runtime::new().check(&source)?;
            Ok(render_all(&warnings, path, &source))
        });
    match checked {
        Ok(warnings) => {
            eprint!("{warnings}");
            Ok(())
        }
        Err(e) => {
            print_error(path, &e);
            std::process::exit(1);
        }
    }
}

fn resume(path: &str) -> Result<()> {
    let attempt = std::fs::read(path)
        .map_err(|e| JSError::Message(format!("snapshot: cannot read {path}: {e}")))
        .and_then(|bytes| {
            Runtime::from_snapshot(&bytes)
                .map_err(|e| JSError::Message(format!("snapshot: cannot resume {path}: {e}")))
        });

    let mut runtime = match attempt {
        Ok(rt) => rt,
        Err(e) => {
            eprintln!("Error: {}", e);
            std::process::exit(1);
        }
    };

    match runtime.run_resumed() {
        Ok(outcome) => {
            report_outcome(outcome, &runtime);
            Ok(())
        }
        Err(e) => {
            eprintln!("Error: {}", e);
            std::process::exit(1);
        }
    }
}

fn record(log_path: &str, script_path: &str, fuel: Option<u64>, memory: Option<u64>) -> Result<()> {
    let source = std::fs::read_to_string(script_path)
        .map_err(|_| JSError::InternalError("Failed to read file"))?;
    let mut runtime = Runtime::new();
    if let Some(n) = fuel {
        if let Err(e) = runtime.set_fuel(Some(n)) {
            eprintln!("Error: {}", e);
            std::process::exit(1);
        }
    }
    if let Some(n) = memory {
        if let Err(e) = runtime.set_memory_limit(Some(n)) {
            eprintln!("Error: {}", e);
            std::process::exit(1);
        }
    }
    print_warnings(&runtime, script_path, &source);
    if let Err(e) = runtime
        .record_to(log_path)
        .and_then(|_| runtime.eval_hosted(&source))
        .map(|outcome| report_outcome(outcome, &runtime))
    {
        print_error(script_path, &e);
        std::process::exit(1);
    }
    Ok(())
}

fn replay_log(path: &str) -> Result<()> {
    match Runtime::resume_from_log(path) {
        Ok((runtime, outcome)) => {
            report_outcome(outcome, &runtime);
            Ok(())
        }
        Err(e) => {
            print_error(path, &e);
            std::process::exit(1);
        }
    }
}

fn report_outcome(outcome: RunOutcome, runtime: &Runtime) {
    match outcome {
        RunOutcome::Done(result) => {
            if !matches!(result, JSValue::Unit) {
                println!("{}", runtime.interpreter.to_source(result));
            }
        }
        RunOutcome::Pending(calls) => {
            eprintln!(
                "Error: run is waiting on host effect '{}'; the CLI has no host tools — answer it from a Rust embedder",
                calls[0].effect
            );
            std::process::exit(1);
        }
        RunOutcome::OutOfFuel { spent } => {
            eprintln!("out of fuel after {spent} steps");
            std::process::exit(1);
        }
        RunOutcome::OutOfMemory { live, limit } => {
            eprintln!("out of memory: {live} live logical bytes exceeds limit {limit}");
            std::process::exit(1);
        }
        RunOutcome::Paused => unreachable!("the CLI never asks for a pause"),
    }
}

fn repl() -> Result<()> {
    println!("Vuzol v0.1.0 — вузол (Runtime)");
    println!("Type 'exit' or Ctrl+D to quit\n");

    let stdin = io::stdin();
    let mut runtime = Runtime::new();

    loop {
        print!("> ");
        io::stdout().flush().unwrap();

        let mut line = String::new();
        match stdin.lock().read_line(&mut line) {
            Ok(0) => break,
            Ok(_) => {
                let line = line.trim();
                if line == "exit" {
                    break;
                }
                if line.is_empty() {
                    continue;
                }

                print_warnings(&runtime, "<repl>", line);
                match runtime.eval(line) {
                    Ok(JSValue::Unit) => {}
                    Ok(result) => println!("{}", runtime.interpreter.to_source(result)),
                    Err(e) => print_error("<repl>", &e),
                }
            }
            Err(e) => {
                eprintln!("Read error: {}", e);
                break;
            }
        }
    }

    println!("\nGoodbye!");
    Ok(())
}

fn run(path: &str, source: &str, fuel: Option<u64>, memory: Option<u64>) -> Result<()> {
    let mut runtime = Runtime::new();
    if let Some(n) = fuel {
        if let Err(e) = runtime.set_fuel(Some(n)) {
            eprintln!("Error: {}", e);
            std::process::exit(1);
        }
    }
    if let Some(n) = memory {
        if let Err(e) = runtime.set_memory_limit(Some(n)) {
            eprintln!("Error: {}", e);
            std::process::exit(1);
        }
    }
    print_warnings(&runtime, path, source);
    match runtime.eval_hosted(source) {
        Ok(outcome) => report_outcome(outcome, &runtime),
        Err(e) => {
            print_error(path, &e);
            std::process::exit(1);
        }
    }
    Ok(())
}

#[cfg(test)]
mod cli_tests {
    use super::parse_size;

    #[test]
    fn parse_size_accepts_plain_and_suffixed() {
        assert_eq!(parse_size("1024"), Some(1024));
        assert_eq!(parse_size("64K"), Some(64 * 1024));
        assert_eq!(parse_size("64k"), Some(64 * 1024));
        assert_eq!(parse_size("2M"), Some(2 * 1024 * 1024));
        assert_eq!(parse_size("1G"), Some(1024 * 1024 * 1024));
    }

    #[test]
    fn parse_size_rejects_junk() {
        assert_eq!(parse_size(""), None);
        assert_eq!(parse_size("K"), None);
        assert_eq!(parse_size("12Q"), None);
        assert_eq!(parse_size("-5"), None);
        assert_eq!(parse_size("1.5M"), None);
    }
}
