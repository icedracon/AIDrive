"""Install a built release into a throwaway profile and prove an A->B handoff.

usage: clean-install-check.py RELEASE_DIR [--api-port N] [--pg-port N] [--keep]
       clean-install-check.py PACKAGE.zip [--keep]

A .zip argument is a desktop package (installer, MCP server, SHA256SUMS.txt).
The installer is unpacked with 7-Zip, not run, so an installed copy is left
alone; the app then starts tray-only on its own data folder.

Windows only. Everything (profile, AppData, data, project) lives in a new temp
folder; PATH is reduced to Windows itself, so no assistant is registered, no
hook or watcher is installed and no browser opens. A and B are two AIDrive
connections driven over MCP, not real Claude Code / Codex chats.
"""
import argparse
import hashlib
import json
import os
import pathlib
import shutil
import socket
import subprocess
import tempfile
import time
import urllib.request
import zipfile

LIVE_PORTS = {8080, 5433}
NO_WINDOW = getattr(subprocess, "CREATE_NO_WINDOW", 0)


def run(command, env, cwd, log):
    # A file, not a pipe: the background API inherits handles and would hold a
    # pipe open after the installer exits.
    with open(log, "ab") as out:
        code = subprocess.run(command, env=env, cwd=cwd, stdin=subprocess.DEVNULL, stdout=out,
                              stderr=out, creationflags=NO_WINDOW, timeout=420).returncode
    if code:
        print(pathlib.Path(log).read_text(encoding="utf-8", errors="replace")[-3000:])
        raise SystemExit(f"failed ({code}): {command[-1]}")


class Assistant:
    def __init__(self, exe, profile, env, cwd):
        self.process = subprocess.Popen([exe, "serve", "--profile", profile], env=env, cwd=cwd,
                                        stdin=subprocess.PIPE, stdout=subprocess.PIPE,
                                        encoding="utf-8", creationflags=NO_WINDOW)
        self.number = 0
        self.request("initialize", {"protocolVersion": "2025-06-18", "capabilities": {},
                                    "clientInfo": {"name": "clean-install", "version": "0"}})
        self.send({"jsonrpc": "2.0", "method": "notifications/initialized"})

    def send(self, message):
        self.process.stdin.write(json.dumps(message) + "\n")
        self.process.stdin.flush()

    def request(self, method, params):
        self.number += 1
        self.send({"jsonrpc": "2.0", "id": self.number, "method": method, "params": params})
        while True:
            line = self.process.stdout.readline()
            if not line:
                raise SystemExit("MCP server exited")
            reply = json.loads(line)
            if reply.get("id") == self.number:
                return reply["result"]

    def call(self, tool, **arguments):
        result = self.request("tools/call", {"name": tool, "arguments": arguments})
        text = "".join(c.get("text", "") for c in result.get("content", []))
        return result.get("isError", False), text

    def json(self, tool, **arguments):
        error, text = self.call(tool, **arguments)
        try:
            if not error:
                return json.JSONDecoder().raw_decode(text[text.index("{"):])[0]
        except ValueError:
            pass
        raise SystemExit(f"{tool}: {text[:600]}")

    def close(self):
        self.process.stdin.close()
        self.process.wait(timeout=20)


def check(condition, name):
    print(("PASS " if condition else "FAIL ") + name)
    if not condition:
        raise SystemExit(1)


def check_own_runtime(root, inside):
    # This computer has the runtime in System32, so starting proves nothing:
    # look at which copy the running server loaded.
    query = ("Get-Process postgres -ErrorAction SilentlyContinue | "
             "Where-Object { $_.Path -like ($env:CHECK_ROOT + '*') } | ForEach-Object { $_.Modules } | "
             "Where-Object ModuleName -like 'vcruntime140.dll' | ForEach-Object FileName")
    loaded = subprocess.run(["powershell", "-NoProfile", "-NonInteractive", "-Command", query],
                            env={**os.environ, "CHECK_ROOT": str(root.resolve())}, capture_output=True,
                            text=True, creationflags=NO_WINDOW, timeout=60).stdout.split("\n")
    loaded = {line.strip().lower() for line in loaded if line.strip()}
    check(bool(loaded) and all(inside in path for path in loaded),
          "bundled PostgreSQL runs on its own Visual C++ runtime")


def handoff(a, b):
    first = a.json("create_file", name="plan.md", content="Step 1: parser. Next: tests.\n")
    file_id = first.get("file_id") or first["id"]
    old = first["version_id"]
    a.json("record_handoff", summary="Wrote the plan", next_step="Add tests",
           sources=[{"file_id": file_id, "version_id": old}])
    _, text = b.call("get_latest_handoff")
    check("Add tests" in text and old in text, "B receives A's handoff with its source version")
    read = b.json("read_file", file_id=file_id)
    check(read["version_id"] == old, "B reads the cited version")
    edit = b.json("update_file", file_id=file_id, base_version_id=old,
                  content="Step 1: parser. Step 2: tests.\n")
    _, text = a.call("get_latest_handoff")
    check('"stale":true' in text.replace(" ", "") or "changed since" in text.lower(),
          "the handoff is reported stale after its source changed")
    error, text = a.call("update_file", file_id=file_id, base_version_id=old, content="overwrite\n")
    check(error and ("409" in text or "conflict" in text.lower()), "a write from the old version is refused")
    now = a.json("read_file", file_id=file_id)
    check(now["version_id"] == edit["version_id"] and "Step 2" in now["content"], "B's content survives")


def binary_round_trip(a, b, folder):
    source = folder / "picture.png"
    data = b"\x89PNG\r\n\x1a\n\0" + os.urandom(3 * 1024 * 1024)
    source.write_bytes(data)
    made = a.json("create_file", name="picture.png", local_path=str(source))
    read = b.json("read_file", file_id=made.get("file_id") or made["id"])
    check(pathlib.Path(read["saved_to"]).read_bytes() == data,
          "a 3 MiB binary file saved by A reaches B byte for byte")


APP_ID_KEY = r"Software\Classes\AppUserModelId\io.github.icedracon.aidrive"


def registry_values():
    import winreg
    try:
        with winreg.OpenKey(winreg.HKEY_CURRENT_USER, APP_ID_KEY) as key:
            return {name: winreg.EnumValue(key, i)[1:] for i in range(winreg.QueryInfoKey(key)[1])
                    for name in [winreg.EnumValue(key, i)[0]]}
    except FileNotFoundError:
        return None


def restore_registry(saved):
    # The app names itself to Windows notifications on start; put back what an
    # installed copy had.
    import winreg
    if saved is None:
        try:
            winreg.DeleteKey(winreg.HKEY_CURRENT_USER, APP_ID_KEY)
        except FileNotFoundError:
            pass
        return
    with winreg.CreateKey(winreg.HKEY_CURRENT_USER, APP_ID_KEY) as key:
        for name, (value, kind) in saved.items():
            winreg.SetValueEx(key, name, 0, kind, value)


def check_package(archive, keep):
    seven = pathlib.Path(os.environ.get("ProgramFiles", r"C:\Program Files")) / "7-Zip/7z.exe"
    if not seven.is_file():
        raise SystemExit("7-Zip is needed to unpack the installer")
    digest = hashlib.sha256(archive.read_bytes()).hexdigest()
    root = pathlib.Path(tempfile.mkdtemp(prefix="aidrive-clean-")).resolve()
    package, app, data, project = root / "package", root / "app", root / "data", root / "project"
    home, temp = root / "home", root / "temp"
    local, roaming = home / "AppData/Local", home / "AppData/Roaming"
    for folder in (project, temp, local, roaming, data):
        folder.mkdir(parents=True)
    with zipfile.ZipFile(archive) as bundle:
        bundle.extractall(package)
    sums = dict(reversed(line.split(maxsplit=1)) for line in
                (package / "SHA256SUMS.txt").read_text().splitlines() if line.strip())
    files = sorted(f.name for f in package.iterdir() if f.name != "SHA256SUMS.txt")
    check(files == sorted(name.lstrip("*") for name in sums) and all(
        hashlib.sha256((package / name.lstrip("*")).read_bytes()).hexdigest() == value
        for name, value in sums.items()), f"every packaged file matches SHA256SUMS.txt ({', '.join(files)})")
    setup = next(package.glob("*-setup.exe"))
    subprocess.run([str(seven), "x", "-y", f"-o{app}", str(setup)], check=True,
                   stdout=subprocess.DEVNULL, creationflags=NO_WINDOW, timeout=180)
    check((app / "AIDrive.exe").is_file() and (app / "stack/bin/aidrive-api.exe").is_file(),
          "the installer holds the app and its stack")
    imports = pathlib.Path(__file__).with_name("pe-imports.ps1")
    script = (f". '{imports}'; Assert-Runnable (Get-ChildItem '{app}\\stack\\pgsql' -Recurse -File -Include *.exe,*.dll"
              f" | ForEach-Object FullName) @('{app}\\stack\\pgsql\\bin');"
              f" Assert-Runnable @('{app}\\AIDrive.exe', '{app}\\stack\\bin\\aidrive-api.exe',"
              f" '{app}\\stack\\bin\\aidrive-db.exe', '{app}\\stack\\bin\\aidrive-mcp-server.exe') @()")
    result = subprocess.run(["powershell", "-NoProfile", "-NonInteractive", "-ExecutionPolicy", "Bypass",
                             "-Command", script], capture_output=True, text=True, creationflags=NO_WINDOW, timeout=180)
    check(result.returncode == 0, "no program needs a DLL that a clean Windows lacks" + result.stderr[:600])

    keys = {"SYSTEMROOT", "SYSTEMDRIVE", "COMSPEC", "PATHEXT", "WINDIR", "COMPUTERNAME", "NUMBER_OF_PROCESSORS",
            "PROCESSOR_ARCHITECTURE", "PROGRAMFILES", "PROGRAMFILES(X86)", "PROGRAMW6432", "PROGRAMDATA",
            "ALLUSERSPROFILE", "PUBLIC", "USERNAME", "USERDOMAIN"}
    system = pathlib.Path(os.environ["SystemRoot"])
    env = {k: v for k, v in os.environ.items() if k.upper() in keys}
    env.update({"PATH": f"{system}\\System32;{system};{system}\\System32\\WindowsPowerShell\\v1.0",
                "USERPROFILE": str(home), "HOME": str(home), "LOCALAPPDATA": str(local),
                "APPDATA": str(roaming), "TEMP": str(temp), "TMP": str(temp), "AIDRIVE_CAPTURE": "off",
                "AIDRIVE_DESKTOP_DATA_DIR": str(data), "AIDRIVE_DATA_DIR": str(data / "api")})
    mcp = str(app / "stack/bin/aidrive-mcp-server.exe")
    log = root / "check.log"
    saved = registry_values()
    process, assistants = None, []
    try:
        started = time.monotonic()
        process = subprocess.Popen([str(app / "AIDrive.exe"), "--autostart"], env=env, cwd=root,
                                   stdin=subprocess.DEVNULL, stdout=subprocess.DEVNULL,
                                   stderr=subprocess.DEVNULL, creationflags=NO_WINDOW)
        api = None
        while time.monotonic() - started < 300 and process.poll() is None:
            try:
                port = json.loads((data / "desktop.json").read_text())["api_port"]
                if port in LIVE_PORTS:
                    raise SystemExit("the app chose a live port")
                with urllib.request.urlopen(f"http://127.0.0.1:{port}/readyz", timeout=2) as reply:
                    if reply.status == 200:
                        api = f"http://127.0.0.1:{port}"
                        break
            except (OSError, ValueError, KeyError):
                pass
            time.sleep(1)
        seconds = time.monotonic() - started
        check(api is not None, f"the app's first start is ready in {seconds:.0f}s on {api}")
        check_own_runtime(app, "\\stack\\pgsql\\bin\\")
        for client in ("claude", "codex"):
            run([mcp, "connect", "--client", client, "--api", api, "--project", str(project),
                 "--no-register", "--no-browser", "--no-capture"], env, project, log)
        a, b = (Assistant(mcp, client, env, project) for client in ("claude", "codex"))
        assistants += [a, b]
        handoff(a, b)
        binary_round_trip(a, b, project)
        print(f"RESULT PASS sha256={digest} first_start_seconds={seconds:.0f}")
    finally:
        for assistant in assistants:
            assistant.close()
        if process:
            process.kill()
            process.wait(timeout=30)
        restore_registry(saved)
        # The app's job object takes PostgreSQL and the API down with it.
        time.sleep(3)
        if keep:
            print(f"kept {root}")
        else:
            shutil.rmtree(root, ignore_errors=True)


def main():
    parser = argparse.ArgumentParser()
    parser.add_argument("release", type=pathlib.Path)
    parser.add_argument("--api-port", type=int, default=17480)
    parser.add_argument("--pg-port", type=int, default=17481)
    parser.add_argument("--keep", action="store_true")
    args = parser.parse_args()
    release = args.release.resolve()
    if release.suffix.lower() == ".zip":
        return check_package(release, args.keep)
    ports = {args.api_port, args.pg_port}
    if ports & LIVE_PORTS or len(ports) != 2:
        raise SystemExit("choose two ports other than 8080 and 5433")
    for port in ports:
        with socket.socket() as probe:
            if probe.connect_ex(("127.0.0.1", port)) == 0:
                raise SystemExit(f"port {port} is in use")
    archive = release / "aidrive-windows-x86_64.zip"
    digest = hashlib.sha256(archive.read_bytes()).hexdigest()
    check(digest in (release / "SHA256SUMS").read_text(), f"ZIP matches SHA256SUMS ({digest})")

    root = pathlib.Path(tempfile.mkdtemp(prefix="aidrive-clean-"))
    home, project = root / "home", root / "project"
    local, roaming = home / "AppData/Local", home / "AppData/Roaming"
    temp, log = root / "temp", root / "install.log"
    for folder in (local, roaming, project, temp):
        folder.mkdir(parents=True)
    system = pathlib.Path(os.environ["SystemRoot"])
    env = {k: v for k, v in os.environ.items()
           if k.upper() in {"SYSTEMROOT", "SYSTEMDRIVE", "COMSPEC", "PATHEXT", "WINDIR",
                            "COMPUTERNAME", "NUMBER_OF_PROCESSORS", "PROCESSOR_ARCHITECTURE"}}
    install = local / "AIDrive/bin"
    env.update({
        "PATH": f"{system}\\System32;{system};{system}\\System32\\WindowsPowerShell\\v1.0",
        "USERPROFILE": str(home), "HOME": str(home), "LOCALAPPDATA": str(local),
        "APPDATA": str(roaming), "TEMP": str(temp), "TMP": str(temp),
        "AIDRIVE_DATA_DIR": str(local / "AIDrive"), "AIDRIVE_INSTALL_DIR": str(install),
        "AIDRIVE_NO_PATH": "1", "AIDRIVE_NO_OPEN": "1", "AIDRIVE_CAPTURE": "off",
    })
    (local / "AIDrive").mkdir()
    (local / "AIDrive/aidrive.json").write_text(
        json.dumps({"api_port": args.api_port, "pg_port": args.pg_port}))
    api = f"http://127.0.0.1:{args.api_port}"
    mcp = str(install / "aidrive-mcp-server.exe")
    assistants = []
    try:
        started = time.monotonic()
        run(["powershell", "-NoProfile", "-NonInteractive", "-ExecutionPolicy", "Bypass",
             "-File", str(release / "install.ps1")], env, project, log)
        seconds = time.monotonic() - started
        check(seconds < 300, f"installed and ready in {seconds:.0f}s (limit 300s)")
        check_own_runtime(local, "\\postgres\\server\\")
        for client in ("claude", "codex"):
            run([mcp, "connect", "--client", client, "--api", api, "--project", str(project),
                 "--no-register", "--no-browser", "--no-capture"], env, project, log)
        a, b = (Assistant(mcp, client, env, project) for client in ("claude", "codex"))
        assistants += [a, b]
        handoff(a, b)
        print(f"RESULT PASS sha256={digest} install_seconds={seconds:.0f}")
    finally:
        for assistant in assistants:
            assistant.close()
        if (install / "aidrive.exe").is_file():
            run([str(install / "aidrive.exe"), "down"], env, project, log)
        if args.keep:
            print(f"kept {root}")
        else:
            shutil.rmtree(root, ignore_errors=True)


if __name__ == "__main__":
    main()
