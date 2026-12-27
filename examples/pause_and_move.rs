//! Pauses a recorded run, moves it to another folder and goes on with its log.
//!
//! Run: cargo run --example pause_and_move

use std::sync::Arc;

use vuzol::{FileSystemStorage, HostValue, ProgramSnapshots, Result, RunOutcome, Runtime};

const SOURCE: &str = "
    host effect Ask(n: i64) -> i64;
    let mut total = 0;
    for i in 0..5000 { total = total + i; }
    total + perform Ask!(total)";

fn main() -> Result<()> {
    let root = std::env::temp_dir().join(format!("vuzol_move_{}", std::process::id()));
    let (laptop, server) = (root.join("laptop"), root.join("server"));
    std::fs::create_dir_all(&laptop).expect("a folder for the laptop");
    std::fs::create_dir_all(&server).expect("a folder for the server");
    let key = |folder: &std::path::Path, name: &str| folder.join(name).display().to_string();

    let mut rt = Runtime::new();
    rt.grant("Ask")?;
    rt.record_to(&key(&laptop, "run.vlog"))?;
    // Another thread can ask too. The run stops at the end of its slice.
    rt.pause_handle().request();
    let outcome = rt.eval_hosted(SOURCE)?;
    assert!(matches!(outcome, RunOutcome::Paused));
    rt.snapshot(&key(&laptop, "run.snap"))?;
    drop(rt);

    for name in ["run.vlog", "run.snap"] {
        std::fs::copy(laptop.join(name), server.join(name)).expect("a copy on the server");
    }

    let log = key(&server, "run.vlog");
    let storage = Arc::new(FileSystemStorage);
    let mut rt = Runtime::load_recorded(storage, &key(&server, "run.snap"), &log)?;
    rt.set_program_snapshots(ProgramSnapshots::Ignore);
    let mut outcome = rt.resume_paused()?;
    while let RunOutcome::Pending(calls) = outcome {
        for call in calls {
            rt.resume_with(call.id, HostValue::Int(1))?;
        }
        outcome = rt.run_hosted_continue()?;
    }
    println!("finished on the server: {outcome:?}");

    // The log has the whole run, from before and after the move.
    let (_, replayed) = Runtime::resume_from_log(&log)?;
    println!("replayed from its log:  {replayed:?}");

    std::fs::remove_dir_all(&root).expect("both folders are gone");
    Ok(())
}
