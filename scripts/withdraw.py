"""Local plan by default. Only explicit apply with an exact confirmation uses the network."""
import argparse
import json
import os
from pathlib import Path
import re
import subprocess
import tempfile

import publish as pub

PUBLIC = pub.INDEX.parent
STATUS = PUBLIC / "release-status.json"
KEY = pub.ROOT / "assets/update.pub"
SITE = "https://ioufev.github.io/wqshell/"


def version(text):
    if not isinstance(text, str) or not re.fullmatch(r"(0|[1-9][0-9]*)\.(0|[1-9][0-9]*)\.(0|[1-9][0-9]*)", text):
        raise ValueError("Expected a stable version without v")
    parts = tuple(map(int, text.split(".")))
    if max(parts) >= 2**64:
        raise ValueError("Version out of range")
    return parts


def validate(status):
    if (set(status) != {"revision", "schemaVersion", "withdrawn"} or status["schemaVersion"] != 1
            or type(status["revision"]) is not int or not 0 < status["revision"] < 2**53
            or not isinstance(status["withdrawn"], list)):
        raise ValueError("Invalid status")
    denied = set()
    for row in status["withdrawn"]:
        v = row["version"]
        version(v)
        if (v in denied or row["severity"] not in ("normal", "important", "critical")
                or set(row) - {"version", "severity", "replacement", "reason"}):
            raise ValueError("Duplicate or invalid withdrawal")
        for lang in ("en", "zh-CN"):
            text = row["reason"][lang]
            if not isinstance(text, str) or not text.strip() or len(text) > 240:
                raise ValueError("Short bilingual reasons required")
        denied.add(v)
    for row in status["withdrawn"]:
        nxt = row.get("replacement")
        if nxt is not None and (version(nxt) <= version(row["version"]) or nxt in denied):
            raise ValueError("Replacement must be a higher available version")
    return denied


def plan(status, target, stable, severity, zh, en, replacement=None):
    version(stable)
    version(target)
    row = dict(version=target, severity=severity, reason={"zh-CN": zh, "en": en}, replacement=replacement)
    rows = [dict(old, replacement=replacement) if old.get("replacement") == target else old
            for old in status["withdrawn"]]
    new = dict(status, revision=status["revision"] + 1, withdrawn=rows + [row])
    if stable in validate(new):
        raise ValueError("Cannot recommend a withdrawn release")
    return new, {"stable": "v" + stable}


def verify(path):
    subprocess.run(["swift", "scripts/update-key.swift", "verify", str(KEY), str(path)], check=True)


def prepare(status, index):
    key = Path(os.getenv("WQSHELL_UPDATE_KEY", "~/.wqshell-signing/update.key")).expanduser()
    with tempfile.TemporaryDirectory(dir=PUBLIC) as tmp:
        path = Path(tmp) / STATUS.name
        path.write_text(json.dumps(status, ensure_ascii=False, indent=2) + "\n")
        if path.stat().st_size > 131072:
            raise ValueError("Status too large")
        subprocess.run(["swift", "scripts/update-key.swift", "sign", str(key), str(path)], check=True)
        verify(path)
        (Path(tmp) / pub.INDEX.name).write_text(json.dumps(index, separators=(",", ":")) + "\n")
        for file in Path(tmp).iterdir():
            file.chmod(0o644)
            file.replace(PUBLIC / file.name)


def preflight(stable):
    # Require the website policy and index to be live before removing either copy.
    with tempfile.TemporaryDirectory() as tmp:
        path = Path(tmp) / "response"
        for file in (STATUS, STATUS.with_suffix(".json.sig"), pub.INDEX):
            pub.request(SITE + file.name, output=path)
            if path.read_bytes() != file.read_bytes():
                raise ValueError("Deploy and verify the updated website first")
        for base in (f"https://github.com/{pub.REPO}/releases", f"https://cnb.cool/{pub.REPO}/-/releases"):
            manifest = Path(tmp) / "latest.json"
            for name in ("latest.json", "latest.json.sig"):
                pub.request(f"{base}/download/v{stable}/{name}", output=Path(tmp) / name)
            verify(manifest)
            if json.loads(manifest.read_bytes())["version"] != stable:
                raise ValueError("Unexpected fallback version")


def apply(target, confirmation, channels, status, stable):
    version(target)
    version(stable)
    denied = validate(status)
    tag = "v" + target
    if confirmation != "withdraw-" + tag or target not in denied or stable in denied:
        raise ValueError("Refusing unconfirmed withdrawal or unsafe fallback")
    preflight(stable)
    gh, cnb = pub.credentials()
    pending = []
    for name, base, token in (("github", pub.GH, gh), ("cnb", pub.BASE, cnb)):
        if channels not in ("both", name):
            continue
        rid = (pub.DIST / f"{tag}.{name}.id").read_text().strip()
        if not re.fullmatch("[1-9][0-9]*", rid):
            raise ValueError("Invalid release ID")
        url = base + "/" + rid
        release = pub.request(url, token)
        if (str(release["id"]) != rid or release["tag_name"] != tag
                or release["draft"] or release["prerelease"]):
            raise ValueError(f"Unexpected release on {name}")
        pending.append((name, url, token))
    for name, url, token in pending:
        pub.request(url, token, "DELETE")
        print("Removed release only:", name, tag, flush=True)


def main(argv=None):
    os.chdir(pub.ROOT)
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("target")
    parser.add_argument("--stable")
    parser.add_argument("--replacement")
    parser.add_argument("--severity", choices=["normal", "important", "critical"], default="normal")
    parser.add_argument("--zh")
    parser.add_argument("--en")
    mode = parser.add_mutually_exclusive_group()
    mode.add_argument("--prepare", action="store_true")
    mode.add_argument("--apply", metavar="CONFIRMATION")
    parser.add_argument("--channel", choices=["github", "cnb", "both"], default="both")
    args = parser.parse_args(argv)
    verify(STATUS)
    status = json.loads(STATUS.read_bytes())
    stable = json.loads(pub.INDEX.read_bytes())["stable"].removeprefix("v")
    if args.apply is not None:
        return apply(args.target, args.apply, args.channel, status, stable)
    status, index = plan(status, args.target, args.stable or stable, args.severity,
                         args.zh, args.en, args.replacement)
    print("LOCAL ONLY", args.channel, json.dumps([status, index], ensure_ascii=False))
    if args.prepare:
        prepare(status, index)


if __name__ == "__main__":
    main()
