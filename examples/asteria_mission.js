// Asteria Mission Control
//
// A cinematic, self-contained tour of Vuzol:
//   - algebraic effects model each probe's sensor hardware
//   - fibers survey three routes concurrently
//   - a crashed probe is contained and handled as data
//   - pattern matching selects a flight plan
//   - the entire mission checkpoints immediately before launch
//
// Run the original timeline:
//   cargo run --bin vuzol examples/asteria_mission.js
//
// Resume the alternate timeline from the launch checkpoint:
//   cargo run --bin vuzol -- --resume asteria-mission.snap

perform Print!("╔══════════════════════════════════════════════╗");
perform Print!("║       ASTERIA // DEEP-SPACE CONTROL         ║");
perform Print!("╚══════════════════════════════════════════════╝");
perform Print!("");

var mission = {
    name: "ASTERIA-7",
    phase: "SURVEY",
    route: "UNDECIDED",
    confidence: 0
};

// The probe algorithm knows only that it can perform sensor effects.
// Its hardware is supplied by the handler below it.
function surveyProbe(name, distance, radiation, calibration) {
    return handle {
        perform Telemetry!(name, "link established");
        let raw = perform ReadField!(distance, radiation);
        let score = perform Calibrate!(raw, calibration);
        perform Telemetry!(name, "survey complete");
        { probe: name, score: score, status: "NOMINAL" }
    } with {
        ReadField!(d, r, resume) -> resume(120 - d * 2 - r * 3),
        Calibrate!(raw, offset, resume) -> resume(raw + offset),
        Telemetry!(probe, message, resume) -> {
            perform Print!("  [probe", probe, "]", message);
            resume(undefined)
        }
    };
}

perform Print!("Deploying autonomous survey wing...");

let auroraFiber = perform Fork!(function() {
    return surveyProbe("AURORA", 18, 4, 9);
});

let borealisFiber = perform Fork!(function() {
    return surveyProbe("BOREALIS", 23, 2, 14);
});

// This probe represents a real fault: no handler catches an unknown effect.
// The child fiber dies, while mission control continues safely.
let chimeraFiber = perform Fork!(function() {
    perform Print!("  [probe CHIMERA ] link established");
    return perform CorruptedSensorBus!("CHIMERA");
});

let auroraFate = perform Join!(auroraFiber);
let borealisFate = perform Join!(borealisFiber);
let chimeraFate = perform Join!(chimeraFiber);

let aurora = match (auroraFate) {
    {ok} => ok,
    {err} => { probe: "AURORA", score: 0, status: "LOST" }
};
let borealis = match (borealisFate) {
    {ok} => ok,
    {err} => { probe: "BOREALIS", score: 0, status: "LOST" }
};
let chimeraStatus = match (chimeraFate) {
    {ok} => "NOMINAL",
    {err} => "CONTAINED FAILURE"
};

perform Print!("");
perform Print!("Survey report");
perform Print!("  AURORA   score:", aurora.score, "status:", aurora.status);
perform Print!("  BOREALIS score:", borealis.score, "status:", borealis.status);
perform Print!("  CHIMERA  status:", chimeraStatus);

if (aurora.score >= borealis.score) {
    mission.route = "AURORA CORRIDOR";
    mission.confidence = aurora.score;
} else {
    mission.route = "BOREALIS PASSAGE";
    mission.confidence = borealis.score;
}

mission.phase = "COMMIT READY";
perform Print!("");
perform Print!("Flight plan:", mission.route);
perform Print!("Confidence:", mission.confidence);

// The snapshot contains the mission object, the chosen route, all fibers,
// the AST, environments, continuations, and this exact instruction pointer.
let timeline = perform Snapshot!("asteria-mission.snap");

perform Print!("");
perform Print!("Checkpoint timeline:", timeline);
if (timeline === "restored") {
    perform Print!("Recovery control has assumed command.");
} else {
    perform Print!("Primary control has committed the checkpoint.");
}

mission.phase = "LAUNCH";
let countdown = 3;
while (countdown > 0) {
    perform Print!("T minus", countdown);
    countdown = countdown - 1;
}

mission.phase = "IN FLIGHT";
perform Print!("IGNITION //", mission.name, "is in flight via", mission.route);
perform Print!("Mission state:", mission.phase);

"launch-complete"
