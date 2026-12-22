// Simple generator pattern with Yield! effect

// Producer function
fn numbers(n: i64) / {Yield} {
    let mut i = 0;
    while i < n {
        perform Yield!(i);
        i = i + 1;
    }
}

// Consumer handles yields
perform Print!("Basic stream:");
handle {
    numbers(5)
} with {
    Yield!(value, resume) -> {
        perform Print!("got", value);
        resume(())
    }
}

// Transform: map
perform Print!("Mapped stream (x * 2):");
handle {
    handle {
        numbers(5)
    } with {
        Yield!(value, resume) -> {
            perform Yield!(value * 2);
            resume(())
        }
    }
} with {
    Yield!(value, resume) -> {
        perform Print!("got", value);
        resume(())
    }
}

// Transform: filter
perform Print!("Filtered stream (x > 2):");
handle {
    handle {
        numbers(5)
    } with {
        Yield!(value, resume) -> {
            if value > 2 {
                perform Yield!(value);
            }
            resume(())
        }
    }
} with {
    Yield!(value, resume) -> {
        perform Print!("got", value);
        resume(())
    }
}

// Early termination - stop after 3
perform Print!("Early stop after 3:");
handle {
    numbers(100)
} with {
    Yield!(value, resume) -> {
        perform Print!("got", value);
        if value < 3 {
            resume(());
        }
        // else don't resume - stops the stream
    }
}

perform Print!("done")
