#!/usr/bin/env python3
"""Offline docs gates. Stdlib only; --python additionally needs installed sugarbun."""
import argparse
from html.parser import HTMLParser
import json
import os
from pathlib import Path
import re
import shutil
import subprocess
import sys
import tempfile
from urllib.parse import unquote

ROOT = Path(__file__).resolve().parents[1]

def require(condition, message):
    if not condition:
        raise AssertionError(message)


def blocks(path, language):
    return re.findall(r'^```'+language+r'\n(.*?)^```\s*$', path.read_text(), re.M | re.S)

def first_block(path, language):
    found = blocks(path, language)
    require(found, f'{path}: missing fenced {language} example')
    return found[0]

def without_code(text):
    return re.sub(r'^```[^\n]*\n.*?^```\s*$', '', text, flags=re.M | re.S)

class HTMLLinks(HTMLParser):
    """Collect destinations from authored HTML, including responsive pictures."""
    def __init__(self):
        super().__init__(convert_charrefs=True)
        self.destinations = []

    def handle_starttag(self, tag, attrs):
        for name, value in attrs:
            if not value:
                continue
            if name in ('src', 'href'):
                self.destinations.append(value)
            elif name == 'srcset':
                # A candidate URL is a whitespace-delimited token. Commas inside
                # URLs (notably data URLs) belong to that token; trailing commas
                # delimit candidates. Otherwise skip its optional descriptors.
                remaining = value
                while remaining:
                    remaining = remaining.lstrip(' \t\n\r\f,')
                    match = re.match(r'([^ \t\n\r\f]+)(.*)', remaining, re.S)
                    if not match:
                        break
                    url, remaining = match.groups()
                    self.destinations.append(url.rstrip(','))
                    if not url.endswith(','):
                        _, separator, remaining = remaining.partition(',')
                        if not separator:
                            break

def destinations(text):
    text = without_code(text)
    html = HTMLLinks()
    html.feed(text)
    html.close()
    return [value.split(' "')[0].strip('<>') for value in re.findall(r'\]\(([^)]+)\)', text)] + html.destinations

def anchors(text):
    text = without_code(text)
    counts, result = {}, set()
    for title in re.findall(r'^#{1,6}\s+(.+?)\s*#*$', text, re.M):
        title = re.sub(r'[`*_]', '', title).lower()
        title = re.sub(r'[^\w\- ]', '', title).replace(' ', '-')
        count = counts.get(title, 0); counts[title] = count+1
        result.add(title + (f'-{count}' if count else ''))
    result.update(re.findall(r'<a\s+(?:id|name)=["\']([^"\']+)', text))
    return result

def static_checks(links_only=False):
    # Also works in an extracted source distribution without .git.
    files = [ROOT / 'README.md', ROOT / 'CONTRIBUTING.md', ROOT / 'SECURITY.md', ROOT / 'CHANGELOG.md']
    for directory in ('docs', 'examples', 'bindings', 'bench', '.github', 'scripts', 'crates'):
        files.extend(p for p in (ROOT/directory).rglob('*.md') if not any(x in p.relative_to(ROOT).parts for x in ('node_modules', '.venv', 'target', '_distribution')))
    failures, links = [], 0
    for path in files:
        text = path.read_text()
        for number, line in enumerate(text.splitlines(), 1):
            if line.endswith((' ', '\t')): failures.append(f'{path.relative_to(ROOT)}:{number}: trailing whitespace')
        if len(re.findall(r'^```', text, re.M)) % 2: failures.append(f'{path}: unbalanced code fences')
        for destination in destinations(text):
            if re.match(r'\w+:', destination) or destination.startswith('//'): continue
            filename, _, fragment = destination.partition('#')
            filename, fragment = unquote(filename), unquote(fragment)
            target = (path.parent/filename).resolve() if filename else path
            links += 1
            if not target.exists(): failures.append(f'{path.relative_to(ROOT)}: missing {destination}')
            elif fragment and target.suffix == '.md' and fragment not in anchors(target.read_text()):
                failures.append(f'{path.relative_to(ROOT)}: missing anchor {destination}')
    if not links_only:
        subprocess.run([sys.executable, str(ROOT/'scripts/generate-python-reference.py'), '--check'], check=True)
        main = (ROOT/'crates/sugarbun-cli/src/main.rs').read_text()
        usage = (ROOT/'docs/reference/cli-usage.txt').read_text()
        require('include_str!("../../../docs/reference/cli-usage.txt")' in main, 'documentation check failed')
        flags = set(re.findall(r'"(--[a-z][a-z-]+)"', main[main.index('fn parse('):main.index('fn run_config(')]))
        missing = flags - set(re.findall(r'--[a-z][a-z-]+', usage))
        if missing: failures.append(f'CLI usage misses parsed flags: {sorted(missing)}')
    if not links_only:
        c_blocks = blocks(ROOT/'docs/reference/c-abi.md', 'c')
        if c_blocks != [(ROOT/'examples/docs/embed.c').read_text()]:
            failures.append('C reference must embed the exact compiled example')
        declarations = (ROOT/'docs/types/sugarbun.d.ts').read_text()
        if 'readText(path: string): string;' not in declarations or 'readBytes(path: string): Uint8Array;' not in declarations:
            failures.append('Ambient file API declarations must have synchronous return types')
    if failures: raise AssertionError('\n'.join(failures))
    print(f'PASS static docs: {len(files)} Markdown files, {links} links/anchors' + ('' if links_only else ', public Python reference and CLI flag coverage'))

def cli_checks(cli, python):
    cli = Path(cli).resolve()
    require(cli.is_file(), cli)
    with tempfile.TemporaryDirectory(prefix='sugarbun-docs-') as tmp:
        cwd = Path(tmp)
        exe = cwd/'bin'/'sugarbun'; exe.parent.mkdir(); shutil.copy2(cli, exe)
        home = cwd/'home'; home.mkdir()
        env = dict(os.environ, HOME=str(home), PATH=str(exe.parent), SUGARBUN_CLI=str(exe))
        env.pop('PYTHONPATH', None)
        # No resolver/proxy is needed: every tested execution is offline.
        def run(args, expected=0):
            result = subprocess.run([str(exe), *args], cwd=cwd, env=env, capture_output=True, text=True, timeout=45)
            require(result.returncode == expected, (args, result.returncode, result.stdout, result.stderr))
            return result
        version_words = run(['--version']).stdout.strip().split()
        require(len(version_words) == 2 and version_words[0] == 'sugarbun', 'CLI --version must print sugarbun VERSION')
        version = version_words[-1]
        index = run(['help']).stdout
        require(version in index and 'getting-started' in index, 'documentation check failed')
        topics = re.findall(r'^  ([a-z][a-z-]+)\s', index, re.M)
        require(len(topics) >= 20, 'documentation check failed')
        for topic in topics:
            output = run(['help', topic]).stdout
            require(version in output and len(output) > 150 and ('\x1b' not in output), 'documentation check failed')
        for command in ('run', 'eval', 'bundle', 'inspect', 'check', 'serve', 'info'):
            require(run([command, '--help']).stdout == run(['help', command]).stdout, 'documentation check failed')
        for bad in (['help','permissons'], ['help','run','extra']):
            result = run(bad, 2)
            require(not result.stdout and 'help topics' in result.stderr, (bad, result.stdout, result.stderr))
        help_text = run(['--help']).stdout
        require(help_text == (ROOT / 'docs/reference/cli-usage.txt').read_text(), 'documentation check failed')
        (cwd/'hello.ts').write_text(first_block(ROOT/'docs/getting-started.md', 'ts'))
        output = run(['run','hello.ts','--args','{"name":"Ada"}'])
        require(output.stdout == '{"greeting":"Hello, Ada!"}' and 'running hello' in output.stderr, 'documentation check failed')
        require(run(['run', '--args={"name":"Ada"}', 'hello.ts']).stdout == output.stdout, 'documentation check failed')
        run(['check','hello.ts'])
        run(['bundle','hello.ts','-o','hello.sugar'])
        require(run(['run', 'hello.sugar', '--args', '{"name":"Ada"}']).stdout == output.stdout, 'documentation check failed')
        require(run(['eval', '1 + 1']).stdout == '2', 'documentation check failed')
        denied = run(['eval','fetch("https://example.com")'], 1)
        require(not denied.stdout and ('allow' in denied.stderr.lower() or 'grant' in denied.stderr.lower()), 'documentation check failed')
        env['SUGARBUN_DEMO']='hello'
        require(run(['eval', 'sugarbun.env.get("SUGARBUN_DEMO")', '--allow-env=SUGARBUN_DEMO']).stdout == '"hello"', 'documentation check failed')
        require(run(['eval', 'sugarbun.env.get("SUGARBUN_DEMO")']).stdout == 'null', 'documentation check failed')
        (cwd/'math.ts').write_text(first_block(ROOT/'docs/guides/toolkits.md','ts'))
        inspection = json.loads(run(['inspect','math.ts']).stdout)
        require(inspection['tools'][0]['export_name'] == 'add', 'documentation check failed')
        (cwd/'alias.ts').write_text('type Count = number; export function f(n: Count) { return n; }')
        alias = json.loads(run(['inspect', 'alias.ts']).stdout)
        require(alias['tools'][0]['args_schema']['properties']['n'] == {'type': 'string'}, 'documentation check failed')
        require(not alias['diagnostics'], 'documentation check failed')
        require(run(['run', 'math.ts', '--export', 'add', '--args', '{"a":2,"b":3}']).stdout == '5', 'documentation check failed')
        run(['bundle','math.ts','--toolkit','-o','math.sugar'])
        require(run(['run', 'math.sugar', '--export', 'add', '--args', '{"a":2,"b":3}']).stdout == '5', 'documentation check failed')
        # Execute the documented commands themselves: a typo in a fenced command
        # must fail, even if a separate regression invocation still works.
        for relative in ('docs/getting-started.md', 'docs/guides/toolkits.md'):
            for snippet in blocks(ROOT/relative, 'sh'):
                lines = snippet.splitlines()
                for i, command in enumerate(lines):
                    if not command.strip() or command.lstrip().startswith('#'): continue
                    expected_comments = []
                    for following in lines[i+1:]:
                        if not following.startswith('#'): break
                        expected_comments.append(following)
                    failed = any(line.startswith('# fails:') for line in expected_comments)
                    result = subprocess.run(['/bin/sh', '-c', command], cwd=cwd, env=env,
                                            capture_output=True, text=True, timeout=45)
                    require(result.returncode != 0 if failed else result.returncode == 0, (relative, command, result.stderr))
                    for comment in expected_comments:
                        if comment.startswith('# stdout: '):
                            require(result.stdout == comment[len('# stdout: '):], (command, result.stdout, comment))
        # The editor declarations must agree with synchronous guest return types.
        (cwd/'read.txt').write_text('hello')
        types = run(['eval', '({text:typeof sugarbun.readText("read.txt"), bytes:sugarbun.readBytes("read.txt") instanceof Uint8Array})', '--allow-read='+str(cwd)])
        require(json.loads(types.stdout) == {'text': 'string', 'bytes': True}, 'documentation check failed')
        print(f'PASS copied CLI outside checkout: {len(topics)} topics, command help/errors, quickstart grants/results/logs/artifacts/toolkit')
        if python:
            count=0
            for relative in ('docs/guides/python.md', 'docs/guides/workers.md', 'docs/guides/host-calls.md'):
                for snippet in blocks(ROOT/relative,'python'):
                    file=cwd/'example.py'; file.write_text(snippet)
                    result=subprocess.run([sys.executable,str(file)],cwd=cwd,env=env,capture_output=True,text=True,timeout=60)
                    require(result.returncode == 0, (relative, result.stdout, result.stderr))
                    count+=1
            # Negative authorization tests execute the exact tutorial handler.
            fixture=first_block(ROOT/'docs/guides/host-calls.md','python')
            checks='''
handle = handler_for("customer-a")
for name, payload in [("vault", {"order_id":"order-1"}), ("order_status", {"order_id":"order-2"}), ("order_status", {"order_id":"order-1","customer":"customer-b"}), ("order_status", {"order_id":123})]:
    try: handle(name, payload)
    except (PermissionError, ValueError): pass
    else: raise AssertionError((name, payload))
assert handle("order_status", {"order_id":"order-1"}) == {"status":"shipped"}
'''
            file=cwd/'authorization.py';file.write_text(fixture+checks)
            subprocess.run([sys.executable,str(file)],cwd=cwd,env=env,check=True,timeout=60)
            print(f'PASS installed Python: {count} canonical snippets plus negative operation/schema/session authorization')
        else: print('NOT REQUESTED: installed Python snippets (use --python with installed binding)')

def main():
    global ROOT
    if not __debug__:
        raise SystemExit("Docs snippets use assertions: rerun without -O or PYTHONOPTIMIZE; no checks were passed.")
    parser=argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--docs-root', type=Path, help='extracted archive/documentation root for link validation')
    parser.add_argument('--links-only', action='store_true', help='validate packaged Markdown without requiring build/reference tooling')
    parser.add_argument('--cli', help='built/installed CLI; copied and tested outside checkout')
    parser.add_argument('--python', action='store_true', help='require and test installed Python binding')
    args=parser.parse_args()
    if args.docs_root:
        if not args.links_only: parser.error('--docs-root requires --links-only')
        ROOT = args.docs_root.resolve()
    if args.python and not args.cli: parser.error('--python requires --cli')
    static_checks(args.links_only)
    if args.cli: cli_checks(args.cli,args.python)
    elif not args.links_only: print('NOT REQUESTED: CLI/Python execution (use --cli PATH --python for full gate)')

if __name__ == '__main__': main()
