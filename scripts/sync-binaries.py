#!/usr/bin/env python3
"""Update main.binaries in plugins/todo-plus/plugin.json from a GitHub Release or local dist/.

Usage:
  python3 scripts/sync-binaries.py --from-release OWNER/REPO --tag v0.3.0
  python3 scripts/sync-binaries.py --from-json path/to/binaries.json
  python3 scripts/sync-binaries.py --from-dist dist --repo OWNER/REPO --tag v0.3.0
"""

import argparse
import hashlib
import json
import os
import sys
import urllib.request
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
MANIFEST = ROOT / "plugins" / "todo-plus" / "plugin.json"
TARGETS = [
    "macos-arm64",
    "macos-x64",
    "linux-arm64",
    "linux-x64",
    "windows-arm64",
    "windows-x64",
]


def load_from_release(repo: str, tag: str) -> dict:
    url = f"https://github.com/{repo}/releases/download/{tag}/binaries.json"
    print(f"Downloading {url} ...")
    with urllib.request.urlopen(url, timeout=30) as resp:
        return json.loads(resp.read().decode("utf-8"))


def load_from_dist(dist_dir: Path, repo: str, tag: str) -> dict:
    binaries = {}
    for target in TARGETS:
        filename = f"winc-todo-plus-{target}.zip"
        path = dist_dir / filename
        if not path.is_file():
            raise FileNotFoundError(f"Missing {path}")
        data = path.read_bytes()
        binaries[target] = {
            "url": f"https://github.com/{repo}/releases/download/{tag}/{filename}",
            "sha256": hashlib.sha256(data).hexdigest(),
            "size": len(data),
        }
    return binaries


def main() -> int:
    parser = argparse.ArgumentParser(description="Sync main.binaries in plugin.json")
    group = parser.add_mutually_exclusive_group(required=True)
    group.add_argument("--from-release", metavar="OWNER/REPO", help="Download binaries.json from GitHub Release")
    group.add_argument("--from-json", metavar="FILE", help="Read binaries.json from a local file")
    group.add_argument("--from-dist", metavar="DIR", help="Compute SHA-256 and size from local ZIPs")
    parser.add_argument("--repo", metavar="OWNER/REPO", help="GitHub repo (required with --from-dist)")
    parser.add_argument("--tag", metavar="TAG", help="Release tag, e.g. v0.3.0")
    args = parser.parse_args()

    if args.from_release:
        if not args.tag:
            parser.error("--tag is required with --from-release")
        binaries = load_from_release(args.from_release, args.tag)
    elif args.from_json:
        binaries = json.loads(Path(args.from_json).read_text(encoding="utf-8"))
    else:
        if not args.repo or not args.tag:
            parser.error("--repo and --tag are required with --from-dist")
        binaries = load_from_dist(Path(args.from_dist), args.repo, args.tag)

    missing = [t for t in TARGETS if t not in binaries]
    if missing:
        print(f"Warning: missing targets in binaries payload: {missing}", file=sys.stderr)

    manifest = json.loads(MANIFEST.read_text(encoding="utf-8"))
    manifest.setdefault("main", {})["binaries"] = binaries
    MANIFEST.write_text(json.dumps(manifest, indent=2, ensure_ascii=False) + "\n", encoding="utf-8")
    print(f"Updated {MANIFEST} with {len(binaries)} targets.")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
