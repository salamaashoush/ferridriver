import { $, $$, browser, expect } from 'ferridriver-wdio';

export { $, $$, browser, expect };
export const driver = browser;
export default { $, $$, browser, driver: browser, expect };
