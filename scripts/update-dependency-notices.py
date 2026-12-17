#!/usr/bin/env python3
"""Collect the upstream notices for the release targets in Cargo.lock."""

import json
import re
import subprocess
from collections import defaultdict
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
TARGETS = (
    "aarch64-apple-darwin",
    "x86_64-apple-darwin",
    "x86_64-pc-windows-msvc",
    "aarch64-unknown-linux-gnu",
    "x86_64-unknown-linux-gnu",
)
NOTICE_NAME = re.compile(r"^(licen[cs]es?|copying|copyright|notices?|authors|unlicense)(?:[._-]|$)", re.I)


def release_dependencies(target):
    metadata = json.loads(subprocess.check_output(
        ["cargo", "metadata", "--locked", "--format-version", "1", "--filter-platform", target],
        cwd=ROOT,
    ))
    nodes = {node["id"]: node for node in metadata["resolve"]["nodes"]}
    pending = [metadata["resolve"]["root"]]
    visited = set()
    while pending:
        package_id = pending.pop()
        if package_id in visited:
            continue
        visited.add(package_id)
        for dependency in nodes[package_id]["deps"]:
            if any(kind["kind"] is None for kind in dependency["dep_kinds"]):
                pending.append(dependency["pkg"])
    return {
        package["id"]: package for package in metadata["packages"]
        if package["id"] in visited and (
            package["source"] or Path(package["manifest_path"]).is_relative_to(ROOT / "vendor")
        )
    }


def notice_files(package, root):
    files = set()
    if package["license_file"]:
        explicit = root / package["license_file"]
        if explicit.is_file():
            files.add(explicit)
    for path in root.iterdir():
        if path.is_file() and NOTICE_NAME.match(path.name):
            files.add(path)
        elif path.is_dir() and NOTICE_NAME.match(path.name):
            files.update(child for child in path.rglob("*") if child.is_file())
    return sorted(files)


def main():
    packages = {}
    for target in TARGETS:
        packages.update(release_dependencies(target))
    texts = defaultdict(list)
    index = []
    for package in sorted(packages.values(), key=lambda p: (p["name"], p["version"], p["id"])):
        root = Path(package["manifest_path"]).parent
        name = f'{package["name"]} {package["version"]}'
        origin = package["repository"] or package["homepage"] or f'https://crates.io/crates/{package["name"]}'
        notices = notice_files(package, root)
        index.append(f'{name} | {package["license"] or "See upstream terms"} | {origin}')
        for path in notices:
            contents = "\n".join(
                line.rstrip() for line in path.read_text(encoding="utf-8-sig").splitlines()
            ).strip()
            if contents:
                texts[contents].append(f"{name} / {path.relative_to(root).as_posix()}")
        if not notices:
            print(f"No standalone notice found for {name}. See {origin}.")

    sections = [
        "wqshell Rust dependency notices",
        "Generated from Cargo.lock for the macOS, Windows and Linux release targets.",
        "The inventory links to upstream terms. Identical upstream notice texts are grouped below.",
        "\n".join(index),
        *(f'Applies to:\n{chr(10).join(owners)}\n\n{contents}' for contents, owners in texts.items()),
    ]
    (ROOT / "assets/licenses/rust-dependencies.txt").write_text("\n\n".join(sections) + "\n", encoding="utf-8")


if __name__ == "__main__":
    main()
