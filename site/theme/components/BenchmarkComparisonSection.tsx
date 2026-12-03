import { Link } from '@rspress/core/theme';
import { useState } from 'react';
import {
  BENCHMARK_PER_OP,
  BENCHMARK_RUST,
  BENCHMARK_SUITES,
  WHY_TEAMS_SWITCH,
} from '../data/landingData';

type BenchView = 'rust' | 'suite' | 'per-op';

export function BenchmarkComparisonSection() {
  const [view, setView] = useState<BenchView>('rust');
  const rows =
    view === 'rust'
      ? BENCHMARK_RUST
      : view === 'suite'
        ? BENCHMARK_SUITES
        : BENCHMARK_PER_OP;

  return (
    <section className="fd-section fd-section-alt" id="benchmarks">
      <div className="fd-container">
        <div className="fd-section-header">
          <span className="fd-eyebrow">Relentless Performance</span>
          <h2 className="fd-section-title">
            Built to outrun Node. Engineered to scale.
          </h2>
          <p className="fd-section-desc">
            Identical workloads, identical <code>chrome-headless-shell</code>{' '}
            binary, <code>fullyParallel</code> on both sides — up to 58× faster
            dispatch, 1.5–1.9× faster DOM suites, and up to 77% less memory
            across native Rust and QuickJS workers.
          </p>
        </div>

        <div className="fd-bench-split">
          {/* Left: Interactive Verified Benchmark Chart */}
          <div className="fd-bench-panel">
            <div className="fd-bench-head">
              <div
                className="fd-segmented"
                role="tablist"
                aria-label="Benchmark category"
              >
                <button
                  type="button"
                  role="tab"
                  aria-selected={view === 'rust'}
                  className={`fd-seg-btn${view === 'rust' ? ' is-active' : ''}`}
                  onClick={() => setView('rust')}
                >
                  Rust #[ferritest]
                </button>
                <button
                  type="button"
                  role="tab"
                  aria-selected={view === 'suite'}
                  className={`fd-seg-btn${view === 'suite' ? ' is-active' : ''}`}
                  onClick={() => setView('suite')}
                >
                  TS Suite A/B
                </button>
                <button
                  type="button"
                  role="tab"
                  aria-selected={view === 'per-op'}
                  className={`fd-seg-btn${view === 'per-op' ? ' is-active' : ''}`}
                  onClick={() => setView('per-op')}
                >
                  Per-Op Latency
                </button>
              </div>

              <div className="fd-bench-legend" aria-hidden="true">
                <span className="fd-legend-item">
                  <span className="fd-legend-swatch is-ferri" />
                  ferridriver
                </span>
                <span className="fd-legend-item">
                  <span className="fd-legend-swatch is-pw" />
                  Playwright
                </span>
              </div>
            </div>

            <div className="fd-bench-rows">
              {rows.map((row) => {
                const maxVal = Math.max(row.ferriValue, row.pwValue);
                const ferriPct = Math.max(
                  4,
                  Math.round((row.ferriValue / maxVal) * 100),
                );
                const pwPct = Math.max(
                  4,
                  Math.round((row.pwValue / maxVal) * 100),
                );

                return (
                  <div key={row.label} className="fd-bench-row">
                    <div className="fd-bench-row-top">
                      <div>
                        <div className="fd-bench-label">{row.label}</div>
                        <div className="fd-bench-note">{row.note}</div>
                      </div>
                      <span
                        className={`fd-bench-ratio${row.isParity ? ' is-parity' : ''}`}
                      >
                        {row.ratioBadge}
                      </span>
                    </div>

                    <div className="fd-bench-bars">
                      <div className="fd-bar-track">
                        <span className="fd-bar-name">ferridriver</span>
                        <div className="fd-bar-rail">
                          <div
                            className="fd-bar-fill is-ferri"
                            style={{ width: `${ferriPct}%` }}
                          />
                        </div>
                        <span className="fd-bar-val is-ferri">
                          {row.ferriDisplay}
                        </span>
                      </div>

                      <div className="fd-bar-track">
                        <span className="fd-bar-name">Playwright</span>
                        <div className="fd-bar-rail">
                          <div
                            className="fd-bar-fill is-pw"
                            style={{ width: `${pwPct}%` }}
                          />
                        </div>
                        <span className="fd-bar-val">{row.pwDisplay}</span>
                      </div>
                    </div>
                  </div>
                );
              })}
            </div>

            <p className="fd-bench-footnote">
              ferridriver 0.8.1 (release <code>#[ferritest]</code> &amp; QuickJS
              TS) vs Playwright 1.65.2 · Apple M5 Max (18-core) · identical{' '}
              <code>chrome-headless-shell-1255</code> · n=5 medians after warmup
              (suites) / n=25 medians (per-op).
            </p>
          </div>

          {/* Right: High-Conviction "Why Teams Switch" Card */}
          <aside className="fd-tradeoffs-card">
            <div className="fd-tradeoffs-head">
              <span className="fd-eyebrow">Why Teams Switch</span>
              <h3 className="fd-tradeoffs-title">
                Everything you love about Playwright — without the runtime tax.
              </h3>
            </div>

            <div className="fd-tradeoffs-group">
              <ul className="fd-tradeoffs-list">
                {WHY_TEAMS_SWITCH.map((item) => (
                  <li key={item.title}>
                    <span className="fd-mark-win" aria-hidden="true">
                      ✓
                    </span>
                    <span>
                      <strong>{item.title}</strong> — {item.detail}
                    </span>
                  </li>
                ))}
              </ul>
            </div>

            <div className="fd-tradeoffs-footer">
              <Link href="/comparison/" className="fd-inline-link">
                Explore the full comparison matrix
                <span aria-hidden="true">→</span>
              </Link>
            </div>
          </aside>
        </div>
      </div>
    </section>
  );
}
