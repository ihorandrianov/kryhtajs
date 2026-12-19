// Durable counter: run it, kill it, resume it — it continues.
//
//   cargo run --bin vuzol examples/durable_counter.js
//   cargo run --bin vuzol -- --resume counter.snap
let state = { i: 0 };

while (state.i < 5) {
    state.i = state.i + 1;
    let outcome = perform Snapshot!("counter.snap");
    perform Print!(outcome, "i =", state.i);
}
state.i
