// Top-level functions, top-level lets, and builtins live in the global env —
// they must survive collection.
fn inc(x: i64) -> i64 {
    x + 1
}

let boxed = { answer: 1 };

perform Gc!();

// Churn allocations so any wrongly-freed slot gets reused/overwritten.
let mut i = 0;
let mut acc = 0;
while i < 100 {
    let o = { junk: i };
    acc = acc + o.junk;
    i = i + 1;
}

inc(41) == 42 && boxed.answer == 1 && Math::floor(2.5) == 2.0
