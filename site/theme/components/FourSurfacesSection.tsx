import { Link } from '@rspress/core/theme';
import { useState } from 'react';
import { SURFACE_ITEMS } from '../data/landingData';
import { CodeView } from './CodeView';

export function FourSurfacesSection() {
  const [activeId, setActiveId] = useState(SURFACE_ITEMS[0].id);
  const activeSurface =
    SURFACE_ITEMS.find((item) => item.id === activeId) ?? SURFACE_ITEMS[0];

  return (
    <section className="fd-section" id="surfaces">
      <div className="fd-container">
        <div className="fd-section-header">
          <span className="fd-eyebrow">One Engine · Every Workflow</span>
          <h2 className="fd-section-title">
            Write tests in Rust, TypeScript, or Gherkin. Automate with AI.
          </h2>
          <p className="fd-section-desc">
            Every workflow runs natively on the same Rust core — giving your
            entire team identical auto-waiting, strict locators, network
            interception, and instant ZIP traces from one binary.
          </p>
        </div>

        <div
          className="fd-surface-selectors"
          role="tablist"
          aria-label="Ferridriver workflow surfaces"
        >
          {SURFACE_ITEMS.map((item) => {
            const isActive = item.id === activeSurface.id;
            return (
              <button
                key={item.id}
                type="button"
                role="tab"
                aria-selected={isActive}
                className={`fd-surface-card${isActive ? ' is-active' : ''}`}
                onClick={() => setActiveId(item.id)}
              >
                <span className="fd-surface-eyebrow">{item.eyebrow}</span>
                <span className="fd-surface-title">{item.title}</span>
                <span className="fd-surface-tagline">{item.tagline}</span>
              </button>
            );
          })}
        </div>

        <div className="fd-surface-drawer" role="tabpanel">
          <div className="fd-surface-info">
            <div className="fd-surface-drawer-head">
              <span className="fd-eyebrow">{activeSurface.eyebrow}</span>
              <h3 className="fd-surface-drawer-title">{activeSurface.title}</h3>
              <p className="fd-surface-drawer-desc">
                {activeSurface.description}
              </p>
            </div>

            <ul className="fd-check-list">
              {activeSurface.highlights.map((point) => (
                <li key={point}>
                  <span className="fd-check-mark" aria-hidden="true">
                    ✓
                  </span>
                  <span>{point}</span>
                </li>
              ))}
            </ul>

            <div className="fd-surface-cli">
              <span className="fd-terminal-prompt">$</span>
              <code>{activeSurface.cliCommand}</code>
            </div>

            <div className="fd-surface-links">
              {activeSurface.links.map((link) => (
                <Link
                  key={link.href}
                  href={link.href}
                  className="fd-inline-link"
                >
                  {link.label}
                  <span aria-hidden="true">→</span>
                </Link>
              ))}
            </div>
          </div>

          <div className="fd-surface-code">
            <div className="fd-code-chrome">
              <span className="fd-terminal-file">{activeSurface.filename}</span>
              <span className="fd-terminal-lang">{activeSurface.language}</span>
            </div>
            <div className="fd-code-scroll">
              <CodeView
                code={activeSurface.code}
                language={activeSurface.language}
              />
            </div>
          </div>
        </div>
      </div>
    </section>
  );
}
