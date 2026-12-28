"""Writes THIRD-PARTY.md from the dependency tree in Cargo.lock.

    python tools/third_party.py

Needs `cargo` on the PATH. `cargo test` fails when the list and the tree differ.
"""

import json
import subprocess
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
TARGETS = [
    "x86_64-pc-windows-msvc",
    "aarch64-apple-darwin",
    "x86_64-apple-darwin",
    "x86_64-unknown-linux-musl",
]


def metadata(target):
    command = ["cargo", "metadata", "--format-version", "1", "--locked"]
    command += ["--filter-platform", target]
    return json.loads(subprocess.check_output(command, cwd=ROOT))


def shipped():
    """The crates that go into a released program, not those for building or testing."""
    found = {}
    for target in TARGETS:
        data = metadata(target)
        packages = {p["id"]: p for p in data["packages"]}
        nodes = {n["id"]: n for n in data["resolve"]["nodes"]}
        waiting = [data["resolve"]["root"]]
        while waiting:
            for dependency in nodes[waiting.pop()]["deps"]:
                if any(kind["kind"] is None for kind in dependency["dep_kinds"]):
                    package = packages[dependency["pkg"]]
                    key = (package["name"], package["version"])
                    if key not in found:
                        found[key] = package
                        waiting.append(package["id"])
    return dict(sorted(found.items()))


def text(path):
    return path.read_text(encoding="utf-8").strip()


def licences(package):
    """The licence texts to be passed on. Where there is a choice, MIT is taken."""
    folder = Path(package["manifest_path"]).parent
    expression = package["license"]
    if "MIT" in expression:
        files = sorted(folder.glob("LICENSE-MIT*")) or [folder / "LICENSE"]
    elif expression == "Zlib":
        files = [folder / "LICENSE"]
    else:
        raise SystemExit(f"{package['name']}: decide what to do with {expression}")
    # Data tables from Unicode carry their own licence.
    files += sorted(folder.glob("LICENSE-UNICODE"))
    files += sorted(folder.glob("src/unicode_tables/LICENSE-UNICODE"))
    if "Unicode" in expression and not any(f.name == "LICENSE-UNICODE" for f in files):
        raise SystemExit(f"{package['name']}: no Unicode licence text found")
    return [text(file) for file in files]


def sqlite_version(packages):
    package = next(p for (name, _), p in packages.items() if name == "libsqlite3-sys")
    header = Path(package["manifest_path"]).parent / "sqlite3" / "sqlite3.h"
    for line in header.read_text(encoding="utf-8").splitlines():
        if line.startswith("#define SQLITE_VERSION "):
            return line.split('"')[1]
    raise SystemExit("no SQLite version found")


MUSL = """Copyright (c) 2005-2020 Rich Felker, et al.

Permission is hereby granted, free of charge, to any person obtaining a copy of this software
and associated documentation files (the "Software"), to deal in the Software without
restriction, including without limitation the rights to use, copy, modify, merge, publish,
distribute, sublicense, and/or sell copies of the Software, and to permit persons to whom the
Software is furnished to do so, subject to the following conditions:

The above copyright notice and this permission notice shall be included in all copies or
substantial portions of the Software.

THE SOFTWARE IS PROVIDED "AS IS", WITHOUT WARRANTY OF ANY KIND, EXPRESS OR IMPLIED, INCLUDING
BUT NOT LIMITED TO THE WARRANTIES OF MERCHANTABILITY, FITNESS FOR A PARTICULAR PURPOSE AND
NONINFRINGEMENT. IN NO EVENT SHALL THE AUTHORS OR COPYRIGHT HOLDERS BE LIABLE FOR ANY CLAIM,
DAMAGES OR OTHER LIABILITY, WHETHER IN AN ACTION OF CONTRACT, TORT OR OTHERWISE, ARISING FROM,
OUT OF OR IN CONNECTION WITH THE SOFTWARE OR THE USE OR OTHER DEALINGS IN THE SOFTWARE."""


def block(body):
    return f"```text\n{body}\n```\n"


def main():
    packages = shipped()
    out = [
        "# Third-party software and data\n",
        "What a released `rusty-mem` program contains besides its own code. This file is\n"
        "written by `tools/third_party.py`; do not edit it by hand.\n",
        "## Search model\n",
        "[potion-base-8M](https://huggingface.co/minishlab/potion-base-8M), MIT licence,\n"
        "copyright MinishLab, stored in 8-bit form. Details are in `assets/README.md` in\n"
        "the source.\n",
    ]
    model = text(ROOT / "assets" / "README.md").split("## MIT licence of the model")[1]
    out.append(block(model.strip()))
    out += [
        "## SQLite\n",
        f"SQLite {sqlite_version(packages)}, compiled in from the `libsqlite3-sys` crate. SQLite is\n"
        "[in the public domain](https://www.sqlite.org/copyright.html).\n",
        "## Rust crates\n",
        "Where a crate offers a choice of licences, it is used under the MIT licence.\n",
        "| Crate | Version | Licence offered |\n|---|---|---|",
    ]
    by_text = {}
    for (name, version), package in packages.items():
        expression = package["license"].replace("/", " OR ")
        out.append(f"| {name} | {version} | {expression} |")
        for body in licences(package):
            by_text.setdefault(body, []).append(f"{name} {version}")
    out.append("")
    out.append("## Licence texts of the crates\n")
    for body, names in by_text.items():
        out.append(f"### {', '.join(names)}\n")
        out.append(block(body))
    out += [
        "## Rust standard library\n",
        "Every program includes parts of the Rust standard library, copyright the Rust Project\n"
        "Developers, under the MIT licence or Apache-2.0. Its notices are in\n"
        "[the Rust repository](https://github.com/rust-lang/rust).\n",
        "## C runtime\n",
        "The Windows program includes parts of Microsoft's C runtime, under the terms of\n"
        "Visual Studio. The Linux program includes musl, under this licence:\n",
        block(MUSL),
    ]
    target = ROOT / "THIRD-PARTY.md"
    target.write_text("\n".join(out), encoding="utf-8", newline="\n")
    print(f"{len(packages)} crates written to {target.name}")


if __name__ == "__main__":
    main()
