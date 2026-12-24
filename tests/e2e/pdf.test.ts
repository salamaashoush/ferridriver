import { test, describe, expect } from '@ferridriver/test';
import type { PDFOptions } from '@ferridriver/test';
import { readFile } from 'node:fs/promises';

import { overBidi } from './helpers/projects';

const THREE_PAGES =
  '<title>acme</title><body style="margin:0"><p>one</p><p style="break-before:page">two</p><p style="break-before:page">three</p>';

// Points, 72 to the inch, as the PDF itself says.
function pageSizes(pdf: Buffer): number[][] {
  const boxes = pdf.toString('latin1').matchAll(/\/MediaBox\s*\[\s*0 0 ([\d.]+) ([\d.]+)\s*\]/g);
  return [...boxes].map(box => [Math.floor(Number(box[1])), Math.floor(Number(box[2]))]);
}

describe('page.pdf', () => {
  test.beforeEach(({ browserName }) => {
    test.skip(browserName !== 'chromium' && !overBidi(), 'only Chromium and stock Firefox print');
  });

  const sheets: [PDFOptions, number[]][] = [
    [{}, [612, 792]],
    [{ format: 'legal', width: '1in' }, [612, 1008]],
    [{ width: '4in', height: 480 }, [288, 360]],
    [{ width: '4in', height: '5in', landscape: true }, [360, 288]],
    [{ width: 0, height: '5in' }, [612, 360]],
  ];
  for (const [options, size] of sheets) {
    test(`${JSON.stringify(options)} prints on ${size.join('x')} points`, async ({ page }) => {
      await page.setContent(THREE_PAGES);
      expect(pageSizes(await page.pdf(options))).toEqual([size, size, size]);
    });
  }

  test('pageRanges picks pages', async ({ page }) => {
    await page.setContent(THREE_PAGES);
    expect(pageSizes(await page.pdf({ pageRanges: '1, 3' }))).toHaveLength(2);
  });

  test('margins and scale change how much fits on a page', async ({ page }) => {
    await page.setContent('<body style="margin:0"><div style="height:8in">tall</div>');
    const pages = async (options: PDFOptions) => pageSizes(await page.pdf(options)).length;
    expect(await pages({})).toBe(1);
    expect(await pages({ margin: { top: '2in', bottom: 192 } })).toBe(2);
    expect(await pages({ margin: { top: '2in', bottom: '2in' }, scale: 0.5 })).toBe(1);
    expect(await pages({ scale: 2 })).toBe(2);
  });

  test('path takes a copy', async ({ page }) => {
    await page.setContent(THREE_PAGES);
    const path = test.info().outputPath('printed', 'page.pdf');
    const pdf = await page.pdf({ path });
    expect((await readFile(path)).equals(pdf)).toBe(true);
  });

  test('a size without a number and an unknown format are refused', async ({ page }) => {
    await expect(page.pdf({ width: 'widein' })).rejects.toThrow(/widein/);
    await expect(page.pdf({ format: 'A99' })).rejects.toThrow(/unknown paper format/);
  });

  test('what only Chromium can do changes nothing elsewhere', async ({ page, browserName }) => {
    await page.setContent('<style>@page{size:4in 5in}</style><h1>acme</h1>');
    const chromiumOnly: PDFOptions = {
      preferCSSPageSize: true,
      displayHeaderFooter: true,
      headerTemplate: '<b>acme</b>',
      footerTemplate: '<b>acme</b>',
      outline: true,
      tagged: true,
    };
    const plain = pageSizes(await page.pdf());
    const asked = pageSizes(await page.pdf(chromiumOnly));
    if (browserName === 'chromium') {
      expect(plain).toEqual([[612, 792]]);
      expect(asked).toEqual([[288, 360]]);
    } else {
      expect(asked).toEqual(plain);
    }
  });
});

test('an engine that cannot print says so', async ({ page, browserName }) => {
  test.skip(browserName === 'chromium' || overBidi(), 'it prints');
  await expect(page.pdf()).rejects.toThrow(/PDF generation/);
});
