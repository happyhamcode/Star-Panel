#!/usr/bin/env python3
"""Refresh the `source` branch: main's files as published, one commit per release.

    python3 -I tools/make_source_branch.py      after committing a release on main

Publishes nothing itself: look it over, then `git push origin source`. Left out: preview pictures,
voice samples and plans (OUT). Put in: the harvestable map page, which lives outside the repository.
main's history stays private; commits here carry GitHub's no-reply address. It stops if a file
holds the maker's email address, home folder or a private key.
"""
import json, os, re, subprocess, sys, tempfile

NAME, EMAIL = 'Narack1735', '186209201+Narack1735@users.noreply.github.com'
OUT = re.compile(r'[^/]+\.png$|voice-samples/|docs/(?!images/)|.*__pycache__/')
here = os.path.join(os.path.dirname(os.path.abspath(__file__)), '..')
MAP = os.path.join(here, '..', 'harvestables_report', 'harvestable_map.html')

index = os.path.join(tempfile.mkdtemp(), 'index')
env = {**os.environ, 'GIT_INDEX_FILE': index}
for who in ('AUTHOR', 'COMMITTER'):
    env[f'GIT_{who}_NAME'], env[f'GIT_{who}_EMAIL'] = NAME, EMAIL

def git(*a, data=None):
    return subprocess.run(['git', '-C', here, *a], check=True, capture_output=True, env=env, input=data).stdout

git('read-tree', 'main')
out = [f for f in git('ls-files', '-z').decode().split('\0') if f and OUT.match(f)]
git('update-index', '--force-remove', '-z', '--stdin', data='\0'.join(out).encode())
blob = git('hash-object', '-w', os.path.abspath(MAP)).decode().strip()
git('update-index', '--add', '--cacheinfo', f'100644,{blob},map/harvestable_map.html')
tree = git('write-tree').decode().strip()

private = [os.path.expanduser('~').encode(), git('config', 'user.email').strip()]
bad = []
files = [l.split(None, 3) for l in git('ls-tree', '-r', tree).decode().splitlines()]
for _, _, sha, path in files:
    b = git('cat-file', 'blob', sha)
    if any(p in b for p in private) or re.search(rb'-----BEGIN [A-Z ]*PRIVATE KEY-----', b):
        bad.append(path)
if bad:
    sys.exit('not made, private details in: ' + ', '.join(bad))

version = json.loads(git('show', 'main:latest.json'))['app']['version']
old = subprocess.run(['git', '-C', here, 'rev-parse', '-q', '--verify', 'refs/heads/source'], capture_output=True, text=True).stdout.strip()
if old and git('rev-parse', f'{old}^{{tree}}').decode().strip() == tree:
    sys.exit('source is already up to date')
new = git('commit-tree', tree, *(['-p', old] if old else []), '-m', f'Star-Panel {version}: source').decode().strip()
git('update-ref', 'refs/heads/source', new)
print(f'source: {new[:7]}, {len(files)} files ({len(out)} left out), Star-Panel {version}')
