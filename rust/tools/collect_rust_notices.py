#!/usr/bin/env python3
"""Fetch omitted crate license files from the exact upstream Git revisions."""
import concurrent.futures
import hashlib
import json
import pathlib
import subprocess
import urllib.parse
import urllib.request

ROOT = pathlib.Path(__file__).resolve().parents[1]
DESTINATION = ROOT / 'licenses/rust-supplemental'
TOKENS = ('license', 'licence', 'notice', 'copying', 'copyright')


def download(url):
    request = urllib.request.Request(url, headers={'User-Agent': 'Beaver3D-release-notices'})
    with urllib.request.urlopen(request, timeout=60) as response:
        return response.read()


def collect(package):
    source = pathlib.Path(package['manifest_path']).parent
    if any(p.is_file() and any(t in part.lower() for part in p.relative_to(source).parts for t in TOKENS)
           for p in source.rglob('*')):
        return []
    vcs = json.loads((source / '.cargo_vcs_info.json').read_text(encoding='utf-8'))
    repository = package['repository'] or package['homepage']
    parts = urllib.parse.urlparse(repository).path.strip('/').split('/')
    if urllib.parse.urlparse(repository).hostname != 'github.com':
        raise RuntimeError(f'Inspect upstream manually: {repository}')
    owner, repo = parts[:2]
    repo = repo.removesuffix('.git')
    revision = vcs['git']['sha1']
    tree = json.loads(download(f'https://api.github.com/repos/{owner}/{repo}/git/trees/{revision}?recursive=1'))
    crate_path = pathlib.PurePosixPath(vcs.get('path_in_vcs', ''))
    parents = {str(p) for p in (crate_path, *crate_path.parents)}
    selected = [item['path'] for item in tree['tree'] if item['type'] == 'blob' and
                any(token in part.lower() for part in pathlib.PurePosixPath(item['path']).parts for token in TOKENS) and
                (str(pathlib.PurePosixPath(item['path']).parent) in parents or
                 pathlib.PurePosixPath(item['path']).parts[0].lower() in ('license', 'licenses', 'licence', 'licences') or
                 (str(crate_path) != '.' and pathlib.PurePosixPath(item['path']).is_relative_to(crate_path)))]
    # Older gl-rs crates omitted path_in_vcs; retain all upstream license texts.
    if not selected:
        selected = [item['path'] for item in tree['tree'] if item['type'] == 'blob' and
                    any(token in part.lower() for part in pathlib.PurePosixPath(item['path']).parts for token in TOKENS)]
    if not selected and package['license'] == 'CC0-1.0':
        # hexf-parse declares CC0 in its manifest without a separate license file.
        selected = ['parse/Cargo.toml']
    if not selected:
        raise RuntimeError(f'No upstream license texts found: {package["name"]}')
    name = f"{package['name']}-{package['version']}"
    records = []
    for path in selected:
        url = f'https://raw.githubusercontent.com/{owner}/{repo}/{revision}/{path}'
        data = download(url)
        target = DESTINATION / name / path
        target.parent.mkdir(parents=True, exist_ok=True)
        target.write_bytes(data)
        records.append({'crate': name, 'path': path, 'url': url, 'sha256': hashlib.sha256(data).hexdigest()})
    if package['license'] == 'CC0-1.0':
        url = 'https://raw.githubusercontent.com/spdx/license-list-data/main/text/CC0-1.0.txt'
        data = download(url)
        (DESTINATION / name / 'CC0-1.0.txt').write_bytes(data)
        records.append({'crate': name, 'path': 'CC0-1.0.txt', 'url': url, 'sha256': hashlib.sha256(data).hexdigest()})
    print(f'{name}: {len(records)} upstream notice(s)', flush=True)
    return records


def main():
    metadata = json.loads(subprocess.check_output([
        'cargo', 'metadata', '--locked', '--format-version', '1', '--filter-platform',
        'x86_64-pc-windows-msvc', '--manifest-path', str(ROOT / 'Cargo.toml'),
    ], text=True, encoding='utf-8'))
    resolved = {node['id'] for node in metadata['resolve']['nodes']}
    packages = [p for p in metadata['packages'] if p['id'] in resolved and p['source']]
    records = []
    with concurrent.futures.ThreadPoolExecutor(max_workers=4) as pool:
        for result in pool.map(collect, packages):
            records.extend(result)
    DESTINATION.mkdir(parents=True, exist_ok=True)
    (DESTINATION / 'sources.json').write_text(json.dumps(sorted(records, key=lambda r: (r['crate'], r['path'])), indent=2) + '\n', encoding='utf-8')


if __name__ == '__main__':
    main()
