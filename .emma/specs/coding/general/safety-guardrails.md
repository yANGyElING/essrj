# Ponytail — Safety guardrails

The always-on append block (Ponytail Engineering Principles) already
states the non-negotiable boundaries and the one-check rule. This spec
only adds what it doesn't cover, and it applies when the task touches
external input, permissions, data writes/deletes, hardware, or
accessibility.

## Hardware calibration

Hardware is never the ideal on paper: a real clock drifts, a real sensor
reads off, a PCA9685 runs a few percent fast. Leave the calibration knob,
not just less code, the physical world needs tuning a minimal model can't see.

## Test form

One minimal runnable check means an `assert`-based `demo()`/`__main__`
self-check or one small `test_*.py` — no frameworks, no fixtures, no
per-function suites unless asked.