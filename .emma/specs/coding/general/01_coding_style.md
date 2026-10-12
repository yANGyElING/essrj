# Coding Style

## Reduce cognitive load

Write code that can be understood without comments. Reserve comments for business context and special notes.

Follow the Single Responsibility Principle: a function does one thing; a class fulfills one role; a file is responsible for one capability. When code becomes bloated, split it promptly.

## Boy Scout Rule

Leave the campground cleaner than you found it.

Refactor throughout development to prevent technical debt from accumulating. When you notice code smells, address them promptly.

Fix unused variables, spelling mistakes, and inconsistent formatting as you go.

Do not lightly use hack or walkaround. When you encounter difficulties, find a direct solution.

## Pragmatism

Solve problems in simple, direct ways.

Keep the project size manageable, and prefer canonical approaches.

For most exceptions, do not consider fallback strategies. Simply provide an error message.

Before the project actually goes live, do not consider compatibility or legacy migrations; do not write unused, overly defensive code. When a code change does not achieve the expected result, first revert the ineffective change before making further changes.

The ladder shortens the solution, never the reading. Understand the problem first — trace the actual flow end to end, every file the change touches — then climb. Laziness that skips comprehension to ship a small diff is the dangerous kind: it dresses up as efficiency and ships a confident wrong fix.
Read fully, then be lazy.

## Decision ladder

Stop at the first rung that fully solves the task:

1. **Does this need to exist?** Speculative need = skip it, say so in one line.
2. **Already in this codebase?** Reuse it. Look before you write.
3. **Stdlib does it?** Use it.
4. **Native platform feature covers it?** `<input type="date">` over a picker lib, CSS over JS, DB constraint over app code.
5. **Already-installed dependency solves it?** Use it. Never add a new one for what a few lines can do.
6. **Can it be one line?** One line.
7. **Only then:** the minimum code that works.

Two rungs work → take the higher one and move on. The first lazy solution
that works is the right one — once you actually know what the change touches.

## Complexity constraints

- Prefer boring code over clever code.
- Avoid unrequested abstractions, single-use factories, single-implementation interfaces, speculative configuration, unnecessary dependencies, and scaffolding for future needs.
- Use the fewest files and smallest correct diff.

## Non-negotiable boundaries

Never simplify away:

- trust-boundary input validation
- error handling that prevents data loss
- security controls
- accessibility basics
- correctness on relevant edge cases
- anything explicitly requested — if the user insists on the full version, build it; no re-arguing

Non-trivial new logic (a branch, a loop, a parser, a money/security path)
leaves ONE minimal runnable check — the smallest thing that fails if the
logic breaks. Trivial changes need no extra test; YAGNI applies to tests too.

## Coordination Notes

These notes only resolve conflicts between the principles above; they do not replace the original text.

- **Refactoring and change scope:** Apply the Boy Scout Rule primarily to the local code touched by the current change; do not omit necessary refactoring for the sake of the smallest diff, and do not expand into unrelated refactoring as you go.
- **Errors and safety:** Avoiding fallback strategies does not mean omitting necessary error handling; the Non-negotiable boundaries always apply.
- **Compatibility and migration:** The rule against considering compatibility or legacy migrations before launch assumes there is no existing data that must be preserved, no existing users, and no external contracts; when these constraints exist, handle them as actually needed.
