import { Link } from '@rspress/core/theme';
import { RUST_FRAMEWORKS } from '../data/landingData';

export function RustEcosystemSection() {
  return (
    <section className="fd-section" id="rust-ecosystem">
      <div className="fd-container">
        <div className="fd-section-header">
          <span className="fd-eyebrow">Built for the Rust Web Ecosystem</span>
          <h2 className="fd-section-title">
            End-to-end tests in the same crate as your server.
          </h2>
          <p className="fd-section-desc">
            Stop maintaining a drifting JavaScript harness beside your Rust web
            stack. Spawn your router in-process on an ephemeral port, import
            your real DTOs, and run browser tests with <code>cargo test</code>.
          </p>
        </div>

        <div className="fd-fw-grid">
          {RUST_FRAMEWORKS.map((fw) => (
            <Link key={fw.name} href={fw.href} className="fd-fw-card">
              <div className="fd-fw-top">
                <span className="fd-fw-badge">{fw.badge}</span>
                <span className="fd-fw-category">{fw.category}</span>
              </div>
              <div className="fd-fw-title-row">
                <h3 className="fd-fw-name">{fw.name}</h3>
                <span className="fd-fw-arrow" aria-hidden="true">
                  →
                </span>
              </div>
              <p className="fd-fw-summary">{fw.summary}</p>
            </Link>
          ))}
        </div>

        <div className="fd-fw-banner">
          <div className="fd-fw-banner-items">
            <span>
              <code>cargo test --test e2e</code>
            </span>
            <span className="fd-fw-dot" aria-hidden="true">
              ·
            </span>
            <span>Shared Rust DTOs</span>
            <span className="fd-fw-dot" aria-hidden="true">
              ·
            </span>
            <span>
              Zero <code>actions/setup-node</code> in CI
            </span>
          </div>
          <Link href="/test-runner/frameworks" className="fd-inline-link">
            Copy-paste framework guides
            <span aria-hidden="true">→</span>
          </Link>
        </div>
      </div>
    </section>
  );
}
