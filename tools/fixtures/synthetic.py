"""Write the small test fixtures of `crates/nanodelta/tests/data`.

The images are synthetic. The patches come from the Python tool `detools`.
The output is the same on each run. `firmware.py --slices` writes the case
`micropython`.
"""

import io
import random
import shutil
import struct
from pathlib import Path

import detools

DATA = Path(__file__).resolve().parents[2] / "crates" / "nanodelta" / "tests" / "data"


def patch(old: bytes, new: bytes, **options) -> bytes:
    output = io.BytesIO()
    detools.create_patch(io.BytesIO(old), io.BytesIO(new), output, use_mmap=False, **options)
    return output.getvalue()


def apply(old: bytes, data: bytes) -> bytes:
    output = io.BytesIO()
    detools.apply_patch(io.BytesIO(old), io.BytesIO(data), output)
    return output.getvalue()


def image(seed: int, size: int) -> bytes:
    """An image with code-like repetitions, addresses and padding."""
    generator = random.Random(seed)
    functions = [generator.randbytes(generator.randrange(8, 64)) for _ in range(40)]
    data = bytearray()
    while len(data) < size:
        data += generator.choice(functions)
        data += struct.pack("<I", 0x0800_0000 + len(data))
        if generator.randrange(16) == 0:
            data += b"\xff" * generator.randrange(16, 200)
    return bytes(data[:size])


def change(seed: int, old: bytes) -> bytes:
    """A new release of `old`: inserted, removed, changed and moved parts."""
    generator = random.Random(seed)
    new = bytearray(old)
    new[100:100] = generator.randbytes(60)
    del new[900:1000]
    for _ in range(50):
        new[generator.randrange(len(new))] ^= 1 << generator.randrange(8)
    block = bytes(new[2000:2600])
    del new[2000:2600]
    new += block
    new += generator.randbytes(300)
    return bytes(new)


def repetitive(seed: int) -> tuple[bytes, bytes]:
    """Images that repeat 16 bytes. `bsdiff` then writes long runs of groups of
    segments that add no byte to the new image."""
    generator = random.Random(seed)
    unit = generator.randbytes(16)
    old = bytearray(unit * 250)
    old[generator.randrange(len(old))] = generator.randrange(256)
    new = bytearray(unit * 1000)
    for _ in range(160):
        new[generator.randrange(len(new))] = generator.randrange(256)
    return bytes(old), bytes(new)


def write(case: str, old: bytes, new: bytes, patches: dict[str, dict]) -> None:
    directory = DATA / case
    if directory.exists():
        shutil.rmtree(directory)
    directory.mkdir(parents=True)
    (directory / "old.bin").write_bytes(old)
    (directory / "new.bin").write_bytes(new)
    for name, options in patches.items():
        data = patch(old, new, **options)
        if options.get("patch_type", "sequential") == "sequential" and (
            options.get("data_format") is None
        ):
            assert apply(old, data) == new, (case, name)
        (directory / f"{name}.patch").write_bytes(data)


def heatshrink(window: int, lookahead: int) -> dict:
    return {
        "compression": "heatshrink",
        "heatshrink_window_sz2": window,
        "heatshrink_lookahead_sz2": lookahead,
    }


SUPPORTED = {
    "none": {"compression": "none"},
    "heatshrink": {"compression": "heatshrink"},
}


def main() -> None:
    old = image(1, 6000)
    new = change(2, old)

    write(
        "small",
        old,
        new,
        {
            **SUPPORTED,
            "heatshrink-w4-l3": heatshrink(4, 3),
            "heatshrink-w11-l4": heatshrink(11, 4),
            "heatshrink-w14-l13": heatshrink(14, 13),
            "match-blocks": {"compression": "heatshrink", "algorithm": "match-blocks"},
            "refused-lzma": {"compression": "lzma"},
            "refused-crle": {"compression": "crle"},
            "refused-arm-cortex-m4": {"compression": "none", "data_format": "arm-cortex-m4"},
            "refused-in-place": {
                "compression": "none",
                "patch_type": "in-place",
                "memory_size": 16384,
                "segment_size": 1024,
            },
            "refused-hdiffpatch": {
                "compression": "none",
                "patch_type": "hdiffpatch",
                "algorithm": "hdiffpatch",
            },
        },
    )
    # With `match-blocks`, `detools` writes a stream for an empty new image.
    write(
        "empty-new",
        old,
        b"",
        {
            **SUPPORTED,
            "match-blocks-none": {"compression": "none", "algorithm": "match-blocks"},
            "match-blocks": {"compression": "heatshrink", "algorithm": "match-blocks"},
        },
    )
    write("repetitive", *repetitive(96), SUPPORTED)
    write("empty-old", b"", image(3, 700), SUPPORTED)
    write("identical", old, old, SUPPORTED)
    write("unrelated", image(4, 1500), image(5, 2500), SUPPORTED)
    # Runs of the same byte make back-references that overlap themselves.
    write("runs", b"\x00" * 3000, b"\x00" * 1000 + b"\xaa" * 3000, SUPPORTED)


if __name__ == "__main__":
    main()
