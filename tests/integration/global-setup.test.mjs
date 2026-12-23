import assert from 'node:assert/strict';
import { readFile } from 'node:fs/promises';
import { join } from 'node:path';
import { test } from '@ferridriver/test';
import { run, workspace } from './support.mjs';

const mark = `import { appendFileSync } from 'node:fs';
  export const mark = text => appendFileSync('order.txt', text + '\\n');`;

async function suite(files, args = []) {
  const cwd = await workspace({ 'mark.ts': mark, ...files });
  const result = await run(['test', '--no-inherit', ...args], { cwd });
  const order = (await readFile(join(cwd, 'order.txt'), 'utf8').catch(() => '')).trim().split('\n');
  return { ...result, order };
}

test('hooks run once around every project, and share their modules', async () => {
  const { code, text, order } = await suite({
    'ferridriver.config.ts': `export default {
      testMatch: ['*.spec.ts'],
      globalSetup: ['./first.ts', './second.ts'],
      globalTeardown: './last.ts',
      projects: [{ name: 'one' }, { name: 'two' }],
    };`,
    'state.ts': `export const state = { value: 'unset' };`,
    'first.ts': `import { mark } from './mark'; import { state } from './state';
      export default async config => {
        state.value = 'from setup';
        mark('first ' + config.projects.map(project => project.name).join());
        return async () => mark('undo first');
      };`,
    'second.ts': `import { mark } from './mark'; import { state } from './state';
      export default () => { mark('second ' + state.value); return () => mark('undo second'); };`,
    'last.ts': `import { mark } from './mark'; import { state } from './state';
      export default () => mark('last ' + state.value);`,
    'a.spec.ts': `import { test } from '@playwright/test'; import { mark } from './mark';
      test('runs', () => mark('test'));`,
  });
  assert.equal(code, 0, text);
  assert.deepEqual(order, ['first one,two', 'second from setup', 'test', 'test', 'undo second', 'undo first', 'last from setup']);
});

test('tests see what setup put in process.env, at the top of a module as well', async () => {
  const { code, text } = await suite({
    'ferridriver.toml': '[test]\ntestMatch = ["*.spec.ts"]\nglobalSetup = "setup.ts"\nworkers = 2\nfullyParallel = true\n',
    'setup.ts': `export default () => { process.env.API_TOKEN = 'made by setup'; process.env.COUNT = 3; };`,
    'a.spec.ts': `import { test, expect } from '@playwright/test';
      const early = process.env.API_TOKEN;
      for (const name of ['one', 'two'])
        test(name, () => {
          expect(early).toBe('made by setup');
          expect(process.env.API_TOKEN).toBe('made by setup');
          expect(process.env.COUNT).toBe('3');
        });`,
  });
  assert.equal(code, 0, text);
});

test('setup can use the web server and save a state the tests start with', async () => {
  const { code, text } = await suite({
    'ferridriver.config.ts': `export default {
      testMatch: ['*.spec.ts'],
      globalSetup: './login.ts',
      webServer: { command: 'node server.mjs', url: 'http://127.0.0.1:47911/' },
      use: { baseURL: 'http://127.0.0.1:47911', storageState: 'state.json', headless: true },
    };`,
    'server.mjs': `import { createServer } from 'node:http';
      createServer((request, response) => {
        response.setHeader('content-type', 'text/html');
        if (request.url === '/login') response.setHeader('set-cookie', 'session=acme; Path=/');
        response.end('<p>' + (request.headers.cookie ?? 'nobody') + '</p>');
      }).listen(47911, '127.0.0.1');`,
    'login.ts': `import { chromium } from '@playwright/test';
      export default async config => {
        const { baseURL, storageState } = config.projects[0].use;
        const browser = await chromium.launch();
        const page = await browser.newPage();
        await page.goto(baseURL + '/login');
        await page.context().storageState({ path: storageState });
        await browser.close();
      };`,
    'a.spec.ts': `import { test, expect } from '@playwright/test';
      test('is logged in', async ({ page }) => {
        await page.goto('/');
        await expect(page.locator('p')).toHaveText('session=acme');
      });`,
  });
  assert.equal(code, 0, text);
});

test('a failing setup runs no test, and tears down what was set up', async () => {
  const { code, text, order } = await suite({
    'ferridriver.toml': '[test]\ntestMatch = ["*.spec.ts"]\nglobalSetup = ["good.ts", "bad.ts"]\nglobalTeardown = "last.ts"\n',
    'good.ts': `import { mark } from './mark'; export default () => { mark('good'); return () => mark('undo good'); };`,
    'bad.ts': `export default () => { throw new Error('database is down'); };`,
    'last.ts': `import { mark } from './mark'; export default () => mark('last');`,
    'a.spec.ts': `import { test } from '@playwright/test'; import { mark } from './mark'; test('runs', () => mark('test'));`,
  });
  assert.equal(code, 1, text);
  assert.match(text, /global setup failed: .*database is down/);
  assert.match(text, /bad\.ts:1/);
  assert.deepEqual(order, ['good', 'undo good', 'last']);
});

test('a hook that is not there or exports no function says so', async () => {
  const spec = { 'a.spec.ts': `import { test } from '@playwright/test'; test('runs', () => {});` };
  const missing = await suite({ ...spec, 'ferridriver.toml': '[test]\ntestMatch = ["*.spec.ts"]\nglobalSetup = "nope.ts"\n' });
  assert.notEqual(missing.code, 0);
  assert.match(missing.text, /globalSetup: .*nope\.ts does not exist/);
  const empty = await suite({ ...spec, 'none.ts': 'export const x = 1;', 'ferridriver.toml': '[test]\ntestMatch = ["*.spec.ts"]\nglobalTeardown = "none.ts"\n' });
  assert.notEqual(empty.code, 0);
  assert.match(empty.text, /none\.ts: file must export a single function/);
});

const projectServer = {
  'server.mjs': `import { createServer } from 'node:http'; import { appendFileSync } from 'node:fs';
    appendFileSync('order.txt', 'server ' + process.argv[2] + '\\n');
    createServer((_, response) => response.end('ok ' + process.argv[2])).listen(+process.argv[2], '127.0.0.1');`,
  'setup.ts': `import { mark } from './mark'; export default () => { mark('setup'); };`,
  'a.spec.ts': `import { test, expect } from '@playwright/test';
    test('reaches its server', async ({ request }, info) => {
      expect(await (await request.get('/')).text()).toBe('ok ' + new URL(info.project.use.baseURL).port);
    });`,
  'ferridriver.config.ts': `export default {
    testMatch: ['*.spec.ts'],
    globalSetup: './setup.ts',
    projects: [
      { name: 'api', use: { baseURL: 'http://127.0.0.1:47912' }, webServer: { command: 'node server.mjs 47912', url: 'http://127.0.0.1:47912/' } },
      { name: 'web', dependencies: ['api'], use: { baseURL: 'http://127.0.0.1:47912' } },
      { name: 'other', use: { baseURL: 'http://127.0.0.1:47913' }, webServer: { command: 'node server.mjs 47913', url: 'http://127.0.0.1:47913/' } },
    ],
  };`,
};

test("a project's web server starts after setup, for it and what depends on it", async () => {
  const { code, text, order } = await suite(projectServer, ['--project', 'web']);
  assert.equal(code, 0, text);
  assert.match(text, /2 passed/);
  assert.deepEqual(order, ['setup', 'server 47912']);
});
