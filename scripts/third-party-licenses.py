"""Collect notices from release dependency graphs and the static dashboard bundle.

usage: third-party-licenses.py OUTPUT [--target TRIPLE]
Reads the local Cargo registry and apps/web/node_modules; downloads nothing.
"""
import argparse
import json
import pathlib
import re
import subprocess

ROOT = pathlib.Path(__file__).resolve().parent.parent
CLI = {"aidrive-api", "aidrive-mcp-server", "aidrive-extract"}
LICENSE_FILE = re.compile(r"(?i)^(licen[cs]e|copying|notice|copyright|unlicense)")


def texts(folder):
    return [(f.name, f.read_text(encoding="utf-8", errors="replace").strip())
            for f in sorted(folder.iterdir()) if f.is_file() and LICENSE_FILE.match(f.name)]


def rust(target, roots, manifest="Cargo.toml", extra=()):
    command = ["cargo", "metadata", "--format-version", "1", "--locked", "--offline", "--manifest-path", str(ROOT / manifest), *extra]
    if target:
        command += ["--filter-platform", target]
    meta = json.loads(subprocess.check_output(command, cwd=ROOT))
    packages = {p["id"]: p for p in meta["packages"]}
    nodes = {n["id"]: n for n in meta["resolve"]["nodes"]}
    seen = set()
    queue = [i for i, p in packages.items() if p["name"] in roots and p["source"] is None]
    missing = roots - {packages[i]["name"] for i in queue}
    if missing:
        raise SystemExit(f"Missing release crates: {sorted(missing)}")
    while queue:
        current = queue.pop()
        if current in seen:
            continue
        seen.add(current)
        queue += [d["pkg"] for d in nodes[current]["deps"]
                  if any(k["kind"] != "dev" for k in d["dep_kinds"])]
    for package in sorted((packages[i] for i in seen), key=lambda p: (p["name"], p["version"])):
        if package["source"] is None:
            continue
        folder = pathlib.Path(package["manifest_path"]).parent
        yield package["name"], package["version"], package["license"], package["authors"], texts(folder)


def web():
    lock = json.loads((ROOT / "apps/web/package-lock.json").read_text(encoding="utf-8"))
    found = False
    for path, entry in sorted(lock["packages"].items()):
        folder = ROOT / "apps/web" / path
        if not path or entry.get("dev"):
            continue
        if not (folder / "package.json").is_file():
            if entry.get("optional"):
                continue
            raise SystemExit(f"Missing {path}. Run npm ci in apps/web before collecting notices.")
        found = True
        manifest = json.loads((folder / "package.json").read_text(encoding="utf-8"))
        if manifest["version"] != entry["version"]:
            raise SystemExit(f"{path} differs from the web lockfile")
        author = manifest.get("author")
        author = author.get("name") if isinstance(author, dict) else author
        notices = texts(folder)
        if manifest["name"] == "next":
            for f in sorted((folder / "dist/compiled").rglob("*")):
                if f.is_file() and LICENSE_FILE.match(f.name):
                    notices.append((str(f.relative_to(folder)), f.read_text(encoding="utf-8", errors="replace")))
        yield manifest["name"], manifest["version"], entry.get("license"), [author] if author else [], notices
    if not found:
        raise SystemExit("apps/web/node_modules is missing; run npm ci in apps/web first")


def main():
    parser = argparse.ArgumentParser()
    parser.add_argument("output", type=pathlib.Path)
    parser.add_argument("--target")
    parser.add_argument("--desktop", action="store_true", help="use desktop staging features and both Rust manifests")
    args = parser.parse_args()
    if args.desktop:
        crates = list(rust(args.target, CLI | {"aidrive-db"}, extra=("--no-default-features",)))
        crates.extend(rust(args.target, {"aidrive-desktop"}, "apps/desktop/src-tauri/Cargo.toml"))
    else:
        crates = list(rust(args.target, CLI))
    crates = {(entry[0], entry[1]): entry for entry in crates}
    out = ["Third-party license texts for the AIDrive release binaries and web app.",
           "PostgreSQL notices are in THIRD-PARTY-NOTICES.md.", ""]
    count = 0
    for kind, entries in (("Rust crate", (crates[key] for key in sorted(crates))), ("npm package", web())):
        for name, version, license_id, authors, files in entries:
            count += 1
            out += ["=" * 78, f"{kind}: {name} {version}", f"License: {license_id or 'see text below'}"]
            if authors:
                out.append("Authors: " + ", ".join(authors))
            if not files:
                out.append("(the published package carries no license file)")
            for filename, text in files:
                out += ["", f"--- {filename} ---", text]
            out.append("")
    bundle = ROOT / "apps/web/out"
    if not (bundle / "index.html").is_file():
        raise SystemExit("Missing static web export at apps/web/out")
    for notice in sorted(bundle.rglob("*")):
        if notice.is_file() and ("license" in notice.name.lower() or "notice" in notice.name.lower()):
            out.extend([f"Web bundle: {notice.relative_to(bundle)}", notice.read_text(encoding="utf-8"), ""])
    args.output.write_text("\n".join(out), encoding="utf-8", newline="\n")
    print(f"{args.output}: {count} packages")


if __name__ == "__main__":
    main()
