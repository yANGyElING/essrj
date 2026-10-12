---
name: hunt
description: Diagnosis loop for hard bugs and performance regressions.
---

# Diagnosing Bugs

A discipline for hard bugs. Simplify steps only when explicitly justified.

## Phase 1: Build a feedback loop

This is the skill. Everything else is mechanical. If you have a tight pass/fail signal for the bug (one that goes red on this bug), you will find the cause; bisection, hypothesis-testing, and instrumentation all just consume it. If you don't have one, no amount of staring at code will save you.

Spend disproportionate effort here. Be aggressive. Be creative. Refuse to give up.

### Start with the available evidence

Pin down the trigger conditions, expected vs actual behavior, time window, and observation point. Leave unknowns unknown.

Use the available evidence and code to reconstruct the execution path through static analysis, then try to build a runnable check. Do not assume production logs, complete inputs, or access to production are available.

Distinguish what records prove happened, what code shows could happen, and which conditions remain unverified. Static reasoning helps construct a repro; it is not itself a reproduced failure.

### Ways to construct one, in roughly this order

1. Failing test at whatever seam reaches the bug: unit, integration, e2e.
2. Curl / HTTP script against a running dev server.
3. CLI invocation with a fixture input, diffing stdout against a known-good snapshot.
4. Headless browser script (Playwright / Puppeteer) that drives the UI and asserts on DOM/console/network.
5. Replay a captured trace. Save a real network request / payload / event log to disk; replay it through the code path in isolation.
6. Throwaway harness. Spin up a minimal subset of the system (one service, mocked deps) that exercises the bug code path with a single function call.
7. Property / fuzz loop. If the bug is "sometimes wrong output", generate batches of inputs and look for the failure mode.
8. Bisection harness. If the bug appeared between two known states (commit, dataset, version), automate "boot at state X, check, repeat" so you can git bisect run it.
9. Differential loop. Run the same input through old-version vs new-version (or two configs) and diff outputs.
10. Human-in-the-loop script. Last resort. If a human must click, structure the steps and capture the results so the output feeds back into the next check.

Build the right feedback loop, and the bug is 90% fixed.

### Tighten the loop

Treat the loop as a product. Once you have a loop, tighten it:

- Can I make it faster? (Cache setup, skip unrelated init, narrow the test scope.)
- Can I make the signal sharper? (Assert on the specific symptom, not "didn't crash".)
- Can I make it more deterministic? (Pin time, seed RNG, isolate filesystem, freeze network.)

A 30-second flaky loop is barely better than no loop; a 2-second deterministic one is tight, a debugging superpower.

### Non-deterministic bugs

The goal is not a clean repro but a higher reproduction rate. Repeat the trigger, parallelise, add stress, narrow timing windows, inject sleeps. A 50%-flake bug is much easier to debug than a 1%-flake bug, so work on raising the rate.

Record the number of runs and failures. One passing run does not prove the bug is gone.

### When you genuinely cannot build a loop

Say so explicitly. List what you tried and the minimum evidence still needed: missing inputs, runtime records, environment conditions, or new observation points.

When user assistance is needed, provide directly runnable commands, scripts, or SQL. State where to run them, the required parameters, and what to return. Bundle related collection into one simple pass rather than asking for scattered follow-ups.

If a runnable loop remains unavailable, give each hypothesis a checkable prediction and test it against code, logs, or known-good vs failing samples. Keep hypotheses unresolved when the evidence cannot distinguish them. Static evidence can establish a cause when it proves the relevant conditions and mechanism; do not report that as a successful repro.

### Check the loop

For a runnable loop, name one command (a script path, a test invocation, a curl) that you have already run at least once, and retain its invocation and key output. Check that it is:

- [ ] Red-capable: it drives the actual bug code path and asserts the user's exact symptom, so it can go red on this bug and green once fixed. Not "runs without erroring"; it must be able to catch this specific bug.
- [ ] Deterministic: same verdict every run (flaky bugs: a pinned, high reproduction rate, per above).
- [ ] Fast enough for repeated checks.
- [ ] Runnable unattended where possible; any necessary human steps are structured and consolidated.

If you catch yourself building a theory without a way to test it, stop: jumping straight to a plausible explanation is the failure this skill prevents. Either build the loop or identify the evidence that could disprove the explanation.

## Phase 2: Reproduce + minimise

When a runnable loop is available, run it. Watch it go red as the bug appears.

Confirm:

- [ ] The loop produces the failure mode the user described, not a different failure that happens to be nearby. Wrong bug = wrong fix.
- [ ] The failure is reproducible across multiple runs (or, for non-deterministic bugs, reproducible at a high enough rate to debug against).
- [ ] You have captured the exact symptom (error message, wrong output, slow timing) so later checks can verify the fix actually addresses it.

### Minimise

Once it's red, shrink the repro to the smallest scenario that still goes red. Cut inputs, callers, config, data, and steps one at a time, re-running the loop after each cut, and keep only what's load-bearing for the failure.

Why bother: a minimal repro shrinks the hypothesis space in Phase 3 (fewer moving parts left to suspect) and becomes a clean regression test.

Aim for a repro where every remaining element is load-bearing: removing any one of them makes the loop go green.

With only recorded evidence, narrow the requests, time window, and code paths. Compare normal vs failing behavior when evidence for both is available. Missing records do not prove an event did not happen, and a reduction that was not run is not a verified minimisation.

## Phase 3: Hypothesise

Generate 3–5 ranked hypotheses before testing any of them for a complex bug. Do not pad the list for a simple, clear-cut problem. Single-hypothesis generation anchors on the first plausible idea.

Each hypothesis must be falsifiable: state the prediction it makes.

> If <X> is the cause, then <changing Y> will make the bug disappear / <changing Z> will make it worse.

When only recorded evidence can be checked:

> If <X> is the cause, then <Y> should be observable / normal and failing samples should differ at <Z>.

If you cannot state the prediction, the hypothesis is a vibe: discard or sharpen it.

Rank the hypotheses by the available evidence. Include the basis for the ranking, and revise it when new facts arrive.

## Phase 4: Instrument

Each probe must map to a specific prediction from Phase 3. Change one variable at a time.

Choose the lowest-cost check that distinguishes the most remaining hypotheses. Reassess the candidates after each result.

Tool preference:

1. Debugger / REPL inspection if the env supports it. One breakpoint beats ten logs.
2. Targeted logs at the boundaries that distinguish hypotheses.
3. Never "log everything and grep".

Tag every debug log with a unique prefix, e.g. [DEBUG-a4f2]. Cleanup at the end becomes a single grep. Untagged logs survive; tagged logs die.

Perf branch. For performance regressions, logs are usually wrong. Instead: establish a baseline measurement (timing harness, performance.now(), profiler, query plan), then bisect. Measure first, fix second.

### Check the experiment against the incident

A failure reproduced under constructed conditions proves that the mechanism can fail; evidence is still needed that those conditions held in the actual incident.

Temporal proximity is not causation. Correlating records across requests, instances, or services requires a shared identifier or a verified mechanism.

Challenge the leading explanation with the strongest alternative. If it explains the same evidence, find a check that distinguishes the two.

The cause must explain the material symptoms and path differences through a concrete mechanism. Separate trigger conditions, contributing conditions, and unrelated observations.

## Regression verification

A regression test should catch the failure before the fix and pass after it, but only if there is a correct seam for it.

A correct seam is one where the test exercises the real bug pattern as it occurs at the call site. If the only available seam is too shallow (single-caller test when the bug needs multiple callers, unit test that can't replicate the chain that triggered the bug), a regression test there gives false confidence.

If no correct seam exists, that itself is the finding. Note it. Identify what prevents a faithful regression test. Do not write a test that cannot catch the bug just to have a test.

Reliable regression verification follows this sequence:

1. Turn the minimised repro into a failing test at that seam.
2. Watch it fail. If you forced the red by changing a test double or fixture, diff against a pristine copy to prove the mutation landed before you trust it.
3. Once the fix is applied, watch the same test pass.
4. Re-run the feedback loop against the original (un-minimised) scenario.

Forcing a failure can check the test's sensitivity; it does not replace evidence of the original bug.

## Cleanup checks

When checking diagnostic artifacts and verification results:

- [ ] After a fix, the original repro no longer reproduces (re-run the feedback loop).
- [ ] After a fix, the regression test passes (or absence of a correct seam is documented).
- [ ] Temporary [DEBUG-...] instrumentation is removed when no longer needed (grep the prefix).
- [ ] Throwaway prototypes are deleted or moved to a clearly-marked debug location; useful repros and fixtures are retained as regression assets.
- [ ] The hypothesis that turned out correct and its key evidence are recorded, so the next debugger learns.

Keep incomplete checks explicit. Unverified does not mean passed.

If several rounds do not converge, use the `unstack` skill to reassess the approach.
