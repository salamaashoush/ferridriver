import { Link } from '@rspress/core/theme';
import { useState } from 'react';
import { BROWSER_TARGETS, type BrowserTarget } from '../data/landingData';

const INSTALL_ALL_CMD =
  'ferridriver install chromium firefox webkit lightpanda ladybird';

function BrowserIcon({ id }: { id: BrowserTarget['id'] }) {
  switch (id) {
    case 'chromium':
      return (
        <svg
          viewBox="0 0 24 24"
          fill="none"
          stroke="currentColor"
          strokeWidth="1.7"
          strokeLinecap="round"
          strokeLinejoin="round"
          aria-hidden="true"
        >
          <circle cx="12" cy="12" r="9.5" />
          <circle cx="12" cy="12" r="3.6" />
          <path d="M12 8.4h8.8" />
          <path d="M8.9 13.8 4.4 6.2" />
          <path d="M15.1 13.8 10.7 21.3" />
        </svg>
      );
    case 'firefox':
      return (
        <svg
          viewBox="0 0 24 24"
          fill="none"
          stroke="currentColor"
          strokeWidth="1.7"
          strokeLinecap="round"
          strokeLinejoin="round"
          aria-hidden="true"
        >
          <circle cx="12" cy="12" r="9.5" />
          <path d="M16.5 6.8c-1.8 1.2-2.2 3.1-1.3 4.8.7 1.3.1 3.1-1.4 3.7-2 .8-4.5-.2-5.1-2.4-.6-2.1.4-4.7 2.5-6" />
          <path d="M6.4 17.6c2.6 1.6 6.6 1.9 9.7-.4" />
        </svg>
      );
    case 'webkit':
      return (
        <svg
          viewBox="0 0 24 24"
          fill="none"
          stroke="currentColor"
          strokeWidth="1.7"
          strokeLinecap="round"
          strokeLinejoin="round"
          aria-hidden="true"
        >
          <circle cx="12" cy="12" r="9.5" />
          <polygon points="15.8 8.2 13.6 13.6 8.2 15.8 10.4 10.4 15.8 8.2" />
        </svg>
      );
    case 'safari':
      return (
        <svg
          viewBox="0 0 24 24"
          fill="none"
          stroke="currentColor"
          strokeWidth="1.7"
          strokeLinecap="round"
          strokeLinejoin="round"
          aria-hidden="true"
        >
          <circle cx="12" cy="12" r="9.5" />
          <path d="M12 2.5v2" />
          <path d="M12 19.5v2" />
          <path d="M2.5 12h2" />
          <path d="M19.5 12h2" />
          <path d="M16 8l-2.6 5.4L8 16l2.6-5.4L16 8z" />
        </svg>
      );
    case 'lightpanda':
      return (
        <svg
          viewBox="0 0 24 24"
          fill="none"
          stroke="currentColor"
          strokeWidth="1.7"
          strokeLinecap="round"
          strokeLinejoin="round"
          aria-hidden="true"
        >
          <polygon points="12 2.4 20.4 7.2 20.4 16.8 12 21.6 3.6 16.8 3.6 7.2 12 2.4" />
          <path d="M13.2 6.8 8.8 12.6h3.5l-1.5 4.6 4.4-5.8h-3.5l1.5-4.6z" />
        </svg>
      );
    case 'ladybird':
      return (
        <svg
          viewBox="0 0 24 24"
          fill="none"
          stroke="currentColor"
          strokeWidth="1.7"
          strokeLinecap="round"
          strokeLinejoin="round"
          aria-hidden="true"
        >
          <path d="M12 5.5c4.4 0 7.5 3.2 7.5 7.7 0 4.1-3.1 6.8-7.5 6.8s-7.5-2.7-7.5-6.8c0-4.5 3.1-7.7 7.5-7.7z" />
          <path d="M12 5.5V20" />
          <path d="M9 5.9 7.2 3.4" />
          <path d="M15 5.9 16.8 3.4" />
          <circle
            cx="8.8"
            cy="11.8"
            r="0.9"
            fill="currentColor"
            stroke="none"
          />
          <circle
            cx="15.2"
            cy="11.8"
            r="0.9"
            fill="currentColor"
            stroke="none"
          />
          <circle
            cx="9.2"
            cy="15.6"
            r="0.9"
            fill="currentColor"
            stroke="none"
          />
          <circle
            cx="14.8"
            cy="15.6"
            r="0.9"
            fill="currentColor"
            stroke="none"
          />
        </svg>
      );
    case 'android':
      return (
        <svg
          viewBox="0 0 24 24"
          fill="none"
          stroke="currentColor"
          strokeWidth="1.7"
          strokeLinecap="round"
          strokeLinejoin="round"
          aria-hidden="true"
        >
          <rect x="6" y="3.2" width="12" height="17.6" rx="2.4" />
          <path d="M9.5 6.4h5" />
          <path d="M10.2 17.6h3.6" />
          <path d="M9.5 11.8l1.6 1.6 3.4-3.4" />
        </svg>
      );
    case 'ios':
      return (
        <svg
          viewBox="0 0 24 24"
          fill="none"
          stroke="currentColor"
          strokeWidth="1.7"
          strokeLinecap="round"
          strokeLinejoin="round"
          aria-hidden="true"
        >
          <rect x="6.2" y="2.8" width="11.6" height="18.4" rx="2.8" />
          <rect
            x="10"
            y="5.2"
            width="4"
            height="1.2"
            rx="0.6"
            fill="currentColor"
            stroke="none"
          />
          <path d="M9.6 18.2h4.8" />
        </svg>
      );
  }
}

export function BrowserMatrixSection() {
  const [copied, setCopied] = useState(false);

  const handleCopy = () => {
    if (typeof navigator !== 'undefined' && navigator.clipboard) {
      void navigator.clipboard.writeText(INSTALL_ALL_CMD);
      setCopied(true);
      window.setTimeout(() => setCopied(false), 1800);
    }
  };

  return (
    <section className="fd-section fd-section-alt" id="browsers">
      <div className="fd-container">
        <div className="fd-section-header">
          <span className="fd-eyebrow">Every Engine &amp; Device</span>
          <h2 className="fd-section-title">Eight Targets. One Unified API.</h2>
          <p className="fd-section-desc">
            The exact same Rust, TypeScript, Gherkin BDD, and MCP automation
            runs across production desktop engines, next-generation experimental
            browsers, and real mobile targets — zero per-browser rewrites.
          </p>
        </div>

        <div className="fd-browser-grid">
          {BROWSER_TARGETS.map((target) => (
            <article
              key={target.id}
              className={`fd-browser-card${target.tone === 'default' ? ' is-featured' : ''}`}
            >
              <div className="fd-browser-top">
                <span className="fd-browser-icon">
                  <BrowserIcon id={target.id} />
                </span>
                <span className={`fd-browser-badge is-${target.tone}`}>
                  {target.badge}
                </span>
              </div>

              <div className="fd-browser-heading">
                <h3 className="fd-browser-name">{target.name}</h3>
                <span className="fd-browser-proto">{target.protocol}</span>
              </div>

              <p className="fd-browser-desc">{target.description}</p>
            </article>
          ))}
        </div>

        <div className="fd-browser-command-bar">
          <div className="fd-browser-cmd-wrap">
            <span className="fd-terminal-prompt" aria-hidden="true">
              $
            </span>
            <code className="fd-browser-cmd">{INSTALL_ALL_CMD}</code>
            <button
              type="button"
              className={`fd-copy-btn fd-copy-btn-dark${copied ? ' is-copied' : ''}`}
              onClick={handleCopy}
              aria-label="Copy browser install command"
            >
              {copied ? 'Copied' : 'Copy'}
            </button>
          </div>
          <Link href="/concepts/backends" className="fd-inline-link">
            Explore all backends &amp; setup
            <span aria-hidden="true">→</span>
          </Link>
        </div>
      </div>
    </section>
  );
}
