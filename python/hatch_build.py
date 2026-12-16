"""Builds the shared library with Zig and tags the wheel for its platform.

IGCZ_TARGET picks the platform (a key of TARGETS), so one machine can build every wheel.
"""

import os
import platform
import subprocess
import sys
from pathlib import Path

from hatchling.builders.hooks.plugin.interface import BuildHookInterface

# name: (Zig target, library file, wheel platform tag). The Linux library does not use libc,
# so the same one serves glibc (manylinux) and musl (musllinux) systems.
TARGETS = {
    "x86_64-linux": ("x86_64-linux-musl", "libigcz.so", "manylinux_2_17_x86_64.musllinux_1_1_x86_64"),
    "aarch64-linux": ("aarch64-linux-musl", "libigcz.so", "manylinux_2_17_aarch64.musllinux_1_1_aarch64"),
    "x86_64-macos": ("x86_64-macos.11.0", "libigcz.dylib", "macosx_11_0_x86_64"),
    "aarch64-macos": ("aarch64-macos.11.0", "libigcz.dylib", "macosx_11_0_arm64"),
    "x86_64-windows": ("x86_64-windows", "igcz.dll", "win_amd64"),
    "aarch64-windows": ("aarch64-windows", "igcz.dll", "win_arm64"),
}


def host_target():
    arch = {"amd64": "x86_64", "arm64": "aarch64"}.get(platform.machine().lower(), platform.machine())
    system = {"win32": "windows", "darwin": "macos"}.get(sys.platform, sys.platform)
    return f"{arch}-{system}"


class ZigBuildHook(BuildHookInterface):
    def initialize(self, version, build_data):
        name = os.environ.get("IGCZ_TARGET") or host_target()
        if name not in TARGETS:
            raise RuntimeError(f"no igcz build for {name}, expected one of: {', '.join(TARGETS)}")
        zig_target, library, tag = TARGETS[name]
        # ReleaseSafe: a decoder bug must not corrupt the memory of the host process.
        subprocess.run(
            ["zig", "build", "python", "-Doptimize=ReleaseSafe", f"-Dtarget={zig_target}"],
            cwd=Path(self.root).parent,
            check=True,
        )
        build_data["artifacts"].append(f"src/igcz/{library}")
        build_data["pure_python"] = False
        build_data["tag"] = f"py3-none-{tag}"
