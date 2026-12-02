import { withBase } from '@rspress/core/runtime';
import { Link } from '@rspress/core/theme';

export function FinalCtaFooter() {
  const iconSrc = withBase('/icon.svg');
  const llmsUrl = withBase('/llms.txt');

  return (
    <div className="fd-closing">
      <section className="fd-cta-section" aria-label="Get started">
        <div className="fd-container">
          <div className="fd-cta-box">
            <div className="fd-cta-copy">
              <span className="fd-eyebrow">Ship faster today</span>
              <h2 className="fd-cta-title">
                One binary. Every browser. Blazing fast suites.
              </h2>
              <p className="fd-cta-desc">
                Install <code>ferridriver</code> in seconds and run your first
                Rust, TypeScript, BDD, or AI browser workflow with zero runtime
                bloat.
              </p>
            </div>
            <div className="fd-cta-actions">
              <Link href="/guide/quickstart" className="fd-btn fd-btn-primary">
                Start in 30 seconds
                <span aria-hidden="true">→</span>
              </Link>
              <Link href="/cli/ferridriver" className="fd-btn fd-btn-secondary">
                Explore the CLI
              </Link>
            </div>
          </div>
        </div>
      </section>

      <footer className="fd-footer">
        <div className="fd-container fd-footer-inner">
          <div className="fd-footer-brand">
            <div className="fd-footer-logo-row">
              <img
                src={iconSrc}
                alt="ferridriver"
                width={26}
                height={26}
                className="fd-footer-icon"
              />
              <span className="fd-footer-name">ferridriver</span>
            </div>
            <p className="fd-footer-copy">
              Released under MIT OR Apache-2.0. © 2025–2026 ferridriver
              contributors.
            </p>
          </div>

          <nav className="fd-footer-links" aria-label="Footer navigation">
            <Link href="/guide/introduction" className="fd-footer-link">
              Docs
            </Link>
            <Link href="/comparison/" className="fd-footer-link">
              Comparison
            </Link>
            <a
              href={llmsUrl}
              target="_blank"
              rel="noreferrer"
              className="fd-footer-link"
            >
              llms.txt
            </a>
            <a
              href="https://crates.io/crates/ferridriver"
              target="_blank"
              rel="noreferrer"
              className="fd-footer-link"
            >
              crates.io
            </a>
            <a
              href="https://docs.rs/ferridriver"
              target="_blank"
              rel="noreferrer"
              className="fd-footer-link"
            >
              docs.rs
            </a>
            <a
              href="https://www.npmjs.com/package/@ferridriver/node"
              target="_blank"
              rel="noreferrer"
              className="fd-footer-link"
            >
              npm
            </a>
            <a
              href="https://github.com/salamaashoush/ferridriver"
              target="_blank"
              rel="noreferrer"
              className="fd-footer-link"
            >
              GitHub
            </a>
          </nav>
        </div>
      </footer>
    </div>
  );
}
