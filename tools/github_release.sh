#!/bin/sh
# Publish a zyvon OS build as a GitHub release (tag vX.Y.Z): the ISO and the
# update payload under their real file names, release notes from the
# manifest. Re-running replaces assets of the same name.
#
#   tools/github_release.sh [--update-only] <build-output-dir>      (holds latest.json + ISO + payload)
#
# --update-only: the payload alone, for a version that has no public ISO.
#
# Auth: $GITHUB_TOKEN, else the github.com entry of ~/.git-credentials.
set -eu

UPDATE_ONLY=
if [ "${1:-}" = --update-only ]; then UPDATE_ONLY=1; shift; fi
OUT="$1"
MANIFEST="$OUT/latest.json"
[ -f "$MANIFEST" ] || MANIFEST=$(ls "$OUT"/latest-[0-9].json 2>/dev/null | head -1)
[ -n "$MANIFEST" ] && [ -f "$MANIFEST" ] || { echo "error: no manifest in $OUT" >&2; exit 1; }

TOKEN="${GITHUB_TOKEN:-}"
if [ -z "$TOKEN" ]; then
    TOKEN=$(python3 - << 'PY'
import os, urllib.parse
for p in (os.path.expanduser('~/.git-credentials'), '/root/.git-credentials'):
    try:
        for line in open(p):
            u = urllib.parse.urlparse(line.strip())
            if u.hostname == 'github.com' and u.password:
                print(u.password)
                raise SystemExit
    except OSError:
        pass
PY
)
fi
[ -n "$TOKEN" ] || { echo "error: no GitHub token" >&2; exit 1; }

REPO="${ZYVON_GITHUB_REPO:-c4mandry/PromptLi_os}"

# The token goes in the environment, not on the command line (where any
# local user could read it with ps).
ZYVON_GH_TOKEN="$TOKEN" python3 - "$REPO" "$OUT" "$MANIFEST" "$UPDATE_ONLY" << 'PY'
import json, os, sys, time, urllib.error, urllib.parse, urllib.request

token = os.environ.pop("ZYVON_GH_TOKEN")
repo, out, manifest, update_only = sys.argv[1:5]
m = json.load(open(manifest))
version, edition, ename = m["version"], m.get("edition", 1), m.get("edition_name", "")
tag = f"v{version}"
H = {"Authorization": f"token {token}", "Accept": "application/vnd.github+json",
     "User-Agent": "zyvon-release"}


def req(method, url, data=None, headers=None, timeout=60):
    r = urllib.request.Request(url, method=method, data=data, headers={**H, **(headers or {})})
    try:
        with urllib.request.urlopen(r, timeout=timeout) as resp:
            return resp.status, resp.read()
    except urllib.error.HTTPError as e:
        return e.code, e.read()


notes = "\n".join(f"• {n}" for n in m.get("release_notes", []))
if update_only:
    how = (f"This version is an update, without an ISO of its own. Update an installed {edition}.x system: "
           f"`sudo pkx -Syu`.\n"
           f"New install: take the ISO from https://zyvon.download/download, then the same command.\n")
else:
    how = (f"Install: boot the ISO, log in as zyvon / zyvon, run `sudo zyvon-install`.\n"
           f"Update an installed {edition}.x system: `sudo pkx -Syu`.\n")
body = (f"zyvon OS {version} — edition {edition} ({ename})\n\n"
        f"⚠ Experimental software.\n\n"
        f"{how}"
        f"Kernel: {m.get('kernel_release') or 'Debian stable'}\n"
        f"Website: https://zyvon.download\n\n{notes}\n\n"
        + ("" if update_only else f"sha256 (ISO): {m.get('sha256', '')}\n") +
        f"sha256 (update payload): {m.get('update_sha256', '')}\n")

st, raw = req("GET", f"https://api.github.com/repos/{repo}/releases/tags/{tag}")
if st == 200:
    rel = json.loads(raw)
    req("PATCH", f"https://api.github.com/repos/{repo}/releases/{rel['id']}",
        json.dumps({"name": f"zyvon OS {version} ({ename})", "body": body}).encode())
else:
    st, raw = req("POST", f"https://api.github.com/repos/{repo}/releases", json.dumps({
        "tag_name": tag, "target_commitish": f"{edition}.x",
        "name": f"zyvon OS {version} ({ename})", "body": body,
        "draft": False, "prerelease": False}).encode())
    if st not in (200, 201):
        sys.exit(f"create release failed: {st} {raw[:300]!r}")
    rel = json.loads(raw)
print(f"release {tag} id {rel['id']}", flush=True)

for key in ("update_filename",) if update_only else ("iso_filename", "update_filename"):
    name = m.get(key)
    if not name:
        continue
    path = os.path.join(out, name)
    size = os.path.getsize(path)
    for a in json.loads(req("GET", f"https://api.github.com/repos/{repo}/releases/{rel['id']}/assets?per_page=100")[1]):
        if a["name"] == name:
            req("DELETE", f"https://api.github.com/repos/{repo}/releases/assets/{a['id']}")
    for attempt in range(1, 6):
        print(f"uploading {name} ({size // 1048576} MiB), attempt {attempt}…", flush=True)
        with open(path, "rb") as f:
            st, raw = req("POST",
                          f"https://uploads.github.com/repos/{repo}/releases/{rel['id']}/assets?name={urllib.parse.quote(name)}",
                          data=f, headers={"Content-Type": "application/octet-stream",
                                           "Content-Length": str(size)}, timeout=3600)
        if st == 201:
            print(f"  uploaded {name}", flush=True)
            break
        print(f"  HTTP {st}: {raw[:200]!r}", flush=True)
        time.sleep(15)
    else:
        sys.exit(f"upload of {name} failed")
print(f"https://github.com/{repo}/releases/tag/{tag}")
PY
