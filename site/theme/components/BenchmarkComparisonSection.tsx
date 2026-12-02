import { Link } from '@rspress/core/theme';
import { useState } from 'react';
import {
  BENCHMARK_PER_OP,
  BENCHMARK_SUITES,
  TRADEOFF_LIMITS,
  TRADEOFF_WINS,
} from '../data/landingData';

type BenchView = 'suite' | 'per-op';

export function BenchmarkComparisonSection() {
  const [view, setView] = useState<BenchView>('suite');
  const rows = view === 'suite' ? BENCHMARK_SUITES : BENCHMARK_PER_OP;

  return (
    <section className="fd-section fd-section-alt" id="benchmarks">
      <div className="fd-container">
        <div className="fd-section-header">
          <span className="fd-eyebrow">Verified Performance &amp; Honesty</span>
          <h2 className="fd-section-title">
            Measured head-to-head. Honest about every tradeoff.
          </h2>
          <p className="fd-section-desc">
            Both runners execute identical unmodified specs against the exact
            same Chromium <code>chrome-headless-shell</code> binary with{' '}
            <code>fullyParallel</code> enabled on both sides. No cherry-picked
            flags, no hidden multipliers.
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
                  aria-selected={view === 'suite'}
                  className={`fd-seg-btn${view === 'suite' ? ' is-active' : ''}`}
                  onClick={() => setView('suite')}
                >
                  Whole-Suite A/B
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
              Source: <code>BENCHMARKING.md</code> ·{' '}
              <code>scripts/bench-vs-playwright.sh</code> (interleaved medians,
              n=5 after warmup, <code>contextPrewarm = 0</code>; per-op Linux
              cdp-pipe vs Playwright 1.60, median of 15 runs, identical{' '}
              <code>force: true</code> flags).
            </p>
          </div>

          {/* Right: Editorial "Honest About Tradeoffs" Card */}
          <aside className="fd-tradeoffs-card">
            <div className="fd-tradeoffs-head">
              <span className="fd-eyebrow">Honest About Tradeoffs</span>
              <h3 className="fd-tradeoffs-title">
                Know when to pick ferridriver — and when not to.
              </h3>
            </div>

            <div className="fd-tradeoffs-group">
              <h4 className="fd-tradeoffs-sub is-win">Where it wins</h4>
              <ul className="fd-tradeoffs-list">
                {TRADEOFF_WINS.map((item) => (
                  <li key={item}>
                    <span className="fd-mark-win" aria-hidden="true">
                      +
                    </span>
                    <span>{item}</span>
                  </li>
                ))}
              </ul>
            </div>

            <div className="fd-tradeoffs-group">
              <h4 className="fd-tradeoffs-sub is-limit">Current limits</h4>
              <ul className="fd-tradeoffs-list">
                {TRADEOFF_LIMITS.map((item) => (
                  <li key={item}>
                    <span className="fd-mark-limit" aria-hidden="true">
                      –
                    </span>
                    <span>{item}</span>
                  </li>
                ))}
              </ul>
            </div>

            <div className="fd-tradeoffs-footer">
              <Link href="/comparison/" className="fd-inline-link">
                Read the full comparison matrix
                <span aria-hidden="true">→</span>
              </Link>
            </div>
          </aside>
        </div>
      </div>
    </section>
  );
}
