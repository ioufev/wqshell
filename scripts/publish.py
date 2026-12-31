"""Stable releases only. Default mode has no network access."""
import argparse
import hashlib
import json
import os
import re
import subprocess
import tempfile
from pathlib import Path
from urllib.parse import urlsplit

from release import ROOT, VERSION, PLATFORMS, verify, verify_mac_signature

DIST = ROOT / "dist"
TAG = "v" + VERSION
REPO = "ioufev/wqshell"
CNB = "https://api.cnb.cool"
BASE = f"{CNB}/{REPO}/-/releases"
GH = f"https://api.github.com/repos/{REPO}/releases"
NOTES = DIST / "RELEASE_NOTES.md"
INDEX = ROOT / "site/public/downloads.json"


def digest(path):
    return hashlib.sha256(path.read_bytes()).hexdigest()


def local():
    policy = INDEX.with_name("release-status.json")
    subprocess.run(["swift", "scripts/update-key.swift", "verify", "assets/update.pub",
                    str(policy)], check=True)
    if any(row["version"] == VERSION for row in json.loads(policy.read_bytes())["withdrawn"]):
        raise ValueError("Cannot republish a withdrawn version")
    if not re.fullmatch(r"\d+\.\d+\.\d+", VERSION):
        raise ValueError("Stable releases only")
    subprocess.run(["swift", "scripts/update-key.swift", "verify", "assets/update.pub",
                    str(DIST / "latest.json")], check=True)
    manifest = json.loads((DIST / "latest.json").read_bytes())
    notes = {lang: (ROOT / "changelog" / VERSION / (lang + ".md")).read_text().strip()
             for lang in ("zh-CN", "en")}
    body = f"# WqShell {VERSION}\n\n" + "\n\n---\n\n".join(notes.values())
    if (manifest["version"] != VERSION or manifest["notes"] != notes
            or NOTES.read_text().strip() != body):
        raise ValueError("Version or release notes mismatch")
    names = ["latest.json", "latest.json.sig", "SHA256SUMS"]
    with tempfile.TemporaryDirectory(dir=DIST) as tmp:
        for key in PLATFORMS:
            path = DIST / ("wqshell-" + key + ".zip")
            if manifest["platforms"][key] != {"size": path.stat().st_size, "sha256": digest(path)}:
                raise ValueError("Invalid package " + key)
            if key.startswith("macos"):
                verify_mac_signature(path)
            names.append(path.name)
            os.link(path, Path(tmp) / path.name)
        verify(Path(tmp))
        if (Path(tmp) / "SHA256SUMS").read_bytes() != (DIST / "SHA256SUMS").read_bytes():
            raise ValueError("Invalid checksums")
    return {n: "sha256:" + digest(DIST / n) for n in names}


def match_assets(expected, assets):
    actual = {a["name"]: a.get("digest") or
              f"{a.get('hash_algo')}:{a.get('hash_value')}" for a in assets}
    if actual != expected or len(assets) != len(expected):
        raise ValueError("Remote attachments differ from local files")


def confirm_url(url, rid):
    if url.startswith("/"):
        url = CNB + url
    if not url.startswith(f"{BASE}/{rid}/asset-upload-confirmation/") or ".." in url:
        raise ValueError("Unexpected CNB confirmation URL")
    return url


def request(url, token="", method="GET", body=None, file=None, output=None):
    # Keep bearer tokens and signed upload links out of argv and logs.
    parsed = urlsplit(url)
    if parsed.scheme != "https" or not parsed.hostname or parsed.username:
        raise ValueError("Expected HTTPS")
    if token and parsed.netloc not in ("api.cnb.cool", "api.github.com", "uploads.github.com"):
        raise ValueError("Unexpected API host")
    cmd = ["curl", "-q", "-fs", "--proto", "=https", "--max-time", "300", "-K", "-"]
    config = "url = " + json.dumps(url) + "\n"
    if token:
        config += "header = " + json.dumps("Authorization: Bearer " + token) + "\n"
    if output:
        cmd += ["-L", "-o", str(output)]
    else:
        cmd += ["-X", method, "-H", "Accept: application/json"]
    if body is not None:
        cmd += ["-H", "Content-Type: application/json", "--data-binary", json.dumps(body, ensure_ascii=False)]
    if file:
        cmd += ["-T", str(file)]
        if token:
            cmd += ["-H", "Content-Type: application/octet-stream"]
    r = subprocess.run(cmd + ["-w", "%{http_code}"], input=config.encode(), capture_output=True)
    if r.returncode:
        raise RuntimeError(f"{parsed.hostname} {method} HTTP {r.stdout[-3:].decode()} (curl {r.returncode})")
    if not output and method != "PUT":
        return json.loads(r.stdout[:-3] or b"null")


def credentials():
    github = os.getenv("GH_TOKEN") or subprocess.check_output(
        ["gh", "auth", "token", "--hostname", "github.com"], text=True).strip()
    cnb = os.getenv("CNB_TOKEN")
    if not cnb:
        path = Path(os.environ["CNB_TOKEN_FILE"])
        cnb = next(line.split(":", 1)[1].strip() for line in path.read_text().splitlines()
                   if line.startswith("Token:"))
    if not github or not cnb:
        raise ValueError("Missing credentials")
    return github, cnb


def upload(base, token, rid, name):
    path = DIST / name
    if base == GH:
        url = f"https://uploads.github.com/repos/{REPO}/releases/{rid}/assets?name={name}"
        request(url, token, "POST", file=path)
    else:
        data = request(f"{base}/{rid}/asset-upload-url", token, "POST",
                       dict(asset_name=name, size=path.stat().st_size, ttl=0, overwrite=False))
        confirmation = confirm_url(data["verify_url"], rid)
        request(data["upload_url"], method="PUT", file=path)
        request(confirmation, token, "POST")


def remote(mode, expected):
    if mode == "verify":
        with tempfile.TemporaryDirectory() as tmp:
            for base in [f"https://github.com/{REPO}/releases", f"https://cnb.cool/{REPO}/-/releases"]:
                for name, sha in expected.items():
                    dest = Path(tmp) / name
                    request(f"{base}/download/{TAG}/{name}", output=dest)
                    if "sha256:" + digest(dest) != sha:
                        raise ValueError(name)
                for name in ["latest.json", "latest.json.sig"]:
                    request(f"{base}/latest/download/{name}", output=dest)
                    if "sha256:" + digest(dest) != expected[name]:
                        raise ValueError("Latest release mismatch")
        INDEX.write_text(json.dumps({"stable": TAG}, separators=(",", ":")) + "\n")
        return

    gh, cnb = credentials()
    body = NOTES.read_text().strip()
    targets = [(GH, gh, subprocess.check_output(["git", "rev-parse", "HEAD"], text=True).strip()),
               (BASE, cnb, "main")]
    pending = []
    for base, token, target in targets:
        state = DIST / (TAG + (".github.id" if base == GH else ".cnb.id"))
        if not state.exists():
            if mode != "stage":
                raise ValueError("Stage both drafts first")
            draft = request(base, token, "POST", dict(tag_name=TAG, target_commitish=target,
                            name="WqShell " + VERSION, body=body, draft=True, prerelease=False))
            state.write_text(str(draft["id"]))
        rid = state.read_text().strip()
        if not rid.isdecimal():
            raise ValueError("Invalid release ID")
        url = base + "/" + rid
        r = request(url, token)
        if r["tag_name"] != TAG or r["body"].strip() != body or r["prerelease"]:
            raise ValueError("Unexpected release")
        if mode == "stage" and r["draft"]:
            present = {a["name"] for a in r.get("assets") or []}
            for name in expected.keys() - present:
                print("Uploading", name, flush=True)
                upload(base, token, rid, name)
            r = request(url, token)
        match_assets(expected, r["assets"])
        if r["draft"]:
            pending.append((url, token))
    if mode == "publish":
        for url, token in pending:
            request(url, token, "PATCH", dict(draft=False, make_latest="true"))


def main(argv=None):
    os.chdir(ROOT)
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("mode", nargs="?", default="local", choices=["local","stage","publish","verify"])
    mode = parser.parse_args(argv).mode
    expected = local()
    if mode != "local":
        remote(mode, expected)
    print(TAG, mode, "OK")


if __name__ == "__main__":
    main()
