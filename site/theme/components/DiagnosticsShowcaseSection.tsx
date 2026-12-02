import { Link } from '@rspress/core/theme';
import { useState } from 'react';
import {
  DEVTOOLS_STRIP_ITEMS,
  DIAGNOSTIC_TABS,
  type DiagnosticTab,
} from '../data/landingData';
import { CodeView } from './CodeView';

const LIGHTHOUSE_AUDITS: Array<{ id: string; category: string }> = [
  { id: 'doctype', category: 'Best Practices' },
  { id: 'meta-description', category: 'SEO' },
  { id: 'canonical', category: 'SEO' },
  { id: 'crawlable-anchors', category: 'SEO' },
  { id: 'link-text', category: 'SEO' },
  { id: 'image-aspect-ratio', category: 'Best Practices' },
  { id: 'image-size-responsive', category: 'Best Practices' },
  { id: 'paste-preventing-inputs', category: 'Best Practices' },
  { id: 'http-status-code', category: 'SEO' },
  { id: 'is-crawlable', category: 'SEO' },
];

const LANTERN_SAVINGS = [
  { name: 'RenderBlocking', delta: '-310 ms', pct: 86, tone: 'warn' as const },
  { name: 'LCPDiscovery', delta: '-180 ms', pct: 52, tone: 'warn' as const },
  { name: 'ImageDelivery', delta: '-95 ms', pct: 28, tone: 'warn' as const },
  { name: 'ForcedReflow', delta: '0 ms', pct: 4, tone: 'pass' as const },
];

const HEAP_DELTAS = [
  {
    ctor: 'DetachedHTMLDivElement',
    count: '+14',
    size: '+112 KB',
    hot: true,
  },
  {
    ctor: 'ListenerClosure',
    count: '+28',
    size: '+64 KB',
    hot: true,
  },
  {
    ctor: 'EventRecord',
    count: '+14',
    size: '+18 KB',
    hot: false,
  },
];

const DOMINATOR_CHAIN = ['Window', 'EventBus', 'listeners[14]', 'DetachedDOM'];

function TelemetryPreview({ id }: { id: DiagnosticTab['id'] }) {
  if (id === 'perf') {
    return (
      <div className="fd-telemetry-panel">
        <div className="fd-telemetry-bar">
          <span className="fd-telemetry-title">Performance Trace Report</span>
          <span className="fd-telemetry-pill">
            19 Insights · Lantern Simulator · MOBILE_SLOW_4G
          </span>
        </div>

        <div className="fd-telemetry-body">
          <div className="fd-cwv-grid">
            <div className="fd-cwv-card">
              <span className="fd-cwv-label">LCP</span>
              <span className="fd-cwv-value">1.18s</span>
              <span className="fd-cwv-status is-good">Good</span>
            </div>
            <div className="fd-cwv-card">
              <span className="fd-cwv-label">CLS</span>
              <span className="fd-cwv-value">0.01</span>
              <span className="fd-cwv-status is-good">Good</span>
            </div>
            <div className="fd-cwv-card">
              <span className="fd-cwv-label">INP</span>
              <span className="fd-cwv-value">42ms</span>
              <span className="fd-cwv-status is-good">Good</span>
            </div>
          </div>

          <div className="fd-telemetry-subhead">
            <span>Lantern Counterfactual Savings</span>
            <span>Estimated LCP Impact</span>
          </div>

          <div className="fd-savings-list">
            {LANTERN_SAVINGS.map((row) => (
              <div key={row.name} className="fd-savings-row">
                <span className="fd-savings-name">{row.name}</span>
                <div className="fd-savings-rail">
                  <div
                    className={`fd-savings-fill is-${row.tone}`}
                    style={{ width: `${row.pct}%` }}
                  />
                </div>
                <span className={`fd-savings-val is-${row.tone}`}>
                  {row.delta}
                </span>
              </div>
            ))}
          </div>
        </div>

        <div className="fd-telemetry-footer">
          <span>ferridriver-perf</span>
          <span>Reproducible offline from saved trace JSON</span>
        </div>
      </div>
    );
  }

  if (id === 'quality') {
    return (
      <div className="fd-telemetry-panel">
        <div className="fd-telemetry-bar">
          <span className="fd-telemetry-title">Lighthouse Quality Audits</span>
          <span className="fd-telemetry-pill is-pass">
            10 / 10 Passed · SEO &amp; Best-Practices
          </span>
        </div>

        <div className="fd-telemetry-body">
          <div className="fd-audit-grid">
            {LIGHTHOUSE_AUDITS.map((audit) => (
              <div key={audit.id} className="fd-audit-row">
                <span className="fd-audit-check" aria-hidden="true">
                  ✓
                </span>
                <span className="fd-audit-id">{audit.id}</span>
                <span className="fd-audit-cat">{audit.category}</span>
              </div>
            ))}
          </div>
        </div>

        <div className="fd-telemetry-footer">
          <span>ferridriver-audits</span>
          <span>Live DOM + main document + /robots.txt</span>
        </div>
      </div>
    );
  }

  if (id === 'a11y') {
    return (
      <div className="fd-telemetry-panel">
        <div className="fd-telemetry-bar">
          <span className="fd-telemetry-title">Accessibility Audit</span>
          <span className="fd-telemetry-pill">
            axe-core 4.12.1 · 28 LIGHTHOUSE_ENABLED_RULES
          </span>
        </div>

        <div className="fd-telemetry-body">
          <div className="fd-a11y-grid">
            <div className="fd-a11y-chip is-zero">
              <span className="fd-a11y-count">0</span>
              <span className="fd-a11y-label">critical</span>
            </div>
            <div className="fd-a11y-chip is-zero">
              <span className="fd-a11y-count">0</span>
              <span className="fd-a11y-label">serious</span>
            </div>
            <div className="fd-a11y-chip is-warn">
              <span className="fd-a11y-count">1</span>
              <span className="fd-a11y-label">moderate</span>
            </div>
            <div className="fd-a11y-chip is-zero">
              <span className="fd-a11y-count">0</span>
              <span className="fd-a11y-label">minor</span>
            </div>
          </div>

          <div className="fd-a11y-finding">
            <div className="fd-a11y-finding-top">
              <span className="fd-a11y-rule">landmark-one-main</span>
              <span className="fd-a11y-impact">moderate</span>
            </div>
            <p className="fd-a11y-detail">
              67 Lighthouse accessibility checks executed in-page with WCAG 2.0
              A / AA tags and CSS include/exclude scoping.
            </p>
          </div>

          <div className="fd-backend-strip">
            <span className="fd-backend-strip-label">Cross-Backend</span>
            <div className="fd-backend-pills">
              <span>Chromium</span>
              <span>Firefox</span>
              <span>WebKit</span>
              <span>Safari</span>
            </div>
          </div>
        </div>

        <div className="fd-telemetry-footer">
          <span>67 Lighthouse Rules</span>
          <span>0 external npm packages required</span>
        </div>
      </div>
    );
  }

  return (
    <div className="fd-telemetry-panel">
      <div className="fd-telemetry-bar">
        <span className="fd-telemetry-title">V8 Heap Diff &amp; Retainers</span>
        <span className="fd-telemetry-pill">Forced GC · diffSince(before)</span>
      </div>

      <div className="fd-telemetry-body">
        <div className="fd-heap-table">
          <div className="fd-heap-row fd-heap-head">
            <span>Constructor</span>
            <span>Delta</span>
            <span>Retained</span>
          </div>
          {HEAP_DELTAS.map((entry) => (
            <div key={entry.ctor} className="fd-heap-row">
              <span className="fd-heap-ctor">{entry.ctor}</span>
              <span className={`fd-heap-num${entry.hot ? ' is-hot' : ''}`}>
                {entry.count}
              </span>
              <span className={`fd-heap-num${entry.hot ? ' is-hot' : ''}`}>
                {entry.size}
              </span>
            </div>
          ))}
        </div>

        <div className="fd-dominator-box">
          <div className="fd-dominator-label">Dominator / Retaining Chain</div>
          <div className="fd-dominator-chain">
            {DOMINATOR_CHAIN.map((node, idx) => (
              <span key={node} className="fd-dominator-step">
                <span
                  className={`fd-dominator-node${idx === DOMINATOR_CHAIN.length - 1 ? ' is-leak' : ''}`}
                >
                  {node}
                </span>
                {idx < DOMINATOR_CHAIN.length - 1 && (
                  <span className="fd-dominator-arrow" aria-hidden="true">
                    →
                  </span>
                )}
              </span>
            ))}
          </div>
        </div>
      </div>

      <div className="fd-telemetry-footer">
        <span>ferridriver-heap</span>
        <span>retainingPaths() · dominators() · .heapsnapshot export</span>
      </div>
    </div>
  );
}

export function DiagnosticsShowcaseSection() {
  const [activeId, setActiveId] = useState<DiagnosticTab['id']>(
    DIAGNOSTIC_TABS[0].id,
  );
  const [copied, setCopied] = useState(false);

  const activeTab =
    DIAGNOSTIC_TABS.find((t) => t.id === activeId) ?? DIAGNOSTIC_TABS[0];

  const handleCopy = () => {
    if (typeof navigator !== 'undefined' && navigator.clipboard) {
      void navigator.clipboard.writeText(activeTab.code);
      setCopied(true);
      window.setTimeout(() => setCopied(false), 1800);
    }
  };

  return (
    <section className="fd-section" id="diagnostics">
      <div className="fd-container">
        <div className="fd-section-header">
          <span className="fd-eyebrow">Built-In Diagnostics</span>
          <h2 className="fd-section-title">
            Lighthouse, DevTools, axe-core &amp; Heap Diffs — Native in Rust
          </h2>
          <p className="fd-section-desc">
            Zero external Lighthouse, Puppeteer, or Node tooling required. Catch
            Core Web Vitals regressions, SEO breaks, WCAG violations, and
            detached DOM memory leaks directly inside your tests or MCP turns.
          </p>
        </div>

        <div
          className="fd-diag-tabs"
          role="tablist"
          aria-label="Built-in diagnostics capabilities"
        >
          {DIAGNOSTIC_TABS.map((tab) => {
            const isActive = tab.id === activeTab.id;
            return (
              <button
                key={tab.id}
                type="button"
                role="tab"
                aria-selected={isActive}
                className={`fd-diag-tab${isActive ? ' is-active' : ''}`}
                onClick={() => {
                  setActiveId(tab.id);
                  setCopied(false);
                }}
              >
                <span className="fd-diag-tab-label">{tab.label}</span>
                <span className="fd-diag-tab-badge">{tab.badge}</span>
              </button>
            );
          })}
        </div>

        <div className="fd-diag-split" role="tabpanel">
          {/* Left: Source-Verified Code Snippet */}
          <div className="fd-terminal fd-terminal-compact">
            <div className="fd-terminal-bar">
              <div className="fd-terminal-dots" aria-hidden="true">
                <span />
                <span />
                <span />
              </div>
              <span className="fd-terminal-file">{activeTab.filename}</span>
              <button
                type="button"
                className={`fd-copy-btn fd-copy-btn-dark${copied ? ' is-copied' : ''}`}
                onClick={handleCopy}
                aria-label="Copy diagnostics snippet"
              >
                {copied ? 'Copied' : 'Copy'}
              </button>
            </div>
            <div className="fd-terminal-subbar">
              <span className="fd-terminal-file">{activeTab.badge}</span>
              <span className="fd-terminal-lang">{activeTab.language}</span>
            </div>
            <div className="fd-terminal-body fd-terminal-body-diag">
              <CodeView code={activeTab.code} language={activeTab.language} />
            </div>
          </div>

          {/* Right: Bespoke Telemetry Preview */}
          <TelemetryPreview id={activeTab.id} />
        </div>

        {/* Bottom 3-Column DevTools Strip */}
        <div className="fd-devtools-strip">
          {DEVTOOLS_STRIP_ITEMS.map((item) => (
            <div key={item.title} className="fd-devtools-card">
              <span className="fd-devtools-eyebrow">{item.eyebrow}</span>
              <h3 className="fd-devtools-title">{item.title}</h3>
              <p className="fd-devtools-desc">{item.description}</p>
            </div>
          ))}
        </div>

        <div className="fd-diag-links">
          <Link
            href="/recipes/audits-and-performance"
            className="fd-inline-link"
          >
            Read the Audits &amp; Performance guide
            <span aria-hidden="true">→</span>
          </Link>
          <Link href="/recipes/clock-totp-webauthn" className="fd-inline-link">
            Clock Mocking, TOTP 2FA &amp; Passkeys
            <span aria-hidden="true">→</span>
          </Link>
        </div>
      </div>
    </section>
  );
}
