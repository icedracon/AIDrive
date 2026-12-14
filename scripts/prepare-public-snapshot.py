import argparse
import hashlib
import io
import json
import os
import pathlib
import re
import subprocess
import zipfile


USER_PATH = re.compile(rb"(?i)([A-Z]:[\\/]+Users[\\/]+|/home/|/Users/)([A-Za-z0-9_.-]+)")


EXCLUDED_DIRS = {"docs/pilot", "docs/research", "docs/ui-targets", "eval/agents/runs"}
EXCLUDED_FILES = {"docs/release.md", "docs/product.md"}


def excluded(path):
    path = path.casefold()
    return path in EXCLUDED_FILES or any(path == d or path.startswith(d + "/") for d in EXCLUDED_DIRS)


def git(*args):
    return subprocess.check_output(["git", *args])


def digest(data):
    return hashlib.sha256(data).hexdigest()


def private_emails(extra):
    """Every personal address this clone knows; GitHub noreply ones are public."""
    found = git("log", "--all", "--format=%ae%n%ce").decode("utf-8", "replace").split()
    configured = subprocess.run(["git", "config", "user.email"], capture_output=True).stdout
    found += configured.decode("utf-8", "replace").split() + extra
    return {email.lower().encode() for email in found
            if not email.lower().endswith(("@users.noreply.github.com", "noreply@github.com"))}


def check_office(path, data, denied):
    if pathlib.PurePosixPath(path).suffix.lower() not in {".xlsx", ".docx"}:
        return
    stream = io.BytesIO(data)
    if not zipfile.is_zipfile(stream):
        return
    with zipfile.ZipFile(stream) as archive:
        entries = archive.infolist()
        if len(entries) > 1024 or sum(item.file_size for item in entries) > 256 * 1024**2:
            raise SystemExit(f"Office fixture exceeds inspection limits: {path}")
        for item in entries:
            if item.file_size > 64 * 1024**2:
                raise SystemExit(f"Office member exceeds inspection limit: {path}")
            contents = archive.read(item)
            if USER_PATH.search(contents) or any(email in contents.lower() for email in denied):
                raise SystemExit(f"Private metadata in {path}!{item.filename}; export refused")


def main():
    parser = argparse.ArgumentParser(description="Export a reviewed public snapshot without source Git history.")
    parser.add_argument("--revision", required=True)
    parser.add_argument("--output", required=True, type=pathlib.Path)
    parser.add_argument("--deny-email", action="append", default=[],
                        help="another personal address that must not appear; repeatable")
    args = parser.parse_args()
    output = args.output.absolute()
    if output.exists():
        raise SystemExit("Output already exists; nothing overwritten")
    revision = git("rev-parse", "--verify", args.revision + "^{commit}").decode().strip()
    files = {}
    for row in git("ls-tree", "-rz", revision).split(b"\0"):
        if not row:
            continue
        meta, raw_path = row.split(b"\t", 1)
        mode, kind, oid = meta.split()
        path = raw_path.decode("utf-8", "strict")
        parts = pathlib.PurePosixPath(path).parts
        if kind != b"blob" or mode not in (b"100644", b"100755"):
            raise SystemExit("Unsupported link or tree entry")
        if not parts or any(part in ("..", ".git") or ":" in part or "\\" in part for part in parts) or path.startswith("/"):
            raise SystemExit("Unsafe export path")
        if excluded(path):
            continue
        files[path] = (mode, git("cat-file", "blob", oid.decode()))
    frozen = {"eval/heldout/frozen.json", "eval/heldout2/frozen.json"}
    for path in tuple(frozen):
        if path not in files:
            continue
        config = json.loads(files[path][1])
        if isinstance(config.get("set"), str):
            frozen.add(config["set"])
        frozen.update(config.get("sets", {}))
        frozen.update(config.get("code", {}))
    denied = private_emails(args.deny_email)
    leaks = [path for path, (_, data) in sorted(files.items())
             if any(email in path.lower().encode() or email in data.lower() for email in denied)]
    if leaks:
        raise SystemExit("A personal email address is in: " + ", ".join(leaks) + "; export refused")
    planned = []
    manifest = {"source_revision": revision, "history_included": False,
                "note": "User path components normalized in listed text copies. Transformed evaluation reports are redacted copies, not byte-exact raw evidence. No Git identity, repository or publication created.",
                "files": []}
    for path, (mode, original) in sorted(files.items()):
        check_office(path, original, denied)
        data = original if b"\0" in original else USER_PATH.sub(lambda match: b"<HOME>", original)
        if path in frozen and data != original:
            raise SystemExit("A frozen evaluation file would change; export refused")
        planned.append((path, mode, data))
        manifest["files"].append({"path": path, "git_mode": mode.decode(), "source_sha256": digest(original), "export_sha256": digest(data), "transformed": data != original})
    manifest_name = "PUBLIC-SNAPSHOT-MANIFEST.json"
    if manifest_name in files:
        raise SystemExit("Manifest path collision")
    output.mkdir(parents=True, exist_ok=False)
    for path, mode, data in planned:
        target = output.joinpath(*pathlib.PurePosixPath(path).parts)
        target.parent.mkdir(parents=True, exist_ok=True)
        target.write_bytes(data)
        if os.name != "nt" and mode == b"100755":
            target.chmod(0o755)
    (output / manifest_name).write_text(json.dumps(manifest, ensure_ascii=False, indent=2) + "\n", encoding="utf-8")
    print(json.dumps({"source_revision": revision, "files": len(planned), "transformed": sum(item["transformed"] for item in manifest["files"]), "output": str(output)}))


if __name__ == "__main__":
    main()
