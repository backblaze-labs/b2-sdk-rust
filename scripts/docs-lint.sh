#!/usr/bin/env bash
# Warn-only Repo Context Standard check: every docs/*.md (except index.md, log.md,
# README.md) carries OKF frontmatter (type/title/status/owner/stale_after), and
# relative links resolve. Prints warnings and exits 0; wire into CI as warn-only.
set -uo pipefail
cd "$(dirname "$0")/.."
python3 - <<'PY'
import glob, os, re, sys
req = ["type", "title", "status", "owner", "stale_after"]
warn = 0
for f in glob.glob("docs/**/*.md", recursive=True):
    base = os.path.basename(f)
    txt = open(f, encoding="utf-8").read()
    if base not in ("index.md", "log.md", "README.md"):
        m = re.match(r"^---\n(.*?)\n---\n", txt, re.S)
        if not m:
            print(f"WARN {f}: no frontmatter"); warn += 1
        else:
            fm = m.group(1)
            miss = [k for k in req if not re.search(rf"^{k}\s*:", fm, re.M)]
            if miss:
                print(f"WARN {f}: missing frontmatter {miss}"); warn += 1
    for href in re.findall(r"\]\(([^)#]+\.md)[#)]", txt):
        if href.startswith("http"): continue
        tgt = os.path.normpath(os.path.join(os.path.dirname(f), href))
        if not os.path.exists(tgt):
            print(f"WARN {f}: dead link -> {href}"); warn += 1
print(f"docs-lint: {warn} warning(s)")
PY
