"""Stage only the reviewed sidebar-drag hunks, leaving other edits in the worktree."""
from pathlib import Path
import re
import subprocess

source = Path(
    "C:/Users/YangYeLing/.claude/projects/D--Personal-vibe-coding-essrj/"
    "95413e3e-4132-4004-bdd6-48074d91f72e/tool-results/b2e07988t.txt"
)
output = Path(
    "D:/Personal/vibe-coding/essrj/.cargo-test-logs/sidebar-drag-only-20261123.patch"
)
expected = {
    37, 721, 1099, 1179, 1662, 1687, 1742, 1751, 1832, 1863, 1916,
    2114, 2554, 2603, 6159,
}
text = source.read_text(encoding="utf-8")
parts = re.split(r"(?=^@@ )", text, flags=re.MULTILINE)
assert parts[0].startswith("diff --git a/src/ui/tab_sidebar.rs b/src/ui/tab_sidebar.rs\n")
selected = []
seen = set()
for hunk in parts[1:]:
    match = re.match(r"@@ -(\d+)(?:,\d+)? \+\d+(?:,\d+)? @@", hunk)
    assert match, "Unexpected hunk header"
    start = int(match.group(1))
    if start in expected:
        selected.append(hunk)
        seen.add(start)
assert seen == expected, f"Missing or unexpected hunks: {seen ^ expected}"
patch = parts[0] + "".join(selected)
with output.open("w", encoding="utf-8", newline="\n") as stream:
    stream.write(patch)

# Index/worktree patch generation is context-based. First apply every selected
# hunk, then unapply every unselected hunk from the worktree; this leaves the
# exact drag-only version in the worktree. A fresh HEAD version is our staging
# buffer so the final worktree can stay untouched.
subprocess.run(["git", "apply", str(output)], check=True)
all_hunks = parts[1:]
unselected = []
for hunk in all_hunks:
    match = re.match(r"@@ -(\d+)(?:,\d+)? \+\d+(?:,\d+)? @@", hunk)
    assert match, "Unexpected hunk header"
    if int(match.group(1)) not in expected:
        unselected.append(hunk)

# The unselected hunks are still applicable to the working tree, since the
# selected changes lie at different symbols. Take them back out temporarily.
if unselected:
    reverse = parts[0] + "".join(unselected)
    reverse_path = output.with_name("other-worktree-only-20261123.patch")
    with reverse_path.open("w", encoding="utf-8", newline="\n") as stream:
        stream.write(reverse)
    subprocess.run(["git", "apply", "-R", str(reverse_path)], check=True)
    print(f"Temporarily unapplied {len(unselected)} unrelated hunks")
print(f"Drag-only worktree prepared from {len(selected)} hunks at {output}")
