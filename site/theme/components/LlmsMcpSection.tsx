import { withBase } from '@rspress/core/runtime';
import { Link } from '@rspress/core/theme';
import { useState } from 'react';
import { MCP_POWERHOUSE_ITEMS, MCP_SETUP_TABS } from '../data/landingData';
import { CodeView } from './CodeView';

export function LlmsMcpSection() {
  const [activeTabId, setActiveTabId] = useState(MCP_SETUP_TABS[0].id);
  const [copiedId, setCopiedId] = useState<string | null>(null);
  const [setupCopied, setSetupCopied] = useState(false);

  const activeTab =
    MCP_SETUP_TABS.find((t) => t.id === activeTabId) ?? MCP_SETUP_TABS[0];

  const llmsTxtPath = withBase('/llms.txt');
  const llmsFullTxtPath = withBase('/llms-full.txt');

  const copyResourceUrl = (id: string, relativePath: string) => {
    if (typeof navigator !== 'undefined' && navigator.clipboard) {
      const origin =
        typeof window !== 'undefined' && window.location?.origin
          ? window.location.origin
          : 'https://salamaashoush.github.io';
      void navigator.clipboard.writeText(`${origin}${relativePath}`);
      setCopiedId(id);
      window.setTimeout(() => setCopiedId(null), 1800);
    }
  };

  const handleCopySetup = () => {
    if (typeof navigator !== 'undefined' && navigator.clipboard) {
      void navigator.clipboard.writeText(activeTab.code);
      setSetupCopied(true);
      window.setTimeout(() => setSetupCopied(false), 1800);
    }
  };

  return (
    <section className="fd-section" id="agents-and-llms">
      <div className="fd-container">
        <div className="fd-section-header">
          <span className="fd-eyebrow">AI-Native Automation &amp; Docs</span>
          <h2 className="fd-section-title">
            Supercharge coding agents with live browsers &amp; clean context.
          </h2>
          <p className="fd-section-desc">
            Give Claude, Cursor, Windsurf, or Antigravity direct browser control
            in 13 laser-focused MCP tools — with hot-reloadable TypeScript
            extensions, fd 3/4 sidecars, WebMCP, automatic secret redaction, and
            instant docs via <code>llms.txt</code>.
          </p>
        </div>

        {/* 3×2 MCP Powerhouse Feature Grid */}
        <div className="fd-mcp-power-grid">
          {MCP_POWERHOUSE_ITEMS.map((item) => (
            <div key={item.title} className="fd-mcp-power-card">
              <span className="fd-mcp-power-eyebrow">{item.eyebrow}</span>
              <h3 className="fd-mcp-power-title">{item.title}</h3>
              <p className="fd-mcp-power-desc">{item.description}</p>
            </div>
          ))}
        </div>

        <div className="fd-llm-split">
          {/* Left: LLM-Friendly Doc Surfaces */}
          <div className="fd-llm-cards">
            <div className="fd-llm-card">
              <div className="fd-llm-card-top">
                <div>
                  <div className="fd-llm-badge">INDEX</div>
                  <h3 className="fd-llm-card-title">/llms.txt</h3>
                </div>
                <div className="fd-llm-card-actions">
                  <button
                    type="button"
                    className={`fd-copy-btn${copiedId === 'llms' ? ' is-copied' : ''}`}
                    onClick={() => copyResourceUrl('llms', llmsTxtPath)}
                  >
                    {copiedId === 'llms' ? 'Copied URL' : 'Copy URL'}
                  </button>
                  <a
                    href={llmsTxtPath}
                    target="_blank"
                    rel="noreferrer"
                    className="fd-open-link"
                  >
                    Open ↗
                  </a>
                </div>
              </div>
              <p className="fd-llm-card-desc">
                Concise site map with summaries and direct Markdown URLs for
                every guide, API reference, and recipe.
              </p>
            </div>

            <div className="fd-llm-card">
              <div className="fd-llm-card-top">
                <div>
                  <div className="fd-llm-badge">FULL CORPUS</div>
                  <h3 className="fd-llm-card-title">/llms-full.txt</h3>
                </div>
                <div className="fd-llm-card-actions">
                  <button
                    type="button"
                    className={`fd-copy-btn${copiedId === 'llms-full' ? ' is-copied' : ''}`}
                    onClick={() =>
                      copyResourceUrl('llms-full', llmsFullTxtPath)
                    }
                  >
                    {copiedId === 'llms-full' ? 'Copied URL' : 'Copy URL'}
                  </button>
                  <a
                    href={llmsFullTxtPath}
                    target="_blank"
                    rel="noreferrer"
                    className="fd-open-link"
                  >
                    Open ↗
                  </a>
                </div>
              </div>
              <p className="fd-llm-card-desc">
                Complete Ferridriver documentation compiled into one clean
                Markdown file for deep retrieval or long-context prompts.
              </p>
            </div>

            <div className="fd-llm-card">
              <div className="fd-llm-card-top">
                <div>
                  <div className="fd-llm-badge">EVERY DOC PAGE</div>
                  <h3 className="fd-llm-card-title">Per-Page Markdown</h3>
                </div>
                <Link href="/guide/quickstart" className="fd-open-link">
                  Try it →
                </Link>
              </div>
              <p className="fd-llm-card-desc">
                Every documentation page includes one-click{' '}
                <strong>Copy Markdown</strong> and{' '}
                <strong>Open in ChatGPT &amp; Claude</strong> controls right
                beside the page title.
              </p>
            </div>
          </div>

          {/* Right: Forged MCP Setup Terminal */}
          <div className="fd-mcp-panel">
            <div className="fd-terminal fd-terminal-compact">
              <div className="fd-terminal-bar">
                <div
                  className="fd-terminal-tabs"
                  role="tablist"
                  aria-label="MCP client setup"
                >
                  {MCP_SETUP_TABS.map((tab) => {
                    const isActive = tab.id === activeTab.id;
                    return (
                      <button
                        key={tab.id}
                        type="button"
                        role="tab"
                        aria-selected={isActive}
                        className={`fd-terminal-tab${isActive ? ' is-active' : ''}`}
                        onClick={() => {
                          setActiveTabId(tab.id);
                          setSetupCopied(false);
                        }}
                      >
                        {tab.label}
                      </button>
                    );
                  })}
                </div>
                <button
                  type="button"
                  className={`fd-copy-btn fd-copy-btn-dark${setupCopied ? ' is-copied' : ''}`}
                  onClick={handleCopySetup}
                >
                  {setupCopied ? 'Copied' : 'Copy'}
                </button>
              </div>

              <div className="fd-terminal-subbar">
                <span className="fd-terminal-file">{activeTab.filename}</span>
                <span className="fd-terminal-lang">{activeTab.language}</span>
              </div>

              <div className="fd-terminal-body fd-terminal-body-mcp">
                <CodeView
                  code={activeTab.code}
                  language={activeTab.language}
                  showLineNumbers={false}
                />
              </div>

              <div className="fd-mcp-footer">
                <span>
                  13 tools · <code>run_script</code> · WebMCP · hot-reloadable
                  extensions
                </span>
                <Link href="/mcp/setup" className="fd-mcp-link">
                  Full MCP setup guide →
                </Link>
              </div>
            </div>
          </div>
        </div>
      </div>
    </section>
  );
}
