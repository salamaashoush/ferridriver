import { Link } from '@rspress/core/theme';

const TOP_SURFACES = [
  { label: 'Rust #[ferritest]', sub: 'cargo test · AppServer' },
  { label: 'TS / JS Specs', sub: 'Rolldown + QuickJS' },
  { label: 'Gherkin / BDD', sub: '163 steps · playwright-bdd' },
  { label: 'MCP Agent', sub: '13 tools · run_script' },
];

const CORE_CAPABILITIES = [
  'Auto-wait & Strict Locators',
  'QuickJS + Rolldown Engine',
  'Network Route & HAR Replay',
  'Playwright ZIP Trace + Viewer',
];

const BOTTOM_TRANSPORTS = [
  {
    name: 'CDP Pipe',
    badge: 'Default',
    detail: 'Chromium & headless-shell over stdio pipe',
  },
  {
    name: 'CDP WebSocket',
    badge: 'Remote',
    detail: 'Connect to Chrome, Edge, or cloud grids',
  },
  {
    name: 'WebKit Inspector',
    badge: 'Cross-platform',
    detail: 'Playwright WebKit across Linux, macOS & Windows',
  },
  {
    name: 'Firefox BiDi & WD',
    badge: 'W3C',
    detail: 'Firefox BiDi + Classic WebDriver (Safari)',
  },
  {
    name: 'Android & iOS',
    badge: 'Mobile',
    detail: 'Android WebView / ADB & iOS targets',
  },
];

export function ArchitectureDiagram() {
  return (
    <section className="fd-section fd-section-alt" id="architecture">
      <div className="fd-container">
        <div className="fd-section-header">
          <span className="fd-eyebrow">Zero-Overhead Architecture</span>
          <h2 className="fd-section-title">
            Direct to the browser wire. Zero middleware tax.
          </h2>
          <p className="fd-section-desc">
            No Node sidecar, no vtable indirection. Every call compiles down to
            <code>BackendKind</code> enum dispatch straight over CDP pipe,
            WebSocket, WebKit Inspector, WebDriver BiDi, or ADB.
          </p>
        </div>

        <div className="fd-arch-shell">
          {/* Tier 1: Four Surfaces */}
          <div className="fd-arch-tier fd-arch-tier-top">
            {TOP_SURFACES.map((node) => (
              <div key={node.label} className="fd-arch-node">
                <div className="fd-arch-node-title">{node.label}</div>
                <div className="fd-arch-node-sub">{node.sub}</div>
              </div>
            ))}
          </div>

          {/* Converging SVG Connectors */}
          <div className="fd-arch-connectors" aria-hidden="true">
            <svg
              viewBox="0 0 1000 56"
              preserveAspectRatio="none"
              className="fd-arch-svg"
              aria-hidden="true"
            >
              <title>Surfaces converging into Ferridriver Rust Core</title>
              <path
                d="M 125 0 C 125 32, 460 20, 460 56"
                className="fd-arch-path"
              />
              <path
                d="M 375 0 C 375 28, 486 24, 486 56"
                className="fd-arch-path"
              />
              <path
                d="M 625 0 C 625 28, 514 24, 514 56"
                className="fd-arch-path"
              />
              <path
                d="M 875 0 C 875 32, 540 20, 540 56"
                className="fd-arch-path"
              />
              <path
                d="M 125 0 C 125 32, 460 20, 460 56"
                className="fd-arch-pulse"
              />
              <path
                d="M 375 0 C 375 28, 486 24, 486 56"
                className="fd-arch-pulse fd-arch-pulse-delay-1"
              />
              <path
                d="M 625 0 C 625 28, 514 24, 514 56"
                className="fd-arch-pulse fd-arch-pulse-delay-2"
              />
              <path
                d="M 875 0 C 875 32, 540 20, 540 56"
                className="fd-arch-pulse fd-arch-pulse-delay-3"
              />
            </svg>
          </div>

          {/* Tier 2: Forged Rust Core */}
          <div className="fd-arch-core">
            <div className="fd-arch-core-head">
              <span className="fd-arch-core-tag">RUST CORE</span>
              <h3 className="fd-arch-core-title">
                ferridriver Rust Core · <code>BackendKind</code> Enum Dispatch
              </h3>
              <p className="fd-arch-core-sub">
                Unified Browser / BrowserContext / Page / Frame / Locator state
                machine compiled into a single binary.
              </p>
            </div>
            <div className="fd-arch-pills">
              {CORE_CAPABILITIES.map((cap) => (
                <span key={cap} className="fd-arch-pill">
                  {cap}
                </span>
              ))}
            </div>
          </div>

          {/* Diverging SVG Connectors */}
          <div className="fd-arch-connectors" aria-hidden="true">
            <svg
              viewBox="0 0 1000 56"
              preserveAspectRatio="none"
              className="fd-arch-svg"
              aria-hidden="true"
            >
              <title>
                Ferridriver Rust Core dispatching to browser protocols
              </title>
              <path
                d="M 450 0 C 450 32, 100 20, 100 56"
                className="fd-arch-path"
              />
              <path
                d="M 475 0 C 475 28, 300 24, 300 56"
                className="fd-arch-path"
              />
              <path d="M 500 0 L 500 56" className="fd-arch-path" />
              <path
                d="M 525 0 C 525 28, 700 24, 700 56"
                className="fd-arch-path"
              />
              <path
                d="M 550 0 C 550 32, 900 20, 900 56"
                className="fd-arch-path"
              />
              <path
                d="M 450 0 C 450 32, 100 20, 100 56"
                className="fd-arch-pulse"
              />
              <path
                d="M 500 0 L 500 56"
                className="fd-arch-pulse fd-arch-pulse-delay-1"
              />
              <path
                d="M 550 0 C 550 32, 900 20, 900 56"
                className="fd-arch-pulse fd-arch-pulse-delay-2"
              />
            </svg>
          </div>

          {/* Tier 3: Five Transports & Targets */}
          <div className="fd-arch-tier fd-arch-tier-bottom">
            {BOTTOM_TRANSPORTS.map((transport) => (
              <div
                key={transport.name}
                className={`fd-arch-target${transport.badge === 'Default' ? ' is-default' : ''}`}
              >
                <div className="fd-arch-target-top">
                  <span className="fd-arch-target-name">{transport.name}</span>
                  <span className="fd-arch-target-badge">
                    {transport.badge}
                  </span>
                </div>
                <p className="fd-arch-target-detail">{transport.detail}</p>
              </div>
            ))}
          </div>
        </div>

        <div className="fd-arch-footer">
          <Link href="/guide/architecture" className="fd-inline-link">
            Deep dive into the architecture
            <span aria-hidden="true">→</span>
          </Link>
          <Link href="/concepts/backends" className="fd-inline-link">
            Compare all backends &amp; browsers
            <span aria-hidden="true">→</span>
          </Link>
        </div>
      </div>
    </section>
  );
}
