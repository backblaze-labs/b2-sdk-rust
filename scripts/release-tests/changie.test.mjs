import assert from 'node:assert/strict';
import { spawnSync } from 'node:child_process';
import { copyFileSync, cpSync, mkdirSync, mkdtempSync, readFileSync, rmSync, writeFileSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import test from 'node:test';

const root = new URL('../../', import.meta.url);
const changie = process.env.CHANGIE_BIN || 'changie';

function run(cwd, ...args) {
  const result = spawnSync(changie, args, { cwd, encoding: 'utf8' });
  assert.equal(result.error, undefined, `Install Changie v1.24.0 or set CHANGIE_BIN: ${result.error}`);
  assert.equal(result.status, 0, result.stderr);
}

test('first release after 0.0.0 and subsequent release have correct generated footer links', () => {
  const work = mkdtempSync(join(tmpdir(), 'release-changie-test-'));
  try {
    copyFileSync(new URL('.changie.yaml', root), join(work, '.changie.yaml'));
    mkdirSync(join(work, '.changes/unreleased'), { recursive: true });
    cpSync(new URL('.changes/header.tpl.md', root), join(work, '.changes/header.tpl.md'));
    writeFileSync(join(work, 'Cargo.toml'),
      '[package]\nname = "release-fixture"\nversion = "0.0.0"\npublish = false\n');
    for (const version of ['0.1.0', '0.1.1']) {
      run(work, 'new', '--kind', 'Fixed', '--body', `Release ${version}`, '--interactive=false');
      run(work, 'batch', `v${version}`);
      run(work, 'merge');
      const manifest = readFileSync(join(work, 'Cargo.toml'), 'utf8');
      assert.match(manifest, new RegExp(`^version = "${version.replaceAll('.', '\\.')}"$`, 'm'));
      assert.match(manifest, /^publish = false$/m);
    }
    const first = readFileSync(join(work, '.changes/v0.1.0.md'), 'utf8');
    const next = readFileSync(join(work, '.changes/v0.1.1.md'), 'utf8');
    assert.ok(first.includes('[0.1.0]: https://github.com/backblaze-labs/b2-sdk-rust/releases/tag/v0.1.0'));
    assert.ok(next.includes('[0.1.1]: https://github.com/backblaze-labs/b2-sdk-rust/compare/v0.1.0...v0.1.1'));
    const changelog = readFileSync(join(work, 'CHANGELOG.md'), 'utf8');
    assert.ok(changelog.includes(first.trim()));
    assert.ok(changelog.includes(next.trim()));
  } finally {
    rmSync(work, { recursive: true, force: true });
  }
});
