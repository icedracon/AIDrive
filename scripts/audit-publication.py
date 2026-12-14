import argparse
import hashlib
import json
import pathlib
import os
import re
import subprocess
from datetime import datetime, timezone


RULES = {
    "aidrive_credential": rb"aidrive_(?:agent|device)_[A-Za-z0-9_-]{24,}",
    "provider_key": rb"(?:sk-(?:proj-|ant-)?[A-Za-z0-9_-]{20,}|gh[pousr]_[A-Za-z0-9]{20,}|github_pat_[A-Za-z0-9_]{30,}|AIza[A-Za-z0-9_-]{30,}|xox[baprs]-[A-Za-z0-9-]{15,}|AKIA[A-Z0-9]{16})",
    "private_key": rb"-----BEGIN (?:RSA |EC |OPENSSH |DSA )?PRIVATE KEY-----",
    "url_password": rb"[a-zA-Z][a-zA-Z0-9+.-]*://[^\s/@:\"'<>]+:[^\s/@\"'<>]+@",
    "labelled_credential": rb"(?i)[\"']?(?:api[_-]?key|access[_-]?token|refresh[_-]?token|client[_-]?secret|secret[_-]?key|password|token)[\"']?\s*[:=]\s*[\"']([A-Za-z0-9_./+=-]{16,})[\"']",
    "bearer_literal": rb"(?i)Bearer\s+[A-Za-z0-9_./+=-]{24,}",
}
PRIVACY = {
    "absolute_user_path": rb"(?i)(?:[A-Z]:[\\/]+Users[\\/]+|/home/|/Users/)[A-Za-z0-9_.-]+",
    "email": rb"[A-Za-z0-9.!#$%&'*+/=?^_`{|}~-]+@[A-Za-z0-9-]+(?:\.[A-Za-z0-9-]+)+",
}
SENSITIVE_PATH = re.compile(r"(?i)(?:^|/)(?:\.env(?:\..*)?|[^/]*\.(?:pem|key|p12|pfx|dump|sqlite|db)|(?:profiles|sessions|rollouts)/.*)$")


def git(*args):
    return subprocess.check_output(["git", *args])


def records(data, patterns):
    result = []
    for rule, pattern in patterns.items():
        for match in re.finditer(pattern, data):
            value = match.group(1) if match.lastindex else match.group()
            result.append({"rule": rule, "line": data.count(b"\n", 0, match.start()) + 1,
                           "fingerprint": hashlib.sha256(value).hexdigest()[:16]})
    return result


def history():
    head = git("rev-parse", "HEAD").decode().strip()
    refs = git("for-each-ref", "--format=%(refname) %(objectname)").decode().splitlines()
    paths = {}
    for row in git("rev-list", "--objects", "--all").splitlines():
        oid, _, path = row.partition(b" ")
        paths[oid.decode()] = path.decode("utf-8", "replace")
    current = {}
    for row in git("ls-tree", "-rz", "HEAD").split(b"\0"):
        if not row:
            continue
        meta, path = row.split(b"\t", 1)
        _, kind, oid = meta.split()
        if kind == b"blob":
            current.setdefault(oid.decode(), []).append(path.decode("utf-8", "replace"))
    checked = subprocess.run(["git", "cat-file", "--batch-check=%(objectname) %(objecttype) %(objectsize)"],
                             input=("\n".join(paths) + "\n").encode(), check=True, stdout=subprocess.PIPE).stdout
    blobs = [(oid, int(size)) for oid, kind, size in (line.decode().split() for line in checked.splitlines()) if kind == "blob"]
    report = new_report()
    report.update(head=head, refs=refs, scope="All blobs reachable from local refs. Untracked files excluded.")
    with subprocess.Popen(["git", "cat-file", "--batch"], stdin=subprocess.PIPE, stdout=subprocess.PIPE) as process:
        for oid, size in blobs:
            process.stdin.write((oid + "\n").encode())
            process.stdin.flush()
            header = process.stdout.readline().decode().split()
            if len(header) != 3 or header[1] != "blob" or int(header[2]) != size:
                raise RuntimeError("Unexpected object response")
            data = process.stdout.read(size)
            if len(data) != size or process.stdout.read(1) != b"\n":
                raise RuntimeError("Truncated Git object")
            path = paths.get(oid, "")
            where = {"blob": oid, "path": path, "head_paths": current.get(oid, [])}
            scan(report, data, where)
        process.stdin.close()
    if process.returncode:
        raise RuntimeError("git cat-file failed")
    return report


def new_report():
    return {"created_at": datetime.now(timezone.utc).isoformat(), "head": None, "refs": [],
              "scope": "",
              "limits": "Pattern candidates require triage; unknown credential shapes and private prose may be missed. Binary content is not semantically reviewed. Object paths are representative, not exhaustive historical aliases. Git author metadata needs separate review.",
              "blob_count": 0, "text_blob_count": 0, "bytes_scanned": 0,
              "binary_blobs": [], "credential_candidates": [], "privacy_candidates": [], "sensitive_paths": []}


def scan(report, data, where):
    path = where["path"]
    size = len(data)
    report["blob_count"] += 1
    report["bytes_scanned"] += size
    if SENSITIVE_PATH.search(path) and path != ".env.example":
        report["sensitive_paths"].append(where)
    if b"\0" in data:
        report["binary_blobs"].append({**where, "bytes": size})
    else:
        report["text_blob_count"] += 1
        report["privacy_candidates"].extend({**where, **item} for item in records(data, PRIVACY))
    report["credential_candidates"].extend({**where, **item} for item in records(data, RULES))


def directory(root):
    if root.is_symlink() or (root.exists() and getattr(root.lstat(), "st_file_attributes", 0) & 0x400):
        raise SystemExit("Choose a regular snapshot directory")
    if not root.is_dir():
        raise SystemExit("Snapshot directory does not exist")
    report = new_report()
    report["scope"] = "Every regular file in the plain snapshot directory, including the manifest. No Git history."
    for base, dirs, files in os.walk(root, onerror=raise_walk_error):
        for name in sorted(dirs + files):
            path = pathlib.Path(base) / name
            if name.lower() == ".git" or path.is_symlink() or getattr(path.lstat(), "st_file_attributes", 0) & 0x400:
                raise SystemExit(f"Unexpected Git metadata or link: {path.relative_to(root)}")
        for name in sorted(files):
            path = pathlib.Path(base) / name
            if not path.is_file():
                raise SystemExit(f"Unexpected non-file: {path.relative_to(root)}")
            rel = path.relative_to(root).as_posix()
            data = path.read_bytes()
            scan(report, data, {"path": rel, "sha256": hashlib.sha256(data).hexdigest()})
    return report


def raise_walk_error(error):
    raise error


def main():
    parser = argparse.ArgumentParser(description="Audit local Git history or a plain snapshot directory.")
    parser.add_argument("--report", required=True, type=pathlib.Path)
    parser.add_argument("--directory", type=pathlib.Path, help="scan these exported files without consulting Git")
    args = parser.parse_args()
    if args.directory and args.report.resolve().is_relative_to(args.directory.resolve()):
        raise SystemExit("Choose a report path outside the snapshot")
    report = directory(args.directory) if args.directory else history()
    args.report.parent.mkdir(parents=True, exist_ok=True)
    with args.report.open("x", encoding="utf-8") as target:
        json.dump(report, target, ensure_ascii=False, indent=2)
    print(json.dumps({"head": report["head"], "blobs": report["blob_count"], "text_blobs": report["text_blob_count"],
                      "binary_blobs": len(report["binary_blobs"]), "credential_candidates": len(report["credential_candidates"]),
                      "privacy_candidates": len(report["privacy_candidates"]), "sensitive_paths": len(report["sensitive_paths"]),
                      "report": str(args.report)}, ensure_ascii=False))


if __name__ == "__main__":
    main()
