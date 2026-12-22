// Pages make an `<input type=file>`, click it, and never attach it.

import { writeFileSync } from 'node:fs';
import { test, expect } from '@ferridriver/test';

for (const attached of [true, false])
  for (const kind of ['payload', 'path'])
    test(`setFiles with a ${kind}, input ${attached ? '' : 'not '}in the page`, async ({ page }, info) => {
      await page.setContent(`<button>pick</button><script>
        document.querySelector('button').onclick = () => {
          const input = document.createElement('input');
          input.type = 'file';
          input.onchange = async () => (document.title = input.files[0].name + ' ' + await input.files[0].text());
          if (${attached}) document.body.append(input);
          input.click();
        };
      </script>`);
      const picker = page.waitForEvent('filechooser');
      await page.locator('button').click();
      const path = info.outputPath('a.txt');
      if (kind === 'path') writeFileSync(path, 'text');
      await (await picker).setFiles(kind === 'path' ? path : [{ name: 'a.txt', mimeType: 'text/plain', buffer: Buffer.from('text') }]);
      await expect(page).toHaveTitle('a.txt text');
    });
