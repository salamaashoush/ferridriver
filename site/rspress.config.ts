import * as path from 'node:path';
import { defineConfig, type RspressPlugin } from '@rspress/core';
import { pluginLlms } from '@rspress/plugin-llms';
import { RemarkCodeBlockToGlobalComponentPluginFactory } from 'rspress-plugin-devkit';

function ferridriverMermaidPlugin(): RspressPlugin {
  const remarkMermaid = new RemarkCodeBlockToGlobalComponentPluginFactory({
    components: [
      {
        lang: 'mermaid',
        componentPath: path.join(
          __dirname,
          'theme/components/FerridriverMermaid.tsx',
        ),
        childrenProvider: () => [],
        propsProvider: (code: string) => ({ code }),
      },
    ],
  });
  return {
    name: 'ferridriver-mermaid',
    markdown: {
      remarkPlugins: [remarkMermaid.remarkPlugin],
      globalComponents: remarkMermaid.mdxComponents,
    },
    builderConfig: remarkMermaid.builderConfig,
  };
}

const SITE_URL = 'https://salamaashoush.github.io/ferridriver';
const OG_IMAGE = `${SITE_URL}/og.png`;
const SITE_DESCRIPTION =
  'Rust-native browser automation with a Playwright-compatible API across Chromium (chrome-headless-shell), Firefox, WebKit, Safari, and mobile — native Rust & TypeScript test runner, BDD (playwright-bdd & Gherkin), and a 13-tool MCP server in one binary.';

export default defineConfig({
  root: path.join(__dirname, 'docs'),
  base: '/ferridriver/',
  title: 'ferridriver',
  description: SITE_DESCRIPTION,
  lang: 'en',
  icon: '/favicon.ico',
  logo: {
    light: '/logo-light.svg',
    dark: '/logo-dark.svg',
  },
  logoText: '',
  plugins: [
    ferridriverMermaidPlugin(),
    pluginLlms({
      exclude: ({ page }) => page.routePath === '/',
      mdFiles: { mdxToMd: true },
      llmsTxt: {
        name: 'llms.txt',
        onTitleGenerate: () =>
          '# ferridriver\n\n> Rust-native browser automation with a Playwright-compatible API. Native Rust & TypeScript test runner, Gherkin/playwright-bdd runner, and a 13-tool MCP server in a single binary.\n',
      },
      llmsFullTxt: { name: 'llms-full.txt' },
    }),
  ],
  globalStyles: path.join(__dirname, 'docs', 'styles', 'index.css'),
  head: [
    ['link', { rel: 'preconnect', href: 'https://fonts.googleapis.com' }],
    [
      'link',
      {
        rel: 'preconnect',
        href: 'https://fonts.gstatic.com',
        crossorigin: 'anonymous',
      },
    ],
    [
      'link',
      {
        rel: 'stylesheet',
        href: 'https://fonts.googleapis.com/css2?family=Inter:wght@400;500;600;700&family=JetBrains+Mono:wght@400;500;600;700&family=Space+Grotesk:wght@600;700&display=swap',
      },
    ],
    ['meta', { name: 'theme-color', content: '#c97b4a' }],
    ['meta', { name: 'twitter:card', content: 'summary_large_image' }],
    ['meta', { name: 'twitter:image', content: OG_IMAGE }],
    [
      'meta',
      {
        name: 'twitter:title',
        content: 'ferridriver — Browser automation, forged in Rust',
      },
    ],
    ['meta', { name: 'twitter:description', content: SITE_DESCRIPTION }],
    ['meta', { property: 'og:type', content: 'website' }],
    ['meta', { property: 'og:site_name', content: 'ferridriver' }],
    [
      'meta',
      {
        property: 'og:title',
        content: 'ferridriver — Browser automation, forged in Rust',
      },
    ],
    ['meta', { property: 'og:description', content: SITE_DESCRIPTION }],
    ['meta', { property: 'og:image', content: OG_IMAGE }],
    ['meta', { property: 'og:image:width', content: '1200' }],
    ['meta', { property: 'og:image:height', content: '630' }],
    ['meta', { property: 'og:url', content: SITE_URL }],
    ['link', { rel: 'apple-touch-icon', href: '/ferridriver/icon-256.png' }],
    [
      'link',
      { rel: 'mask-icon', href: '/ferridriver/icon.svg', color: '#dea584' },
    ],
  ],
  themeConfig: {
    enableContentAnimation: true,
    enableScrollToTop: true,
    hideNavbar: 'auto',
    llmsUI: {
      placement: 'title',
      viewOptions: ['markdownLink', 'chatgpt', 'claude'],
    },
    footer: {
      message:
        'Released under MIT OR Apache-2.0. © 2025–2026 ferridriver contributors.',
    },
    socialLinks: [
      {
        icon: 'github',
        mode: 'link',
        content: 'https://github.com/salamaashoush/ferridriver',
      },
      {
        icon: 'npm',
        mode: 'link',
        content: 'https://www.npmjs.com/package/@ferridriver/node',
      },
    ],
    editLink: {
      docRepoBaseUrl:
        'https://github.com/salamaashoush/ferridriver/edit/main/site/docs',
    },
    lastUpdated: true,
  },
  builderConfig: {
    html: {
      tags: [
        {
          tag: 'meta',
          attrs: { name: 'author', content: 'Salama Ashoush' },
        },
      ],
    },
  },
});
