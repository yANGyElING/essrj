"""Build a HEAD-to-drag-only tab_sidebar blob in a scratch tree, then stage it."""
from pathlib import Path
import re
import subprocess

ROOT = Path("D:/Personal/vibe-coding/essrj")
SCRATCH = ROOT / ".cargo-test-logs" / "drag-stage-tree"
SOURCE = ROOT / "src/ui/tab_sidebar.rs"
TARGET = SCRATCH / "src/ui/tab_sidebar.rs"
DIFF = ROOT / ".cargo-test-logs/tab-sidebar-drag-baseline.diff"

# Hunk old-line numbers from the baseline diff. Exclusions are the close-button
# fade feature and one rename-prefill line; all other hunks are drag work.
EXCLUDE = {294, 1421, 2040, 2071}
text = DIFF.read_text(encoding="utf-8")
parts = re.split(r"(?=^@@ )", text, flags=re.MULTILINE)
header, hunks = parts[0], parts[1:]
selected = []
for hunk in hunks:
    match = re.match(r"@@ -(\d+)(?:,\d+)? \+\d+(?:,\d+)? @@", hunk)
    assert match, "Unexpected hunk header"
    if int(match.group(1)) not in EXCLUDE:
        selected.append(hunk)
assert len(selected) == len(hunks) - len(EXCLUDE)
patch = SCRATCH / "drag-only.patch"
SCRATCH.mkdir(parents=True, exist_ok=True)
patch.write_text(header + "".join(selected), encoding="utf-8", newline="\n")

# A scratch copy of HEAD gives the patch its exact base; the real worktree must
# remain untouched while we prepare the staged blob.
TARGET.parent.mkdir(parents=True, exist_ok=True)
head = subprocess.run(
    ["git", "show", "HEAD:src/ui/tab_sidebar.rs"],
    cwd=ROOT, check=True, capture_output=True,
).stdout
TARGET.write_bytes(head)
subprocess.run(["git", "apply", str(patch)], cwd=SCRATCH, check=True)

# Index-only update: make the index blob equal to HEAD + selected hunks.
subprocess.run(["git", "add", str(TARGET.relative_to(SCRATCH))], cwd=SCRATCH, check=True)
subprocess.run(
    ["git", "update-index", "--cacheinfo", "100644," + subprocess.run(
        ["git", "hash-object", "-w", str(TARGET)], cwd=ROOT, check=True,
        capture_output=True, text=True,
    ).stdout.strip(), "src/ui/tab_sidebar.rs"],
    cwd=ROOT, check=True,
)
print(f"Staged {len(selected)} drag-only hunks; excluded {sorted(EXCLUDE)}.")
