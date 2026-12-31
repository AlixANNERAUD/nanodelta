"""Measures the flash, RAM and stack that `nanodelta` needs on two 32-bit
targets, next to the C decoder of detools.

Run it with `uv run run.py`. It writes the report to `out/size.md`.
"""

import datetime
import hashlib
import os
import shutil
import struct
import subprocess
import tarfile
import urllib.request
from dataclasses import dataclass
from pathlib import Path

from elftools.elf.constants import SH_FLAGS
from elftools.elf.elffile import ELFFile
from unicorn import (
    UC_ARCH_ARM,
    UC_ARCH_RISCV,
    UC_MODE_MCLASS,
    UC_MODE_RISCV32,
    UC_MODE_THUMB,
    Uc,
    arm_const,
    riscv_const,
)

HERE = Path(__file__).resolve().parent
OUT = HERE / "out"
PATCHES = HERE.parent.parent / "crates/nanodelta/tests/data/micropython"

DETOOLS_URL = (
    "https://github.com/eerimoq/detools/archive/"
    "a7cc5383e60959ba5d3f87da9bd7aa04aa39e3c8.tar.gz"
)
DETOOLS_SHA256 = "87d89b59ce57ddba3ea610974581ac1e8400ac0757ab943804d9b022ba0dfcc4"

# The memory map of the emulator. FLASH and RAM are those of `link.ld`.
FLASH, FLASH_SIZE = 0x0800_0000, 512 * 1024
RAM, RAM_SIZE = 0x2000_0000, 64 * 1024
PARAMETERS = 0x3000_0000
WINDOW, PAGE = 0x3001_0000, 0x3002_0000
OLD, PATCH, NEW = 0x4000_0000, 0x5000_0000, 0x6000_0000

WINDOW_LENGTH, PAGE_LENGTH = 256, 1024
PAINT = 0xA5


@dataclass
class Target:
    triple: str
    gcc: str
    flags: list[str]
    nm: str


TARGETS = [
    Target(
        "thumbv7em-none-eabihf",
        "arm-none-eabi-gcc",
        ["-mcpu=cortex-m4", "-mthumb", "-mfloat-abi=hard", "-mfpu=fpv4-sp-d16"],
        "arm-none-eabi-nm",
    ),
    Target(
        "riscv32imc-unknown-none-elf",
        "riscv64-unknown-elf-gcc",
        ["--specs=picolibc.specs", "-march=rv32imc", "-mabi=ilp32"],
        "riscv64-unknown-elf-nm",
    ),
]

# Name, features, and RUSTFLAGS of each Rust decoder program.
RUST = [
    ("Rust", "decoder", ""),
    ("Rust, heatshrink", "decoder,heatshrink", ""),
    ("Rust, heatshrink, async", "decoder,heatshrink,async", ""),
    ("Rust, heatshrink, SHA-256 of the caller", "decoder,heatshrink,caller-sha256", ""),
    (
        "Rust, heatshrink, compact SHA-256",
        "decoder,heatshrink",
        '--cfg sha2_backend_soft="compact"',
    ),
]


def output(*command, **options):
    return subprocess.run(
        command, check=True, capture_output=True, text=True, **options
    ).stdout


def build_rust(target, features, level, rustflags):
    environment = os.environ | {
        "CARGO_TARGET_DIR": str(OUT / "target"),
        "CARGO_PROFILE_RELEASE_OPT_LEVEL": level,
        "RUSTFLAGS": rustflags,
    }
    subprocess.run(
        ["cargo", "build", "--quiet", "--release", "--target", target.triple]
        + ["--features", features],
        cwd=HERE / "probe",
        env=environment,
        check=True,
    )
    suffix = f"{features or 'base'}-{level}{'-compact' if rustflags else ''}"
    program = OUT / "elf" / f"{target.triple}-rust-{suffix}"
    shutil.copy(OUT / "target" / target.triple / "release/probe", program)
    return program


def fetch_detools():
    archive = OUT / "detools-a7cc538.tar.gz"
    if not archive.exists():
        urllib.request.urlretrieve(DETOOLS_URL, archive)
    digest = hashlib.sha256(archive.read_bytes()).hexdigest()
    if digest != DETOOLS_SHA256:
        raise SystemExit(f"{archive} has the SHA-256 {digest}: delete it")
    source = OUT / "detools-source"
    with tarfile.open(archive) as tar:
        tar.extractall(source, filter="data")
        root = tar.getnames()[0].split("/")[0]
    return source / root / "c"


def build_c(target, source, heatshrink, level, base):
    name = f"{'base' if base else 'decoder'}-{int(heatshrink)}-{level}"
    program = OUT / "elf" / f"{target.triple}-c-{name}"
    files = [HERE / "c/probe.c", source / "detools.c"]
    if heatshrink:
        files.append(source / "heatshrink/heatshrink_decoder.c")
    output(
        target.gcc,
        *target.flags,
        f"-O{level}",
        "-ffunction-sections",
        "-fdata-sections",
        "-nostartfiles",
        "-Wl,--gc-sections",
        *(["-Wl,-e,start_base"] if base else []),
        "-T",
        HERE / "link.ld",
        "-DDETOOLS_CONFIG_FILE_IO=0",
        "-DDETOOLS_CONFIG_COMPRESSION_LZMA=0",
        "-DDETOOLS_CONFIG_COMPRESSION_CRLE=0",
        f"-DDETOOLS_CONFIG_COMPRESSION_HEATSHRINK={int(heatshrink)}",
        "-I",
        source,
        "-I",
        source / "heatshrink",
        *files,
        "-o",
        program,
    )
    return program


def sections(elf):
    """The sections that the program has in memory."""
    return [
        section
        for section in elf.iter_sections()
        if section["sh_flags"] & SH_FLAGS.SHF_ALLOC and section["sh_size"]
    ]


def flash_size(program):
    """Bytes in flash: code, constants and the initial values of `.data`."""
    with program.open("rb") as file:
        return sum(
            section["sh_size"]
            for section in sections(ELFFile(file))
            if section["sh_type"] != "SHT_NOBITS"
        )


def symbols(target, program):
    """Demangled names and sizes of the symbols that have a size."""
    for line in output(target.nm, "--demangle", "--print-size", program).splitlines():
        fields = line.split(maxsplit=3)
        if len(fields) == 4 and len(fields[1]) > 1:
            yield fields[3], int(fields[1], 16)


def sha256_size(target, program):
    return sum(
        size
        for name, size in symbols(target, program)
        if name.removeprefix("<").startswith("sha2::")
    )


def panic_symbols(target, program):
    lines = output(target.nm, "--demangle", program).splitlines()
    names = [line.split(maxsplit=2)[-1] for line in lines]
    return {
        name for name in names if name == "panicked" or "core::panicking" in name
    }


def run(target, program, patch_name):
    """Applies one patch in the emulator, and returns what it measured."""
    old = (PATCHES / "old.bin").read_bytes()
    new = (PATCHES / "new.bin").read_bytes()
    patch = (PATCHES / patch_name).read_bytes()

    arm = target.triple.startswith("thumb")
    if arm:
        machine = Uc(UC_ARCH_ARM, UC_MODE_THUMB | UC_MODE_MCLASS)
        machine.ctl_set_cpu_model(arm_const.UC_CPU_ARM_CORTEX_M4)
        stack_pointer = arm_const.UC_ARM_REG_SP
        counter = arm_const.UC_ARM_REG_PC
    else:
        machine = Uc(UC_ARCH_RISCV, UC_MODE_RISCV32)
        stack_pointer = riscv_const.UC_RISCV_REG_SP
        counter = riscv_const.UC_RISCV_REG_PC

    def pages(size):
        return (size + 0xFFF) & ~0xFFF

    for address, size in [
        (FLASH, FLASH_SIZE),
        (RAM, RAM_SIZE),
        (PARAMETERS, 0x1000),
        (WINDOW, 0x1000),
        (PAGE, 0x1000),
        (OLD, pages(len(old))),
        (PATCH, pages(len(patch))),
        (NEW, pages(len(new))),
    ]:
        machine.mem_map(address, size)

    static_end = RAM
    with program.open("rb") as file:
        elf = ELFFile(file)
        for section in sections(elf):
            address = section["sh_addr"]
            if section["sh_type"] != "SHT_NOBITS":
                machine.mem_write(address, section.data())
            if address >= RAM:
                static_end = max(static_end, address + section["sh_size"])
        table = elf.get_section_by_name(".symtab")
        halt = table.get_symbol_by_name("halt")[0]["st_value"] & ~1
        entry = elf["e_entry"]

    machine.mem_write(OLD, old)
    machine.mem_write(PATCH, patch)
    machine.mem_write(
        PARAMETERS,
        struct.pack(
            "<10I32s5I",
            *(OLD, len(old)),
            *(PATCH, len(patch)),
            *(NEW, len(new)),
            *(WINDOW, WINDOW_LENGTH),
            *(PAGE, PAGE_LENGTH),
            hashlib.sha256(new).digest(),
            *(0, 0, 0, 0, 0),
        ),
    )
    top = RAM + RAM_SIZE
    machine.mem_write(static_end, bytes([PAINT]) * (top - static_end))
    machine.reg_write(stack_pointer, top)
    if arm:
        # Give access to the FPU, which the hard float ABI can use.
        machine.reg_write(arm_const.UC_ARM_REG_C1_C0_2, 0xF << 20)
        machine.reg_write(arm_const.UC_ARM_REG_FPEXC, 0x4000_0000)

    machine.emu_start(entry, halt, timeout=60_000_000)

    words = struct.unpack("<5I", machine.mem_read(PARAMETERS + 72, 20))
    result, new_size, state_size, write_future, finish_future = words
    failure = f"{program.name} with {patch_name}"
    assert machine.reg_read(counter) == halt, f"{failure}: no halt"
    assert result == 0, f"{failure}: the decoder failed"
    assert new_size == len(new), f"{failure}: new size {new_size}"
    assert machine.mem_read(NEW, len(new)) == new, f"{failure}: wrong image"

    memory = machine.mem_read(static_end, top - static_end)
    untouched = len(memory) - len(memory.lstrip(bytes([PAINT])))
    assert untouched, f"{failure}: the stack is full"
    return {
        "stack": top - static_end - untouched,
        "state": state_size,
        "write_future": write_future,
        "finish_future": finish_future,
    }


def measure(target, program, heatshrink):
    """Runs a program with each patch that it can read, and keeps the maxima."""
    patches = ["none.patch"] + ["heatshrink.patch"] * heatshrink
    runs = [run(target, program, patch) for patch in patches]
    return {key: max(result[key] for result in runs) for key in runs[0]}


def measure_target(target, source):
    rows = []
    panics = {}
    for name, features, rustflags in RUST:
        flash = {}
        for level in "sz":
            base = build_rust(target, "", level, rustflags)
            program = build_rust(target, features, level, rustflags)
            flash[level] = flash_size(program) - flash_size(base)
            measured = measure(target, program, "heatshrink" in features)
            found = panic_symbols(target, program)
            panics.setdefault(name, set()).update(found)
            # The README says that the blocking programs hold no panic code.
            if found and "async" not in features:
                raise SystemExit(f"{program.name} can panic: {sorted(found)}")
            # The README says that such a program holds no software SHA-256.
            if "caller-sha256" in features and sha256_size(target, program):
                raise SystemExit(f"{program.name} holds code of sha2")
            if level == "s":
                row = {
                    "name": name,
                    "sha256": sha256_size(target, program),
                    **measured,
                }
        rows.append(row | {"flash": flash})

    for heatshrink in (False, True):
        flash = {}
        for level in "sz":
            base = build_c(target, source, heatshrink, level, base=True)
            program = build_c(target, source, heatshrink, level, base=False)
            flash[level] = flash_size(program) - flash_size(base)
            measured = measure(target, program, heatshrink)
            if level == "s":
                row = {
                    "name": "C, heatshrink" if heatshrink else "C",
                    "sha256": 0,
                    **measured,
                }
        rows.append(row | {"flash": flash})
    return rows, panics


def panic_report(panics):
    lines = ["Panic symbols in the Rust programs:", ""]
    for name, found in panics.items():
        symbols_text = ", ".join(f"`{symbol}`" for symbol in sorted(found))
        lines.append(f"- {name}: {symbols_text or 'none'}")
    return lines


def table(rows):
    lines = [
        "| Program | Flash `s` | of which SHA-256 | Flash `z` | State "
        "| `write` future | `finish` future | Stack |",
        "|---|--:|--:|--:|--:|--:|--:|--:|",
    ]
    for row in rows:
        cells = [
            row["flash"]["s"],
            row["sha256"] or "-",
            row["flash"]["z"],
            row["state"],
            row["write_future"] or "-",
            row["finish_future"] or "-",
            row["stack"],
        ]
        lines.append(f"| {row['name']} | " + " | ".join(map(str, cells)) + " |")
    return lines


NOTES = f"""
All sizes are in bytes.

- Flash is the code, constants and `.data` of the program, minus those of a
  base program that has only the flash driver.
- SHA-256 is the sum of the sizes of the `sha2::` symbols (`nm --demangle
  --print-size`). It is a lower limit: the compiler inlines the block buffer
  and the padding into their callers.
- State is the size of the patcher. The Rust decoder also needs two buffers
  from the caller: the window ({WINDOW_LENGTH}, only for heatshrink) and the
  page ({PAGE_LENGTH}). The C state holds its own heatshrink buffers.
- Stack is the deepest use of the whole program at level `s`, with `finish` and
  its SHA-256 read-back. The Rust patcher and its futures are on this stack.
  The C state is static, so its stack does not include it. The stack does not
  include the window and the page. It is the deepest byte that the program
  wrote: reserved bytes that it did not write do not count.
- `s` and `z` are the levels of `rustc`. For C they are `-Os` and `-Oz`.
- `panicked` is the panic handler of the probe: a program that holds it can
  panic. In the async program, the panics are the checks that the compiler adds
  to each `async fn` against a poll after completion.
- Compact SHA-256 is `RUSTFLAGS='--cfg sha2_backend_soft="compact"'`.
- Each program applied the MicroPython patch (16384 bytes of new image, chunks
  of 64 bytes) in the unicorn emulator, and the new flash was equal to
  `new.bin`.

The C decoder of detools does less than `nanodelta`:

- it does not check the SHA-256 of the new image;
- it has no limit on the size of the new image;
- it writes single bytes to flash, and it does not erase.
"""


def main():
    (OUT / "elf").mkdir(parents=True, exist_ok=True)
    source = fetch_detools()

    lines = [
        "# Size of the decoder",
        "",
        f"- Date: {datetime.date.today().isoformat()}",
        f"- {output('rustc', '--version', cwd=HERE / 'probe').strip()}",
    ]
    for target in TARGETS:
        lines.append(f"- {output(target.gcc, '--version').splitlines()[0]}")
    lines.append(
        '- Rust: `opt-level` "s" or "z", LTO, one codegen unit, `panic = "abort"`.'
        " C: `-Os` or `-Oz`, `--gc-sections`."
    )

    for target in TARGETS:
        rows, panics = measure_target(target, source)
        lines += ["", f"## {target.triple}", "", *table(rows), ""]
        lines += panic_report(panics)

    report = "\n".join(lines) + "\n" + NOTES
    (OUT / "size.md").write_text(report)
    print(report)


if __name__ == "__main__":
    main()
