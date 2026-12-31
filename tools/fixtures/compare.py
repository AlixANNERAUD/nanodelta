"""Compare `nanodelta` with the Python decoder of `detools` on changed patches.

    uv run compare.py [count]

Build `tools/apply` first: `cargo build --release` in that directory.

`nanodelta` must give the same image for each unchanged patch. It must never
accept a patch that `detools` refuses, and it must never give another image. It
can refuse a changed patch that `detools` accepts, for the reasons in `STRICTER`
only, and a changed stream of an empty new image.
"""

import hashlib
import io
import random
import re
import subprocess
import sys
import tempfile
from collections import Counter
from concurrent.futures import ThreadPoolExecutor
from pathlib import Path

import detools

HERE = Path(__file__).resolve().parent
DATA = HERE.parents[1] / "crates" / "nanodelta" / "tests" / "data"
APPLY = HERE.parent / "apply" / "target" / "release" / "apply"

# Errors of `nanodelta` for patches that `detools` accepts.
STRICTER = {
    # `detools` ignores the padding bit of the first byte.
    "PatchType": "the padding bit of the first byte is set",
    # `detools` ignores all bytes after a new size of zero, and the unused bits
    # of the last byte of a `heatshrink` stream.
    "TrailingData": "bytes or bits follow the end",
    # `detools` reads a negative size as zero.
    "Size": "a size is negative",
    # `detools` accepts a position outside the old image until it reads there,
    # and moves a negative position to zero.
    "OldImageOutOfRange": "a position is outside the old image",
    # `detools` accepts any number of groups of segments that add no byte.
    "NoProgress": "too many groups of segments add no byte",
    # `detools` accepts a `heatshrink` lookahead as long as the window.
    "HeatshrinkHeader": "the heatshrink header is invalid",
}

SEEDS = [
    ("small", "none"),
    ("small", "heatshrink"),
    ("small", "heatshrink-w4-l3"),
    ("small", "heatshrink-w11-l4"),
    ("empty-new", "none"),
    ("empty-new", "heatshrink"),
    ("empty-new", "match-blocks-none"),
    ("empty-new", "match-blocks"),
    ("empty-old", "none"),
    ("identical", "heatshrink"),
    ("runs", "none"),
    ("runs", "heatshrink"),
    ("micropython", "heatshrink"),
]


def change(generator: random.Random, patch: bytes) -> bytes:
    data = bytearray(patch)
    for _ in range(generator.choice([1, 1, 1, 2, 4])):
        kind = generator.randrange(6)
        # The fields of the format are near the start and the end.
        at = generator.choice(
            [
                generator.randrange(len(data) + 1),
                generator.randrange(min(len(data), 12) + 1),
                max(0, len(data) - generator.randrange(8)),
            ]
        )
        if kind == 0 and at < len(data):
            data[at] ^= 1 << generator.randrange(8)
        elif kind == 1 and at < len(data):
            data[at] = generator.choice([0, 1, 0x3F, 0x40, 0x41, 0x7F, 0x80, 0xFF])
        elif kind == 2:
            data[at:at] = generator.randbytes(generator.randrange(1, 4))
        elif kind == 3:
            del data[at : at + generator.randrange(1, 4)]
        elif kind == 4:
            del data[at:]
        else:
            data += generator.randbytes(generator.randrange(1, 4))
    return bytes(data)


def reference(old: bytes, patch: bytes) -> bytes | None:
    """The image that `detools` gives, or `None` if it refuses the patch."""
    output = io.BytesIO()
    try:
        detools.apply_patch(io.BytesIO(old), io.BytesIO(patch), output)
    except Exception:
        return None
    return output.getvalue()


def check(job: tuple[int, str, str, bytes]) -> tuple[str, str | None]:
    """Returns the outcome of one changed patch, and a failure if there is one."""
    index, case, name, patch = job
    old_path = DATA / case / "old.bin"
    expected = reference(old_path.read_bytes(), patch)
    with tempfile.TemporaryDirectory(dir=HERE / "out") as directory:
        patch_path = Path(directory) / "patch"
        output_path = Path(directory) / "output"
        patch_path.write_bytes(patch)
        arguments = [APPLY, old_path, patch_path, output_path]
        if expected is not None:
            arguments.append(hashlib.sha256(expected).hexdigest())
        result = subprocess.run(arguments, capture_output=True, text=True, timeout=60)
        label = f"{index} {case} {name} {patch.hex() if len(patch) < 80 else ''}"
        if result.returncode != 0:
            return "crash", f"{label}: {result.stderr}"
        answer = result.stdout.strip()
        output = output_path.read_bytes()
    accepted = answer.startswith("ok ") or answer == "error HashMismatch"
    if expected is None:
        if accepted:
            return "accepted", f"{label}: detools refuses it, nanodelta says {answer}"
        return "both refuse", None
    if answer.startswith("ok ") and output == expected:
        return "same image", None
    if accepted:
        return "other image", f"{label}: {answer}, the images differ"
    error = re.sub(r"^error Patch\((\w+).*", r"\1", answer)
    # `detools` ignores all bytes after a new size of zero.
    if expected == b"" and answer.startswith("error Patch("):
        return "stricter: a changed stream of an empty image", None
    if error not in STRICTER:
        return "refused", f"{label}: detools accepts it, nanodelta says {answer}"
    return f"stricter: {STRICTER[error]}", None


def main() -> None:
    count = int(sys.argv[1]) if len(sys.argv) > 1 else 3000
    if not APPLY.exists():
        sys.exit(f"build {APPLY} first")
    (HERE / "out").mkdir(exist_ok=True)
    generator = random.Random(1)
    jobs = []
    for case, name in SEEDS:
        patch = (DATA / case / f"{name}.patch").read_bytes()
        jobs.append((len(jobs), case, name, patch))
    while len(jobs) < count:
        case, name = generator.choice(SEEDS)
        patch = (DATA / case / f"{name}.patch").read_bytes()
        jobs.append((len(jobs), case, name, change(generator, patch)))
    outcomes = Counter()
    failures = []
    with ThreadPoolExecutor(max_workers=2) as pool:
        for job, (outcome, failure) in zip(jobs, pool.map(check, jobs)):
            # The first jobs are the unchanged patches.
            if job[0] < len(SEEDS) and outcome != "same image":
                failure = failure or f"{job[1]} {job[2]}, unchanged: {outcome}"
            outcomes[outcome] += 1
            if failure:
                failures.append(failure)
    for outcome, number in outcomes.most_common():
        print(f"{number:6}  {outcome}")
    if failures:
        sys.exit("\n".join(failures[:20]) + f"\n{len(failures)} failures")


if __name__ == "__main__":
    main()
