import { Link } from '@rspress/core/theme';
import { useState } from 'react';
import { HERO_CODE_TABS, INSTALL_METHODS } from '../data/landingData';
import { CodeView } from './CodeView';

export function HeroSection() {
  const [installId, setInstallId] = useState(INSTALL_METHODS[0].id);
  const [installCopied, setInstallCopied] = useState(false);

  const [codeTabId, setCodeTabId] = useState(HERO_CODE_TABS[0].id);
  const [codeCopied, setCodeCopied] = useState(false);

  const activeInstall =
    INSTALL_METHODS.find((m) => m.id === installId) ?? INSTALL_METHODS[0];
  const activeTab =
    HERO_CODE_TABS.find((t) => t.id === codeTabId) ?? HERO_CODE_TABS[0];

  const handleCopyInstall = () => {
    if (typeof navigator !== 'undefined' && navigator.clipboard) {
      void navigator.clipboard.writeText(activeInstall.command);
      setInstallCopied(true);
      window.setTimeout(() => setInstallCopied(false), 1800);
    }
  };

  const handleCopyCode = () => {
    if (typeof navigator !== 'undefined' && navigator.clipboard) {
      void navigator.clipboard.writeText(activeTab.code);
      setCodeCopied(true);
      window.setTimeout(() => setCodeCopied(false), 1800);
    }
  };

  return (
    <section className="fd-hero" aria-label="Introduction">
      <div className="fd-hero-backdrop" aria-hidden="true">
        <div className="fd-hero-glow" />
        <div className="fd-hero-grid" />
      </div>

      <div className="fd-container fd-hero-inner">
        {/* Left Column — Editorial Pitch & Install Bar */}
        <div className="fd-hero-copy">
          <Link href="/changelog" className="fd-status-pill">
            <span className="fd-status-dot" aria-hidden="true" />
            <span className="fd-status-version">v0.8.1</span>
            <span className="fd-status-sep" aria-hidden="true">
              ·
            </span>
            <span>
              8 Browser &amp; Mobile Targets · Built-In Audits &amp; MCP
            </span>
            <span className="fd-status-arrow" aria-hidden="true">
              →
            </span>
          </Link>

          <h1 className="fd-hero-title">
            Browser automation,
            <br />
            <span className="fd-hero-title-accent">forged in Rust.</span>
          </h1>

          <p className="fd-hero-lead">
            The Playwright-compatible engine built for raw speed and zero bloat.
            Drive Chromium, Firefox, WebKit, Safari, Lightpanda, Ladybird,
            Android, and iOS — with native Rust &amp; TypeScript runners, Rust +
            hybrid BDD, built-in Lighthouse &amp; DevTools diagnostics, and a
            13-tool MCP server in one binary.
          </p>

          <div className="fd-hero-actions">
            <Link href="/guide/quickstart" className="fd-btn fd-btn-primary">
              Start in 30 seconds
              <span aria-hidden="true">→</span>
            </Link>
            <Link href="/comparison/" className="fd-btn fd-btn-secondary">
              See why teams switch
            </Link>
            <a
              href="https://github.com/salamaashoush/ferridriver"
              target="_blank"
              rel="noreferrer"
              className="fd-btn fd-btn-ghost"
            >
              GitHub
              <span aria-hidden="true">↗</span>
            </a>
          </div>

          {/* Interactive Tabbed Install Bar */}
          <div className="fd-install-box">
            <div className="fd-install-header">
              <div
                className="fd-install-tabs"
                role="tablist"
                aria-label="Install method"
              >
                {INSTALL_METHODS.map((method) => {
                  const isActive = method.id === activeInstall.id;
                  return (
                    <button
                      key={method.id}
                      type="button"
                      role="tab"
                      aria-selected={isActive}
                      className={`fd-install-tab${isActive ? ' is-active' : ''}`}
                      onClick={() => {
                        setInstallId(method.id);
                        setInstallCopied(false);
                      }}
                    >
                      {method.label}
                    </button>
                  );
                })}
              </div>
              <button
                type="button"
                className={`fd-copy-btn${installCopied ? ' is-copied' : ''}`}
                onClick={handleCopyInstall}
                aria-label="Copy install command"
              >
                {installCopied ? 'Copied' : 'Copy'}
              </button>
            </div>
            <div className="fd-install-cmd-row">
              <span className="fd-install-prompt" aria-hidden="true">
                $
              </span>
              <code className="fd-install-cmd">{activeInstall.command}</code>
            </div>
            <div className="fd-install-note">{activeInstall.note}</div>
          </div>
        </div>

        {/* Right Column — Forged Interactive Terminal Showcase */}
        <div className="fd-hero-terminal-wrap">
          <div className="fd-terminal">
            <div className="fd-terminal-bar">
              <div className="fd-terminal-dots" aria-hidden="true">
                <span />
                <span />
                <span />
              </div>

              <div
                className="fd-terminal-tabs"
                role="tablist"
                aria-label="Code examples"
              >
                {HERO_CODE_TABS.map((tab) => {
                  const isActive = tab.id === activeTab.id;
                  return (
                    <button
                      key={tab.id}
                      type="button"
                      role="tab"
                      aria-selected={isActive}
                      className={`fd-terminal-tab${isActive ? ' is-active' : ''}`}
                      onClick={() => {
                        setCodeTabId(tab.id);
                        setCodeCopied(false);
                      }}
                    >
                      {tab.label}
                    </button>
                  );
                })}
              </div>

              <button
                type="button"
                className={`fd-copy-btn fd-copy-btn-dark${codeCopied ? ' is-copied' : ''}`}
                onClick={handleCopyCode}
                aria-label="Copy code snippet"
              >
                {codeCopied ? 'Copied' : 'Copy'}
              </button>
            </div>

            <div className="fd-terminal-subbar">
              <span className="fd-terminal-file">{activeTab.filename}</span>
              <span className="fd-terminal-lang">{activeTab.language}</span>
            </div>

            <div className="fd-terminal-body">
              <CodeView code={activeTab.code} language={activeTab.language} />
            </div>

            <div className="fd-terminal-footer">
              <div className="fd-terminal-runline">
                <span className="fd-terminal-prompt">$</span>
                <span>{activeTab.terminalCmd}</span>
              </div>
              {activeTab.terminalLines.map((line) => (
                <div
                  key={line.text}
                  className={`fd-terminal-out fd-terminal-out-${line.tone ?? 'muted'}`}
                >
                  {line.text}
                </div>
              ))}
            </div>
          </div>
        </div>
      </div>
    </section>
  );
}
