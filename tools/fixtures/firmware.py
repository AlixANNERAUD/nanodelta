"""Test with pairs of public firmware releases.

Download MicroPython releases, check their SHA-256, create patches with the
Python tool `detools`, apply each patch with `nanodelta` (`tools/apply`) and
compare each byte with the new image. Write the patch sizes to `out/sizes.md`.

    uv run firmware.py
    uv run firmware.py --slices  # Also write the small committed fixtures.

Build `tools/apply` first: `cargo build --release` in that directory.
"""

import hashlib
import io
import struct
import subprocess
import sys
import urllib.request
from collections import Counter
from pathlib import Path

import detools

HERE = Path(__file__).resolve().parent
OUT = HERE / "out"
APPLY = HERE.parent / "apply" / "target" / "release" / "apply"
URL = "https://micropython.org/resources/firmware/"

# MicroPython is distributed under the MIT licence.
# https://github.com/micropython/micropython/blob/master/LICENSE
FILES = {
    "RPI_PICO2-20250809-v1.26.0.uf2": "a7c9a2f8958bc68b11c33137ee74512b645ee1463528619ab37b2e4d52dfc291",
    "RPI_PICO2-20250911-v1.26.1.uf2": "0616a3a4298a3c32c9092b71a431867dafcb4250f467245bcf2b6fe9704e4548",
    "RPI_PICO2-20251209-v1.27.0.uf2": "27eff5ed77cbdca286bb24eb77a75f81ca1821ba5b9de9e2e352ce91eb4ec161",
    "ESP32_GENERIC_C3-20250809-v1.26.0.bin": "3b0af2bbe4a2b3b2c748101f517c244cf563171fc2f108e08d3670a4eed34a8c",
    "ESP32_GENERIC_C3-20250911-v1.26.1.bin": "349c9eee019eb6b026ca5b7c6069393a9b2a67098cc29fdbac5c82a286c8afa2",
    "ESP32_GENERIC_C3-20251209-v1.27.0.bin": "41388c500efaed40ca912e4917421f3fc44a99b708dcb4f68f0892df0425ecf4",
}

# Name, core, old release, new release.
PAIRS = [
    ("thumb-patch", "Thumb (RP2350)", *[list(FILES)[i] for i in (0, 1)]),
    ("thumb-minor", "Thumb (RP2350)", *[list(FILES)[i] for i in (1, 2)]),
    ("riscv-patch", "RISC-V (ESP32-C3)", *[list(FILES)[i] for i in (3, 4)]),
    ("riscv-minor", "RISC-V (ESP32-C3)", *[list(FILES)[i] for i in (4, 5)]),
]

# The committed fixtures are a part of the two images of the first pair.
SLICE = slice(0x3A000, 0x3E000)
SLICE_DIRECTORY = HERE.parents[1] / "crates/nanodelta/tests/data/micropython"

# Name of the patch, then the arguments of `detools.create_patch`.
PATCHES = {
    "none": {"compression": "none"},
    "heatshrink": {"compression": "heatshrink"},
    "heatshrink-11-10": {
        "compression": "heatshrink",
        "heatshrink_window_sz2": 11,
        "heatshrink_lookahead_sz2": 10,
    },
    "match-blocks": {"compression": "heatshrink", "algorithm": "match-blocks"},
}


def download(name: str) -> bytes:
    path = OUT / "downloads" / name
    if not path.exists():
        path.parent.mkdir(parents=True, exist_ok=True)
        request = urllib.request.Request(URL + name, headers={"User-Agent": "fixtures"})
        with urllib.request.urlopen(request, timeout=120) as response:
            path.write_bytes(response.read())
    data = path.read_bytes()
    digest = hashlib.sha256(data).hexdigest()
    if digest != FILES[name]:
        sys.exit(f"{name}: SHA-256 is {digest}, expected {FILES[name]}")
    return data


def uf2_to_binary(data: bytes) -> bytes:
    """The flash image of a UF2 file. Gaps are erased bytes."""
    blocks = []
    for at in range(0, len(data), 512):
        magic0, magic1, flags, address, size, _, _, family = struct.unpack_from(
            "<8I", data, at
        )
        assert (magic0, magic1) == (0x0A324655, 0x9E5D5157), at
        if not flags & 1:
            blocks.append((family, address, data[at + 32 : at + 32 + size]))
    # The file can hold a block of another family for a chip erratum.
    family = Counter(family for family, _, _ in blocks).most_common(1)[0][0]
    blocks = [(address, payload) for other, address, payload in blocks if other == family]
    start = min(address for address, _ in blocks)
    end = max(address + len(payload) for address, payload in blocks)
    image = bytearray(b"\xff" * (end - start))
    for address, payload in blocks:
        image[address - start : address - start + len(payload)] = payload
    return bytes(image)


def image(name: str) -> bytes:
    data = download(name)
    return uf2_to_binary(data) if name.endswith(".uf2") else data


def write_slices() -> None:
    old, new = (image(name)[SLICE] for name in PAIRS[0][2:])
    SLICE_DIRECTORY.mkdir(parents=True, exist_ok=True)
    (SLICE_DIRECTORY / "old.bin").write_bytes(old)
    (SLICE_DIRECTORY / "new.bin").write_bytes(new)
    for name in ("none", "heatshrink"):
        patch = io.BytesIO()
        detools.create_patch(
            io.BytesIO(old), io.BytesIO(new), patch, use_mmap=False, **PATCHES[name]
        )
        (SLICE_DIRECTORY / f"{name}.patch").write_bytes(patch.getvalue())


def main() -> None:
    if not APPLY.exists():
        sys.exit(f"build {APPLY} first")
    rows = ["| Core | Releases | New image | Patch, default | Patch, 11 and 10 bits |"]
    rows.append("|---|---|---:|---:|---:|")
    details = ["| Pair | " + " | ".join(f"`{name}`" for name in PATCHES) + " |"]
    details.append("|---|" + "---:|" * len(PATCHES))
    for pair, core, old_name, new_name in PAIRS:
        old, new = image(old_name), image(new_name)
        directory = OUT / pair
        directory.mkdir(parents=True, exist_ok=True)
        (directory / "old.bin").write_bytes(old)
        (directory / "new.bin").write_bytes(new)
        sizes = {}
        for name, options in PATCHES.items():
            patch = io.BytesIO()
            detools.create_patch(
                io.BytesIO(old), io.BytesIO(new), patch, use_mmap=False, **options
            )
            path = directory / f"{name}.patch"
            path.write_bytes(patch.getvalue())
            sizes[name] = len(patch.getvalue())
            output = directory / f"{name}.out"
            result = subprocess.run(
                [
                    APPLY,
                    directory / "old.bin",
                    path,
                    output,
                    hashlib.sha256(new).hexdigest(),
                ],
                capture_output=True,
                text=True,
                check=True,
            ).stdout.strip()
            if result != f"ok {len(new)}" or output.read_bytes() != new:
                sys.exit(f"{pair} {name}: {result}, the image differs")
            output.unlink()
            print(f"{pair} {name}: {sizes[name]} bytes, identical image")
        versions = " to ".join(
            name.split("-v")[1].rsplit(".", 1)[0] for name in (old_name, new_name)
        )
        cells = [
            f"{sizes[name]} ({100 * sizes[name] / len(new):.1f} %)"
            for name in ("heatshrink", "heatshrink-11-10")
        ]
        rows.append(f"| {core} | {versions} | {len(new)} | {cells[0]} | {cells[1]} |")
        details.append(
            f"| {pair} | " + " | ".join(str(sizes[name]) for name in PATCHES) + " |"
        )
    table = "\n".join(rows) + "\n\n" + "\n".join(details) + "\n"
    (OUT / "sizes.md").write_text(table)
    print(table)
    if "--slices" in sys.argv[1:]:
        write_slices()


if __name__ == "__main__":
    main()
