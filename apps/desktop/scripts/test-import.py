# End-to-end test of "Import my existing AIDrive" on throwaway data only:
# builds a hand-run stack (its own cluster, admin role, database name and an
# app password with URL characters), adds a workspace through its API, stops
# it, imports a COPY of the stopped cluster with `aidrive-desktop.exe
# --import`, then runs the app on it and checks the data and the old device
# token. Needs apps/desktop/stage/stack (scripts/stage.ps1) and a release
# build of the desktop crate. Uses ports 55450 and 8190.
#   python -I apps/desktop/scripts/test-import.py <empty work folder>
import hashlib, json, os, shutil, socket, subprocess, sys, time, urllib.parse, urllib.request
from pathlib import Path

REPO = Path(__file__).resolve().parents[3]
STACK = REPO / "apps/desktop/stage/stack"
APP = REPO / "apps/desktop/src-tauri/target/release/aidrive-desktop.exe"
W = Path(sys.argv[1])
PG, API = 55450, 8190
SU, SU_PW, DB, APP_PW = "admin", "Adm1n pw", "aidrive_imptest", "n@tive:pw/1"
NO_WINDOW = 0x08000000

def free(p):
    s = socket.socket(); r = s.connect_ex(("127.0.0.1", p)); s.close(); return r != 0

def env(**extra):
    e = {k: v for k, v in os.environ.items() if not (k.upper().startswith(("PG", "AIDRIVE_")) or k.upper() == "DATABASE_URL")}
    e.update(extra); return e

def run(args, log, **kw):
    with open(W / log, "ab") as f:
        return subprocess.run([str(a) for a in args], stdout=f, stderr=f, creationflags=NO_WINDOW, **kw).returncode

def bin_(name): return STACK / "pgsql/bin" / name

def wait_pg():
    for _ in range(120):
        if run([bin_("psql.exe"), "-X", "-q", "-h", "127.0.0.1", "-p", PG, "-U", SU, "-d", "postgres", "-c", "select 1"], "psql.log", env=env(PGPASSWORD=SU_PW)) == 0:
            return
        time.sleep(0.5)
    raise SystemExit("native postgres did not start")

def http(method, path, headers=None, body=None):
    req = urllib.request.Request(f"http://127.0.0.1:{API}{path}", method=method, headers=headers or {},
                                 data=json.dumps(body).encode() if body is not None else None)
    if body is not None: req.add_header("content-type", "application/json")
    try:
        with urllib.request.urlopen(req, timeout=10) as r: return r.status, r.read().decode()
    except urllib.error.HTTPError as e: return e.code, e.read().decode()

def wait_api():
    for _ in range(120):
        try:
            if http("GET", "/readyz")[0] == 200: return
        except Exception: pass
        time.sleep(0.5)
    raise SystemExit("API not ready")

assert free(PG) and free(API), "test ports busy"
assert not W.exists() or not any(W.iterdir()), f"{W} is not empty"
(W / "native").mkdir(parents=True)

# 1. A hand-run stack, the way an owner sets one up.
(W / "pw").write_text(SU_PW)
assert run([bin_("initdb.exe"), "-D", W / "native/data", "-U", SU, "--auth=scram-sha-256", "--encoding=UTF8", "--locale=C",
            "--locale-provider=builtin", "--builtin-locale=C.UTF-8", f"--pwfile={W / 'pw'}"], "initdb.log", env=env()) == 0
pg = subprocess.Popen([str(bin_("postgres.exe")), "-D", str(W / "native/data"), "-p", str(PG), "-c", "listen_addresses=127.0.0.1"],
                      stdout=open(W / "native-pg.log", "ab"), stderr=subprocess.STDOUT, env=env(), creationflags=NO_WINDOW)
wait_pg()
assert run([bin_("psql.exe"), "-X", "-q", "-h", "127.0.0.1", "-p", PG, "-U", SU, "-d", "postgres", "-v", "ON_ERROR_STOP=1",
            "-v", f"db_name={DB}", "-f", STACK / "db/bootstrap.sql"], "bootstrap.log", env=env(PGPASSWORD=SU_PW, AIDRIVE_APP_PASSWORD=APP_PW)) == 0
assert run([STACK / "bin/aidrive-db.exe", STACK], "migrate.log",
           env=env(PGHOST="127.0.0.1", PGPORT=str(PG), PGUSER=SU, PGPASSWORD=SU_PW, PGDATABASE=DB)) == 0
url = f"postgres://aidrive_app:{urllib.parse.quote(APP_PW, safe='')}@127.0.0.1:{PG}/{DB}"
api = subprocess.Popen([str(STACK / "bin/aidrive-api.exe")], stdout=open(W / "native-api.log", "ab"), stderr=subprocess.STDOUT,
                       env=env(DATABASE_URL=url, AIDRIVE_API_ADDR=f"127.0.0.1:{API}", AIDRIVE_LOCAL_TRUST="1",
                               AIDRIVE_DATA_DIR=str(W / "native/api")), creationflags=NO_WINDOW)
wait_api()
key = (W / "native/api/local.key").read_text().strip()
token = "aidrive_device_" + os.urandom(32).hex()
st, body = http("POST", "/agent/local/claim", {"x-aidrive-local-key": key},
                {"token_sha256": hashlib.sha256(token.encode()).hexdigest(), "label": "import test"})
assert st == 201, (st, body)
agent = "aidrive_agent_" + os.urandom(32).hex()
st, body = http("POST", "/agent/local/connect", {"authorization": f"Bearer {token}"},
                {"client_name": "Import test", "token_sha256": hashlib.sha256(agent.encode()).hexdigest(), "workspace_name": "Space before import"})
assert st in (200, 201), (st, body)
print("native stack made, workspace:", json.loads(body)["workspace_name"])
api.kill(); api.wait()
assert run([bin_("pg_ctl.exe"), "stop", "-D", W / "native/data", "-m", "fast", "-w"], "pgctl.log", env=env()) == 0
pg.wait()

# 2. A copy of the stopped test cluster is what gets imported.
shutil.copytree(W / "native/data", W / "copy/data")
shutil.copytree(W / "native/api", W / "copy/api")
desk = W / "desk"
appenv = env(AIDRIVE_DESKTOP_DATA_DIR=str(desk), AIDRIVE_DESKTOP_STACK_DIR=str(STACK))

def request(**over):
    r = {"pg_data": str(W / "copy/data"), "pg_port": PG, "database": DB, "superuser": SU, "superuser_password": SU_PW,
         "app_password": APP_PW, "api_port": API, "api_data": str(W / "copy/api"), "backup": True}
    r.update(over); p = W / "request.json"; p.write_text(json.dumps(r)); return p

def import_(req):
    return subprocess.run([str(APP), "--import", str(req)], env=appenv, timeout=300).returncode

rc = import_(request(superuser_password="wrong"))
log = (desk / "logs/import.log").read_text()
print("wrong password ->", rc, "|", log.strip().splitlines()[-1])
assert rc == 1 and "password is wrong" in log and not (desk / "adopted.json").exists()
assert not (W / "request.json").exists(), "request with passwords was not deleted"

rc = import_(request())
log = (desk / "logs/import.log").read_text()
print("import ->", rc); print("  " + "\n  ".join(log.strip().splitlines()[-5:]))
assert rc == 0
adopted = json.loads((desk / "adopted.json").read_text())
print("adopted.json:", adopted)
backup = Path(adopted["backup"]) / "data" / "PG_VERSION"
assert backup.is_file(), "no backup"
cfg = json.loads((desk / "desktop.json").read_text())
assert (cfg["api_port"], cfg["pg_port"]) == (API, PG), cfg

# 3. The app runs the adopted cluster: same ports, same data.
app = subprocess.Popen([str(APP), "--autostart"], env=appenv)
wait_api()
st, body = http("GET", "/readyz"); print("readyz after import:", st, body)
out = subprocess.run([str(bin_("psql.exe")), "-X", "-At", "-h", "127.0.0.1", "-p", str(PG), "-U", SU, "-d", DB, "-c",
                      "select name from workspaces"], capture_output=True, text=True, env=env(PGPASSWORD=SU_PW), creationflags=NO_WINDOW)
print("workspaces in the adopted cluster:", out.stdout.strip().splitlines())
assert "Space before import" in out.stdout
st, _ = http("POST", "/agent/local/login", {"authorization": f"Bearer {token}"}, {})
print("old device token still signs in:", st)
assert st == 200
t = time.time(); subprocess.run([str(APP), "--quit"], env=appenv); app.wait(timeout=60)
print(f"app quit in {time.time() - t:.1f}s; services gone:", free(PG) and free(API))
print("original test cluster untouched (still stopped):", not (W / "native/data/postmaster.pid").exists())
print("E2E OK")
